use std::{
    ffi::c_void,
    mem::size_of,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use shotbeam_rewind_core::{RewindConfig, RewindError, RewindRecorder};
use shotbeam_storage_core::{Capture, Language};
use tauri::{
    AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
    async_runtime::{Mutex as AsyncMutex, spawn, spawn_blocking},
};
use tauri_plugin_dialog::{DialogExt, FilePath};
use windows::Win32::{
    Foundation::{HANDLE, HWND, POINT, RECT},
    Graphics::{
        Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
        Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect},
    },
    System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_READOBJECTS, GetThreadDesktop, GetUserObjectInformationW,
        OpenInputDesktop, UOI_NAME,
    },
    UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        WindowFromPhysicalPoint,
    },
};

use crate::{capture::Frame, desktop::persist_frame};

const INDICATOR_PREFIX: &str = "rewind-indicator-";
const CHECK_INTERVAL: Duration = Duration::from_millis(100);
const START_TIMEOUT: Duration = Duration::from_secs(8);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_millis(1600);

#[derive(Default)]
pub(crate) struct Rewind {
    lifecycle: AsyncMutex<()>,
    session: Mutex<Option<Arc<Session>>>,
    recorder: Mutex<RewindRecorder>,
    error: Mutex<Option<Error>>,
    exiting: AtomicBool,
    exit_ready: AtomicBool,
}

struct Session {
    label: String,
    heartbeat: Mutex<Option<Instant>>,
    cancelled: AtomicBool,
}

