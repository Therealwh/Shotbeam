use std::{
    env,
    time::{Duration, Instant},
};

use crate::{
    CaptureCapabilities, CaptureError, CaptureRequest, CapturedFrame, Platform, native, remaining,
};

pub(crate) mod portal;
mod x11;

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const WAYLAND: CaptureCapabilities = CaptureCapabilities {
    platform: Platform::LinuxWayland,
    primary_monitor: false,
    portal_managed: true,
    cursor_include: false,
    cursor_exclude: false,
};
const X11: CaptureCapabilities = CaptureCapabilities {
    platform: Platform::LinuxX11,
    primary_monitor: true,
    portal_managed: false,
    cursor_include: false,
    cursor_exclude: true,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Session {
    Wayland,
    X11,
}

fn classify_session(
    session_type: Option<&str>,
    wayland_display: bool,
    x11_display: bool,
) -> Option<Session> {
    if session_type == Some("wayland") || wayland_display {
        Some(Session::Wayland)
    } else if session_type == Some("x11") && x11_display {
        Some(Session::X11)
    } else {
        None
    }
}

fn session() -> Result<Session, CaptureError> {
    classify_session(
        env::var("XDG_SESSION_TYPE").ok().as_deref(),
        env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty())
            || env::var_os("WAYLAND_SOCKET").is_some_and(|value| !value.is_empty()),
        env::var_os("DISPLAY").is_some_and(|value| !value.is_empty()),
    )
    .ok_or(CaptureError::CaptureUnavailable(
        "No Wayland or explicitly identified X11 desktop session",
    ))
}

pub(crate) fn is_wayland() -> bool {
    matches!(session(), Ok(Session::Wayland))
}

pub(super) fn capabilities() -> Result<CaptureCapabilities, CaptureError> {
    match session()? {
        Session::Wayland => {
            run_portal(async { portal::probe().await })?;
            Ok(WAYLAND)
        }
        Session::X11 => {
            x11::probe(Instant::now() + PROBE_TIMEOUT)?;
            Ok(X11)
        }
    }
}

pub(super) fn capture(
    request: CaptureRequest,
    deadline: Instant,
) -> Result<CapturedFrame, CaptureError> {
    match session()? {
        Session::Wayland => {
            WAYLAND.validate(request)?;
            let path = run_portal(portal::screenshot(deadline))?;
            remaining(deadline)?;
            portal::read_png(&path)
        }
        Session::X11 => {
            X11.validate(request)?;
            x11::capture(deadline)
        }
    }
}

pub(crate) fn run_portal<T>(
    future: impl std::future::Future<Output = Result<T, CaptureError>>,
) -> Result<T, CaptureError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|err| native("start portal runtime", err))?
        .block_on(future)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xwayland_and_unknown_sessions_never_fall_back_to_x11() {
        assert_eq!(
            classify_session(Some("wayland"), false, true),
            Some(Session::Wayland)
        );
        assert_eq!(
            classify_session(Some("x11"), true, true),
            Some(Session::Wayland)
        );
        assert_eq!(classify_session(None, true, true), Some(Session::Wayland));
        assert_eq!(
            classify_session(Some("x11"), false, true),
            Some(Session::X11)
        );
        assert_eq!(classify_session(None, false, true), None);
        assert_eq!(classify_session(Some("tty"), false, true), None);
        assert_eq!(classify_session(Some("x11"), false, false), None);
    }
}
