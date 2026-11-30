use std::{io::Cursor, sync::Mutex};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use shotbeam_storage_core::{Capture, Language, ShelfCorner};
use tauri::{
    AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, async_runtime,
    ipc::Response,
};

use crate::{
    desktop::{Desktop, storage_error},
    exports,
};

const LABEL: &str = "quick-shelf";
const UPDATED: &str = "quick-shelf-updated";
const WIDTH: f64 = 344.;
const HEIGHT: f64 = 222.;
const PREVIEW_EDGE: u32 = 480;

#[derive(Default)]
pub(crate) struct QuickShelf(Mutex<Option<ShelfCapture>>);

impl QuickShelf {
    fn with_capture<T>(
        &self,
        id: &str,
        action: impl FnOnce(&ShelfCapture) -> Result<T, ShelfError>,
    ) -> Result<T, ShelfError> {
        let current = self.0.lock().map_err(|_| ShelfError::Unavailable)?;
        let item = current
            .as_ref()
            .filter(|item| item.capture.id == id)
            .ok_or(ShelfError::Superseded)?;
        action(item)
    }
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShelfCapture {
    capture: Capture,
    language: Language,
    duration_ms: u32,
    corner: ShelfCorner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ShelfError {
    Unavailable,
    Superseded,
    PreviewFailed,
    OpenFailed,
    CopyFailed,
    SaveFailed,
    FolderFailed,
    DeleteFailed,
    #[cfg(windows)]
    DragFailed,
}

pub(crate) fn present(app: &AppHandle, capture: &Capture) {
    let settings = match app.state::<Desktop>().storage.get_settings() {
        Ok(settings) => settings,
        Err(error) => {
            storage_error(error);
            return;
        }
    };
    if !settings.quick_shelf_enabled {
        return;
    }
    let item = ShelfCapture {
        capture: capture.clone(),
        language: settings.language,
        duration_ms: settings.quick_shelf_duration_ms,
        corner: settings.quick_shelf_corner,
    };
    let owner = app.clone();
    let result = app.run_on_main_thread(move || {
        let state = owner.state::<QuickShelf>();
        let Ok(mut current) = state.0.lock() else {
            return;
        };
        *current = Some(item.clone());
        drop(current);

        let output = match owner.get_webview_window(LABEL) {
            Some(window) => window.emit_to(LABEL, UPDATED, item),
            None => build(&owner).map(|_| ()),
        };
        if let Err(error) = output {
            eprintln!("Could not prepare Quick Shelf: {error}");
        }
    });
    if let Err(error) = result {
        eprintln!("Could not schedule Quick Shelf: {error}");
    }
}

fn build(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()));
    if let Some(args) = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .and_then(|window| window.additional_browser_args.as_deref())
    {
        builder = builder.additional_browser_args(args);
    }
    builder
        .title("Shotbeam Quick Shelf")
        .inner_size(WIDTH, HEIGHT)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()
}

fn current(window: &WebviewWindow) -> Result<Option<ShelfCapture>, ShelfError> {
    if window.label() != LABEL {
        return Err(ShelfError::Unavailable);
    }
    window
        .state::<QuickShelf>()
        .0
        .lock()
        .map(|item| item.clone())
        .map_err(|_| ShelfError::Unavailable)
}

fn with_capture<T>(
    window: &WebviewWindow,
    id: &str,
    action: impl FnOnce(&ShelfCapture) -> Result<T, ShelfError>,
) -> Result<T, ShelfError> {
    if window.label() != LABEL {
        return Err(ShelfError::Unavailable);
    }
    window.state::<QuickShelf>().with_capture(id, action)
}

pub(crate) fn check(window: &WebviewWindow, id: &str) -> Result<(), ShelfError> {
    with_capture(window, id, |_| Ok(()))
}

#[tauri::command]
pub(crate) fn quick_shelf_get(window: WebviewWindow) -> Result<Option<ShelfCapture>, ShelfError> {
    current(&window)
}