impl Session {
    fn visible(&self, hwnd: usize) -> bool {
        !self.cancelled.load(Ordering::Acquire)
            && lock(&self.heartbeat).is_some_and(|last| last.elapsed() < HEARTBEAT_TIMEOUT)
            && native_visible(HWND(hwnd as *mut c_void))
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Error {
    ConsentRequired,
    AlreadyRunning,
    IndicatorUnavailable,
    CaptureUnavailable,
    CaptureFailed,
    InvalidDuration,
    FrameExpired,
    VideoUnavailable,
    VideoSaveFailed,
    StorageFailed,
    Cancelled,
}

fn capture_error(error: &RewindError) -> Error {
    match error {
        RewindError::AlreadyRunning => Error::AlreadyRunning,
        RewindError::IndicatorRequired => Error::IndicatorUnavailable,
        RewindError::Unsupported => Error::CaptureUnavailable,
        error => {
            eprintln!("Frame Rewind failed: {error}");
            Error::CaptureFailed
        }
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    active: bool,
    pending: bool,
    frames: Vec<FrameInfo>,
    oversized_frames: u64,
    error: Option<Error>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct FrameInfo {
    id: String,
    captured_at_ms: u64,
    width: u32,
    height: u32,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn ensure_main(window: &WebviewWindow) -> Result<(), Error> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err(Error::Cancelled)
    }
}

#[tauri::command]
pub(crate) async fn rewind_start(
    window: WebviewWindow,
    consent: bool,
    language: Language,
    duration_seconds: Option<u32>,
) -> Result<(), Error> {
    ensure_main(&window)?;
    if !consent {
        return Err(Error::ConsentRequired);
    }
    let duration_seconds = duration_seconds.unwrap_or(15);
    if ![5, 15, 30, 60].contains(&duration_seconds) {
        return Err(Error::InvalidDuration);
    }
    let config = RewindConfig {
        duration: Duration::from_secs(u64::from(duration_seconds)),
        ..RewindConfig::default()
    };
    let app = window.app_handle().clone();
    let state = app.state::<Rewind>();
    let _gate = state.lifecycle.lock().await;
    if state.exiting.load(Ordering::Acquire) || app.get_webview_window("main").is_none() {
        return Err(Error::Cancelled);
    }
    if lock(&state.session).is_some() {
        return Err(Error::AlreadyRunning);
    }
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let session = Arc::new(Session {
        label: format!(
            "{INDICATOR_PREFIX}{}",
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ),
        heartbeat: Mutex::new(None),
        cancelled: AtomicBool::new(false),
    });
    *lock(&state.error) = None;
    *lock(&state.session) = Some(Arc::clone(&session));
    // The main window can be destroyed while this asynchronous command is starting.
    if state.exiting.load(Ordering::Acquire) || app.get_webview_window("main").is_none() {
        session.cancel();
    }
    let result = open_and_start(&app, &window, &session, language, config).await;
    if let Err(error) = result {
        stop_locked(&app, &state, &session, None).await;
        return Err(error);
    }
    spawn(watch(app.clone(), session));
    Ok(())
}

async fn open_and_start(
    app: &AppHandle,
    main: &WebviewWindow,
    session: &Arc<Session>,
    language: Language,
    config: RewindConfig,
) -> Result<(), Error> {
    if session.cancelled.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    let (page, title) = match language {
        Language::En => ("index.html?language=en", "Shotbeam is recording the screen"),
        Language::Ru => ("index.html?language=ru", "Shotbeam записывает экран"),
    };
    let mut builder = WebviewWindowBuilder::new(app, &session.label, WebviewUrl::App(page.into()));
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
    let indicator = builder
        .title(title)
        .inner_size(328., 66.)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(indicator_error)?;
    // Let the indicator keep its native title bar (including keyboard/system close).
    // Place it by the top edge of the display containing the initiating window.
    let monitor = main
        .current_monitor()
        .map_err(indicator_error)?
        .ok_or(Error::IndicatorUnavailable)?;
    let area = monitor.work_area();
    let size = indicator.outer_size().map_err(indicator_error)?;
    let inset = (12. * monitor.scale_factor()).round() as i32;
    let x =
        area.position.x + (i64::from(area.size.width) - i64::from(size.width)).max(0) as i32 / 2;
    indicator
        .set_position(tauri::PhysicalPosition::new(x, area.position.y + inset))
        .map_err(indicator_error)?;
    indicator.show().map_err(indicator_error)?;
    let hwnd = indicator.hwnd().map_err(indicator_error)?.0 as usize;

    // React sends its first heartbeat after painting the indicator. The worker still
    // requires independent native checks before starting and throughout capture.
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if session.cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        if session.visible(hwnd) {
            break;
        }
        if Instant::now() >= deadline {
            return Err(Error::IndicatorUnavailable);
        }
        tokio::time::sleep(CHECK_INTERVAL).await;
    }
    let owner = app.clone();
    let session = Arc::clone(session);
    spawn_blocking(move || {
        lock(&owner.state::<Rewind>().recorder)
            .start(config, move || session.visible(hwnd))
            .map_err(|error| capture_error(&error))
    })
    .await
    .map_err(|_| Error::CaptureFailed)?
}

fn indicator_error(error: tauri::Error) -> Error {
    eprintln!("Frame Rewind indicator failed: {error}");
    Error::IndicatorUnavailable
}

#[tauri::command]
pub(crate) async fn rewind_indicator_ready(window: WebviewWindow) -> Result<(), Error> {
    let state = window.state::<Rewind>();
    let session = lock(&state.session);
    let session = session
        .as_ref()
        .filter(|session| {
            session.label == window.label() && !session.cancelled.load(Ordering::Acquire)
        })
        .ok_or(Error::Cancelled)?;
    *lock(&session.heartbeat) = Some(Instant::now());
    Ok(())
}

#[tauri::command]
pub(crate) async fn rewind_stop(window: WebviewWindow) {
    let app = window.app_handle();
    let state = app.state::<Rewind>();
    let session = lock(&state.session).clone();
    if let Some(session) = session.filter(|s| window.label() == "main" || window.label() == s.label)
    {
        session.cancel();
        finish(app, &session, None).await;
    }
}

#[tauri::command]
pub(crate) async fn rewind_status(window: WebviewWindow) -> Result<Status, Error> {
    ensure_main(&window)?;
    let app = window.app_handle().clone();
    spawn_blocking(move || {
        let state = app.state::<Rewind>();
        let recorder = lock(&state.recorder);
        let status = recorder.status();
        let now = Instant::now();
        let wall = SystemTime::now();
        let frames = recorder
            .frames()
            .into_iter()
            .map(|frame| FrameInfo {
                id: frame.id.to_string(),
                captured_at_ms: wall
                    .checked_sub(now.saturating_duration_since(frame.captured_at))
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |time| time.as_millis() as u64),
                width: frame.width,
                height: frame.height,
            })
            .collect();
        let pending = !status.active && lock(&state.session).is_some();
        let error = *lock(&state.error);
        Status {
            active: status.active,
            pending,
            frames,
            oversized_frames: status.oversized_frames,
            error,
        }
    })
    .await
    .map_err(|_| Error::CaptureFailed)
}

#[tauri::command]
pub(crate) async fn rewind_save(
    window: WebviewWindow,
    frame_id: Option<String>,
) -> Result<Capture, Error> {
    ensure_main(&window)?;
    let app = window.app_handle().clone();
    spawn_blocking(move || {
        let state = app.state::<Rewind>();
        let frame = {
            let recorder = lock(&state.recorder);
            let id = match frame_id {
                Some(id) => id.parse().ok(),
                None => recorder.frames().last().map(|frame| frame.id),
            }
            .ok_or(Error::FrameExpired)?;
            recorder.frame(id).ok_or(Error::FrameExpired)?
        };
        let capture = persist_frame(
            &app,
            Frame {
                png: frame.png,
                width: frame.info.width,
                height: frame.info.height,
            },
            None,
        )
        .map_err(|_| Error::StorageFailed)?;
        crate::shelf::present(&app, &capture);
        Ok(capture)
    })
    .await
    .map_err(|_| Error::StorageFailed)?
}

#[tauri::command]
pub(crate) async fn rewind_save_video(
    window: WebviewWindow,
    consent: bool,
) -> Result<Option<&'static str>, Error> {
    ensure_main(&window)?;
    if !consent {
        return Err(Error::ConsentRequired);
    }
    let app = window.app_handle().clone();
    let video =
        spawn_blocking(move || lock(&app.state::<Rewind>().recorder).prepare_video_export(consent))
            .await
            .map_err(|_| Error::VideoUnavailable)?
            .map_err(|_| Error::VideoUnavailable)?;
    let (send, mut receive) = tokio::sync::mpsc::channel(1);
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_file_name("Shotbeam Rewind.mp4")
        .add_filter("MP4 / AVI", &["mp4", "avi"])
        .save_file(move |selected| {
            let _ = send.try_send(selected);
        });
    let Some(selected) = receive.recv().await.ok_or(Error::VideoSaveFailed)? else {
        return Ok(None);
    };
    let FilePath::Path(path) = selected else {
        return Err(Error::VideoSaveFailed);
    };
    if !path.is_absolute() {
        return Err(Error::VideoSaveFailed);
    }
    let extension = path.extension().and_then(|value| value.to_str());
    let avi = extension.is_some_and(|value| value.eq_ignore_ascii_case("avi"));
    if !avi && !extension.is_some_and(|value| value.eq_ignore_ascii_case("mp4")) {
        return Err(Error::VideoSaveFailed);
    }
    let stem = path.with_extension("");
    let result = spawn_blocking(move || {
        if avi {
            video.save_avi(&stem)
        } else {
            video.save(&stem)
        }
    })
    .await
    .map_err(|_| Error::VideoSaveFailed)?
    .map_err(|_| Error::VideoSaveFailed)?;
    Ok(Some(result.format.extension()))
}

