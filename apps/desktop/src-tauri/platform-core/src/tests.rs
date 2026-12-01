use std::{
    io::Cursor,
    time::{Duration, Instant},
};

use crate::{
    CaptureCapabilities, CaptureError, CaptureRequest, CaptureSource, CursorPolicy, PackedSdrColor,
    PackedSdrLayout, Platform, capture, encode_packed_sdr, pixels, remaining,
};

#[test]
fn invalid_timeout_is_rejected_before_platform_io() {
    for timeout in [Duration::ZERO, Duration::MAX] {
        let request = CaptureRequest {
            timeout,
            ..CaptureRequest::default()
        };
        assert!(matches!(
            capture(request),
            Err(CaptureError::InvalidTimeout)
        ));
    }
    assert!(matches!(
        remaining(Instant::now()),
        Err(CaptureError::Timeout)
    ));
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[test]
fn other_platforms_report_unavailability() {
    assert!(matches!(
        crate::capabilities(),
        Err(CaptureError::UnsupportedPlatform)
    ));
    assert!(matches!(
        capture(CaptureRequest::default()),
        Err(CaptureError::UnsupportedPlatform)
    ));
}

#[test]
fn source_and_cursor_capability_checks_do_not_silently_substitute() {
    let portal = CaptureCapabilities {
        platform: Platform::LinuxWayland,
        primary_monitor: false,
        portal_managed: true,
        cursor_include: false,
        cursor_exclude: false,
    };
    assert!(matches!(
        portal.validate(CaptureRequest::default()),
        Err(CaptureError::UnsupportedSource)
    ));
    for cursor in [CursorPolicy::Include, CursorPolicy::Exclude] {
        let request = CaptureRequest {
            source: CaptureSource::PortalManaged,
            cursor,
            ..CaptureRequest::default()
        };
        assert!(matches!(
            portal.validate(request),
            Err(CaptureError::UnsupportedCursorPolicy)
        ));
    }
    assert!(
        portal
            .validate(CaptureRequest {
                source: CaptureSource::PortalManaged,
                ..CaptureRequest::default()
            })
            .is_ok()
    );
}

fn rgba_fixture(pixel: [u8; 4], custom_gamma: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    if custom_gamma {
        encoder.set_source_gamma(png::ScaledFloat::new(0.8));
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixel).unwrap();
    writer.finish().unwrap();
    bytes
}

#[test]
fn portal_image_becomes_opaque_srgb_png_without_fabricated_bounds() {
    let frame =
        pixels::portal_png(Cursor::new(rgba_fixture([0x12, 0x34, 0x56, 255], false))).unwrap();
    assert_eq!(
        (frame.width, frame.height, frame.source_bounds),
        (1, 1, None)
    );
    let mut reader = png::Decoder::new(Cursor::new(frame.png))
        .read_info()
        .unwrap();
    assert!(reader.info().srgb.is_some());
    let mut rgb = [0; 3];
    let output = reader.next_frame(&mut rgb).unwrap();
    assert_eq!(output.color_type, png::ColorType::Rgb);
    assert_eq!(output.bit_depth, png::BitDepth::Eight);
    assert_eq!(rgb, [0x12, 0x34, 0x56]);
}

#[test]
fn portal_image_rejects_transparency_custom_color_and_corruption() {
    for fixture in [
        rgba_fixture([10, 20, 30, 128], false),
        rgba_fixture([10, 20, 30, 255], true),
    ] {
        assert!(matches!(
            pixels::portal_png(Cursor::new(fixture)),
            Err(CaptureError::UnsupportedImage(_))
        ));
    }
    let mut truncated = rgba_fixture([10, 20, 30, 255], false);
    truncated.truncate(truncated.len() - 6);
    assert!(pixels::portal_png(Cursor::new(truncated)).is_err());
    assert!(matches!(
        pixels::pixel_count(u32::MAX, u32::MAX),
        Err(CaptureError::FrameTooLarge)
    ));
}

#[test]
fn packed_sdr_decodes_explicit_byte_orders_to_rgb() {
    use PackedSdrLayout::*;

    for (layout, data) in [
        (Rgb, &[11, 22, 33][..]),
        (Bgr, &[33, 22, 11][..]),
        (Rgbx, &[11, 22, 33, 0][..]),
        (Bgrx, &[33, 22, 11, 128][..]),
        (Rgba, &[11, 22, 33, 255][..]),
        (Bgra, &[33, 22, 11, 255][..]),
    ] {
        let frame =
            encode_packed_sdr(1, 1, data.len(), layout, PackedSdrColor::Srgb, data).unwrap();
        let mut reader = png::Decoder::new(Cursor::new(frame.png))
            .read_info()
            .unwrap();
        let mut rgb = [0; 3];
        reader.next_frame(&mut rgb).unwrap();
        assert_eq!(rgb, [11, 22, 33], "{layout:?}");
    }
}

#[test]
fn packed_sdr_converts_gamma22_channels_to_srgb() {
    for (layout, data) in [
        (PackedSdrLayout::Rgb, &[0, 16, 32, 64, 128, 255][..]),
        (
            PackedSdrLayout::Bgra,
            &[32, 16, 0, 255, 255, 128, 64, 255][..],
        ),
    ] {
        let frame =
            encode_packed_sdr(2, 1, data.len(), layout, PackedSdrColor::Gamma22, data).unwrap();
        let mut reader = png::Decoder::new(Cursor::new(frame.png))
            .read_info()
            .unwrap();
        assert!(reader.info().srgb.is_some());
        let mut rgb = [0; 6];
        reader.next_frame(&mut rgb).unwrap();
        assert_eq!(rgb, [0, 7, 26, 62, 129, 255], "{layout:?}");
    }
}

#[test]
fn packed_sdr_ignores_row_padding_without_requiring_last_row_padding() {
    // Two BGRX pixels per row, followed by three bytes of padding on row one.
    let data = [
        3, 2, 1, 0, 6, 5, 4, 123, 90, 91, 92, 9, 8, 7, 11, 12, 11, 10, 0,
    ];
    let frame =
        encode_packed_sdr(2, 2, 11, PackedSdrLayout::Bgrx, PackedSdrColor::Srgb, &data).unwrap();
    assert_eq!(
        (frame.width, frame.height, frame.source_bounds),
        (2, 2, None)
    );
    let mut reader = png::Decoder::new(Cursor::new(frame.png))
        .read_info()
        .unwrap();
    assert!(reader.info().srgb.is_some());
    let mut rgb = [0; 12];
    let output = reader.next_frame(&mut rgb).unwrap();
    assert_eq!((output.width, output.height), (2, 2));
    assert_eq!(output.color_type, png::ColorType::Rgb);
    assert_eq!(output.bit_depth, png::BitDepth::Eight);
    assert_eq!(rgb, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
}

#[test]
fn packed_sdr_rejects_empty_or_oversized_dimensions() {
    let encode = |width, height| {
        encode_packed_sdr(
            width,
            height,
            4,
            PackedSdrLayout::Rgbx,
            PackedSdrColor::Srgb,
            &[],
        )
    };
    for (width, height) in [(0, 1), (1, 0)] {
        assert!(matches!(
            encode(width, height),
            Err(CaptureError::FrameUnavailable)
        ));
    }
    for (width, height) in [(8_001, 5_000), (u32::MAX, u32::MAX)] {
        assert!(matches!(
            encode(width, height),
            Err(CaptureError::FrameTooLarge)
        ));
    }
}

#[test]
fn packed_sdr_rejects_invalid_stride_or_truncated_payload() {
    let data = [0; 19]; // 2 * 4 pixel bytes, then 3 pad bytes, then 2 * 4 pixel bytes.
    let encode = |stride, data| {
        encode_packed_sdr(
            2,
            2,
            stride,
            PackedSdrLayout::Bgrx,
            PackedSdrColor::Srgb,
            data,
        )
    };
    for stride in [0, 7] {
        assert!(matches!(
            encode(stride, &data),
            Err(CaptureError::FrameUnavailable)
        ));
    }
    for truncated in [&data[..0], &data[..18]] {
        assert!(matches!(
            encode(11, truncated),
            Err(CaptureError::FrameUnavailable)
        ));
    }
    assert!(matches!(
        encode(usize::MAX, &data),
        Err(CaptureError::FrameTooLarge)
    ));
}

#[test]
fn packed_sdr_rejects_unsupported_layout_and_unverified_color() {
    use PackedSdrColor::*;
    use PackedSdrLayout::{Rgbx, Unsupported as UnsupportedLayout};

    for (layout, color) in [
        (UnsupportedLayout, Srgb),
        (Rgbx, Unverified),
        (Rgbx, Unsupported),
    ] {
        assert!(matches!(
            encode_packed_sdr(1, 1, 4, layout, color, &[11, 22, 33, 0]),
            Err(CaptureError::UnsupportedImage(_))
        ));
    }
}

#[test]
fn packed_sdr_rejects_nonopaque_alpha() {
    for layout in [PackedSdrLayout::Rgba, PackedSdrLayout::Bgra] {
        for alpha in [0, 254] {
            assert!(matches!(
                encode_packed_sdr(
                    2,
                    1,
                    8,
                    layout,
                    PackedSdrColor::Srgb,
                    &[11, 22, 33, 255, 44, 55, 66, alpha]
                ),
                Err(CaptureError::UnsupportedImage(_))
            ));
        }
    }
}
