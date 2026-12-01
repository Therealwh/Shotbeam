use std::{
    borrow::Cow,
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use arboard::{Clipboard, ImageData};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use tauri::{
    AppHandle, Manager, WebviewWindow,
    async_runtime::{channel, spawn_blocking},
    ipc::{InvokeBody, Request},
};
use tauri_plugin_dialog::{DialogExt, FilePath};

use crate::desktop::Desktop;

const FORMAT_HEADER: &str = "x-shotbeam-format";
const MAX_EXPORT_BYTES: usize = 128 * 1024 * 1024;
const MAX_IMAGE_SIDE: u32 = 16_384;
const MAX_IMAGE_PIXELS: u64 = 67_108_864;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ExportError {
    InvalidExportFormat,
    InvalidExportPayload,
    ExportTooLarge,
    InvalidExportPath,
    ExportSaveFailed,
    ExportDecodeFailed,
    ClipboardFailed,
    StorageFailed,
}

#[derive(Clone, Copy)]
enum ExportFormat {
    Png,
    Jpeg,
    WebP,
}

impl ExportFormat {
    fn parse(value: &str) -> Result<Self, ExportError> {
        match value {
            "png" => Ok(Self::Png),
            "jpeg" => Ok(Self::Jpeg),
            "webp" => Ok(Self::WebP),
            _ => Err(ExportError::InvalidExportFormat),
        }
    }

    fn dialog_filter(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Png => ("PNG", &["png"]),
            Self::Jpeg => ("JPEG", &["jpg", "jpeg"]),
            Self::WebP => ("WebP", &["webp"]),
        }
    }

    fn image_format(self) -> ImageFormat {
        match self {
            Self::Png => ImageFormat::Png,
            Self::Jpeg => ImageFormat::Jpeg,
            Self::WebP => ImageFormat::WebP,
        }
    }

    fn validate_magic(self, bytes: &[u8]) -> Result<(), ExportError> {
        if image::guess_format(bytes).ok() != Some(self.image_format()) {
            return Err(ExportError::InvalidExportPayload);
        }
        Ok(())
    }

    fn validate_path(self, path: &Path) -> Result<(), ExportError> {
        let (_, extensions) = self.dialog_filter();
        let matches_extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extensions
                    .iter()
                    .any(|allowed| extension.eq_ignore_ascii_case(allowed))
            });
        if !path.is_absolute() || !matches_extension {
            return Err(ExportError::InvalidExportPath);
        }
        Ok(())
    }
}

fn read_payload(request: &Request<'_>) -> Result<(ExportFormat, Vec<u8>), ExportError> {
    let format = request
        .headers()
        .get(FORMAT_HEADER)
        .and_then(|header| header.to_str().ok())
        .ok_or(ExportError::InvalidExportFormat)
        .and_then(ExportFormat::parse)?;
    let bytes = match request.body() {
        InvokeBody::Raw(bytes) => {
            validate_length(bytes.len())?;
            format.validate_magic(bytes)?;
            bytes.clone()
        }
        // Tauri can fall back to postMessage, which serializes ArrayBuffer as an array.
        InvokeBody::Json(value) => {
            let array = value.as_array().ok_or(ExportError::InvalidExportPayload)?;
            validate_length(array.len())?;
            let bytes: Vec<u8> = array
                .iter()
                .map(|value| {
                    value
                        .as_u64()
                        .and_then(|value| u8::try_from(value).ok())
                        .ok_or(ExportError::InvalidExportPayload)
                })
                .collect::<Result<_, _>>()?;
            format.validate_magic(&bytes)?;
            bytes
        }
    };
    Ok((format, bytes))
}