#[tauri::command]
pub(crate) async fn quick_shelf_preview(
    window: WebviewWindow,
    id: String,
) -> Result<Response, ShelfError> {
    check(&window, &id)?;
    async_runtime::spawn_blocking(move || {
        let bytes = window
            .state::<Desktop>()
            .storage
            .read_image(&id)
            .map_err(|error| {
                storage_error(error);
                ShelfError::PreviewFailed
            })?;
        let preview = thumbnail(bytes).map_err(|error| {
            eprintln!("Could not prepare Quick Shelf thumbnail: {error}");
            ShelfError::PreviewFailed
        })?;
        check(&window, &id)?;
        Ok(Response::new(preview))
    })
    .await
    .map_err(|_| ShelfError::PreviewFailed)?
}

fn thumbnail(bytes: Vec<u8>) -> image::ImageResult<Vec<u8>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    let mut png = Cursor::new(Vec::new());
    let image = DynamicImage::from_decoder(decoder)?;
    let image = if width > PREVIEW_EDGE || height > PREVIEW_EDGE {
        image.thumbnail(PREVIEW_EDGE, PREVIEW_EDGE)
    } else {
        image
    };
    image.write_to(&mut png, ImageFormat::Png)?;
    Ok(png.into_inner())
}

// Carry out visibility changes and selection checks together on the native UI thread.
async fn on_window(
    window: WebviewWindow,
    id: String,
    action: impl FnOnce(&WebviewWindow, &str) -> Result<(), ShelfError> + Send + 'static,
) -> Result<(), ShelfError> {
    let (send, mut receive) = async_runtime::channel(1);
    let app = window.app_handle().clone();
    app.run_on_main_thread(move || {
        let result = check(&window, &id).and_then(|()| action(&window, &id));
        let _ = send.try_send(result);
    })
    .map_err(window_error)?;
    receive.recv().await.ok_or(ShelfError::Unavailable)?
}

#[tauri::command]
pub(crate) async fn quick_shelf_ready(window: WebviewWindow, id: String) -> Result<(), ShelfError> {
    on_window(window, id, |window, id| {
        let corner = with_capture(window, id, |item| Ok(item.corner))?;
        show(window, corner)
    })
    .await
}

#[tauri::command]
pub(crate) async fn quick_shelf_open(
    window: WebviewWindow,
    id: String,
    publishing: Option<bool>,
) -> Result<(), ShelfError> {
    let event = if publishing.unwrap_or(false) {
        "quick-shelf-publish"
    } else {
        "quick-shelf-open"
    };
    on_window(window, id, move |window, id| {
        let main = window
            .app_handle()
            .get_webview_window("main")
            .ok_or(ShelfError::OpenFailed)?;
        main.emit_to("main", event, id)
            .and_then(|()| main.show())
            .and_then(|()| main.unminimize())
            .and_then(|()| main.set_focus())
            .map_err(|error| {
                eprintln!("Could not open Quick Shelf capture in Shotbeam: {error}");
                ShelfError::OpenFailed
            })?;
        dismiss(window)
    })
    .await
}

#[tauri::command]
pub(crate) async fn quick_shelf_copy(window: WebviewWindow, id: String) -> Result<(), ShelfError> {
    check(&window, &id)?;
    async_runtime::spawn_blocking(move || {
        let app = window.app_handle();
        let bytes = exports::read_capture_png(app, &id).map_err(|_| ShelfError::CopyFailed)?;
        let image = exports::decode_capture_png(&bytes).map_err(|_| ShelfError::CopyFailed)?;
        check(&window, &id)?;
        exports::write_clipboard(app, image).map_err(|_| ShelfError::CopyFailed)
    })
    .await
    .map_err(|_| ShelfError::CopyFailed)?
}

