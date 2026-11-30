use crate::{CaptureError, CapturedFrame, PixelRect};
use std::io::Cursor;

pub(crate) const MAX_IMAGE_BYTES: usize = 256 * 1024 * 1024;

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
pub(crate) struct BgraLayout {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) row_pitch: usize,
    pub(crate) row_bytes: usize,
    required_bytes: usize,
    rgb_len: usize,
}

#[cfg(any(windows, test))]
impl BgraLayout {
    pub(crate) fn validate_size(
        content: (i32, i32),
        texture: (u32, u32),
    ) -> Result<(u32, u32), CaptureError> {
        match (u32::try_from(content.0), u32::try_from(content.1)) {
            (Ok(w), Ok(h)) if w > 0 && h > 0 && w <= texture.0 && h <= texture.1 => Ok((w, h)),
            _ => Err(CaptureError::InvalidContentSize { content, texture }),
        }
    }

    pub(crate) fn new(
        content: (i32, i32),
        texture: (u32, u32),
        pitch: u32,
    ) -> Result<Self, CaptureError> {
        let (width, height) = Self::validate_size(content, texture)?;
        let minimum = (texture.0 as usize)
            .checked_mul(4)
            .ok_or(CaptureError::FrameTooLarge)?;
        let row_pitch = pitch as usize;
        if row_pitch < minimum {
            return Err(CaptureError::InvalidRowPitch { pitch, minimum });
        }

        let row_bytes = width as usize * 4;
        let required_bytes = ((height - 1) as usize)
            .checked_mul(row_pitch)
            .and_then(|offset| offset.checked_add(row_bytes))
            .filter(|&len| len <= isize::MAX as usize)
            .ok_or(CaptureError::FrameTooLarge)?;
        let rgb_len = (row_bytes / 4 * 3) * height as usize;
        Ok(Self {
            width,
            height,
            row_pitch,
            row_bytes,
            required_bytes,
            rgb_len,
        })
    }

    pub(crate) fn required_bytes(self) -> usize {
        self.required_bytes
    }

    pub(crate) fn copy_rgb<'a>(
        self,
        row: impl Fn(usize) -> &'a [u8],
    ) -> Result<Vec<u8>, CaptureError> {
        let mut rgb = Vec::new();
        rgb.try_reserve_exact(self.rgb_len)
            .map_err(CaptureError::Allocation)?;
        for y in 0..self.height as usize {
            let offset = y * self.row_pitch;
            let data = row(offset);
            if data.len() != self.row_bytes {
                return Err(CaptureError::InvalidFrameBuffer {
                    required: self.required_bytes(),
                    actual: offset + data.len().min(self.row_bytes),
                });
            }
            for &[b, g, r, _] in data.as_chunks::<4>().0 {
                rgb.extend_from_slice(&[r, g, b]);
            }
        }
        Ok(rgb)
    }
}

#[cfg(test)]
pub(crate) fn encode_sdr_png(layout: BgraLayout, bytes: &[u8]) -> Result<Vec<u8>, CaptureError> {
    if bytes.len() < layout.required_bytes {
        return Err(CaptureError::InvalidFrameBuffer {
            required: layout.required_bytes,
            actual: bytes.len(),
        });
    }
    let rgb = layout.copy_rgb(|offset| &bytes[offset..offset + layout.row_bytes])?;
    encode_rgb(layout.width, layout.height, &rgb)
}

#[cfg(any(windows, test))]
pub(crate) fn encode_rgb(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>, CaptureError> {
    let mut info = png::Info::with_size(width, height);
    info.color_type = png::ColorType::Rgb;
    info.srgb = Some(png::SrgbRenderingIntent::Perceptual);
    encode_pixels(info, rgb)
}

fn encode_pixels(info: png::Info<'_>, pixels: &[u8]) -> Result<Vec<u8>, CaptureError> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::with_info(&mut png, info).map_err(CaptureError::EncodePng)?;
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(CaptureError::EncodePng)?;
    writer
        .write_image_data(pixels)
        .map_err(CaptureError::EncodePng)?;
    writer.finish().map_err(CaptureError::EncodePng)?;
    Ok(png)
}

pub(crate) fn zeroed_image(len: usize) -> Result<Vec<u8>, CaptureError> {
    if len > MAX_IMAGE_BYTES {
        return Err(CaptureError::FrameTooLarge);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(CaptureError::Allocation)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

pub(crate) fn crop_png(bytes: &[u8], rect: PixelRect) -> Result<CapturedFrame, CaptureError> {
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return Err(CaptureError::InvalidCropRect);
    }
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: MAX_IMAGE_BYTES,
        },
    );
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(CaptureError::DecodePng)?;
    let source = reader.info();
    if rect.right > source.width || rect.bottom > source.height {
        return Err(CaptureError::InvalidCropRect);
    }
    if source.animation_control.is_some() {
        return Err(CaptureError::UnsupportedCropFormat);
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    let mut info = png::Info::with_size(width, height);
    info.srgb = source.srgb;
    info.source_gamma = source.source_gamma;
    info.source_chromaticities = source.source_chromaticities;
    info.icc_profile = source.icc_profile.clone();
    info.coding_independent_code_points = source.coding_independent_code_points;
    let mut decoded = zeroed_image(
        reader
            .output_buffer_size()
            .ok_or(CaptureError::FrameTooLarge)?,
    )?;
    let output = reader
        .next_frame(&mut decoded)
        .map_err(CaptureError::DecodePng)?;
    reader.finish().map_err(CaptureError::DecodePng)?;
    info.color_type = output.color_type;
    info.bit_depth = output.bit_depth;
    let pixel_bytes = output.color_type.samples()
        * if output.bit_depth == png::BitDepth::Sixteen {
            2
        } else {
            1
        };
    let row_bytes = width as usize * pixel_bytes;
    let left = rect.left as usize * pixel_bytes;
    let mut cropped = zeroed_image(row_bytes * height as usize)?;
    for (y, row) in cropped.chunks_exact_mut(row_bytes).enumerate() {
        let from = (rect.top as usize + y) * output.line_size + left;
        row.copy_from_slice(&decoded[from..from + row_bytes]);
    }
    Ok(CapturedFrame {
        png: encode_pixels(info, &cropped)?,
        width,
        height,
        source_bounds: None,
    })
}
