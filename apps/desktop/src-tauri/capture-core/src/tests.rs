#[cfg(windows)]
mod native_capture;

use super::*;
use crate::pixels::{BgraLayout, encode_sdr_png};
use std::io::Cursor;

#[test]
fn png_crops_to_content_uses_row_pitch_and_encodes_opaque_srgb_rgb() {
    // A 3×3 texture, 16 bytes per row, containing 2×2 valid WGC pixels.
    let bytes = [
        14, 24, 34, 0, 230, 120, 10, 127, 233, 233, 233, 233, 255, 255, 255, 255, 123, 45, 67, 255,
        9, 8, 7, 1, 233, 233, 233, 233, 255, 255, 255, 255, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
        99, 99,
    ];
    let layout = BgraLayout::new((2, 2), (3, 3), 16).unwrap();
    let png = encode_sdr_png(layout, &bytes).unwrap();
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
    let output = reader.next_frame(&mut decoded).unwrap();
    assert_eq!((output.width, output.height), (2, 2));
    assert_eq!(output.color_type, png::ColorType::Rgb);
    assert_eq!(output.bit_depth, png::BitDepth::Eight);
    assert!(reader.info().srgb.is_some());
    assert_eq!(decoded, [34, 24, 14, 10, 120, 230, 67, 45, 123, 7, 8, 9]);
}

#[test]
fn invalid_content_size_is_rejected_before_readback() {
    for content in [(0, 2), (-2, 2), (2, 0), (4, 2), (2, 4)] {
        assert!(matches!(
            BgraLayout::new(content, (3, 3), 12),
            Err(CaptureError::InvalidContentSize { .. })
        ));
    }
}

#[test]
fn row_pitch_must_cover_the_readback_texture_width() {
    assert!(matches!(
        BgraLayout::new((2, 2), (3, 2), 11),
        Err(CaptureError::InvalidRowPitch { .. })
    ));
}

#[test]
fn truncated_last_content_row_is_rejected() {
    let layout = BgraLayout::new((2, 2), (3, 3), 16).unwrap();
    assert!(matches!(
        encode_sdr_png(layout, &[0; 23]),
        Err(CaptureError::InvalidFrameBuffer { .. })
    ));
}

#[test]
fn monitor_ids_round_trip_and_reject_non_display_names() {
    let name = r"\\.\DISPLAY12";
    let parsed: MonitorId = name.parse().unwrap();
    assert_eq!(parsed.as_str(), name);
    assert_eq!(parsed.to_string(), name);
    for invalid in [
        "",
        "DISPLAY1",
        r"\\.\DISPLAY",
        r"\\.\DISPLAY1x",
        "\\\\.\\DISPLAY1\0",
    ] {
        assert!(matches!(
            invalid.parse::<MonitorId>(),
            Err(CaptureError::InvalidMonitorId)
        ));
    }
}

#[test]
fn crop_selects_the_half_open_pixel_bounds_and_preserves_srgb() {
    let src: Vec<u8> = (0..36).collect();
    let png = crate::pixels::encode_rgb(4, 3, &src).unwrap();
    let rect = PixelRect {
        left: 2,
        top: 1,
        right: 4,
        bottom: 3,
    };
    let result = crop_png(&png, rect).unwrap();
    assert_eq!(
        (result.width, result.height, result.source_bounds),
        (2, 2, None)
    );
    let mut reader = png::Decoder::new(Cursor::new(result.png))
        .read_info()
        .unwrap();
    let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
    let output = reader.next_frame(&mut decoded).unwrap();
    assert_eq!(
        (output.width, output.height, output.color_type),
        (2, 2, png::ColorType::Rgb)
    );
    assert!(reader.info().srgb.is_some());
    assert_eq!(decoded, [&src[18..24], &src[30..36]].concat());
}

#[test]
fn crop_rejects_empty_out_of_bounds_and_truncated_images() {
    let png = crate::pixels::encode_rgb(2, 2, &[0; 12]).unwrap();
    let whole = PixelRect {
        left: 0,
        top: 0,
        right: 2,
        bottom: 2,
    };
    for rect in [
        PixelRect { left: 2, ..whole },
        PixelRect { top: 3, ..whole },
        PixelRect {
            right: u32::MAX,
            ..whole
        },
        PixelRect { bottom: 3, ..whole },
    ] {
        assert!(matches!(
            crop_png(&png, rect),
            Err(CaptureError::InvalidCropRect)
        ));
    }
    assert!(matches!(
        crop_png(&png[..png.len() - 12], whole),
        Err(CaptureError::DecodePng(_))
    ));
}

