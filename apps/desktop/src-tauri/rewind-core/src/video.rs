use crate::{FrameId, MIB, Ring};
use std::ffi::OsString;
use std::io::{self, BufWriter, Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{fmt, time::Duration};

#[cfg(windows)]
mod media_foundation;

/// Limits for the save dialog or status text. Clips are silent SDR at the rewind
/// sampling rate (1–5 fps). Slow or skipped samples appear as held frames.
pub struct VideoLimits;

impl VideoLimits {
    pub const MAX_DURATION: Duration = Duration::from_secs(10);
    pub const MAX_WIDTH: u32 = 1280;
    pub const MAX_HEIGHT: u32 = 720;
    pub const MAX_FILE_BYTES: u64 = 128 * MIB as u64;
    pub const MIN_SOURCE_FRAMES: usize = 2;
    pub const MAX_SOURCE_WIDTH: u32 = 7680;
    pub const MAX_SOURCE_HEIGHT: u32 = 4320;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VideoFormat {
    /// H.264 in MP4 from a verified Windows Media Foundation hardware encoder.
    Mp4HardwareH264,
    /// Uncompressed 24-bit video in indexed AVI. Files can be much larger than MP4.
    AviUncompressed,
}

impl VideoFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4HardwareH264 => "mp4",
            Self::AviUncompressed => "avi",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoClip {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Number of output samples, including held frames.
    pub frame_count: u32,
    pub duration: Duration,
}

#[derive(Debug)]
pub struct VideoExportResult {
    pub path: PathBuf,
    pub format: VideoFormat,
    pub clip: VideoClip,
    pub bytes: u64,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum VideoExportError {
    ConsentRequired,
    Inactive,
    Busy,
    InsufficientFrames,
    UnsupportedDimensions,
    InvalidFrame { id: FrameId },
    InvalidDestination,
    SizeLimit,
    Allocation(std::collections::TryReserveError),
    Io(io::Error),
}

impl fmt::Display for VideoExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConsentRequired => {
                f.write_str("Enable Frame Rewind video export before saving a clip")
            }
            Self::Inactive => f.write_str("Frame Rewind must be active with its indicator visible"),
            Self::Busy => f.write_str("Another Frame Rewind video export is in progress"),
            Self::InsufficientFrames => {
                f.write_str("Wait for at least two recent frames at the current display size")
            }
            Self::UnsupportedDimensions => write!(
                f,
                "Video export supports source frames from 2×2 to {}×{} pixels",
                VideoLimits::MAX_SOURCE_WIDTH,
                VideoLimits::MAX_SOURCE_HEIGHT
            ),
            Self::InvalidFrame { id } => {
                write!(f, "Could not decode retained Frame Rewind frame {id}")
            }
            Self::InvalidDestination => f.write_str("Choose a filename for the Frame Rewind video"),
            Self::SizeLimit => write!(
                f,
                "Frame Rewind video exceeds the {} MiB file limit",
                VideoLimits::MAX_FILE_BYTES / MIB as u64
            ),
            Self::Allocation(error) => write!(f, "Could not allocate a video frame: {error}"),
            Self::Io(error) => write!(f, "Could not save Frame Rewind video: {error}"),
        }
    }
}

