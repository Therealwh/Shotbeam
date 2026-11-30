use std::{
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use shotbeam_capture_core::{
    CaptureRequest, CaptureSource, CapturedFrame, CapturedMonitor, PhysicalBounds, PixelRect,
};
use shotbeam_storage_core::{Capture, Language};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent, ipc::Response,
};

use crate::windows_actions::Cursor;
use crate::{
    capture,
    desktop::{CaptureClaim, Desktop, ErrorCode, save_frame, storage_error},
};

const OVERLAY_PREFIX: &str = "capture-overlay-";
static NEXT_OVERLAY: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(crate) struct Regions {
    active: Mutex<Option<Selection>>,
    last: Mutex<Option<LastRegion>>,
}

struct Selection {
    label: String,
    frozen: CapturedFrame,
    bounds: PhysicalBounds,
    topology: Vec<CapturedMonitor>,
    language: Language,
    game_name: Option<String>,
    _claim: CaptureClaim,
}

#[derive(Clone)]
struct LastRegion {
    topology: Vec<CapturedMonitor>,
    bounds: PhysicalBounds,
    rect: PixelRect,
}

#[derive(serde::Serialize)]
pub(crate) struct RegionInfo {
    width: u32,
    height: u32,
    language: Language,
}

#[derive(serde::Deserialize)]
pub(crate) struct RegionDrag {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
}

#[tauri::command]
pub(crate) async fn start_region(
    app: AppHandle,
    monitor: Option<String>,
    cursor: Cursor,
) -> Result<(), ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || start(app, monitor, cursor))
        .await
        .map_err(|_| ErrorCode::CaptureFailed)?
}

pub(crate) fn capture_from_shortcut(app: AppHandle) {
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = start(app.clone(), None, Cursor::System)
            && !matches!(error, ErrorCode::Busy)
        {
            let _ = app.emit_to("main", "capture-error", error);
        }
    });
}

fn start(app: AppHandle, monitor: Option<String>, cursor: Cursor) -> Result<(), ErrorCode> {
    let desktop = app.state::<Desktop>();
    let claim = CaptureClaim::acquire(desktop.capturing.clone())?;
    let language = desktop
        .storage
        .get_settings()
        .map_err(storage_error)?
        .language;
    let topology = monitors()?;
    let source = match monitor {
        Some(id) => CaptureSource::Monitor(id.parse().map_err(capture::windows_error)?),
        None => CaptureSource::PrimaryMonitor,
    };
    let game_name = crate::game::game_name_for_capture(&app);
    let frozen = shotbeam_capture_core::capture(CaptureRequest {
        source,
        cursor: cursor.into(),
        ..CaptureRequest::default()
    })
    .map_err(capture::windows_error)?;
    let bounds = frozen.source_bounds.ok_or(ErrorCode::SourceUnavailable)?;
    if !same_topology(&topology, &monitors()?) {
        return Err(ErrorCode::SourceUnavailable);
    }
    let label = format!(
        "{OVERLAY_PREFIX}{}",
        NEXT_OVERLAY.fetch_add(1, Ordering::Relaxed)
    );
    let size = PhysicalSize::new(frozen.width, frozen.height);
    {
        let mut active = desktop
            .region
            .active
            .lock()
            .map_err(|_| ErrorCode::CaptureFailed)?;
        *active = Some(Selection {
            label: label.clone(),
            frozen,
            bounds,
            topology,
            language,
            game_name,
            _claim: claim,
        });
    }
    let open = || -> tauri::Result<()> {
        let mut builder =
            WebviewWindowBuilder::new(&app, &label, WebviewUrl::App("index.html".into()));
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
        let overlay = builder
            .title("Shotbeam")
            .visible(false)
            .decorations(false)
            .resizable(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .build()?;
        overlay.set_position(PhysicalPosition::new(bounds.left, bounds.top))?;
        overlay.set_size(size)?;
        let owner = app.clone();
        let key = label.clone();
        overlay.on_window_event(move |event| {
            if matches!(event, WindowEvent::Destroyed) {
                let _ = take(&owner, &key);
            }
        });
        Ok(())
    };
    if let Err(error) = open() {
        eprintln!("Could not open capture overlay: {error}");
        cancel(&app, &label);
        return Err(ErrorCode::CaptureFailed);
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        cancel(&app, &label);
    });
    Ok(())
}