#[cfg(windows)]
#[test]
fn monitor_composition_keeps_negative_offsets_and_black_gaps() {
    use crate::windows_backend::blit_monitor;
    let bounds = PhysicalBounds {
        left: -1,
        top: -2,
        right: 2,
        bottom: 1,
    };
    let portrait = PhysicalBounds {
        left: -1,
        top: -2,
        right: 0,
        bottom: 0,
    };
    let primary = PhysicalBounds {
        left: 0,
        top: 0,
        right: 2,
        bottom: 1,
    };
    let mut canvas = [0; 27];
    blit_monitor(&mut canvas, bounds, 3, portrait, 1, &[1, 2, 3, 4, 5, 6]);
    blit_monitor(&mut canvas, bounds, 3, primary, 2, &[7, 8, 9, 10, 11, 12]);
    assert_eq!(
        canvas,
        [
            1, 2, 3, 0, 0, 0, 0, 0, 0, 4, 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 8, 9, 10, 11, 12,
        ]
    );
}

#[cfg(windows)]
#[test]
fn picker_rejects_a_missing_owner_before_showing_ui() {
    assert!(matches!(
        start_system_picker(0),
        Err(CaptureError::InvalidPickerOwner)
    ));
}

#[test]
fn zero_timeout_is_rejected() {
    assert!(matches!(
        capture(CaptureRequest {
            timeout: Duration::ZERO,
            ..CaptureRequest::default()
        }),
        Err(CaptureError::InvalidTimeout)
    ));
}

#[test]
fn desktop_duplication_rejects_non_monitor_sources() {
    assert!(matches!(
        capture_desktop_duplication_sdr(CaptureRequest {
            source: CaptureSource::AllMonitors,
            ..CaptureRequest::default()
        }),
        Err(CaptureError::DesktopDuplicationUnsupportedSource)
    ));
}

#[test]
fn desktop_duplication_rejects_any_explicit_cursor_policy() {
    for cursor in [CursorPolicy::Include, CursorPolicy::Exclude] {
        assert!(matches!(
            capture_desktop_duplication_sdr(CaptureRequest {
                cursor,
                ..CaptureRequest::default()
            }),
            Err(CaptureError::UnsupportedCursorPolicy)
        ));
    }
}

#[test]
fn desktop_duplication_rejects_a_zero_deadline() {
    assert!(matches!(
        capture_desktop_duplication_sdr(CaptureRequest {
            timeout: Duration::ZERO,
            ..CaptureRequest::default()
        }),
        Err(CaptureError::InvalidTimeout)
    ));
}

#[cfg(windows)]
mod desktop_duplication {
    use crate::{CaptureError, desktop_duplication::*};
    use std::time::Duration;
    use windows::Win32::Foundation::E_ACCESSDENIED;
    use windows::Win32::Graphics::Dxgi::{Common::*, *};

    #[test]
    fn desktop_duplication_wait_never_passes_infinite_or_rounds_up() {
        assert_eq!(acquire_wait_ms(Duration::from_micros(999)), 0);
        assert_eq!(acquire_wait_ms(Duration::from_micros(19_900)), 19);
        assert_eq!(
            acquire_wait_ms(Duration::from_secs(5_000_000)),
            u32::MAX - 1
        );
    }

    #[test]
    fn desktop_duplication_preserves_access_denials_and_classifies_native_timeout() {
        for code in [E_ACCESSDENIED, DXGI_ERROR_ACCESS_DENIED] {
            assert!(matches!(
                duplication_error("fixture", code.into()),
                CaptureError::PermissionDenied { code: actual, .. } if actual == code.0
            ));
        }
        assert!(matches!(
            duplication_error("fixture", DXGI_ERROR_WAIT_TIMEOUT.into()),
            CaptureError::Timeout
        ));
        assert!(matches!(
            duplication_error("fixture", DXGI_ERROR_ACCESS_LOST.into()),
            CaptureError::SourceClosed
        ));
    }

