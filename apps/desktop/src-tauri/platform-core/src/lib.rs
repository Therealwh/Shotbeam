//! Native one-shot capture for macOS and Linux. The request and frame mirror
//! capture-core's contract, with an explicit portal-managed source for Wayland.
//! Call capture from a blocking worker after an explicit user action.
//! [`encode_packed_sdr`] converts an already available frame on any platform.

use std::{
    fmt,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod pixels;
pub use pixels::{PackedSdrColor, PackedSdrLayout, encode_packed_sdr};
#[cfg(target_os = "linux")]
#[path = "linux/screencast.rs"]
pub mod wayland_screencast;
#[cfg(target_os = "linux")]
#[path = "linux/shortcuts.rs"]
pub mod wayland_shortcuts;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    LinuxWayland,
    LinuxX11,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureSource {
    PrimaryMonitor,
    /// The portal backend decides what to capture and may show a system dialog.
    PortalManaged,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CursorPolicy {
    #[default]
    SystemDefault,
    Include,
    Exclude,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureRequest {
    pub source: CaptureSource,
    pub cursor: CursorPolicy,
    /// Budget for native acquisition. Synchronous native calls, cleanup and
    /// image conversion can extend the total call time.
    pub timeout: Duration,
}

impl Default for CaptureRequest {
    fn default() -> Self {
        Self {
            source: CaptureSource::PrimaryMonitor,
            cursor: CursorPolicy::SystemDefault,
            timeout: Duration::from_secs(3),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureCapabilities {
    pub platform: Platform,
    pub primary_monitor: bool,
    pub portal_managed: bool,
    pub cursor_include: bool,
    pub cursor_exclude: bool,
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
impl CaptureCapabilities {
    fn validate(self, request: CaptureRequest) -> Result<(), CaptureError> {
        match request.source {
            CaptureSource::PrimaryMonitor if !self.primary_monitor => {
                return Err(CaptureError::UnsupportedSource);
            }
            CaptureSource::PortalManaged if !self.portal_managed => {
                return Err(CaptureError::UnsupportedSource);
            }
            _ => {}
        }
        match request.cursor {
            CursorPolicy::Include if !self.cursor_include => {
                Err(CaptureError::UnsupportedCursorPolicy)
            }
            CursorPolicy::Exclude if !self.cursor_exclude => {
                Err(CaptureError::UnsupportedCursorPolicy)
            }
            _ => Ok(()),
        }
    }
}

/// Half-open bounds in physical desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalBounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Opaque 8-bit RGB SDR PNG tagged as sRGB. Untagged SDR input is treated as sRGB.
#[derive(Debug)]
pub struct CapturedFrame {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub source_bounds: Option<PhysicalBounds>,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum CaptureError {
    UnsupportedPlatform,
    CaptureUnavailable(&'static str),
    UnsupportedSource,
    UnsupportedCursorPolicy,
    PrimaryMonitorUnavailable,
    PermissionDenied {
        operation: &'static str,
    },
    Cancelled,
    InvalidTimeout,
    Timeout,
    FrameUnavailable,
    UnsupportedImage(&'static str),
    FrameTooLarge,
    Native {
        operation: &'static str,
        detail: String,
    },
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                f.write_str("Native adapter is unavailable on this platform")
            }
            Self::CaptureUnavailable(reason) => f.write_str(reason),
            Self::UnsupportedSource => {
                f.write_str("This backend cannot select the requested source")
            }
            Self::UnsupportedCursorPolicy => {
                f.write_str("This backend cannot apply the requested cursor policy")
            }
            Self::PrimaryMonitorUnavailable => {
                f.write_str("Could not identify the primary monitor")
            }
            Self::PermissionDenied { operation } => {
                write!(f, "Permission denied during {operation}")
            }
            Self::Cancelled => f.write_str("Capture was cancelled"),
            Self::InvalidTimeout => {
                f.write_str("Capture timeout must be nonzero and fit in the monotonic clock")
            }
            Self::Timeout => f.write_str("Capture timed out"),
            Self::FrameUnavailable => f.write_str("The backend did not supply a frame"),
            Self::UnsupportedImage(reason) => f.write_str(reason),
            Self::FrameTooLarge => f.write_str("Capture image exceeds the adapter's size limit"),
            Self::Native { operation, detail } => write!(f, "{operation} failed ({detail})"),
        }
    }
}

impl std::error::Error for CaptureError {}

fn native(operation: &'static str, error: impl fmt::Display) -> CaptureError {
    CaptureError::Native {
        operation,
        detail: error.to_string(),
    }
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn remaining(deadline: Instant) -> Result<Duration, CaptureError> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|time| !time.is_zero())
        .ok_or(CaptureError::Timeout)
}

/// Report backend request semantics. A probe does not open capture UI or grant
/// permission. Call from a worker since probing the Linux session may use IPC.
pub fn capabilities() -> Result<CaptureCapabilities, CaptureError> {
    #[cfg(target_os = "linux")]
    return linux::capabilities();
    #[cfg(target_os = "macos")]
    return macos::capabilities();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    Err(CaptureError::UnsupportedPlatform)
}

pub fn capture(request: CaptureRequest) -> Result<CapturedFrame, CaptureError> {
    let deadline = Instant::now()
        .checked_add(request.timeout)
        .filter(|_| !request.timeout.is_zero())
        .ok_or(CaptureError::InvalidTimeout)?;
    #[cfg(target_os = "linux")]
    return linux::capture(request, deadline);
    #[cfg(target_os = "macos")]
    return macos::capture(request, deadline);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = deadline;
        Err(CaptureError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests;