#[tauri::command]
pub(crate) async fn quick_shelf_save(
    window: WebviewWindow,
    id: String,
) -> Result<bool, ShelfError> {
    check(&window, &id)?;
    let Some(path) = exports::choose_capture_png(&window)
        .await
        .map_err(|_| ShelfError::SaveFailed)?
    else {
        return Ok(false);
    };
    async_runtime::spawn_blocking(move || {
        check(&window, &id)?;
        let bytes = exports::read_capture_png(window.app_handle(), &id)
            .map_err(|_| ShelfError::SaveFailed)?;
        // The dialog and reading storage can outlive this card. Only commit a current action.
        check(&window, &id)?;
        exports::write_export(window.app_handle(), &path, &bytes)
            .map_err(|_| ShelfError::SaveFailed)?;
        Ok(true)
    })
    .await
    .map_err(|_| ShelfError::SaveFailed)?
}

#[tauri::command]
pub(crate) async fn quick_shelf_open_folder(
    window: WebviewWindow,
    id: String,
) -> Result<(), ShelfError> {
    use tauri_plugin_opener::OpenerExt;

    check(&window, &id)?;
    async_runtime::spawn_blocking(move || {
        let app = window.app_handle();
        let dir = app
            .path()
            .app_local_data_dir()
            .map_err(|_| ShelfError::FolderFailed)?
            .join("shotbeam-storage")
            .join("images");
        if !dir.is_dir() {
            return Err(ShelfError::FolderFailed);
        }
        check(&window, &id)?;
        app.opener()
            .open_path(dir.to_str().ok_or(ShelfError::FolderFailed)?, None::<&str>)
            .map_err(|_| ShelfError::FolderFailed)
    })
    .await
    .map_err(|_| ShelfError::FolderFailed)?
}

#[tauri::command]
pub(crate) async fn quick_shelf_delete(
    window: WebviewWindow,
    id: String,
) -> Result<(), ShelfError> {
    check(&window, &id)?;
    let owner = window.clone();
    let capture_id = id.clone();
    async_runtime::spawn_blocking(move || {
        check(&owner, &capture_id)?;
        let app = owner.app_handle();
        app.state::<Desktop>()
            .storage
            .remove_capture(&capture_id)
            .map_err(|error| {
                storage_error(error);
                ShelfError::DeleteFailed
            })?;
        let _ = app.emit_to("main", "quick-shelf-deleted", &capture_id);
        Ok(())
    })
    .await
    .map_err(|_| ShelfError::DeleteFailed)??;
    match on_window(window, id, |window, _| dismiss(window)).await {
        Err(ShelfError::Superseded) => Ok(()),
        result => result,
    }
}

#[tauri::command]
pub(crate) async fn quick_shelf_dismiss(
    window: WebviewWindow,
    id: String,
) -> Result<(), ShelfError> {
    on_window(window, id, |window, _| dismiss(window)).await
}

fn dismiss(window: &WebviewWindow) -> Result<(), ShelfError> {
    #[cfg(windows)]
    native::hide(window)?;
    #[cfg(not(windows))]
    window.hide().map_err(window_error)?;
    let state = window.state::<QuickShelf>();
    *state.0.lock().map_err(|_| ShelfError::Unavailable)? = None;
    window.emit_to(LABEL, UPDATED, ()).map_err(window_error)
}