    #[test]
    fn desktop_duplication_rejects_native_protected_frames_and_hdr_formats() {
        use windows::core::BOOL;
        let info = DXGI_OUTDUPL_FRAME_INFO {
            ProtectedContentMaskedOut: BOOL(1),
            ..Default::default()
        };
        assert!(matches!(
            reject_protected_content(&info),
            Err(CaptureError::ProtectedContent)
        ));
        for format in [
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            DXGI_FORMAT_R10G10B10A2_UNORM,
        ] {
            assert!(matches!(
                validate_sdr_format(format),
                Err(CaptureError::DesktopDuplicationNonSdr)
            ));
        }
    }

    #[test]
    fn desktop_duplication_uses_color_state_even_for_an_eight_bit_surface() {
        assert!(validate_sdr_color_space(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, 8).is_ok());
        assert!(matches!(
            validate_sdr_color_space(DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, 8),
            Err(CaptureError::DesktopDuplicationNonSdr)
        ));
        assert!(matches!(
            validate_sdr_color_space(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, 0),
            Err(CaptureError::DesktopDuplicationColorStateUnknown)
        ));
        for flags in [0b0010, 0b0100, 0b0111] {
            assert!(matches!(
                validate_advanced_color(flags),
                Err(CaptureError::DesktopDuplicationNonSdr)
            ));
        }
        // HDR capability alone does not indicate that the current desktop is HDR.
        assert!(validate_advanced_color(0b0001).is_ok());
    }

    #[test]
    fn desktop_duplication_bounds_staging_and_pitched_readback() {
        use crate::{pixels::MAX_IMAGE_BYTES, windows_backend::check_texture_budget};
        assert!(check_texture_budget(2160, 3840 * 4, MAX_IMAGE_BYTES).is_ok());
        assert!(matches!(
            check_texture_budget(16384, 16384 * 4, MAX_IMAGE_BYTES),
            Err(CaptureError::FrameTooLarge)
        ));
        assert!(matches!(
            check_texture_budget(2160, u32::MAX, MAX_IMAGE_BYTES),
            Err(CaptureError::FrameTooLarge)
        ));
    }

    #[test]
    fn desktop_duplication_rotates_asymmetric_images_to_desktop_orientation() {
        let source: Vec<_> = (1..=6).flat_map(|v| [v, 0, 0]).collect();
        for (rotation, expected) in [
            (DXGI_MODE_ROTATION_ROTATE90, [5, 3, 1, 6, 4, 2]),
            (DXGI_MODE_ROTATION_ROTATE180, [6, 5, 4, 3, 2, 1]),
            (DXGI_MODE_ROTATION_ROTATE270, [2, 4, 6, 1, 3, 5]),
        ] {
            let rgb = orient_rgb(2, 3, rotation, source.clone()).unwrap();
            assert_eq!(
                rgb.as_chunks::<3>()
                    .0
                    .iter()
                    .map(|pixel| pixel[0])
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
}

#[cfg(not(windows))]
#[test]
fn unsupported_platform_reports_capabilities_and_rejects_capture() {
    let report = capabilities().unwrap();
    assert_eq!(report.platform, Platform::Unsupported);
    assert!(!report.primary_monitor);
    assert!(!report.cursor_control);
    assert!(matches!(
        capture(CaptureRequest::default()),
        Err(CaptureError::UnsupportedPlatform)
    ));
}

#[cfg(windows)]
#[test]
fn deadlines_do_not_accept_an_already_queued_event_after_expiry() {
    use std::time::Instant;
    let start = Instant::now();
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    sender.send(42).unwrap();
    assert!(matches!(
        crate::windows_backend::wait_for_event(&receiver, start, Duration::from_nanos(1)),
        Err(CaptureError::Timeout)
    ));
}

#[cfg(windows)]
#[test]
fn deadline_reports_timeout_if_no_frame_arrives() {
    let (_sender, receiver) = std::sync::mpsc::sync_channel::<()>(1);
    assert!(matches!(
        crate::windows_backend::wait_for_event(
            &receiver,
            std::time::Instant::now(),
            Duration::from_millis(10)
        ),
        Err(CaptureError::Timeout)
    ));
}
