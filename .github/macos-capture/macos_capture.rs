#![cfg(target_os = "macos")]

use std::{fs::OpenOptions, io::Write, time::Instant};

use objc2_core_graphics::{CGDisplayPixelsHigh, CGDisplayPixelsWide, CGMainDisplayID};
use shotbeam_platform_core::{
    CaptureError, CaptureRequest, CursorPolicy, Platform, capabilities, capture,
};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

fn preflight() -> bool {
    // SAFETY: This CoreGraphics function takes no arguments and only checks access.
    unsafe { CGPreflightScreenCaptureAccess() }
}

fn summary(message: &str) {
    println!("{message}");
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(std::env::var_os("GITHUB_STEP_SUMMARY").expect("GitHub step summary"))
        .unwrap();
    writeln!(file, "{message}").unwrap();
}

#[test]
#[ignore = "requires the synthetic fixture on a GitHub-hosted macOS ARM64 runner"]
fn captures_visible_primary_display_with_normal_permissions() {
    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(
        std::env::var("RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    let fixture_pid: u32 = std::env::var("SHOTBEAM_MACOS_CAPTURE_FIXTURE_PID")
        .expect("launch the on-screen fixture first")
        .parse()
        .unwrap();
    assert!(fixture_pid > 0);
    let caps = capabilities().unwrap();
    assert_eq!(caps.platform, Platform::MacOs);
    assert!(caps.primary_monitor && caps.cursor_exclude);
    let display = CGMainDisplayID();
    let (width, height) = (CGDisplayPixelsWide(display), CGDisplayPixelsHigh(display));
    assert!(display != 0 && width >= 320 && height >= 240);
    println!("primary_display={display} native_pixels={width}x{height} fixture_pid={fixture_pid}");

    let before = preflight();
    println!("CGPreflightScreenCaptureAccess before={before}");
    let started = Instant::now();
    let result = capture(CaptureRequest {
        cursor: CursorPolicy::Exclude,
        ..CaptureRequest::default()
    });
    let after = preflight();
    println!(
        "CGPreflightScreenCaptureAccess after={after} elapsed_ms={}",
        started.elapsed().as_millis()
    );

    let frame = match result {
        Ok(frame) => frame,
        Err(error @ CaptureError::PermissionDenied { .. }) if !before && !after => {
            summary(&format!(
                "**Blocked by Screen Recording permissions.** CoreGraphics preflight: `{before}` → `{after}`. ScreenCaptureKit adapter: `{error:?}`. No fixture pixels verified."
            ));
            println!(
                "::warning::Screen Recording access was denied to the adapter probe. Real screen capture remains unverified."
            );
            return;
        }
        Err(error) => {
            summary(&format!(
                "**Screen capture failed.** CoreGraphics preflight: `{before}` → `{after}`. ScreenCaptureKit adapter: `{error:?}`."
            ));
            panic!("ScreenCaptureKit failed: {error}");
        }
    };
    assert_eq!(
        (frame.width as usize, frame.height as usize),
        (width, height)
    );
    let mut reader = png::Decoder::new(std::io::Cursor::new(frame.png))
        .read_info()
        .unwrap();
    assert!(reader.info().srgb.is_some());
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let image = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((image.width, image.height), (frame.width, frame.height));
    assert_eq!(
        (image.color_type, image.bit_depth),
        (png::ColorType::Rgb, png::BitDepth::Eight)
    );

    let samples = [
        (width / 4, height / 4, [255u8, 0, 0]),
        (width * 3 / 4, height / 4, [0, 255, 0]),
        (width / 4, height * 3 / 4, [0, 0, 255]),
        (width * 3 / 4, height * 3 / 4, [255, 255, 255]),
    ];
    for (x, y, expected) in samples {
        let offset = y * image.line_size + x * 3;
        let actual = &pixels[offset..offset + 3];
        println!("fixture_sample x={x} y={y} rgb={actual:?} expected={expected:?}");
        // AppKit/display color conversion can cause small rounding differences.
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(actual, expected)| actual.abs_diff(expected) <= 18)
        );
    }
    summary(&format!(
        "**Real capture verified.** CoreGraphics preflight: `{before}` → `{after}`. ScreenCaptureKit returned a `{width}×{height}` RGB sRGB PNG and matched all four on-screen fixture samples."
    ));
}
