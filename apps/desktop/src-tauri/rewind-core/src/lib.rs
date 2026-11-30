//! Opt-in, in-memory screenshot rewind for the Windows primary display (SDR).
//!
//! Start only after explicit user activation and after showing the app's recording
//! indicator. Keep it visible until [`RewindRecorder::stop`] returns. The worker
//! checks visibility throughout sampling and leaves the Windows capture border under
//! system control. Route indicator loss, opt-out and app shutdown through `stop`.
//! Run potentially blocking start, stop and drop operations off the UI thread.
//!
//! `frames` lists timestamps and dimensions without copying PNGs. `frame` hands
//! the caller a copy of one selected PNG for preview or explicit save. The crate
//! writes only on an explicitly approved [`VideoExport::save`] request. One-shot
//! PNG sampling provides a best-effort cadence. Export is a silent, SDR clip
//! assembled from retained screenshots.

mod video;
pub use video::{
    VideoClip, VideoExport, VideoExportError, VideoExportResult, VideoFormat, VideoLimits,
};

pub use shotbeam_capture_core::PhysicalBounds;
use shotbeam_capture_core::{
    self as capture_core, CaptureError, CaptureRequest, CaptureSource, CapturedFrame, CursorPolicy,
    Platform,
};
use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MIB: usize = 1024 * 1024;
const MIN_FPS: u32 = 1;
const MAX_FPS: u32 = 5;
const MIN_DURATION: Duration = Duration::from_secs(5);
const MAX_DURATION: Duration = Duration::from_secs(60);
const MAX_BYTES: usize = 128 * MIB;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);
const INDICATOR_POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewindConfig {
    /// Maximum sampling cadence (1–5 fps). Capture latency can lower it.
    pub fps: u32,
    /// Keep frames younger than this duration (5–60 seconds).
    pub duration: Duration,
    /// Total retained PNG payload budget (1–128 MiB). One capture and caller-owned
    /// copies use additional memory. Byte pressure can shorten the history.
    pub max_bytes: usize,
}

impl Default for RewindConfig {
    fn default() -> Self {
        Self {
            fps: 2,
            duration: Duration::from_secs(15),
            max_bytes: 64 * MIB,
        }
    }
}

impl RewindConfig {
    pub fn validate(self) -> Result<(), RewindError> {
        if !(MIN_FPS..=MAX_FPS).contains(&self.fps) {
            return Err(RewindError::InvalidConfig("fps must be between 1 and 5"));
        }
        if !(MIN_DURATION..=MAX_DURATION).contains(&self.duration) {
            return Err(RewindError::InvalidConfig(
                "duration must be between 5 and 60 seconds",
            ));
        }
        if !(MIB..=MAX_BYTES).contains(&self.max_bytes) {
            return Err(RewindError::InvalidConfig(
                "byte budget must be between 1 and 128 MiB",
            ));
        }
        Ok(())
    }
}

#[derive(Debug)]
#[non_exhaustive]
pub enum RewindError {
    InvalidConfig(&'static str),
    Unsupported,
    AlreadyRunning,
    IndicatorRequired,
    Capture(CaptureError),
    WorkerStart(io::Error),
    WorkerPanicked,
}

impl fmt::Display for RewindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(reason) => write!(f, "Invalid rewind settings: {reason}"),
            Self::Unsupported => f.write_str("Primary display rewind is unavailable"),
            Self::AlreadyRunning => f.write_str("Frame Rewind is already active"),
            Self::IndicatorRequired => {
                f.write_str("Frame Rewind requires a visible recording indicator")
            }
            Self::Capture(error) => write!(f, "Frame Rewind capture failed: {error}"),
            Self::WorkerStart(error) => write!(f, "Could not start Frame Rewind worker: {error}"),
            Self::WorkerPanicked => f.write_str("Frame Rewind worker panicked"),
        }
    }
}

impl std::error::Error for RewindError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Capture(error) => Some(error),
            Self::WorkerStart(error) => Some(error),
            _ => None,
        }
    }
}

/// Probe Windows primary monitor capture support without opening a session.
pub fn is_supported() -> Result<bool, RewindError> {
    let caps = capture_core::capabilities().map_err(RewindError::Capture)?;
    Ok(caps.platform == Platform::Windows && caps.primary_monitor)
}

/// Monotonically increasing within a recorder, including across restarts.
pub type FrameId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameInfo {
    pub id: FrameId,
    /// Monotonic time when the one-shot sample began.
    pub captured_at: Instant,
    pub width: u32,
    pub height: u32,
    pub source_bounds: Option<PhysicalBounds>,
    pub png_bytes: usize,
}

