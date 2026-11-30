use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use crate::capture::{self, Source};
use shotbeam_storage_core::{Capture, NewCapture, Settings, Storage};
use tauri::{AppHandle, Emitter, Manager, ipc::Response};

pub(crate) struct Desktop {
    pub storage: Storage,
    pub(crate) capturing: Arc<AtomicBool>,
    #[cfg(windows)]
    pub(crate) region: crate::region::Regions,
    pub hotkey: Mutex<crate::hotkeys::Hotkey>,
}

impl Desktop {
    pub fn new(storage: Storage) -> Self {
        Self {
            storage,
            capturing: Arc::new(AtomicBool::new(false)),
            #[cfg(windows)]
            region: crate::region::Regions::default(),
            hotkey: Mutex::new(crate::hotkeys::Hotkey::default()),
        }
    }
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ErrorCode {
    Busy,
    CaptureUnavailable,
    CaptureTimedOut,
    CaptureDenied,
    CaptureCancelled,
    #[cfg(windows)]
    InvalidRegion,
    #[cfg(windows)]
    SourceUnavailable,
    #[cfg(windows)]
    CaptureRequiresSdr,
    CaptureFailed,
    StorageFailed,
    #[cfg(windows)]
    LaunchAtSignInFailed,
    HotkeyInvalid,
    HotkeyConflict,
    HotkeyUnavailable,
    #[cfg(target_os = "linux")]
    HotkeyCancelled,
    #[cfg(target_os = "linux")]
    HotkeyTimedOut,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopStatus {
    platform: &'static str,
    system_capture_available: bool,
    capture_enabled: bool,
    tray_available: bool,
    cursor_control: bool,
    wayland_screencast: bool,
    source: Option<Source>,
    hotkeys: Vec<crate::hotkeys::Status>,
}

#[tauri::command]
pub(crate) async fn app_status(app: AppHandle) -> Result<DesktopStatus, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Desktop>();
        let source = capture::available_source();
        let available = source.is_some();
        DesktopStatus {
            platform: std::env::consts::OS,
            system_capture_available: available,
            capture_enabled: available,
            tray_available: crate::tray::is_available(&app),
            #[cfg(windows)]
            cursor_control: shotbeam_capture_core::capabilities()
                .is_ok_and(|caps| caps.cursor_control),
            #[cfg(not(windows))]
            cursor_control: false,
            #[cfg(target_os = "linux")]
            wayland_screencast: shotbeam_platform_core::wayland_screencast::is_wayland_session(),
            #[cfg(not(target_os = "linux"))]
            wayland_screencast: false,
            source,
            hotkeys: crate::hotkeys::Hotkey::statuses(state.hotkey.lock().ok().as_deref()),
        }
    })
    .await
    .map_err(|_| ErrorCode::CaptureFailed)
}

#[tauri::command]
pub(crate) async fn capture_screen(app: AppHandle) -> Result<Capture, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || capture(&app))
        .await
        .map_err(|_| ErrorCode::CaptureFailed)?
}

#[cfg(target_os = "linux")]
#[tauri::command]
pub(crate) async fn capture_wayland_screencast(app: AppHandle) -> Result<Capture, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        let _claim = CaptureClaim::acquire(app.state::<Desktop>().capturing.clone())?;
        let game_name = crate::game::game_name_for_capture(&app);
        let frame = capture::wayland_screencast()?;
        save_frame(&app, frame, game_name.as_deref())
    })
    .await
    .map_err(|_| ErrorCode::CaptureFailed)?
}

#[tauri::command]
pub(crate) async fn list_captures(app: AppHandle) -> Result<Vec<Capture>, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Desktop>()
            .storage
            .list_captures()
            .map_err(storage_error)
    })
    .await
    .map_err(|_| ErrorCode::StorageFailed)?
}

#[tauri::command]
pub(crate) async fn read_capture(app: AppHandle, id: String) -> Result<Response, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Desktop>()
            .storage
            .read_image(&id)
            .map(Response::new)
            .map_err(storage_error)
    })
    .await
    .map_err(|_| ErrorCode::StorageFailed)?
}

#[tauri::command]
pub(crate) async fn get_settings(app: AppHandle) -> Result<Settings, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Desktop>()
            .storage
            .get_settings()
            .map_err(storage_error)
    })
    .await
    .map_err(|_| ErrorCode::StorageFailed)?
}

