use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

fn screenshot(bytes: usize) -> CapturedFrame {
    CapturedFrame {
        png: vec![0xAB; bytes],
        width: 1920,
        height: 1080,
        source_bounds: Some(PhysicalBounds {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }),
    }
}

#[test]
fn rejects_settings_outside_resource_limits() {
    let defaults = RewindConfig::default();
    for config in [
        RewindConfig { fps: 0, ..defaults },
        RewindConfig { fps: 6, ..defaults },
        RewindConfig {
            duration: Duration::from_secs(4),
            ..defaults
        },
        RewindConfig {
            duration: Duration::from_secs(61),
            ..defaults
        },
        RewindConfig {
            max_bytes: 0,
            ..defaults
        },
        RewindConfig {
            max_bytes: 129 * 1024 * 1024,
            ..defaults
        },
    ] {
        assert!(config.validate().is_err(), "accepted {config:?}");
    }
    assert!(defaults.validate().is_ok());
}

#[test]
fn elapsed_time_evicts_even_if_no_new_frame_arrives() {
    let mut ring = Ring::new(RewindConfig::default());
    let start = Instant::now();
    ring.push(1, start, screenshot(3));
    ring.push(2, start + Duration::from_secs(1), screenshot(4));
    ring.expire(start + Duration::from_secs(15));
    assert_eq!(ring.frames.front().unwrap().info.id, 2);
    assert_eq!(ring.bytes, 4);
    ring.expire(start + Duration::from_secs(16));
    assert!(ring.frames.is_empty());
    assert_eq!(ring.bytes, 0);
}