impl std::error::Error for VideoExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Allocation(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for VideoExportError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A single, approved snapshot of the retained frames. It shares PNG allocations
/// with the recorder and pins them until saved or dropped. Limit one per recorder.
/// Move to a blocking task before saving.
#[must_use]
pub struct VideoExport {
    clip: VideoClip,
    source_size: (u32, u32),
    samples: Vec<Sample>,
    busy: Arc<AtomicBool>,
}

struct Sample {
    id: FrameId,
    png: Arc<Box<[u8]>>,
    hold: u32,
}

impl Drop for VideoExport {
    fn drop(&mut self) {
        self.samples.clear();
        self.busy.store(false, Ordering::Release);
    }
}

impl VideoExport {
    pub(super) fn from_ring(ring: &Ring, busy: &Arc<AtomicBool>) -> Result<Self, VideoExportError> {
        if busy.load(Ordering::Acquire) {
            return Err(VideoExportError::Busy);
        }
        let newest = ring
            .frames
            .back()
            .ok_or(VideoExportError::InsufficientFrames)?;
        let (source_width, source_height) = (newest.info.width, newest.info.height);
        if !(2..=VideoLimits::MAX_SOURCE_WIDTH).contains(&source_width)
            || !(2..=VideoLimits::MAX_SOURCE_HEIGHT).contains(&source_height)
        {
            return Err(VideoExportError::UnsupportedDimensions);
        }
        let (width, height) = output_size(source_width, source_height);
        let fps = ring.config.fps;
        let avi_frame_bytes = u64::from(avi_stride(width) * height);
        // Both formats use the same clip. Allow room for the AVI headers, chunks and index.
        let avi_slots = (VideoLimits::MAX_FILE_BYTES - 232) / (avi_frame_bytes + 24);
        let max_slots =
            (VideoLimits::MAX_DURATION.as_secs() * u64::from(fps)).min(avi_slots) as u32;
        let mut samples = Vec::new();
        let mut frame_count = 0;
        for frame in ring.frames.iter().rev() {
            if (frame.info.width, frame.info.height) != (source_width, source_height)
                || frame.info.source_bounds != newest.info.source_bounds
            {
                break;
            }
            let age = newest
                .info
                .captured_at
                .saturating_duration_since(frame.info.captured_at);
            // Round relative to the newest sample. For duplicate ticks keep the newer sample.
            let start = ((age.as_nanos() * u128::from(fps) + 500_000_000) / 1_000_000_000) + 1;
            if start > u128::from(max_slots) {
                break;
            }
            let start = start as u32;
            if start > frame_count {
                samples.push(Sample {
                    id: frame.info.id,
                    png: Arc::clone(&frame.png),
                    hold: start - frame_count,
                });
                frame_count = start;
            }
        }
        if samples.len() < VideoLimits::MIN_SOURCE_FRAMES {
            return Err(VideoExportError::InsufficientFrames);
        }
        samples.reverse();
        busy.store(true, Ordering::Release);
        Ok(Self {
            clip: VideoClip {
                width,
                height,
                fps,
                frame_count,
                duration: Duration::from_secs(u64::from(frame_count)) / fps,
            },
            source_size: (source_width, source_height),
            samples,
            busy: Arc::clone(busy),
        })
    }

    pub fn clip(&self) -> VideoClip {
        self.clip
    }

    /// Save beside the chosen stem, appending `.mp4` or `.avi`. Never overwrites an
    /// existing file. Tries Windows hardware H.264 when a compatible encoder can
    /// be verified, otherwise writes uncompressed AVI. Neither format requires a
    /// runtime download. The output is staged beside the destination and published
    /// only after a successful encode.
    pub fn save(self, destination_stem: &Path) -> Result<VideoExportResult, VideoExportError> {
        #[cfg(windows)]
        if let Some(result) = media_foundation::try_save(&self, destination_stem)? {
            return Ok(result);
        }
        self.save_avi(destination_stem)
    }

    /// Save an indexed, uncompressed AVI to a caller-selected stem plus `.avi`.
    pub fn save_avi(self, destination_stem: &Path) -> Result<VideoExportResult, VideoExportError> {
        let target = Destination::new(destination_stem, VideoFormat::AviUncompressed)?;
        let mut staged = target.stage()?;
        self.write_avi(&mut BufWriter::new(staged.as_file_mut()))?;
        target.publish(staged.into_temp_path(), self.clip)
    }

    fn write_avi(&self, out: &mut impl Write) -> Result<(), VideoExportError> {
        let VideoClip {
            width,
            height,
            fps,
            frame_count,
            ..
        } = self.clip;
        let stride = avi_stride(width);
        let frame_bytes = stride * height;
        let chunk_bytes = 8 + frame_bytes;
        let movi_bytes = 4 + frame_count * chunk_bytes;
        let index_bytes = frame_count * 16;
        let mut rgb = zeroed((width * height * 3) as usize)?;
        let mut bgr = zeroed(frame_bytes as usize)?;

        fourcc(out, b"RIFF", 220 + movi_bytes + index_bytes)?;
        out.write_all(b"AVI ")?;
        fourcc(out, b"LIST", 192)?;
        out.write_all(b"hdrl")?;
        fourcc(out, b"avih", 56)?;
        dwords(
            out,
            &[
                1_000_000 / fps,
                chunk_bytes * fps,
                0,
                0x10,
                frame_count,
                0,
                1,
                frame_bytes,
                width,
                height,
                0,
                0,
                0,
                0,
            ],
        )?;
        fourcc(out, b"LIST", 116)?;
        out.write_all(b"strl")?;
        fourcc(out, b"strh", 56)?;
        out.write_all(b"vidsDIB ")?;
        dwords(
            out,
            &[0, 0, 0, 1, fps, 0, frame_count, frame_bytes, u32::MAX, 0],
        )?;
        dwords(out, &[0, width | (height << 16)])?;
        fourcc(out, b"strf", 40)?;
        dwords(
            out,
            &[
                40,
                width,
                height,
                (24 << 16) | 1,
                0,
                frame_bytes,
                0,
                0,
                0,
                0,
            ],
        )?;
        fourcc(out, b"LIST", movi_bytes)?;
        out.write_all(b"movi")?;
        for sample in &self.samples {
            self.decode(sample, &mut rgb)?;
            for (src, dest) in rgb
                .chunks_exact(width as usize * 3)
                .rev()
                .zip(bgr.chunks_exact_mut(stride as usize))
            {
                for (&[r, g, b], target) in src
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(dest.as_chunks_mut::<3>().0)
                {
                    *target = [b, g, r];
                }
            }
            for _ in 0..sample.hold {
                fourcc(out, b"00db", frame_bytes)?;
                out.write_all(&bgr)?;
            }
        }
        fourcc(out, b"idx1", index_bytes)?;
        for i in 0..frame_count {
            fourcc(out, b"00db", 0x10)?; // AVIIF_KEYFRAME
            dwords(out, &[4 + i * chunk_bytes, frame_bytes])?;
        }
        out.flush()?;
        Ok(())
    }

    fn decode(&self, sample: &Sample, rgb: &mut [u8]) -> Result<(), VideoExportError> {
        let invalid = || VideoExportError::InvalidFrame { id: sample.id };
        let mut decoder = png::Decoder::new_with_limits(
            Cursor::new(sample.png.as_ref()),
            png::Limits { bytes: 8 * MIB },
        );
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        let mut reader = decoder.read_info().map_err(|_| invalid())?;
        let info = reader.info();
        if (info.width, info.height) != self.source_size
            || info.color_type != png::ColorType::Rgb
            || info.bit_depth != png::BitDepth::Eight
            || info.interlaced
            || info.animation_control.is_some()
        {
            return Err(invalid());
        }
        let (src_w, src_h) = (info.width as usize, info.height as usize);
        let (dst_w, dst_h) = (self.clip.width as usize, self.clip.height as usize);
        let mut y = 0;
        for src_y in 0..src_h {
            let row = reader
                .next_row()
                .map_err(|_| invalid())?
                .ok_or_else(invalid)?;
            if y < dst_h && src_y == y * src_h / dst_h {
                for (x, pixel) in rgb[y * dst_w * 3..(y + 1) * dst_w * 3]
                    .as_chunks_mut::<3>()
                    .0
                    .iter_mut()
                    .enumerate()
                {
                    let src = (x * src_w / dst_w) * 3;
                    pixel.copy_from_slice(&row.data()[src..src + 3]);
                }
                y += 1;
            }
        }
        reader.finish().map_err(|_| invalid())
    }
}

fn output_size(width: u32, height: u32) -> (u32, u32) {
    let w = width.min(VideoLimits::MAX_WIDTH);
    let h = height.min(VideoLimits::MAX_HEIGHT);
    // H.264 NV12 requires even dimensions. Preserve aspect ratio up to rounding.
    (
        (w.min(width * h / height) & !1).max(2),
        (h.min(height * w / width) & !1).max(2),
    )
}

fn avi_stride(width: u32) -> u32 {
    (width * 3).next_multiple_of(4)
}

fn fourcc(out: &mut impl Write, tag: &[u8; 4], value: u32) -> io::Result<()> {
    out.write_all(tag)?;
    out.write_all(&value.to_le_bytes())
}

fn dwords(out: &mut impl Write, values: &[u32]) -> io::Result<()> {
    for value in values {
        out.write_all(&value.to_le_bytes())?;
    }
    Ok(())
}

fn zeroed(len: usize) -> Result<Vec<u8>, VideoExportError> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(VideoExportError::Allocation)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

struct Destination {
    path: PathBuf,
    format: VideoFormat,
}

impl Destination {
    fn new(stem: &Path, format: VideoFormat) -> Result<Self, VideoExportError> {
        let name = stem
            .file_name()
            .ok_or(VideoExportError::InvalidDestination)?;
        if name.as_encoded_bytes().contains(&0)
            || cfg!(windows) && name.as_encoded_bytes().contains(&b':')
        {
            return Err(VideoExportError::InvalidDestination);
        }
        let mut filename = OsString::from(name);
        filename.push(".");
        filename.push(format.extension());
        let path = std::path::absolute(stem.with_file_name(filename))?;
        Ok(Self { path, format })
    }

    fn stage(&self) -> io::Result<tempfile::NamedTempFile> {
        tempfile::Builder::new()
            .prefix(".shotbeam-rewind-")
            .suffix(".tmp")
            .tempfile_in(self.path.parent().unwrap())
    }

    fn publish(
        self,
        staged: tempfile::TempPath,
        clip: VideoClip,
    ) -> Result<VideoExportResult, VideoExportError> {
        let file = std::fs::OpenOptions::new().write(true).open(&staged)?;
        let bytes = file.metadata()?.len();
        if bytes > VideoLimits::MAX_FILE_BYTES {
            return Err(VideoExportError::SizeLimit);
        }
        file.sync_all()?;
        drop(file);
        staged
            .persist_noclobber(&self.path)
            .map_err(|error| error.error)?;
        Ok(VideoExportResult {
            path: self.path,
            format: self.format,
            clip,
            bytes,
        })
    }
}