fn with_selection<T>(
    window: &WebviewWindow,
    f: impl FnOnce(&Selection) -> T,
) -> Result<T, ErrorCode> {
    let desktop = window.state::<Desktop>();
    let active = desktop
        .region
        .active
        .lock()
        .map_err(|_| ErrorCode::CaptureFailed)?;
    active
        .as_ref()
        .filter(|selection| selection.label == window.label())
        .map(f)
        .ok_or(ErrorCode::CaptureCancelled)
}

#[tauri::command]
pub(crate) async fn region_info(window: WebviewWindow) -> Result<RegionInfo, ErrorCode> {
    with_selection(&window, |s| RegionInfo {
        width: s.frozen.width,
        height: s.frozen.height,
        language: s.language,
    })
}

#[tauri::command]
pub(crate) async fn region_frame(window: WebviewWindow) -> Result<Response, ErrorCode> {
    with_selection(&window, |s| Response::new(s.frozen.png.clone()))
}

#[tauri::command]
pub(crate) async fn region_ready(window: WebviewWindow) -> Result<(), ErrorCode> {
    let (bounds, width, height) =
        with_selection(&window, |s| (s.bounds, s.frozen.width, s.frozen.height))?;
    // WebView can finish loading before the window builder's caller has placed it.
    let placed = window
        .set_position(PhysicalPosition::new(bounds.left, bounds.top))
        .and_then(|()| {
            window.set_fullscreen_on_monitor(PhysicalPosition::new(
                (f64::from(bounds.left) + f64::from(bounds.right)) / 2.0,
                (f64::from(bounds.top) + f64::from(bounds.bottom)) / 2.0,
            ))
        });
    if let Err(error) = placed {
        eprintln!("Could not place capture overlay: {error}");
        cancel(window.app_handle(), window.label());
        return Err(ErrorCode::SourceUnavailable);
    }
    for _ in 0..20 {
        if matches_geometry(&window, bounds, width, height) {
            window.show().map_err(|_| ErrorCode::CaptureFailed)?;
            let _ = window.set_focus();
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    eprintln!("Capture overlay client geometry differs from the captured display");
    cancel(window.app_handle(), window.label());
    Err(ErrorCode::SourceUnavailable)
}

#[tauri::command]
pub(crate) async fn cancel_region(window: WebviewWindow) {
    cancel(window.app_handle(), window.label());
}

#[tauri::command]
pub(crate) async fn commit_region(
    window: WebviewWindow,
    drag: RegionDrag,
) -> Result<(), ErrorCode> {
    let (bounds, width, height) =
        with_selection(&window, |s| (s.bounds, s.frozen.width, s.frozen.height))?;
    let rect = pixel_rect(drag, width, height)?;
    let app = window.app_handle().clone();
    let selection = take(&app, window.label()).ok_or(ErrorCode::CaptureCancelled)?;
    let valid = matches_geometry(&window, bounds, width, height);
    let _ = window.destroy();
    tauri::async_runtime::spawn_blocking(move || {
        let result = (|| {
            if !valid || !same_topology(&selection.topology, &monitors()?) {
                return Err(ErrorCode::SourceUnavailable);
            }
            let cropped = shotbeam_capture_core::crop_png(&selection.frozen.png, rect)
                .map_err(capture::windows_error)?;
            save_frame(&app, cropped.into(), selection.game_name.as_deref())?;
            if let Ok(mut last) = app.state::<Desktop>().region.last.lock() {
                *last = Some(LastRegion {
                    topology: selection.topology,
                    bounds,
                    rect,
                });
            }
            Ok(())
        })();
        if let Err(error) = result {
            use tauri::Emitter;
            let _ = app.emit_to("main", "capture-error", error);
        }
        drop(selection._claim);
        result
    })
    .await
    .map_err(|_| ErrorCode::CaptureFailed)?
}

#[tauri::command]
pub(crate) async fn repeat_region(app: AppHandle, cursor: Cursor) -> Result<Capture, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        let desktop = app.state::<Desktop>();
        let _claim = CaptureClaim::acquire(desktop.capturing.clone())?;
        let last = desktop
            .region
            .last
            .lock()
            .map_err(|_| ErrorCode::CaptureFailed)?
            .clone()
            .ok_or(ErrorCode::InvalidRegion)?;
        let topology = monitors()?;
        if !same_topology(&last.topology, &topology) {
            return Err(ErrorCode::SourceUnavailable);
        }
        let monitor = topology
            .into_iter()
            .find(|m| m.bounds == last.bounds)
            .ok_or(ErrorCode::SourceUnavailable)?;
        let game_name = crate::game::game_name_for_capture(&app);
        let frame = shotbeam_capture_core::capture(CaptureRequest {
            source: CaptureSource::Monitor(monitor.id),
            cursor: cursor.into(),
            ..CaptureRequest::default()
        })
        .map_err(capture::windows_error)?;
        if frame.source_bounds != Some(last.bounds) || !same_topology(&last.topology, &monitors()?)
        {
            return Err(ErrorCode::SourceUnavailable);
        }
        let cropped = shotbeam_capture_core::crop_png(&frame.png, last.rect)
            .map_err(capture::windows_error)?;
        save_frame(&app, cropped.into(), game_name.as_deref())
    })
    .await
    .map_err(|_| ErrorCode::CaptureFailed)?
}