fn show(window: &WebviewWindow, corner: ShelfCorner) -> Result<(), ShelfError> {
    let app = window.app_handle();
    let monitor = app
        .cursor_position()
        .ok()
        .and_then(|pos| app.monitor_from_point(pos.x, pos.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten())
        .ok_or(ShelfError::Unavailable)?;
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let (dx, dy) = corner_offset(area.size.width, area.size.height, scale, corner);
    let x = area.position.x.saturating_add(dx);
    let y = area.position.y.saturating_add(dy);

    #[cfg(windows)]
    return native::show(window, x, y);
    #[cfg(not(windows))]
    window
        .set_position(tauri::PhysicalPosition::new(x, y))
        .and_then(|()| window.show())
        .map_err(window_error)
}

fn corner_offset(width: u32, height: u32, scale: f64, corner: ShelfCorner) -> (i32, i32) {
    let offset = |span: u32, extent: f64, far: bool| {
        let available = (f64::from(span) - extent * scale).max(0.);
        let margin = (16. * scale).min(available);
        (if far { available - margin } else { margin }).round() as i32
    };
    let right = matches!(corner, ShelfCorner::TopRight | ShelfCorner::BottomRight);
    let bottom = matches!(corner, ShelfCorner::BottomLeft | ShelfCorner::BottomRight);
    (offset(width, WIDTH, right), offset(height, HEIGHT, bottom))
}

fn window_error(error: tauri::Error) -> ShelfError {
    eprintln!("Quick Shelf window operation failed: {error}");
    ShelfError::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn superseded_actions_cannot_commit_after_the_current_capture_changes() {
        let shelf = QuickShelf::default();
        assert_eq!(
            shelf.with_capture("first", |_| Ok(())),
            Err(ShelfError::Superseded)
        );
        let item = ShelfCapture {
            capture: Capture {
                id: "second".into(),
                created_at_ms: 0,
                width: 1,
                height: 1,
                byte_len: 34,
                game_name: None,
            },
            language: Language::En,
            duration_ms: 8000,
            corner: ShelfCorner::BottomRight,
        };
        *shelf.0.lock().unwrap() = Some(item);
        assert_eq!(
            shelf.with_capture("first", |_| panic!("stale action ran")),
            Err::<(), _>(ShelfError::Superseded),
        );
        assert_eq!(
            shelf.with_capture("second", |item| Ok(item.capture.width)),
            Ok(1)
        );
    }

    #[test]
    fn corner_offsets_respect_work_area_and_scale() {
        assert_eq!(
            corner_offset(1000, 800, 1.25, ShelfCorner::TopLeft),
            (20, 20)
        );
        assert_eq!(
            corner_offset(1000, 800, 1.25, ShelfCorner::TopRight),
            (550, 20)
        );
        assert_eq!(
            corner_offset(1000, 800, 1.25, ShelfCorner::BottomLeft),
            (20, 503)
        );
        assert_eq!(
            corner_offset(1000, 800, 1.25, ShelfCorner::BottomRight),
            (550, 503)
        );
        assert_eq!(corner_offset(200, 150, 1.25, ShelfCorner::TopLeft), (0, 0));
    }
}

#[cfg(windows)]
mod native {
    use super::{ShelfError, WebviewWindow, window_error};
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::{
                HWND_TOPMOST, MA_NOACTIVATE, PA_NOACTIVATE, SWP_HIDEWINDOW, SWP_NOACTIVATE,
                SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
                SetWindowPos, WM_MOUSEACTIVATE, WM_NCDESTROY, WM_POINTERACTIVATE,
            },
        },
    };

    const SUBCLASS_ID: usize = 1;

    pub(super) fn show(window: &WebviewWindow, x: i32, y: i32) -> Result<(), ShelfError> {
        let hwnd = window.hwnd().map_err(window_error)?;
        // This runs on the HWND's own thread. The callback forwards unhandled messages and
        // removes itself when the HWND is destroyed. The same ID lets us reuse it on each show.
        unsafe {
            if !SetWindowSubclass(hwnd, Some(nonactivating), SUBCLASS_ID, 0).as_bool() {
                return Err(ShelfError::Unavailable);
            }
            // Tao's normal show path may use SW_SHOW for a previously hidden window.
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            )
        }
        .map_err(native_error)
    }

    pub(super) fn hide(window: &WebviewWindow) -> Result<(), ShelfError> {
        let hwnd = window.hwnd().map_err(window_error)?;
        // Preserve the active application even when an action clicked inside the shelf hides it.
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW,
            )
        }
        .map_err(native_error)
    }

    unsafe extern "system" fn nonactivating(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        _data: usize,
    ) -> LRESULT {
        match message {
            // Keep pointer clicks usable even with Windows' hover-to-activate setting enabled.
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_POINTERACTIVATE => return LRESULT(PA_NOACTIVATE as isize),
            WM_NCDESTROY => unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(nonactivating), id);
            },
            _ => {}
        }
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    fn native_error(error: windows::core::Error) -> ShelfError {
        eprintln!("Win32 Quick Shelf operation failed: {error}");
        ShelfError::Unavailable
    }
}