async fn watch(app: AppHandle, session: Arc<Session>) {
    loop {
        tokio::time::sleep(CHECK_INTERVAL).await;
        if session.cancelled.load(Ordering::Acquire) {
            finish(&app, &session, None).await;
            return;
        }
        let active = {
            let state = app.state::<Rewind>();
            let result = lock(&state.recorder).status();
            (result.active, result.last_error)
        };
        if !active.0 {
            finish(
                &app,
                &session,
                Some(
                    active
                        .1
                        .as_deref()
                        .map_or(Error::CaptureFailed, capture_error),
                ),
            )
            .await;
            return;
        }
    }
}

async fn finish(app: &AppHandle, session: &Arc<Session>, error: Option<Error>) {
    let state = app.state::<Rewind>();
    let _gate = state.lifecycle.lock().await;
    stop_locked(app, &state, session, error).await;
}

async fn stop_locked(
    app: &AppHandle,
    state: &Rewind,
    session: &Arc<Session>,
    error: Option<Error>,
) {
    if !lock(&state.session)
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, session))
    {
        return;
    }
    let already_cancelled = session.cancelled.swap(true, Ordering::AcqRel);
    let owner = app.clone();
    let _ = spawn_blocking(move || lock(&owner.state::<Rewind>().recorder).stop()).await;
    *lock(&state.error) = if already_cancelled { None } else { error };
    *lock(&state.session) = None;
    if let Some(indicator) = app.get_webview_window(&session.label) {
        let _ = indicator.destroy();
    }
}