fn take(app: &AppHandle, label: &str) -> Option<Selection> {
    let desktop = app.state::<Desktop>();
    let mut active = desktop.region.active.lock().ok()?;
    if active.as_ref()?.label == label {
        active.take()
    } else {
        None
    }
}

fn cancel(app: &AppHandle, label: &str) {
    if let Some(selection) = take(app, label) {
        if let Some(window) = app.get_webview_window(label) {
            let _ = window.destroy();
        }
        drop(selection);
    }
}

fn monitors() -> Result<Vec<CapturedMonitor>, ErrorCode> {
    let mut result = shotbeam_capture_core::enumerate_monitors().map_err(capture::windows_error)?;
    result.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    Ok(result)
}

fn same_topology(a: &[CapturedMonitor], b: &[CapturedMonitor]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.id == b.id && a.bounds == b.bounds && a.is_primary == b.is_primary)
}

fn matches_geometry(
    window: &WebviewWindow,
    bounds: PhysicalBounds,
    width: u32,
    height: u32,
) -> bool {
    window
        .inner_position()
        .is_ok_and(|position| position.x == bounds.left && position.y == bounds.top)
        && window
            .inner_size()
            .is_ok_and(|size| size.width == width && size.height == height)
}

fn pixel_rect(drag: RegionDrag, width: u32, height: u32) -> Result<PixelRect, ErrorCode> {
    fn axis(a: f64, b: f64, size: u32) -> Result<(u32, u32), ErrorCode> {
        if !a.is_finite() || !b.is_finite() || size == 0 {
            return Err(ErrorCode::InvalidRegion);
        }
        let start = a.min(b).clamp(0., 1.);
        let end = a.max(b).clamp(0., 1.);
        if start == end {
            return Err(ErrorCode::InvalidRegion);
        }
        Ok((
            (start * f64::from(size)).floor() as u32,
            (end * f64::from(size)).ceil() as u32,
        ))
    }
    let (left, right) = axis(drag.x1, drag.x2, width)?;
    let (top, bottom) = axis(drag.y1, drag.y2, height)?;
    Ok(PixelRect {
        left,
        top,
        right,
        bottom,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverse_drag_clips_and_includes_touched_pixels() {
        let rect = pixel_rect(
            RegionDrag {
                x1: 0.754,
                y1: 1.2,
                x2: -0.2,
                y2: 0.251,
            },
            100,
            80,
        )
        .unwrap_or_else(|_| panic!("valid region"));
        assert_eq!(
            (rect.left, rect.top, rect.right, rect.bottom),
            (0, 20, 76, 80)
        );
    }

    #[test]
    fn rejects_nonfinite_or_degenerate_drag() {
        for x in [f64::NAN, 0.2] {
            assert!(matches!(
                pixel_rect(
                    RegionDrag {
                        x1: x,
                        y1: 0.,
                        x2: 0.2,
                        y2: 1.
                    },
                    100,
                    80
                ),
                Err(ErrorCode::InvalidRegion)
            ));
        }
    }
}