#[tauri::command]
pub(crate) async fn update_settings(
    app: AppHandle,
    settings: Settings,
) -> Result<Settings, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        let desktop = app.state::<Desktop>();
        // Serialize settings writes with shortcut registration. Only update
        // preferences here, so stale UI settings cannot overwrite a shortcut.
        let guard = desktop
            .hotkey
            .lock()
            .map_err(|_| ErrorCode::StorageFailed)?;
        let mut current = desktop.storage.get_settings().map_err(storage_error)?;
        current.language = settings.language;
        current.quick_shelf_enabled = settings.quick_shelf_enabled;
        current.quick_shelf_duration_ms = settings.quick_shelf_duration_ms;
        current.quick_shelf_corner = settings.quick_shelf_corner;
        current.open_editor_after_capture = settings.open_editor_after_capture;
        current.start_in_tray = settings.start_in_tray;
        desktop
            .storage
            .set_settings(&current)
            .map_err(storage_error)?;
        drop(guard);
        #[cfg(any(windows, target_os = "macos"))]
        crate::tray::set_language(&app, current.language);
        Ok(current)
    })
    .await
    .map_err(|_| ErrorCode::StorageFailed)?
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub(crate) fn capture_from_shortcut(app: AppHandle) {
    let Ok(claim) = CaptureClaim::acquire(app.state::<Desktop>().capturing.clone()) else {
        return;
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _claim = claim;
        if let Err(error) = capture_claimed(&app) {
            let _ = app.emit_to("main", "capture-error", error);
        }
    });
}

fn capture(app: &AppHandle) -> Result<Capture, ErrorCode> {
    let _claim = CaptureClaim::acquire(app.state::<Desktop>().capturing.clone())?;
    capture_claimed(app)
}

fn capture_claimed(app: &AppHandle) -> Result<Capture, ErrorCode> {
    let source = capture::available_source().ok_or(ErrorCode::CaptureUnavailable)?;
    let game_name = crate::game::game_name_for_capture(app);
    let frame = capture::capture(source)?;
    save_frame(app, frame, game_name.as_deref())
}

pub(crate) fn save_frame(
    app: &AppHandle,
    frame: capture::Frame,
    game_name: Option<&str>,
) -> Result<Capture, ErrorCode> {
    let result = persist_frame(app, frame, game_name)?;
    let open_editor = game_name.is_none()
        && !crate::game::tracking_enabled(app)
        && app
            .state::<Desktop>()
            .storage
            .get_settings()
            .is_ok_and(|settings| settings.open_editor_after_capture);
    if open_editor
        && app
            .emit_to("main", "capture-open-editor", &result.id)
            .is_ok()
    {
        crate::tray::show(app);
    } else {
        crate::shelf::present(app, &result);
    }
    Ok(result)
}

pub(crate) fn persist_frame(
    app: &AppHandle,
    frame: capture::Frame,
    game_name: Option<&str>,
) -> Result<Capture, ErrorCode> {
    let state = app.state::<Desktop>();
    let result = state
        .storage
        .save_capture_with_game_name(
            NewCapture {
                width: frame.width,
                height: frame.height,
            },
            &frame.png,
            game_name,
        )
        .map_err(storage_error)?;
    if game_name.is_some() {
        crate::game::record_capture(app);
    }
    let _ = app.emit_to("main", "capture-saved", &result);
    Ok(result)
}

pub(crate) struct CaptureClaim(Arc<AtomicBool>);

impl CaptureClaim {
    pub(crate) fn acquire(flag: Arc<AtomicBool>) -> Result<Self, ErrorCode> {
        flag.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Self(flag))
            .map_err(|_| ErrorCode::Busy)
    }
}

impl Drop for CaptureClaim {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(crate) fn storage_error(error: shotbeam_storage_core::Error) -> ErrorCode {
    eprintln!("Local storage failed: {error}");
    ErrorCode::StorageFailed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_claim_blocks_overlap_and_allows_a_retry_after_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        let claim = CaptureClaim::acquire(flag.clone())
            .unwrap_or_else(|_| panic!("first capture rejected"));
        assert!(matches!(
            CaptureClaim::acquire(flag.clone()),
            Err(ErrorCode::Busy)
        ));
        drop(claim);
        assert!(CaptureClaim::acquire(flag.clone()).is_ok());
    }
}
