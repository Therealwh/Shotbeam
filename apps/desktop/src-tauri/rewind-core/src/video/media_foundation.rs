use super::{
    Destination, VideoClip, VideoExport, VideoExportError, VideoExportResult, VideoFormat, zeroed,
};
use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path, ptr};
use windows::{
    Win32::{
        Foundation::{E_FAIL, FreeLibrary, HMODULE},
        Media::MediaFoundation::*,
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        },
    },
    core::{GUID, HRESULT, Interface, PCSTR, PCWSTR, s, w},
};

pub(super) fn try_save(
    export: &VideoExport,
    stem: &Path,
) -> Result<Option<VideoExportResult>, VideoExportError> {
    // Hardware H.264 encoders often reject very small surfaces. AVI handles those.
    if export.clip.width < 64 || export.clip.height < 64 {
        return Ok(None);
    }
    let Ok(_com) = Com::initialize() else {
        return Ok(None);
    };
    let Ok(api) = MediaFoundation::load() else {
        return Ok(None);
    };
    let target = Destination::new(stem, VideoFormat::Mp4HardwareH264)?;
    let staged = target.stage()?.into_temp_path();
    let path = staged
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let Ok((byte_stream, writer, stream)) = api.hardware_writer(&path, export.clip) else {
        return Ok(None);
    };

    let pixels = (export.clip.width * export.clip.height) as usize;
    let mut rgb = zeroed(pixels * 3)?;
    let mut nv12 = zeroed(pixels * 3 / 2)?;
    let mut index = 0i64;
    let timestamp = |n| n * 10_000_000 / i64::from(export.clip.fps);
    for sample in &export.samples {
        export.decode(sample, &mut rgb)?;
        to_nv12(&rgb, &mut nv12, export.clip.width as usize);
        for _ in 0..sample.hold {
            let time = timestamp(index);
            if api
                .write_sample(&writer, stream, &nv12, time, timestamp(index + 1) - time)
                .is_err()
            {
                return Ok(None);
            }
            index += 1;
        }
    }
    // SAFETY: The synchronous writer has received all its inputs on this COM thread.
    if unsafe { writer.Finalize() }.is_err() {
        return Ok(None);
    }
    drop(writer);
    drop(byte_stream);
    target.publish(staged, export.clip).map(Some)
}