fn validate_length(length: usize) -> Result<(), ExportError> {
    if length == 0 {
        return Err(ExportError::InvalidExportPayload);
    }
    if length > MAX_EXPORT_BYTES {
        return Err(ExportError::ExportTooLarge);
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn save_native_export(
    window: WebviewWindow,
    request: Request<'_>,
) -> Result<bool, ExportError> {
    let (format, bytes) = read_payload(&request)?;
    let Some(path) = choose_export_path(&window, format).await? else {
        return Ok(false);
    };
    let app = window.app_handle().clone();
    spawn_blocking(move || write_export(&app, &path, &bytes))
        .await
        .map_err(|_| ExportError::ExportSaveFailed)??;
    Ok(true)
}

pub(crate) async fn choose_capture_png(
    window: &WebviewWindow,
) -> Result<Option<PathBuf>, ExportError> {
    choose_export_path(window, ExportFormat::Png).await
}

async fn choose_export_path(
    window: &WebviewWindow,
    format: ExportFormat,
) -> Result<Option<PathBuf>, ExportError> {
    let (label, extensions) = format.dialog_filter();
    let (sender, mut receiver) = channel(1);
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_file_name(format!("Shotbeam.{}", extensions[0]))
        .add_filter(label, extensions)
        .save_file(move |selected| {
            let _ = sender.try_send(selected);
        });
    let selected = receiver.recv().await.ok_or(ExportError::ExportSaveFailed)?;
    let Some(selected) = selected else {
        return Ok(None);
    };
    let FilePath::Path(path) = selected else {
        return Err(ExportError::InvalidExportPath);
    };
    format.validate_path(&path)?;
    Ok(Some(path))
}

pub(crate) fn write_export(app: &AppHandle, path: &Path, bytes: &[u8]) -> Result<(), ExportError> {
    let library = app
        .path()
        .app_local_data_dir()
        .map_err(|_| ExportError::InvalidExportPath)?
        .join("shotbeam-storage");
    write_export_file(&library, path, bytes)
}

fn write_export_file(library: &Path, path: &Path, bytes: &[u8]) -> Result<(), ExportError> {
    let name = path.file_name().ok_or(ExportError::InvalidExportPath)?;
    let parent = path.parent().ok_or(ExportError::InvalidExportPath)?;
    let library = fs::canonicalize(library).map_err(|_| ExportError::InvalidExportPath)?;
    let parent = fs::canonicalize(parent).map_err(|_| ExportError::InvalidExportPath)?;
    if parent.starts_with(library) {
        return Err(ExportError::InvalidExportPath);
    }
    let save = || -> std::io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&parent)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(parent.join(name))
            .map_err(|error| error.error)?;
        Ok(())
    };
    save().map_err(|error| {
        eprintln!("Saving export failed: {}", error.kind());
        ExportError::ExportSaveFailed
    })
}

pub(crate) fn read_capture_png(app: &AppHandle, id: &str) -> Result<Vec<u8>, ExportError> {
    let bytes = app
        .state::<Desktop>()
        .storage
        .read_image(id)
        .map_err(|error| {
            crate::desktop::storage_error(error);
            ExportError::StorageFailed
        })?;
    validate_length(bytes.len())?;
    ExportFormat::Png.validate_magic(&bytes)?;
    Ok(bytes)
}

pub(crate) fn decode_capture_png(bytes: &[u8]) -> Result<ImageData<'static>, ExportError> {
    decode_image(ExportFormat::Png, bytes)
}

#[tauri::command]
pub(crate) async fn copy_capture(app: AppHandle, id: String) -> Result<(), ExportError> {
    spawn_blocking(move || {
        let bytes = read_capture_png(&app, &id)?;
        write_clipboard(&app, decode_capture_png(&bytes)?)
    })
    .await
    .map_err(|_| ExportError::ClipboardFailed)?
}

#[tauri::command]
pub(crate) async fn save_edited_capture(
    app: AppHandle,
    request: Request<'_>,
) -> Result<shotbeam_storage_core::Capture, ExportError> {
    let (format, bytes) = read_payload(&request)?;
    if !matches!(format, ExportFormat::Png) {
        return Err(ExportError::InvalidExportFormat);
    }
    spawn_blocking(move || {
        let decoded = decode_capture_png(&bytes)?;
        let capture = app
            .state::<Desktop>()
            .storage
            .save_capture(
                shotbeam_storage_core::NewCapture {
                    width: decoded.width as u32,
                    height: decoded.height as u32,
                },
                &bytes,
            )
            .map_err(|error| {
                crate::desktop::storage_error(error);
                ExportError::StorageFailed
            })?;
        use tauri::Emitter;
        let _ = app.emit_to("main", "capture-saved", &capture);
        Ok(capture)
    })
    .await
    .map_err(|_| ExportError::ExportSaveFailed)?
}

