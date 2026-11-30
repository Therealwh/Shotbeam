#![cfg(target_os = "linux")]

use std::{env, fs, io::Cursor, path::Path, time::Duration};

use shotbeam_platform_core::{CaptureError, CapturedFrame, CursorPolicy, wayland_screencast};

const SIZE: (u32, u32) = (640, 480);
const SAMPLES: [(usize, usize, [u8; 3]); 4] = [
    (80, 60, [255, 0, 0]),
    (560, 60, [0, 255, 0]),
    (80, 420, [0, 0, 255]),
    (560, 420, [255, 255, 255]),
];

#[test]
#[ignore = "requires the isolated compositor started by scripts/smoke-wayland.sh"]
fn capture_cancel_and_retry_in_one_process() {
    let work = env::var_os("SHOTBEAM_WAYLAND_SMOKE_DIR").expect("run scripts/smoke-wayland.sh");
    let work = Path::new(&work);
    assert!(wayland_screencast::is_wayland_session());
    let capture = || {
        wayland_screencast::capture(
            wayland_screencast::Source::MonitorOrWindow,
            CursorPolicy::SystemDefault,
            Duration::from_secs(20),
        )
    };

    fs::write(work.join("choice"), "accept\n").unwrap();
    verify(capture().expect("initial ScreenCast capture"));
    fs::write(work.join("choice"), "cancel\n").unwrap();
    assert!(matches!(capture(), Err(CaptureError::Cancelled)));
    fs::write(work.join("choice"), "accept\n").unwrap();
    verify(capture().expect("ScreenCast capture after cancellation"));

    assert_eq!(
        fs::read_to_string(work.join("chosen.log")).unwrap(),
        "accept\ncancel\naccept\n"
    );
}

fn verify(frame: CapturedFrame) {
    assert_eq!((frame.width, frame.height), SIZE);
    assert_eq!(frame.source_bounds, None);
    let mut reader = png::Decoder::new(Cursor::new(frame.png))
        .read_info()
        .unwrap();
    assert!(reader.info().srgb.is_some());
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height), SIZE);
    assert_eq!(info.color_type, png::ColorType::Rgb);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    for (x, y, rgb) in SAMPLES {
        let offset = y * info.line_size + x * 3;
        assert_eq!(pixels[offset..offset + 3], rgb, "pixel {x},{y}");
    }
}