// BT.709 studio-range luma and chroma, with one chroma pair per 2×2 block.
fn to_nv12(rgb: &[u8], nv12: &mut [u8], width: usize) {
    let (y, uv) = nv12.split_at_mut(rgb.len() / 3);
    for (luma, pixel) in y.iter_mut().zip(rgb.as_chunks::<3>().0) {
        let (r, g, b) = (
            i32::from(pixel[0]),
            i32::from(pixel[1]),
            i32::from(pixel[2]),
        );
        *luma = (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16) as u8;
    }
    for (rows, chroma) in rgb.chunks_exact(width * 6).zip(uv.chunks_exact_mut(width)) {
        let (top, bottom) = rows.split_at(width * 3);
        for ((a, b), pair) in top
            .as_chunks::<6>()
            .0
            .iter()
            .zip(bottom.as_chunks::<6>().0)
            .zip(chroma.as_chunks_mut::<2>().0)
        {
            let mean = |channel| {
                (i32::from(a[channel])
                    + i32::from(a[channel + 3])
                    + i32::from(b[channel])
                    + i32::from(b[channel + 3])
                    + 2)
                    / 4
            };
            let (r, g, b) = (mean(0), mean(1), mean(2));
            pair[0] = (((-26 * r - 87 * g + 112 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
            pair[1] = (((112 * r - 102 * g - 10 * b + 128) >> 8) + 128).clamp(16, 240) as u8;
        }
    }
}

struct Com;
impl Com {
    fn initialize() -> windows::core::Result<Self> {
        // SAFETY: Initializes COM on the thread that will use and release all interfaces.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: Balances the successful initialization on this thread.
        unsafe { CoUninitialize() };
    }
}

struct Library(HMODULE);
impl Library {
    fn load(name: PCWSTR) -> windows::core::Result<Self> {
        // SAFETY: The name is a null-terminated system DLL name. Search only System32.
        unsafe { LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32).map(Self) }
    }

    fn symbol(&self, name: PCSTR) -> windows::core::Result<unsafe extern "system" fn() -> isize> {
        // SAFETY: The module is loaded and `name` is a null-terminated export name.
        unsafe { GetProcAddress(self.0, name).ok_or_else(windows::core::Error::from_thread) }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: Frees the reference acquired by LoadLibraryExW, after all use.
        let _ = unsafe { FreeLibrary(self.0) };
    }
}

type Out = *mut *mut c_void;
type CreateObject = unsafe extern "system" fn(Out) -> HRESULT;
type CreateSizedObject = unsafe extern "system" fn(Out, u32) -> HRESULT;
type CreateMemoryBuffer = unsafe extern "system" fn(u32, Out) -> HRESULT;
type CreateFile = unsafe extern "system" fn(
    MF_FILE_ACCESSMODE,
    MF_FILE_OPENMODE,
    MF_FILE_FLAGS,
    PCWSTR,
    Out,
) -> HRESULT;
type CreateWriter = unsafe extern "system" fn(PCWSTR, *mut c_void, *mut c_void, Out) -> HRESULT;

struct MediaFoundation {
    shutdown: unsafe extern "system" fn() -> HRESULT,
    create_attributes: CreateSizedObject,
    create_file: CreateFile,
    create_media_type: CreateObject,
    create_memory_buffer: CreateMemoryBuffer,
    create_sample: CreateObject,
    create_writer: CreateWriter,
    _readwrite: Library,
    _platform: Library,
}

impl MediaFoundation {
    fn load() -> windows::core::Result<Self> {
        // Dynamic loading keeps AVI available on Windows editions without Media Foundation.
        let platform = Library::load(w!("mfplat.dll"))?;
        let readwrite = Library::load(w!("mfreadwrite.dll"))?;
        // SAFETY: Each system export is cast to the signature declared in the Windows SDK.
        unsafe {
            let startup: unsafe extern "system" fn(u32, u32) -> HRESULT =
                std::mem::transmute(platform.symbol(s!("MFStartup"))?);
            let shutdown: unsafe extern "system" fn() -> HRESULT =
                std::mem::transmute(platform.symbol(s!("MFShutdown"))?);
            let create_attributes: CreateSizedObject =
                std::mem::transmute(platform.symbol(s!("MFCreateAttributes"))?);
            let create_file: CreateFile = std::mem::transmute(platform.symbol(s!("MFCreateFile"))?);
            let create_media_type: CreateObject =
                std::mem::transmute(platform.symbol(s!("MFCreateMediaType"))?);
            let create_memory_buffer: CreateMemoryBuffer =
                std::mem::transmute(platform.symbol(s!("MFCreateMemoryBuffer"))?);
            let create_sample: CreateObject =
                std::mem::transmute(platform.symbol(s!("MFCreateSample"))?);
            let create_writer: CreateWriter =
                std::mem::transmute(readwrite.symbol(s!("MFCreateSinkWriterFromURL"))?);
            startup(MF_VERSION, MFSTARTUP_FULL).ok()?;
            Ok(Self {
                shutdown,
                create_attributes,
                create_file,
                create_media_type,
                create_memory_buffer,
                create_sample,
                create_writer,
                _readwrite: readwrite,
                _platform: platform,
            })
        }
    }

    fn hardware_writer(
        &self,
        path: &[u16],
        clip: VideoClip,
    ) -> windows::core::Result<(IMFByteStream, IMFSinkWriter, u32)> {
        // SAFETY: Calls the SDK functions on an initialized COM/MF thread with
        // valid type attributes and a null-terminated, existing temporary path.
        unsafe {
            let byte_stream: IMFByteStream = new_interface(|out| {
                (self.create_file)(
                    MF_ACCESSMODE_READWRITE,
                    MF_OPENMODE_FAIL_IF_NOT_EXIST,
                    MF_FILEFLAGS_NONE,
                    PCWSTR(path.as_ptr()),
                    out,
                )
            })?;
            let (writer, stream) = self.configure_writer(&byte_stream, clip)?;
            Ok((byte_stream, writer, stream))
        }
    }

    fn configure_writer(
        &self,
        byte_stream: &IMFByteStream,
        clip: VideoClip,
    ) -> windows::core::Result<(IMFSinkWriter, u32)> {
        // SAFETY: The staged byte stream and media types are live on this initialized COM thread.
        unsafe {
            let attributes: IMFAttributes = new_interface(|out| (self.create_attributes)(out, 2))?;
            attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            attributes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            let writer: IMFSinkWriter = new_interface(|out| {
                (self.create_writer)(
                    w!("rewind.mp4"),
                    byte_stream.as_raw(),
                    attributes.as_raw(),
                    out,
                )
            })?;
            let output = self.video_type(&MFVideoFormat_H264, clip)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, 3_000_000)?;
            let stream = writer.AddStream(&output)?;
            let input = self.video_type(&MFVideoFormat_NV12, clip)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, clip.width)?;
            writer.SetInputMediaType(stream, &input, None)?;
            writer.BeginWriting()?;
            // Enabling hardware transforms is a preference. Confirm the actual
            // encoder exposes the hardware driver identifier before submitting pixels.
            let extended: IMFSinkWriterEx = writer.cast()?;
            let mut category = GUID::zeroed();
            let mut transform = None;
            extended.GetTransformForStream(stream, 0, Some(&mut category), &mut transform)?;
            let hardware = category == MFT_CATEGORY_VIDEO_ENCODER
                && transform
                    .and_then(|transform| transform.GetAttributes().ok())
                    .and_then(|attributes| {
                        attributes
                            .GetStringLength(&MFT_ENUM_HARDWARE_URL_Attribute)
                            .ok()
                    })
                    .is_some_and(|length| length > 0);
            if !hardware {
                return Err(E_FAIL.into());
            }
            Ok((writer, stream))
        }
    }

    fn video_type(&self, subtype: &GUID, clip: VideoClip) -> windows::core::Result<IMFMediaType> {
        // SAFETY: Creates and configures a fresh media type on an initialized MF thread.
        unsafe {
            let media: IMFMediaType = new_interface(|out| (self.create_media_type)(out))?;
            media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            media.SetUINT64(
                &MF_MT_FRAME_SIZE,
                u64::from(clip.width) << 32 | u64::from(clip.height),
            )?;
            media.SetUINT64(&MF_MT_FRAME_RATE, u64::from(clip.fps) << 32 | 1)?;
            media.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
            media.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            media.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            media.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            media.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
            Ok(media)
        }
    }

    fn write_sample(
        &self,
        writer: &IMFSinkWriter,
        stream: u32,
        data: &[u8],
        time: i64,
        duration: i64,
    ) -> windows::core::Result<()> {
        // SAFETY: The locked buffer has at least the requested byte count and does
        // not alias `data`. The buffer is unlocked before giving the sample to MF.
        unsafe {
            let len = data.len() as u32;
            let buffer: IMFMediaBuffer =
                new_interface(|out| (self.create_memory_buffer)(len, out))?;
            let mut dest = ptr::null_mut();
            let mut capacity = 0;
            buffer.Lock(&mut dest, Some(&mut capacity), None)?;
            if capacity < len || dest.is_null() {
                buffer.Unlock()?;
                return Err(E_FAIL.into());
            }
            ptr::copy_nonoverlapping(data.as_ptr(), dest, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;
            let sample: IMFSample = new_interface(|out| (self.create_sample)(out))?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            sample.AddBuffer(&buffer)?;
            writer.WriteSample(stream, &sample)
        }
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        // SAFETY: Balances the successful MFStartup before unloading the DLLs.
        let _ = unsafe { (self.shutdown)() };
    }
}

/// `create` must return an owned interface of type T on success, as the SDK specifies.
unsafe fn new_interface<T: Interface>(
    create: impl FnOnce(Out) -> HRESULT,
) -> windows::core::Result<T> {
    let mut raw = ptr::null_mut();
    create(&mut raw).ok()?;
    if raw.is_null() {
        return Err(E_FAIL.into());
    }
    // SAFETY: The successful SDK call supplied an owned reference of the specified type.
    Ok(unsafe { T::from_raw(raw) })
}