#[tauri::command]
pub(crate) async fn copy_export(app: AppHandle, request: Request<'_>) -> Result<(), ExportError> {
    let (format, bytes) = read_payload(&request)?;
    spawn_blocking(move || copy_image(&app, format, &bytes))
        .await
        .map_err(|_| ExportError::ClipboardFailed)?
}

// On Linux the clipboard instance must remain alive to serve paste requests.
#[derive(Default)]
struct NativeClipboard(Mutex<Option<Clipboard>>);

fn copy_image(app: &AppHandle, format: ExportFormat, bytes: &[u8]) -> Result<(), ExportError> {
    write_clipboard(app, decode_image(format, bytes)?)
}

pub(crate) fn write_clipboard(app: &AppHandle, image: ImageData<'_>) -> Result<(), ExportError> {
    #[cfg(target_os = "linux")]
    if on_gtk_thread(app, || {
        use gtk::prelude::ObjectExt;

        let display = gtk::gdk::Display::default().ok_or(ExportError::ClipboardFailed)?;
        Ok(display.type_().name() == "GdkWaylandDisplay")
    })? {
        return write_wayland_clipboard(app, image);
    }

    with_clipboard(app, |clipboard| clipboard.set_image(image))
}

#[cfg(target_os = "linux")]
fn on_gtk_thread<T: Send + 'static>(
    app: &AppHandle,
    operation: impl FnOnce() -> Result<T, ExportError> + Send + 'static,
) -> Result<T, ExportError> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = send.send(operation());
    })
    .map_err(|_| ExportError::ClipboardFailed)?;
    receive.recv().map_err(|_| ExportError::ClipboardFailed)?
}

#[cfg(target_os = "linux")]
fn write_wayland_clipboard(app: &AppHandle, image: ImageData<'_>) -> Result<(), ExportError> {
    use image::{ImageEncoder, codecs::png::PngEncoder};

    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(
            &image.bytes,
            image.width as u32,
            image.height as u32,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|error| {
            eprintln!("Encoding clipboard PNG failed: {error}");
            ExportError::ClipboardFailed
        })?;
    on_gtk_thread(app, move || {
        let display = gtk::gdk::Display::default().ok_or(ExportError::ClipboardFailed)?;
        let clipboard = gtk::Clipboard::for_display(&display, &gtk::gdk::Atom::intern("CLIPBOARD"));
        let png_target = gtk::TargetEntry::new("image/png", gtk::TargetFlags::empty(), 0);
        // GTK keeps the callback and PNG alive for subsequent paste requests.
        if clipboard.set_with_data(&[png_target], move |_, selection, _| {
            selection.set(&gtk::gdk::Atom::intern("image/png"), 8, &png);
        }) {
            Ok(())
        } else {
            Err(ExportError::ClipboardFailed)
        }
    })
}

pub(crate) fn write_clipboard_text(app: &AppHandle, text: String) -> Result<(), ExportError> {
    with_clipboard(app, |clipboard| clipboard.set_text(text))
}

fn with_clipboard(
    app: &AppHandle,
    write: impl FnOnce(&mut Clipboard) -> Result<(), arboard::Error>,
) -> Result<(), ExportError> {
    if app.try_state::<NativeClipboard>().is_none() {
        app.manage(NativeClipboard::default());
    }
    let state = app.state::<NativeClipboard>();
    let mut clipboard = state.0.lock().map_err(|_| ExportError::ClipboardFailed)?;
    let clipboard = match clipboard.as_mut() {
        Some(clipboard) => clipboard,
        None => clipboard.insert(Clipboard::new().map_err(clipboard_error)?),
    };
    write(clipboard).map_err(clipboard_error)
}

fn decode_image(format: ExportFormat, bytes: &[u8]) -> Result<ImageData<'static>, ExportError> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format.image_format());
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(decode_error)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(ExportError::ExportTooLarge);
    }
    let rgba = DynamicImage::from_decoder(decoder)
        .map_err(decode_error)?
        .into_rgba8();
    Ok(ImageData {
        width: width as usize,
        height: height as usize,
        bytes: Cow::Owned(rgba.into_raw()),
    })
}

