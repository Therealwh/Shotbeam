use std::{sync::mpsc, time::Duration};

use shotbeam_capture_core::{CaptureRequest, CaptureSource, CursorPolicy};
use shotbeam_storage_core::Capture;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::{
    capture::windows_error,
    desktop::{CaptureClaim, Desktop, ErrorCode, persist_frame, save_frame},
};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Monitor {
    id: String,
    width: i64,
    height: i64,
    primary: bool,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Cursor {
    #[default]
    System,
    Include,
    Exclude,
}

impl From<Cursor> for CursorPolicy {
    fn from(cursor: Cursor) -> Self {
        match cursor {
            Cursor::System => Self::SystemDefault,
            Cursor::Include => Self::Include,
            Cursor::Exclude => Self::Exclude,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Target {
    Primary,
    Monitor { id: String },
    All,
}

#[tauri::command]
pub(crate) async fn capture_monitors() -> Result<Vec<Monitor>, ErrorCode> {
    tauri::async_runtime::spawn_blocking(|| {
        shotbeam_capture_core::enumerate_monitors()
            .map_err(windows_error)
            .map(|monitors| {
                monitors
                    .into_iter()
                    .map(|monitor| Monitor {
                        id: monitor.id.to_string(),
                        width: i64::from(monitor.bounds.right) - i64::from(monitor.bounds.left),
                        height: i64::from(monitor.bounds.bottom) - i64::from(monitor.bounds.top),
                        primary: monitor.is_primary,
                    })
                    .collect()
            })
    })
    .await
    .map_err(|_| ErrorCode::CaptureFailed)?
}

#[tauri::command]
pub(crate) async fn capture_windows_source(
    app: AppHandle,
    target: Target,
    cursor: Cursor,
) -> Result<Capture, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = match target {
            Target::Primary => CaptureSource::PrimaryMonitor,
            Target::Monitor { id } => CaptureSource::Monitor(id.parse().map_err(windows_error)?),
            Target::All => CaptureSource::AllMonitors,
        };
        let _claim = CaptureClaim::acquire(app.state::<Desktop>().capturing.clone())?;
        let game_name = crate::game::game_name_for_capture(&app);
        capture_and_save(&app, source, cursor.into(), game_name.as_deref())
    })
    .await
    .map_err(|_| ErrorCode::CaptureFailed)?
}

#[tauri::command]
pub(crate) async fn capture_dxgi_display(
    app: AppHandle,
    monitor: Option<String>,
) -> Result<Capture, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = match monitor {
            Some(id) => CaptureSource::Monitor(id.parse().map_err(windows_error)?),
            None => CaptureSource::PrimaryMonitor,
        };
        let _claim = CaptureClaim::acquire(app.state::<Desktop>().capturing.clone())?;
        let game_name = crate::game::game_name_for_capture(&app);
        let frame = shotbeam_capture_core::capture_desktop_duplication_sdr(CaptureRequest {
            source,
            ..CaptureRequest::default()
        })
        .map_err(windows_error)?;
        save_frame(&app, frame.into(), game_name.as_deref())
    })
    .await
    .map_err(|_| ErrorCode::CaptureFailed)?
}

#[tauri::command]
pub(crate) async fn pick_windows_source(
    window: WebviewWindow,
    cursor: Cursor,
) -> Result<Capture, ErrorCode> {
    let app = window.app_handle().clone();
    let claim = CaptureClaim::acquire(app.state::<Desktop>().capturing.clone())?;
    let (send, receive) = mpsc::sync_channel(1);
    let owner = window.clone();
    window
        .run_on_main_thread(move || {
            let result = owner
                .hwnd()
                .map_err(|_| ErrorCode::CaptureFailed)
                .and_then(|handle| {
                    shotbeam_capture_core::start_system_picker(handle.0 as isize)
                        .map_err(windows_error)
                });
            let _ = send.send(result);
        })
        .map_err(|_| ErrorCode::CaptureFailed)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _claim = claim;
        let pending = receive
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| ErrorCode::CaptureTimedOut)??;
        let target = pending
            .wait(Duration::from_secs(120))
            .map_err(windows_error)?;
        capture_and_save(&app, CaptureSource::Picked(target), cursor.into(), None)
    })
    .await
    .map_err(|_| ErrorCode::CaptureFailed)?
}

pub(crate) fn capture_and_save(
    app: &AppHandle,
    source: CaptureSource,
    cursor: CursorPolicy,
    game_name: Option<&str>,
) -> Result<Capture, ErrorCode> {
    let frame = capture_frame(source, cursor)?;
    save_frame(app, frame, game_name)
}

fn capture_frame(
    source: CaptureSource,
    cursor: CursorPolicy,
) -> Result<crate::capture::Frame, ErrorCode> {
    shotbeam_capture_core::capture(CaptureRequest {
        source,
        cursor,
        ..CaptureRequest::default()
    })
    .map(Into::into)
    .map_err(windows_error)
}

pub(crate) enum ActiveShortcut {
    Window,
    Monitor,
    QuickGameScreenshot,
}

pub(crate) fn active_shortcut(app: AppHandle, action: ActiveShortcut) {
    use tauri::Emitter;

    let target = match action {
        ActiveShortcut::Window => shotbeam_capture_core::sample_active_window(),
        ActiveShortcut::Monitor | ActiveShortcut::QuickGameScreenshot => {
            shotbeam_capture_core::sample_active_monitor()
        }
    };
    let game_name = crate::game::game_name_for_capture(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let result = (|| {
            let _claim = CaptureClaim::acquire(app.state::<Desktop>().capturing.clone())?;
            let frame = capture_frame(
                CaptureSource::Active(target.map_err(windows_error)?),
                CursorPolicy::SystemDefault,
            )?;
            if matches!(action, ActiveShortcut::QuickGameScreenshot) {
                let capture = persist_frame(&app, frame, game_name.as_deref())?;
                // The Windows shelf is non-activating. Skip the auto-open editor preference.
                crate::shelf::present(&app, &capture);
                Ok(capture)
            } else {
                save_frame(&app, frame, game_name.as_deref())
            }
        })();
        if let Err(error) = result
            && !matches!(error, ErrorCode::Busy)
        {
            let _ = app.emit_to("main", "capture-error", error);
        }
    });
}