pub struct RewindFrame {
    pub info: FrameInfo,
    pub png: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct RewindStatus {
    pub active: bool,
    pub frame_count: usize,
    pub buffered_bytes: usize,
    /// Number of samples skipped because their PNG exceeded the session budget.
    pub oversized_frames: u64,
    /// Terminal sampling error. Cleared by `stop` or by a successful restart.
    pub last_error: Option<Arc<RewindError>>,
}

/// Own one local rewind session. Dropping the recorder stops and joins its worker.
#[derive(Default)]
pub struct RewindRecorder {
    state: Arc<Mutex<State>>,
    worker: Option<Worker>,
    video_export: Arc<std::sync::atomic::AtomicBool>,
}

impl RewindRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start sampling the Windows primary display with the system cursor policy.
    /// Call only after explicit user opt-in and actual indicator visibility. The
    /// indicator probe must be fast, non-blocking and independent of this recorder
    /// (for example, an atomic flag set by the UI when visibility changes).
    /// A successful start launches the sampler. Check `status` for capture errors.
    pub fn start(
        &mut self,
        config: RewindConfig,
        indicator_visible: impl Fn() -> bool + Send + 'static,
    ) -> Result<(), RewindError> {
        self.start_with_probe(config, indicator_visible, is_supported, || {
            capture_core::capture(CaptureRequest {
                source: CaptureSource::PrimaryMonitor,
                cursor: CursorPolicy::SystemDefault,
                timeout: CAPTURE_TIMEOUT,
            })
        })
    }

    #[cfg(test)]
    fn start_with(
        &mut self,
        config: RewindConfig,
        indicator_visible: impl Fn() -> bool + Send + 'static,
        capture: impl FnMut() -> Result<CapturedFrame, CaptureError> + Send + 'static,
    ) -> Result<(), RewindError> {
        self.start_with_probe(config, indicator_visible, || Ok(true), capture)
    }

    fn start_with_probe(
        &mut self,
        config: RewindConfig,
        indicator_visible: impl Fn() -> bool + Send + 'static,
        probe: impl FnOnce() -> Result<bool, RewindError>,
        capture: impl FnMut() -> Result<CapturedFrame, CaptureError> + Send + 'static,
    ) -> Result<(), RewindError> {
        config.validate()?;
        if lock(&self.state).ring.is_some() {
            return Err(RewindError::AlreadyRunning);
        }
        if !visible(&indicator_visible) {
            return Err(RewindError::IndicatorRequired);
        }
        if !probe()? {
            return Err(RewindError::Unsupported);
        }
        self.join_worker();
        if !visible(&indicator_visible) {
            return Err(RewindError::IndicatorRequired);
        }
        let (cancel, cancelled) = mpsc::channel();
        let state = Arc::clone(&self.state);
        // Keep the state locked until spawn succeeds. The worker's first visibility
        // check happens after initialization and cannot observe a partial session.
        let mut shared = lock(&self.state);
        let join = thread::Builder::new()
            .name("shotbeam-rewind".into())
            .spawn(move || {
                let result =
                    catch_unwind(AssertUnwindSafe(|| run(&state, cancelled, config, capture)))
                        .unwrap_or(Err(RewindError::WorkerPanicked));
                if let Err(error) = result {
                    lock(&state).fail(error);
                }
            })
            .map_err(RewindError::WorkerStart)?;
        shared.ring = Some(Ring::new(config));
        shared.indicator = Some(Box::new(indicator_visible));
        shared.last_error = None;
        self.worker = Some(Worker { cancel, join });
        Ok(())
    }

    /// Discard all retained frames, cancel further sampling and join the worker.
    /// An in-flight native screenshot, cleanup and PNG encoding can delay return.
    /// Keep the app indicator visible until return, then hide it on the UI thread.
    pub fn stop(&mut self) {
        {
            let mut state = lock(&self.state);
            state.ring = None;
            state.indicator = None;
            state.last_error = None;
        }
        self.join_worker();
    }

    fn join_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.cancel.send(());
            // The worker reports sampler errors through shared state.
            let _ = worker.join.join();
        }
    }

    pub fn status(&self) -> RewindStatus {
        let mut state = lock(&self.state);
        if let Some(ring) = state.visible_ring() {
            RewindStatus {
                active: true,
                frame_count: ring.frames.len(),
                buffered_bytes: ring.bytes,
                oversized_frames: ring.oversized_frames,
                last_error: None,
            }
        } else {
            RewindStatus {
                last_error: state.last_error.clone(),
                ..RewindStatus::default()
            }
        }
    }

    /// Metadata for unexpired frames, oldest first. A listed frame can expire
    /// or be evicted before the caller requests its PNG.
    pub fn frames(&self) -> Vec<FrameInfo> {
        lock(&self.state)
            .visible_ring()
            .map_or_else(Vec::new, |ring| {
                ring.frames.iter().map(|frame| frame.info).collect()
            })
    }

    /// Copy the selected PNG into caller-owned memory. Stop clears the ring, while
    /// the caller controls the lifetime of copies it already received.
    pub fn frame(&self, id: FrameId) -> Option<RewindFrame> {
        let mut state = lock(&self.state);
        let frame = state
            .visible_ring()?
            .frames
            .iter()
            .find(|frame| frame.info.id == id)?;
        Some(RewindFrame {
            info: frame.info,
            png: frame.png.to_vec(),
        })
    }

    /// Prepare one local clip from recent retained frames, without taking a screenshot.
    /// Call only for an explicit export action. `allow_video` is the separate video
    /// export opt-in, in addition to the existing active session and its indicator.
    /// An approved snapshot can finish saving after capture stops, like a selected PNG.
    pub fn prepare_video_export(&self, allow_video: bool) -> Result<VideoExport, VideoExportError> {
        if !allow_video {
            return Err(VideoExportError::ConsentRequired);
        }
        let mut state = lock(&self.state);
        let ring = state.visible_ring().ok_or(VideoExportError::Inactive)?;
        VideoExport::from_ring(ring, &self.video_export)
    }
}