fn decode_error(error: image::ImageError) -> ExportError {
    eprintln!("Decoding export failed: {error}");
    match error {
        image::ImageError::Limits(_) => ExportError::ExportTooLarge,
        _ => ExportError::ExportDecodeFailed,
    }
}

fn clipboard_error(error: arboard::Error) -> ExportError {
    eprintln!("Writing to clipboard failed: {error}");
    ExportError::ClipboardFailed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_preserves_existing_files_and_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("library");
        let images = library.join("images");
        fs::create_dir_all(&images).unwrap();
        let original = images.join("original.png");
        fs::write(&original, b"original").unwrap();
        assert_eq!(
            write_export_file(&library, &original, b"edited"),
            Err(ExportError::InvalidExportPath)
        );
        assert_eq!(fs::read(original).unwrap(), b"original");
        let output = dir.path().join("output.png");
        write_export_file(&library, &output, b"edited").unwrap();
        assert_eq!(
            write_export_file(&library, &output, b"second"),
            Err(ExportError::ExportSaveFailed)
        );
        assert_eq!(fs::read(output).unwrap(), b"edited");
    }

    #[test]
    fn payload_length_is_bounded() {
        assert_eq!(validate_length(0), Err(ExportError::InvalidExportPayload));
        assert!(validate_length(MAX_EXPORT_BYTES).is_ok());
        assert_eq!(
            validate_length(MAX_EXPORT_BYTES + 1),
            Err(ExportError::ExportTooLarge)
        );
    }

    #[test]
    fn signature_must_match_the_declared_format() {
        let png = b"\x89PNG\r\n\x1a\n";
        let jpeg = b"\xff\xd8\xff";
        let webp = b"RIFF\0\0\0\0WEBP";
        assert!(ExportFormat::Png.validate_magic(png).is_ok());
        assert!(ExportFormat::Jpeg.validate_magic(jpeg).is_ok());
        assert!(ExportFormat::WebP.validate_magic(webp).is_ok());
        assert_eq!(
            ExportFormat::WebP.validate_magic(b"RIFF\0\0\0\0WAVE"),
            Err(ExportError::InvalidExportPayload)
        );
        assert_eq!(
            ExportFormat::Jpeg.validate_magic(png),
            Err(ExportError::InvalidExportPayload)
        );
    }

    #[test]
    fn path_must_be_absolute_and_use_a_matching_extension() {
        let directory = std::env::temp_dir();
        for extension in ["jpg", "JPEG"] {
            let path = directory.join(format!("export.{extension}"));
            assert!(ExportFormat::Jpeg.validate_path(&path).is_ok());
        }
        assert_eq!(
            ExportFormat::Png.validate_path(&directory.join("export.jpg")),
            Err(ExportError::InvalidExportPath)
        );
        assert_eq!(
            ExportFormat::Png.validate_path(Path::new("export.png")),
            Err(ExportError::InvalidExportPath)
        );
    }

    #[test]
    fn clipboard_decoding_supports_all_export_formats() {
        let source = image::RgbaImage::from_pixel(2, 1, image::Rgba([30, 50, 80, 120]));
        for format in [ExportFormat::Png, ExportFormat::Jpeg, ExportFormat::WebP] {
            let mut encoded = Cursor::new(Vec::new());
            let image = DynamicImage::ImageRgba8(source.clone());
            image.write_to(&mut encoded, format.image_format()).unwrap();
            let data = decode_image(format, encoded.get_ref()).unwrap();
            assert_eq!((data.width, data.height), (2, 1));
            if matches!(format, ExportFormat::Jpeg) {
                assert_eq!(data.bytes.len(), 8);
                assert_eq!(data.bytes[3], 255);
            } else {
                assert_eq!(data.bytes.as_ref(), source.as_raw());
            }
        }
    }

    #[test]
    fn clipboard_decoding_rejects_an_oversize_image() {
        let source = image::RgbaImage::new(MAX_IMAGE_SIDE + 1, 1);
        let mut png = Cursor::new(Vec::new());
        source.write_to(&mut png, ImageFormat::Png).unwrap();
        assert!(matches!(
            decode_image(ExportFormat::Png, png.get_ref()),
            Err(ExportError::ExportTooLarge)
        ));
    }
}
