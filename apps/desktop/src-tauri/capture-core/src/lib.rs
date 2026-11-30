//! One-shot desktop capture. Call [`capture`] in response to an explicit user
//! action, on a blocking task so the caller's UI stays responsive.

use std::collections::TryReserveError;
use std::fmt;
use std::str::FromStr;
use std::time::{Duration, Instant};

#[cfg(windows)]
mod desktop_duplication;
mod pixels;
#[cfg(windows)]
mod windows_backend;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureSource {
    PrimaryMonitor,
    Monitor(MonitorId),
    /// Compose a separate frame from each monitor in physical desktop coordinates.
    /// Uncovered pixels are black. Frames can be taken at different times.
    AllMonitors,
    Active(ActiveTarget),
    Picked(PickedTarget),
}

/// A Windows display device name. Re-enumerate after a display topology change.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MonitorId(String);

impl MonitorId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for MonitorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MonitorId {
    type Err = CaptureError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        const PREFIX: &str = r"\\.\DISPLAY";
        let suffix = value
            .strip_prefix(PREFIX)
            .ok_or(CaptureError::InvalidMonitorId)?;
        if value.len() >= 32 || suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
            return Err(CaptureError::InvalidMonitorId);
        }
        Ok(Self(value.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedMonitor {
    pub id: MonitorId,
    pub bounds: PhysicalBounds,
    pub is_primary: bool,
}

/// A source sampled before opening the app UI or changing focus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTarget(#[cfg(windows)] windows_backend::ActiveTarget);

/// A capture item granted by the Windows system picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedTarget(#[cfg(windows)] windows_backend::PickedItem);

/// An in-flight system picker operation that can be moved to a blocking worker.
#[must_use]
pub struct PendingPicker(#[cfg(windows)] windows_backend::PendingPicker);

impl PendingPicker {
    /// Wait off the UI thread while the owner continues pumping messages.
    pub fn wait(self, timeout: Duration) -> Result<PickedTarget, CaptureError> {
        let start = checked_start(timeout)?;
        #[cfg(windows)]
        return self.0.wait(start, timeout).map(PickedTarget);
        #[cfg(not(windows))]
        {
            let _ = start;
            Err(CaptureError::UnsupportedPlatform)
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CursorPolicy {
    #[default]
    SystemDefault,
    Include,
    Exclude,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRequest {
    pub source: CaptureSource,
    pub cursor: CursorPolicy,
    /// Time budget for Windows setup, first frame and GPU readback. Native calls
    /// cannot be interrupted. Cleanup and PNG encoding can extend the call.
    pub timeout: Duration,
}

impl Default for CaptureRequest {
    fn default() -> Self {
        Self {
            source: CaptureSource::PrimaryMonitor,
            cursor: CursorPolicy::default(),
            timeout: Duration::from_secs(3),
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

/// Half-open rectangle in image-local pixels, relative to the PNG's top left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureCapabilities {
    pub platform: Platform,
    pub primary_monitor: bool,
    pub cursor_control: bool,
}

/// An in-memory PNG. Windows captures are opaque 8-bit RGB tagged as sRGB.
/// This is the SDR capture path. HDR tone mapping is unavailable.
pub struct CapturedFrame {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Physical bounds when known and matched to the frame dimensions.
    pub source_bounds: Option<PhysicalBounds>,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum CaptureError {
    UnsupportedPlatform,
    CaptureUnavailable,
    DesktopDuplicationUnavailable,
    DesktopDuplicationBusy,
    DesktopDuplicationUnsupportedSource,
    DesktopDuplicationNonSdr,
    DesktopDuplicationColorStateUnknown,
    ProtectedContent,
    UnsupportedCursorPolicy,
    PrimaryMonitorUnavailable,
    InvalidMonitorId,
    MonitorUnavailable,
    ActiveTargetUnavailable,
    InvalidPickerOwner,
    PickerWrongThread,
    Cancelled,
    InvalidCropRect,
    UnsupportedCropFormat,
    DecodePng(png::DecodingError),
    PermissionDenied {
        operation: &'static str,
        code: i32,
    },
    InvalidTimeout,
    Timeout,
    SourceClosed,
    FrameUnavailable,
    UnexpectedTexture,
    InvalidContentSize {
        content: (i32, i32),
        texture: (u32, u32),
    },
    InvalidRowPitch {
        pitch: u32,
        minimum: usize,
    },
    InvalidFrameBuffer {
        required: usize,
        actual: usize,
    },
    FrameTooLarge,
    Allocation(TryReserveError),
    EncodePng(png::EncodingError),
    Native {
        operation: &'static str,
        code: i32,
    },
    WorkerStart(std::io::Error),
    WorkerPanicked,
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                f.write_str("Capture backend is unavailable on this platform")
            }
            Self::CaptureUnavailable => f.write_str("Windows Graphics Capture is unavailable"),
            Self::DesktopDuplicationUnavailable => {
                f.write_str("Desktop Duplication is unavailable for this display or session")
            }
            Self::DesktopDuplicationBusy => {
                f.write_str("Desktop Duplication session limit reached")
            }
            Self::DesktopDuplicationUnsupportedSource => {
                f.write_str("Desktop Duplication requires the primary monitor or a monitor ID")
            }
            Self::DesktopDuplicationNonSdr => {
                f.write_str("Desktop Duplication requires a standard SDR display and frame")
            }
            Self::DesktopDuplicationColorStateUnknown => {
                f.write_str("Could not verify that the selected monitor is in SDR mode")
            }
            Self::ProtectedContent => f.write_str("Windows masked protected content in this frame"),
            Self::UnsupportedCursorPolicy => f.write_str(
                "The selected Windows capture backend cannot set the requested cursor policy",
            ),
            Self::PrimaryMonitorUnavailable => {
                f.write_str("Could not identify the primary monitor")
            }
            Self::InvalidMonitorId => f.write_str("Invalid monitor ID"),
            Self::MonitorUnavailable => {
                f.write_str("The selected monitor is unavailable or changed")
            }
            Self::ActiveTargetUnavailable => f.write_str("No capturable foreground window"),
            Self::InvalidPickerOwner => f.write_str("The picker requires a valid owner window"),
            Self::PickerWrongThread => {
                f.write_str("Start the picker on the owner's UI thread and wait on a worker")
            }
            Self::Cancelled => f.write_str("Capture selection was cancelled"),
            Self::InvalidCropRect => f.write_str("Crop rectangle is empty or outside the image"),
            Self::UnsupportedCropFormat => f.write_str("Crop requires a static PNG"),
            Self::DecodePng(error) => write!(f, "Could not decode PNG ({error})"),
            Self::PermissionDenied { operation, code } => write!(
                f,
                "Access denied during {operation} ({:#010x})",
                *code as u32
            ),
            Self::InvalidTimeout => {
                f.write_str("Capture timeout must be nonzero and fit in the monotonic clock")
            }
            Self::Timeout => f.write_str("Capture timed out"),
            Self::SourceClosed => f.write_str("The capture source closed"),
            Self::FrameUnavailable => f.write_str("Windows did not supply a capture frame"),
            Self::UnexpectedTexture => {
                f.write_str("Windows supplied an unexpected D3D11 capture texture")
            }
            Self::InvalidContentSize { content, texture } => write!(
                f,
                "Capture content {content:?} does not fit texture {texture:?}"
            ),
            Self::InvalidRowPitch { pitch, minimum } => {
                write!(f, "Capture row pitch {pitch} is smaller than {minimum}")
            }
            Self::InvalidFrameBuffer { required, actual } => write!(
                f,
                "Capture buffer has {actual} bytes, expected at least {required}"
            ),
            Self::FrameTooLarge => f.write_str("Capture frame exceeds the addressable buffer size"),
            Self::Allocation(error) => write!(f, "Could not allocate capture buffer ({error})"),
            Self::EncodePng(error) => write!(f, "Could not encode capture as PNG ({error})"),
            Self::Native { operation, code } => {
                write!(f, "{operation} failed ({:#010x})", *code as u32)
            }
            Self::WorkerStart(error) => write!(f, "Could not start capture worker ({error})"),
            Self::WorkerPanicked => f.write_str("Capture worker panicked"),
        }
    }
}

impl std::error::Error for CaptureError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Allocation(error) => Some(error),
            Self::EncodePng(error) => Some(error),
            Self::DecodePng(error) => Some(error),
            Self::WorkerStart(error) => Some(error),
            _ => None,
        }
    }
}

/// Probe runtime API support without opening a capture session.
pub fn capabilities() -> Result<CaptureCapabilities, CaptureError> {
    #[cfg(windows)]
    return windows_backend::capabilities();
    #[cfg(not(windows))]
    Ok(CaptureCapabilities {
        platform: Platform::Unsupported,
        primary_monitor: false,
        cursor_control: false,
    })
}

/// List attached displays in physical desktop coordinates, with the primary first.
pub fn enumerate_monitors() -> Result<Vec<CapturedMonitor>, CaptureError> {
    #[cfg(windows)]
    return windows_backend::enumerate_monitors();
    #[cfg(not(windows))]
    Err(CaptureError::UnsupportedPlatform)
}

/// Sample the monitor containing the pointer. Call before showing the app UI.
pub fn sample_active_monitor() -> Result<ActiveTarget, CaptureError> {
    #[cfg(windows)]
    return windows_backend::sample_active_monitor().map(ActiveTarget);
    #[cfg(not(windows))]
    Err(CaptureError::UnsupportedPlatform)
}

/// Sample the current foreground window. Call before the app changes focus.
pub fn sample_active_window() -> Result<ActiveTarget, CaptureError> {
    #[cfg(windows)]
    return windows_backend::sample_active_window().map(ActiveTarget);
    #[cfg(not(windows))]
    Err(CaptureError::UnsupportedPlatform)
}

/// Open the Windows system picker from the STA UI thread owning `owner_hwnd`.
/// Move the returned operation to a blocking worker and keep pumping UI messages.
pub fn start_system_picker(owner_hwnd: isize) -> Result<PendingPicker, CaptureError> {
    #[cfg(windows)]
    return windows_backend::start_system_picker(owner_hwnd).map(PendingPicker);
    #[cfg(not(windows))]
    {
        let _ = owner_hwnd;
        Err(CaptureError::UnsupportedPlatform)
    }
}

/// Crop a static PNG to a nonempty half-open rectangle, without resampling.
/// The decoded image is capped at 256 MiB. The result has no desktop bounds.
pub fn crop_png(png: &[u8], rect: PixelRect) -> Result<CapturedFrame, CaptureError> {
    pixels::crop_png(png, rect)
}

/// Capture one frame on the explicitly selected source. The OS capture border
/// remains under system control. The caller owns the returned image bytes.
pub fn capture(request: CaptureRequest) -> Result<CapturedFrame, CaptureError> {
    let start = checked_start(request.timeout)?;
    #[cfg(windows)]
    return windows_backend::capture(request, start);
    #[cfg(not(windows))]
    {
        let _ = start;
        Err(CaptureError::UnsupportedPlatform)
    }
}

/// Explicitly capture one primary or named monitor using Windows Desktop Duplication.
/// Call only for a fresh user action that selects this backend. Do not use this in
/// response to a WGC denial, failed picker selection, or cursor policy error.
/// Only `SystemDefault` cursor behavior is supported: the frame can include a
/// cursor drawn by Windows, and a separate hardware pointer is not composited.
/// HDR, unknown color state, and frames flagged as protected are errors. Check
/// the result for per-display availability; [`capabilities`] describes WGC.
pub fn capture_desktop_duplication_sdr(
    request: CaptureRequest,
) -> Result<CapturedFrame, CaptureError> {
    let start = checked_start(request.timeout)?;
    if request.cursor != CursorPolicy::SystemDefault {
        return Err(CaptureError::UnsupportedCursorPolicy);
    }
    let monitor = match request.source {
        CaptureSource::PrimaryMonitor => None,
        CaptureSource::Monitor(id) => Some(id),
        _ => return Err(CaptureError::DesktopDuplicationUnsupportedSource),
    };
    #[cfg(windows)]
    return desktop_duplication::capture(monitor, start, request.timeout);
    #[cfg(not(windows))]
    {
        let _ = (monitor, start);
        Err(CaptureError::UnsupportedPlatform)
    }
}

fn checked_start(timeout: Duration) -> Result<Instant, CaptureError> {
    let start = Instant::now();
    if timeout.is_zero() || start.checked_add(timeout).is_none() {
        return Err(CaptureError::InvalidTimeout);
    }
    Ok(start)
}

#[cfg(test)]
mod tests;
