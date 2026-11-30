#![cfg(target_os = "linux")]

use std::io::Cursor;

use shotbeam_platform_core::{CaptureRequest, PhysicalBounds, Platform, capabilities, capture};
use x11rb::{
    connection::Connection,
    protocol::xproto::{ConnectionExt, CreateGCAux, Rectangle},
};

#[test]
#[ignore = "requires a dedicated Xvfb display at 640x480x24"]
fn captures_primary_monitor_in_xvfb() {
    assert_eq!(
        std::env::var("SHOTBEAM_X11_SMOKE").as_deref(),
        Ok("1"),
        "run this test inside its dedicated xvfb-run session"
    );
    let (conn, index) = x11rb::connect(None).unwrap();
    let screen = &conn.setup().roots[index];
    assert_eq!(
        (screen.width_in_pixels, screen.height_in_pixels),
        (640, 480)
    );
    let caps = capabilities().unwrap();
    assert_eq!(caps.platform, Platform::LinuxX11);
    assert!(caps.primary_monitor);

    let gc = conn.generate_id().unwrap();
    conn.create_gc(gc, screen.root, &CreateGCAux::new())
        .unwrap()
        .check()
        .unwrap();
    let samples = [
        (0, 0, [255, 0, 0]),
        (320, 0, [0, 255, 0]),
        (0, 240, [0, 0, 255]),
        (320, 240, [255, 255, 255]),
    ];
    for (x, y, rgb) in samples {
        let [red, green, blue] = rgb.map(|channel| u16::from(channel) * 257);
        let color = conn
            .alloc_color(screen.default_colormap, red, green, blue)
            .unwrap()
            .reply()
            .unwrap();
        conn.change_gc(
            gc,
            &x11rb::protocol::xproto::ChangeGCAux::new().foreground(color.pixel),
        )
        .unwrap()
        .check()
        .unwrap();
        conn.poly_fill_rectangle(
            screen.root,
            gc,
            &[Rectangle {
                x,
                y,
                width: 320,
                height: 240,
            }],
        )
        .unwrap()
        .check()
        .unwrap();
    }

    let frame = capture(CaptureRequest::default()).unwrap();
    assert_eq!((frame.width, frame.height), (640, 480));
    assert_eq!(
        frame.source_bounds,
        Some(PhysicalBounds {
            left: 0,
            top: 0,
            right: 640,
            bottom: 480
        })
    );
    let mut reader = png::Decoder::new(Cursor::new(frame.png))
        .read_info()
        .unwrap();
    assert!(reader.info().srgb.is_some());
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!((info.width, info.height), (640, 480));
    assert_eq!(info.color_type, png::ColorType::Rgb);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    for (x, y, rgb) in samples {
        let offset = (y as usize + 120) * info.line_size + (x as usize + 160) * 3;
        assert_eq!(pixels[offset..offset + 3], rgb);
    }
}
