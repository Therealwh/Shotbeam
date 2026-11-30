#![cfg(target_os = "linux")]

use std::{env, fs, io::Cursor, path::Path, time::Duration};

use shotbeam_platform_core::{CaptureError, CapturedFrame, CursorPolicy, wayland_screencast};

const MONITOR_SIZE: (u32, u32) = (640, 480);
const MONITOR_SAMPLES: [(usize, usize, [u8; 3]); 4] = [
    (80, 60, [255, 0, 0]),
    (560, 60, [0, 255, 0]),
    (80, 420, [0, 0, 255]),
    (560, 420, [255, 255, 255]),
];
const WINDOW_SIZE: (u32, u32) = (256, 160);
const WINDOW_SAMPLES: [(usize, usize, [u8; 3]); 4] = [
    (32, 20, [255, 255, 0]),
    (224, 20, [0, 255, 255]),
    (32, 140, [255, 0, 255]),
    (224, 140, [0, 0, 0]),
];

#[test]
#[ignore = "requires the isolated compositor started by scripts/smoke-wayland.sh"]
fn capture_cancel_and_retry_in_one_process() {
    let work = env::var_os("SHOTBEAM_WAYLAND_SMOKE_DIR").expect("run scripts/smoke-wayland.sh");
    let work = Path::new(&work);
    assert!(wayland_screencast::is_wayland_session());
    use wayland_screencast::Source::{MonitorOrWindow, Window};

    let capture = |choice: &str, source| {
        fs::write(work.join("choice"), choice).unwrap();
        wayland_screencast::capture(source, CursorPolicy::Exclude, Duration::from_secs(20))
    };

    verify(
        capture("monitor", MonitorOrWindow).expect("initial ScreenCast monitor capture"),
        MONITOR_SIZE,
        &MONITOR_SAMPLES,
    );
    assert!(matches!(
        capture("cancel", MonitorOrWindow),
        Err(CaptureError::Cancelled)
    ));
    verify(
        capture("window", Window).expect("ScreenCast window capture after cancellation"),
        WINDOW_SIZE,
        &WINDOW_SAMPLES,
    );
    verify(
        capture("monitor", MonitorOrWindow).expect("ScreenCast monitor capture after window"),
        MONITOR_SIZE,
        &MONITOR_SAMPLES,
    );

    assert_eq!(
        fs::read_to_string(work.join("chosen.log")).unwrap(),
        "monitor\ncancel\nwindow\nmonitor\n"
    );
}

fn verify(frame: CapturedFrame, size: (u32, u32), samples: &[(usize, usize, [u8; 3])]) {
    assert_eq!((frame.width, frame.height), size);
    assert_eq!(frame.source_bounds, None);
    let mut reader = png::Decoder::new(Cursor::new(frame.png))
        .read_info()
        .unwrap();
    assert!(reader.info().srgb.is_some());
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height), size);
    assert_eq!(info.color_type, png::ColorType::Rgb);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    for &(x, y, rgb) in samples {
        let offset = y * info.line_size + x * 3;
        assert_eq!(pixels[offset..offset + 3], rgb, "pixel {x},{y}");
    }
}