pub(crate) fn try_lock_for_update(app: &AppHandle) -> Option<impl Send + '_> {
    let state = app.try_state::<Rewind>()?.inner();
    let lifecycle = state.lifecycle.try_lock().ok()?;
    lock(&state.session).is_none().then_some(lifecycle)
}

pub(crate) fn on_run_event(app: &AppHandle, event: &RunEvent) {
    let state = app.state::<Rewind>();
    match event {
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } if label.starts_with(INDICATOR_PREFIX) => {
            if cancel_window(app, label) {
                api.prevent_close();
            }
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Destroyed,
            ..
        } => {
            cancel_window(app, label);
        }
        RunEvent::ExitRequested { code, api, .. } => {
            if state.exit_ready.load(Ordering::Acquire) {
                return;
            }
            if state.exiting.swap(true, Ordering::AcqRel) {
                api.prevent_exit();
                return;
            }
            // Mark exit before looking up the session, so a concurrent start either
            // appears here or cancels itself before it can open the indicator.
            let session = lock(&state.session).clone();
            if let Some(session) = session {
                session.cancel();
                api.prevent_exit();
                let code = code.unwrap_or_default();
                let app = app.clone();
                spawn(async move {
                    finish(&app, &session, None).await;
                    app.state::<Rewind>()
                        .exit_ready
                        .store(true, Ordering::Release);
                    app.exit(code);
                });
            }
        }
        _ => {}
    }
}

fn cancel_window(app: &AppHandle, label: &str) -> bool {
    let state = app.state::<Rewind>();
    let session = lock(&state.session).clone();
    let Some(session) = session.filter(|s| label == "main" || label == s.label) else {
        return false;
    };
    session.cancel();
    let app = app.clone();
    spawn(async move { finish(&app, &session, None).await });
    true
}

fn native_visible(hwnd: HWND) -> bool {
    // The native calls use only a window handle and initialized output storage. The
    // worker never waits for Tauri's UI dispatcher while checking visibility.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || !on_input_desktop(hwnd) {
            return false;
        }
        let mut cloaked = 0u32;
        let mut bounds = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
        .is_err()
            || cloaked != 0
            || DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut bounds as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
            .is_err()
        {
            return false;
        }
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(
            MonitorFromRect(&bounds, MONITOR_DEFAULTTONULL),
            &mut monitor,
        )
        .as_bool()
            || bounds.left < monitor.rcMonitor.left
            || bounds.top < monitor.rcMonitor.top
            || bounds.right > monitor.rcMonitor.right
            || bounds.bottom > monitor.rcMonitor.bottom
        {
            return false;
        }
        // Check the interior containing the recording message and its Stop button.
        // A covering topmost window (including one from our own app) fails closed.
        [1, 2, 3].into_iter().all(|quarter| {
            let point = POINT {
                x: bounds.left + (bounds.right - bounds.left) * quarter / 4,
                y: bounds.top + (bounds.bottom - bounds.top) * 2 / 3,
            };
            GetAncestor(WindowFromPhysicalPoint(point), GA_ROOT) == hwnd
        })
    }
}

fn on_input_desktop(hwnd: HWND) -> bool {
    // The interactive desktop handle is owned here. The window thread's desktop is borrowed.
    unsafe {
        let Ok(input) = OpenInputDesktop(Default::default(), false, DESKTOP_READOBJECTS) else {
            return false;
        };
        let result = GetThreadDesktop(GetWindowThreadProcessId(hwnd, None)).is_ok_and(|desktop| {
            desktop_name(HANDLE(input.0))
                .is_some_and(|name| desktop_name(HANDLE(desktop.0)) == Some(name))
        });
        let _ = CloseDesktop(input);
        result
    }
}

fn desktop_name(desktop: HANDLE) -> Option<[u16; 256]> {
    let mut name = [0u16; 256];
    // This buffer holds 256 UTF-16 code units including the terminator.
    unsafe {
        GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of::<[u16; 256]>() as u32,
            None,
        )
        .ok()?;
    }
    Some(name)
}