impl Drop for RewindRecorder {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Worker {
    cancel: mpsc::Sender<()>,
    join: JoinHandle<()>,
}

#[derive(Default)]
struct State {
    ring: Option<Ring>,
    indicator: Option<Box<dyn Fn() -> bool + Send>>,
    last_error: Option<Arc<RewindError>>,
    next_frame_id: FrameId,
}

impl State {
    fn fail(&mut self, error: RewindError) {
        if self.ring.take().is_some() {
            self.indicator = None;
            self.last_error = Some(Arc::new(error));
        }
    }

    fn visible_ring(&mut self) -> Option<&mut Ring> {
        if !visible(self.indicator.as_ref()?) {
            self.fail(RewindError::IndicatorRequired);
            return None;
        }
        let ring = self.ring.as_mut()?;
        ring.expire(Instant::now());
        Some(ring)
    }
}

fn visible(indicator: impl FnOnce() -> bool) -> bool {
    // Treat a panicking UI probe as loss of visibility and clear the ring.
    catch_unwind(AssertUnwindSafe(indicator)).unwrap_or(false)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn run(
    state: &Mutex<State>,
    cancelled: mpsc::Receiver<()>,
    config: RewindConfig,
    mut capture: impl FnMut() -> Result<CapturedFrame, CaptureError>,
) -> Result<(), RewindError> {
    let period = Duration::from_secs(1) / config.fps;
    let mut next_sample = Instant::now();
    loop {
        if lock(state).visible_ring().is_none() {
            return Ok(());
        }
        let wait = next_sample.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            match cancelled.recv_timeout(wait.min(INDICATOR_POLL_INTERVAL)) {
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                _ => return Ok(()),
            }
        }

        let sampled_at = Instant::now();
        let screenshot = capture().map_err(RewindError::Capture)?;
        let now = Instant::now();
        let mut state = lock(state);
        state.next_frame_id += 1;
        let id = state.next_frame_id;
        let Some(ring) = state.visible_ring() else {
            return Ok(());
        };
        if now.saturating_duration_since(sampled_at) < config.duration {
            ring.push(id, sampled_at, screenshot);
        }

        // Skip missed periods. Never burst captures to catch up after a stall.
        next_sample = sampled_at + period;
        if next_sample <= now {
            next_sample = now + period;
        }
    }
}

struct Ring {
    config: RewindConfig,
    frames: VecDeque<BufferedFrame>,
    bytes: usize,
    oversized_frames: u64,
}

struct BufferedFrame {
    info: FrameInfo,
    png: Arc<Box<[u8]>>,
}

impl Ring {
    fn new(config: RewindConfig) -> Self {
        Self {
            config,
            frames: VecDeque::new(),
            bytes: 0,
            oversized_frames: 0,
        }
    }

    fn expire(&mut self, now: Instant) {
        while self.frames.front().is_some_and(|frame| {
            now.saturating_duration_since(frame.info.captured_at) >= self.config.duration
        }) {
            self.evict_oldest();
        }
    }

    fn push(&mut self, id: FrameId, captured_at: Instant, frame: CapturedFrame) {
        let png_bytes = frame.png.len();
        if png_bytes > self.config.max_bytes {
            self.oversized_frames = self.oversized_frames.saturating_add(1);
            return;
        }
        while self.bytes > self.config.max_bytes - png_bytes {
            self.evict_oldest();
        }
        self.frames.push_back(BufferedFrame {
            info: FrameInfo {
                id,
                captured_at,
                width: frame.width,
                height: frame.height,
                source_bounds: frame.source_bounds,
                png_bytes,
            },
            // Exclude the encoder Vec's spare capacity from retained allocations.
            png: Arc::new(frame.png.into_boxed_slice()),
        });
        self.bytes += png_bytes;
    }

    fn evict_oldest(&mut self) {
        if let Some(frame) = self.frames.pop_front() {
            self.bytes -= frame.png.len();
        }
    }
}

#[cfg(test)]
mod tests;
