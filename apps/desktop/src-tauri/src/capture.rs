#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Source {
    PrimaryMonitor,
    #[cfg(target_os = "linux")]
    PortalManaged,
}

pub(crate) struct Frame {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

use crate::desktop::ErrorCode;

#[cfg(windows)]
pub(crate) fn available_source() -> Option<Source> {
    shotbeam_capture_core::capabilities()
        .ok()
        .filter(|caps| caps.primary_monitor)
        .map(|_| Source::PrimaryMonitor)
}

#[cfg(windows)]
impl From<shotbeam_capture_core::CapturedFrame> for Frame {
    fn from(frame: shotbeam_capture_core::CapturedFrame) -> Self {
        Self {
            png: frame.png,
            width: frame.width,
            height: frame.height,
        }
    }
}

#[cfg(windows)]
pub(crate) fn windows_error(error: shotbeam_capture_core::CaptureError) -> ErrorCode {
    use shotbeam_capture_core::CaptureError;
    match error {
        CaptureError::UnsupportedPlatform
        | CaptureError::CaptureUnavailable
        | CaptureError::DesktopDuplicationUnavailable => ErrorCode::CaptureUnavailable,
        CaptureError::DesktopDuplicationBusy => ErrorCode::Busy,
        CaptureError::DesktopDuplicationNonSdr
        | CaptureError::DesktopDuplicationColorStateUnknown => ErrorCode::CaptureRequiresSdr,
        CaptureError::ProtectedContent => ErrorCode::CaptureDenied,
        CaptureError::Timeout => ErrorCode::CaptureTimedOut,
        CaptureError::PermissionDenied { .. } => ErrorCode::CaptureDenied,
        CaptureError::Cancelled => ErrorCode::CaptureCancelled,
        CaptureError::SourceClosed
        | CaptureError::MonitorUnavailable
        | CaptureError::ActiveTargetUnavailable
        | CaptureError::PrimaryMonitorUnavailable => ErrorCode::SourceUnavailable,
        error => {
            eprintln!("Screen capture failed: {error}");
            ErrorCode::CaptureFailed
        }
    }
}

#[cfg(windows)]
pub(crate) fn capture(_: Source) -> Result<Frame, ErrorCode> {
    shotbeam_capture_core::capture(shotbeam_capture_core::CaptureRequest::default())
        .map(Frame::from)
        .map_err(windows_error)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn available_source() -> Option<Source> {
    let caps = shotbeam_platform_core::capabilities().ok()?;
    #[cfg(target_os = "linux")]
    if caps.portal_managed {
        return Some(Source::PortalManaged);
    }
    caps.primary_monitor.then_some(Source::PrimaryMonitor)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn capture(source: Source) -> Result<Frame, ErrorCode> {
    use shotbeam_platform_core::{CaptureRequest, CaptureSource};

    let request = match source {
        Source::PrimaryMonitor => CaptureRequest::default(),
        #[cfg(target_os = "linux")]
        Source::PortalManaged => CaptureRequest {
            source: CaptureSource::PortalManaged,
            timeout: std::time::Duration::from_secs(60),
            ..CaptureRequest::default()
        },
    };
    platform_frame(shotbeam_platform_core::capture(request))
}

#[cfg(target_os = "linux")]
pub(crate) fn wayland_screencast() -> Result<Frame, ErrorCode> {
    use shotbeam_platform_core::{CursorPolicy, wayland_screencast};

    platform_frame(wayland_screencast::capture(
        wayland_screencast::Source::MonitorOrWindow,
        CursorPolicy::SystemDefault,
        std::time::Duration::from_secs(60),
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn platform_frame(
    result: Result<shotbeam_platform_core::CapturedFrame, shotbeam_platform_core::CaptureError>,
) -> Result<Frame, ErrorCode> {
    use shotbeam_platform_core::CaptureError;

    result
        .map(|frame| Frame {
            png: frame.png,
            width: frame.width,
            height: frame.height,
        })
        .map_err(|error| match error {
            CaptureError::UnsupportedPlatform
            | CaptureError::CaptureUnavailable(_)
            | CaptureError::UnsupportedSource => ErrorCode::CaptureUnavailable,
            CaptureError::Timeout => ErrorCode::CaptureTimedOut,
            CaptureError::PermissionDenied { .. } => ErrorCode::CaptureDenied,
            CaptureError::Cancelled => ErrorCode::CaptureCancelled,
            error => {
                eprintln!("Screen capture failed: {error}");
                ErrorCode::CaptureFailed
            }
        })
}