#[test]
fn bytes_evict_oldest_and_an_oversized_frame_cannot_flush_the_ring() {
    let mut ring = Ring::new(RewindConfig {
        max_bytes: 10,
        ..RewindConfig::default()
    });
    let now = Instant::now();
    ring.push(1, now, screenshot(6));
    ring.push(2, now, screenshot(4));
    assert_eq!(ring.bytes, 10);
    ring.push(3, now, screenshot(5));
    ring.push(4, now, screenshot(11));
    assert_eq!(
        ring.frames
            .iter()
            .map(|frame| frame.info.id)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    assert_eq!(ring.bytes, 9);
}

#[test]
fn rejects_start_without_visible_indicator() {
    let mut recorder = RewindRecorder::new();
    assert!(matches!(
        recorder.start(RewindConfig::default(), || false),
        Err(RewindError::IndicatorRequired)
    ));
    assert!(!recorder.status().active);
    assert!(recorder.frames().is_empty());
}

#[test]
fn rejects_start_if_the_indicator_disappears_during_preflight() {
    let mut recorder = RewindRecorder::new();
    let visible = Arc::new(AtomicBool::new(true));
    let worker_visible = Arc::clone(&visible);
    assert!(matches!(
        recorder.start_with_probe(
            RewindConfig::default(),
            move || worker_visible.load(Ordering::Acquire),
            move || {
                visible.store(false, Ordering::Release);
                Ok(true)
            },
            unexpected_capture,
        ),
        Err(RewindError::IndicatorRequired)
    ));
    assert!(recorder.worker.is_none());
}

#[test]
fn selected_frame_survives_stop_as_a_caller_owned_copy() {
    let mut recorder = RewindRecorder::new();
    recorder
        .start_with(RewindConfig::default(), || true, || Ok(screenshot(3)))
        .unwrap();
    let first = first_frame(&recorder);
    assert_eq!(first.png_bytes, 3);
    let selected = recorder.frame(first.id).unwrap();
    assert_eq!(selected.info.source_bounds, screenshot(0).source_bounds);
    assert_eq!(selected.info.width, 1920);
    assert_eq!(selected.info.height, 1080);
    recorder.stop();
    recorder.stop();
    assert_eq!(selected.png, [0xAB; 3]);
    assert!(recorder.frame(first.id).is_none());
    assert_eq!(recorder.status().buffered_bytes, 0);
    assert!(!recorder.status().active);
}

#[test]
fn restart_never_reuses_old_selection_ids() {
    let mut recorder = RewindRecorder::new();
    let start = |recorder: &mut RewindRecorder| {
        recorder
            .start_with(RewindConfig::default(), || true, || Ok(screenshot(3)))
            .unwrap();
    };
    start(&mut recorder);
    let first = first_frame(&recorder);
    assert!(matches!(
        recorder.start_with(RewindConfig::default(), || true, unexpected_capture),
        Err(RewindError::AlreadyRunning)
    ));
    recorder.stop();
    start(&mut recorder);
    assert_ne!(first_frame(&recorder).id, first.id);
    assert!(recorder.frame(first.id).is_none());
}

#[test]
fn indicator_loss_hides_frames_and_shuts_down_the_worker() {
    let visible = Arc::new(AtomicBool::new(true));
    let worker_visible = Arc::clone(&visible);
    let mut recorder = RewindRecorder::new();
    recorder
        .start_with(
            RewindConfig::default(),
            move || worker_visible.load(Ordering::Acquire),
            || Ok(screenshot(3)),
        )
        .unwrap();
    let frame = first_frame(&recorder);
    visible.store(false, Ordering::Release);
    assert!(recorder.frame(frame.id).is_none());
    wait_until(|| recorder.status().last_error.is_some());
    let status = recorder.status();
    assert!(!status.active);
    assert_eq!(status.buffered_bytes, 0);
    assert!(recorder.frames().is_empty());
}

#[test]
fn indicator_loss_stops_the_worker_without_ui_polling() {
    let visible = Arc::new(AtomicBool::new(true));
    let worker_visible = Arc::clone(&visible);
    let mut recorder = RewindRecorder::new();
    recorder
        .start_with(
            RewindConfig::default(),
            move || worker_visible.load(Ordering::Acquire),
            || Ok(screenshot(3)),
        )
        .unwrap();
    first_frame(&recorder);
    visible.store(false, Ordering::Release);
    wait_until(|| recorder.worker.as_ref().unwrap().join.is_finished());
    assert!(matches!(
        recorder.status().last_error.as_deref(),
        Some(RewindError::IndicatorRequired)
    ));
    assert!(recorder.frames().is_empty());
}

#[test]
fn capture_error_stops_sampling_and_clears_prior_frames() {
    let mut recorder = RewindRecorder::new();
    let mut attempted = false;
    let (allow_error, wait_for_error) = mpsc::channel();
    recorder
        .start_with(
            RewindConfig::default(),
            || true,
            move || {
                if std::mem::replace(&mut attempted, true) {
                    let _ = wait_for_error.recv_timeout(Duration::from_secs(5));
                    Err(CaptureError::Timeout)
                } else {
                    Ok(screenshot(3))
                }
            },
        )
        .unwrap();
    let first = first_frame(&recorder);
    allow_error.send(()).unwrap();
    wait_until(|| recorder.status().last_error.is_some());
    assert!(matches!(
        recorder.status().last_error.as_deref(),
        Some(RewindError::Capture(CaptureError::Timeout))
    ));
    assert!(recorder.frame(first.id).is_none());
    assert!(!recorder.status().active);
    assert_eq!(recorder.status().buffered_bytes, 0);
}

#[test]
fn stop_waits_for_the_current_capture_and_discards_its_frame() {
    let mut recorder = RewindRecorder::new();
    let (entered, in_capture) = mpsc::channel();
    let (release_capture, wait_for_release) = mpsc::channel();
    recorder
        .start_with(
            RewindConfig::default(),
            || true,
            move || {
                entered.send(()).unwrap();
                wait_for_release.recv().unwrap();
                Ok(screenshot(3))
            },
        )
        .unwrap();
    in_capture.recv_timeout(Duration::from_secs(5)).unwrap();

    let state = Arc::clone(&recorder.state);
    let stopper = thread::spawn(move || {
        recorder.stop();
        recorder
    });
    wait_until(|| lock(&state).ring.is_none());
    assert!(!stopper.is_finished());
    release_capture.send(()).unwrap();
    let recorder = stopper.join().unwrap();
    assert_eq!(recorder.status().frame_count, 0);
    assert!(recorder.status().last_error.is_none());
}

#[test]
fn a_panicking_sampler_clears_the_session() {
    let mut recorder = RewindRecorder::new();
    recorder
        .start_with(RewindConfig::default(), || true, || panic!("fixture panic"))
        .unwrap();
    wait_until(|| recorder.status().last_error.is_some());
    assert!(!recorder.status().active);
    assert!(recorder.frames().is_empty());
}

// Synthetic capture frames let export tests exercise the real retention and writer
// without opening a capture session or reading the desktop.
fn video_frame(width: u32, height: u32, rgb: &[u8]) -> CapturedFrame {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(rgb).unwrap();
    writer.finish().unwrap();
    CapturedFrame {
        png: bytes,
        width,
        height,
        source_bounds: None,
    }
}

fn video_recorder(frames: impl IntoIterator<Item = (Duration, CapturedFrame)>) -> RewindRecorder {
    let recorder = RewindRecorder::new();
    let mut ring = Ring::new(RewindConfig {
        duration: Duration::from_secs(60),
        ..RewindConfig::default()
    });
    let now = Instant::now();
    let frames = frames.into_iter().collect::<Vec<_>>();
    for (i, (age, frame)) in frames.into_iter().rev().enumerate() {
        ring.push(i as u64 + 1, now - age, frame);
    }
    let mut state = lock(&recorder.state);
    state.ring = Some(ring);
    state.indicator = Some(Box::new(|| true));
    drop(state);
    recorder
}

fn two_video_frames() -> [(Duration, CapturedFrame); 2] {
    let first = video_frame(2, 2, &[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
    let last = video_frame(2, 2, &[4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    [(Duration::ZERO, last), (Duration::from_millis(1100), first)]
}

#[test]
fn export_requires_consent_and_a_visible_active_session() {
    let denied = video_recorder(two_video_frames());
    assert!(matches!(
        denied.prepare_video_export(false),
        Err(VideoExportError::ConsentRequired)
    ));
    assert!(matches!(
        RewindRecorder::new().prepare_video_export(true),
        Err(VideoExportError::Inactive)
    ));
    lock(&denied.state).indicator = Some(Box::new(|| false));
    assert!(matches!(
        denied.prepare_video_export(true),
        Err(VideoExportError::Inactive)
    ));
    assert_eq!(denied.status().frame_count, 0);
}

#[test]
fn approved_snapshot_survives_stop_and_bounds_concurrent_exports() {
    let mut recorder = video_recorder(two_video_frames());
    let export = recorder.prepare_video_export(true).unwrap();
    assert!(matches!(
        recorder.prepare_video_export(true),
        Err(VideoExportError::Busy)
    ));
    drop(export);
    let export = recorder.prepare_video_export(true).unwrap();
    recorder.stop();
    assert!(matches!(
        recorder.prepare_video_export(true),
        Err(VideoExportError::Inactive)
    ));
    let directory = tempfile::tempdir().unwrap();
    let result = export.save_avi(&directory.path().join("moment")).unwrap();
    assert!(result.path.is_file());
    assert_eq!(result.format, VideoFormat::AviUncompressed);
    assert_eq!(recorder.status().buffered_bytes, 0);
}

#[test]
fn avi_contains_timed_bottom_up_bgr_frames_with_a_playable_index() {
    let recorder = video_recorder(two_video_frames());
    let directory = tempfile::tempdir().unwrap();
    let result = recorder
        .prepare_video_export(true)
        .unwrap()
        .save_avi(&directory.path().join("moment"))
        .unwrap();
    let bytes = std::fs::read(&result.path).unwrap();
    let le32 = |data: &[u8]| u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
    let locate = |tag: &[u8]| bytes.windows(4).position(|chunk| chunk == tag).unwrap();
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(le32(&bytes[4..]), bytes.len() - 8);
    assert_eq!(&bytes[8..12], b"AVI ");
    let avih = locate(b"avih");
    assert_eq!(le32(&bytes[avih + 8..]), 500_000);
    assert_eq!(le32(&bytes[avih + 24..]), 3);
    let strf = locate(b"strf");
    assert_eq!(&bytes[strf + 20..strf + 28], &[1, 0, 24, 0, 0, 0, 0, 0]);
    let movi = locate(b"movi");
    let idx = locate(b"idx1");
    assert_eq!(le32(&bytes[idx + 4..]), 48);
    let first = [255, 0, 0, 255, 255, 255, 0, 0, 0, 0, 255, 0, 255, 0, 0, 0];
    let last = [12, 11, 10, 15, 14, 13, 0, 0, 6, 5, 4, 9, 8, 7, 0, 0];
    for (i, pixels) in [first, first, last].into_iter().enumerate() {
        let entry = idx + 8 + i * 16;
        assert_eq!(&bytes[entry..entry + 4], b"00db");
        assert_eq!(le32(&bytes[entry + 4..]), 16);
        assert_eq!(le32(&bytes[entry + 8..]), 4 + i * 24);
        let frame = movi + le32(&bytes[entry + 8..]);
        assert_eq!(&bytes[frame..frame + 4], b"00db");
        assert_eq!(le32(&bytes[entry + 12..]), 16);
        assert_eq!(le32(&bytes[frame + 4..]), 16);
        assert_eq!(&bytes[frame + 8..frame + 24], pixels);
    }
    assert_eq!(result.clip.frame_count, 3);
    assert_eq!(result.clip.duration, Duration::from_millis(1500));
    assert_eq!(result.bytes, bytes.len() as u64);
}

#[test]
fn export_uses_recent_constant_size_history_and_caps_playback() {
    let video = || video_frame(2, 2, &[11; 12]);
    let recorder = video_recorder([
        (Duration::ZERO, video()),
        (Duration::from_secs(3), video()),
        (Duration::from_secs(9), video()),
        (Duration::from_secs(11), video()),
        (Duration::from_secs(12), video_frame(4, 2, &[22; 24])),
    ]);
    let clip = recorder.prepare_video_export(true).unwrap().clip();
    assert_eq!(clip.frame_count, 19);
    assert_eq!(clip.duration, Duration::from_millis(9500));
    let resized = video_recorder([
        (Duration::ZERO, video()),
        (Duration::from_secs(1), video_frame(4, 2, &[22; 24])),
        (Duration::from_secs(2), video()),
    ]);
    assert!(matches!(
        resized.prepare_video_export(true),
        Err(VideoExportError::InsufficientFrames)
    ));
}

#[test]
fn large_clip_is_downscaled_and_shortened_to_fit_the_avi_budget() {
    // Only prepare the snapshot here. These frames have synthetic 4K metadata
    // so this test needs no large pixel buffers or video file.
    let recorder = video_recorder((0..50).map(|i| {
        let mut frame = screenshot(1);
        frame.width = 3840;
        frame.height = 2160;
        (Duration::from_millis(i * 200), frame)
    }));
    lock(&recorder.state).ring.as_mut().unwrap().config.fps = 5;
    let clip = recorder.prepare_video_export(true).unwrap().clip();
    assert_eq!((clip.width, clip.height), (1280, 720));
    // 48 frames fit at 2,764,824 bytes per frame plus the file headers. 49 do not.
    assert_eq!(clip.frame_count, 48);
    assert_eq!(clip.duration, Duration::from_millis(9600));
}

#[test]
fn invalid_png_and_existing_destination_leave_no_partial_clip() {
    let directory = tempfile::tempdir().unwrap();
    let stem = directory.path().join("my.moment");
    let destination = directory.path().join("my.moment.avi");
    let [(age, mut last), older] = two_video_frames();
    last.png.clear();
    let corrupt = video_recorder([(age, last), older]);
    assert!(matches!(
        corrupt.prepare_video_export(true).unwrap().save_avi(&stem),
        Err(VideoExportError::InvalidFrame { .. })
    ));
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);

    std::fs::write(&destination, b"existing").unwrap();
    let recorder = video_recorder(two_video_frames());
    assert!(
        matches!(recorder.prepare_video_export(true).unwrap().save_avi(&stem), Err(VideoExportError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists)
    );
    assert_eq!(std::fs::read(destination).unwrap(), b"existing");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn automatic_export_publishes_a_clip_in_its_reported_format() {
    let pixels = vec![200; 320 * 240 * 3];
    let older = video_frame(320, 240, &pixels);
    let newer = video_frame(320, 240, &vec![25; pixels.len()]);
    let recorder = video_recorder([(Duration::ZERO, newer), (Duration::from_secs(1), older)]);
    let directory = tempfile::tempdir().unwrap();
    let result = recorder
        .prepare_video_export(true)
        .unwrap()
        .save(&directory.path().join("moment"))
        .unwrap();
    if let Some(ffmpeg) = std::env::var_os("SHOTBEAM_VERIFY_DECODER") {
        let avi = recorder
            .prepare_video_export(true)
            .unwrap()
            .save_avi(&directory.path().join("fallback"))
            .unwrap();
        for clip in [&result, &avi] {
            let decoded = std::process::Command::new(&ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(&clip.path)
                .args(["-map", "0:v:0", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
                .output()
                .unwrap();
            assert!(
                decoded.status.success(),
                "{:?}: {:?}",
                clip.format,
                String::from_utf8_lossy(&decoded.stderr)
            );
            assert_eq!(decoded.stdout.len(), pixels.len() * 3);
            for (i, frame) in decoded.stdout.chunks_exact(pixels.len()).enumerate() {
                let expected: u8 = if i == 2 { 25 } else { 200 };
                assert!(
                    frame.iter().all(|&pixel| expected.abs_diff(pixel) <= 4),
                    "{:?} frame {i}",
                    clip.format
                );
            }
        }
        std::fs::remove_file(&avi.path).unwrap();
    }
    let bytes = std::fs::read(&result.path).unwrap();
    assert_eq!(bytes.len() as u64, result.bytes);
    assert_eq!(result.path.extension().unwrap(), result.format.extension());
    match result.format {
        VideoFormat::Mp4HardwareH264 => {
            assert_eq!(&bytes[4..8], b"ftyp");
            assert!(bytes.windows(4).any(|tag| tag == b"moov"));
            assert!(bytes.windows(4).any(|tag| tag == b"avc1"));
        }
        VideoFormat::AviUncompressed => assert_eq!(&bytes[8..12], b"AVI "),
    }
    eprintln!("Local video path exercised: {:?}", result.format);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

fn unexpected_capture() -> Result<CapturedFrame, CaptureError> {
    panic!("recording should not have started")
}

fn first_frame(recorder: &RewindRecorder) -> FrameInfo {
    let mut frame = None;
    wait_until(|| {
        frame = recorder.frames().into_iter().next();
        frame.is_some()
    });
    frame.unwrap()
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "condition timed out"
        );
        thread::sleep(Duration::from_millis(1));
    }
}
