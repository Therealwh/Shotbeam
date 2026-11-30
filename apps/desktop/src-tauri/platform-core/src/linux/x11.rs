use std::time::Instant;

use x11rb::{
    connection::{Connection, RequestConnection},
    image::Image,
    protocol::{
        randr::ConnectionExt,
        xproto::{Screen, VisualClass},
    },
    rust_connection::RustConnection,
};

use crate::{CaptureError, CapturedFrame, PhysicalBounds, native, pixels, remaining};

struct Monitor {
    x: i16,
    y: i16,
    width: u16,
    height: u16,
}

impl Monitor {
    fn bounds(&self) -> PhysicalBounds {
        PhysicalBounds {
            left: i32::from(self.x),
            top: i32::from(self.y),
            right: i32::from(self.x) + i32::from(self.width),
            bottom: i32::from(self.y) + i32::from(self.height),
        }
    }
}

fn primary(
    conn: &RustConnection,
    screen: &Screen,
    deadline: Instant,
) -> Result<Monitor, CaptureError> {
    let version = conn
        .randr_query_version(1, 5)
        .map_err(|err| native("request X11 RandR version", err))?
        .reply()
        .map_err(|err| native("query X11 RandR version", err))?;
    if (version.major_version, version.minor_version) < (1, 5) {
        return Err(CaptureError::CaptureUnavailable(
            "Primary-monitor capture requires X11 RandR 1.5",
        ));
    }
    remaining(deadline)?;
    let mut monitors = conn
        .randr_get_monitors(screen.root, true)
        .map_err(|err| native("request X11 monitors", err))?
        .reply()
        .map_err(|err| native("query X11 monitors", err))?
        .monitors;
    remaining(deadline)?;
    // A single active monitor is unambiguous. With multiple monitors, require
    // exactly one primary designation from RandR.
    let monitor = if monitors.len() == 1 {
        monitors
            .pop()
            .ok_or(CaptureError::PrimaryMonitorUnavailable)?
    } else {
        let mut primary = monitors.into_iter().filter(|monitor| monitor.primary);
        let monitor = primary
            .next()
            .ok_or(CaptureError::PrimaryMonitorUnavailable)?;
        if primary.next().is_some() {
            return Err(CaptureError::PrimaryMonitorUnavailable);
        }
        monitor
    };
    let monitor = Monitor {
        x: monitor.x,
        y: monitor.y,
        width: monitor.width,
        height: monitor.height,
    };
    let bounds = monitor.bounds();
    if bounds.left < 0
        || bounds.top < 0
        || bounds.right > i32::from(screen.width_in_pixels)
        || bounds.bottom > i32::from(screen.height_in_pixels)
    {
        return Err(CaptureError::PrimaryMonitorUnavailable);
    }
    pixels::pixel_count(u32::from(monitor.width), u32::from(monitor.height))?;
    Ok(monitor)
}

fn root_visual(screen: &Screen) -> Result<[u32; 3], CaptureError> {
    let visual = screen
        .allowed_depths
        .iter()
        .flat_map(|depth| &depth.visuals)
        .find(|visual| {
            visual.visual_id == screen.root_visual && visual.class == VisualClass::TRUE_COLOR
        })
        .ok_or(CaptureError::UnsupportedImage(
            "X11 capture requires a TrueColor root visual",
        ))?;
    let masks = [visual.red_mask, visual.green_mask, visual.blue_mask];
    if masks[0] & masks[1] != 0
        || masks[0] & masks[2] != 0
        || masks[1] & masks[2] != 0
        || masks.iter().any(|&mask| {
            mask == 0 || mask.count_ones() != (mask >> mask.trailing_zeros()).trailing_ones()
        })
    {
        return Err(CaptureError::UnsupportedImage(
            "X11 root visual has unsupported color masks",
        ));
    }
    Ok(masks)
}

fn channel(pixel: u32, mask: u32) -> u8 {
    let shift = mask.trailing_zeros();
    let maximum = u64::from(mask >> shift);
    let value = u64::from((pixel & mask) >> shift);
    ((value * 255 + maximum / 2) / maximum) as u8
}

fn connect(deadline: Instant) -> Result<(RustConnection, usize), CaptureError> {
    remaining(deadline)?;
    let connection = x11rb::connect(None).map_err(|err| native("connect to X11", err))?;
    remaining(deadline)?;
    if connection
        .0
        .extension_information("XWAYLAND")
        .map_err(|err| native("check X11 server extensions", err))?
        .is_some()
    {
        return Err(CaptureError::CaptureUnavailable(
            "X11 capture requires a native X11 session",
        ));
    }
    remaining(deadline)?;
    Ok(connection)
}

pub(super) fn probe(deadline: Instant) -> Result<(), CaptureError> {
    let (conn, index) = connect(deadline)?;
    let screen = &conn.setup().roots[index];
    root_visual(screen)?;
    primary(&conn, screen, deadline)?;
    Ok(())
}

pub(super) fn capture(deadline: Instant) -> Result<CapturedFrame, CaptureError> {
    let (conn, index) = connect(deadline)?;
    let screen = &conn.setup().roots[index];
    let masks = root_visual(screen)?;
    let monitor = primary(&conn, screen, deadline)?;
    let (image, visual) = Image::get(
        &conn,
        screen.root,
        monitor.x,
        monitor.y,
        monitor.width,
        monitor.height,
    )
    .map_err(|err| native("read X11 root pixels", err))?;
    remaining(deadline)?;
    if visual != screen.root_visual {
        return Err(CaptureError::UnsupportedImage(
            "X11 image visual differs from the root visual",
        ));
    }
    let (width, height) = (u32::from(monitor.width), u32::from(monitor.height));
    let mut rgb = pixels::buffer(pixels::pixel_count(width, height)? * 3)?;
    for y in 0..monitor.height {
        for x in 0..monitor.width {
            let pixel = image.get_pixel(x, y);
            rgb.extend(masks.map(|mask| channel(pixel, mask)));
        }
    }
    pixels::encode_rgb(width, height, &rgb, Some(monitor.bounds()))
}

#[cfg(test)]
mod tests {
    use super::channel;

    #[test]
    fn scales_rgb565_and_rgb888_channels() {
        assert_eq!(channel(0xf800, 0xf800), 255);
        assert_eq!(channel(0x0400, 0x07e0), 130);
        assert_eq!(channel(0x0000, 0x001f), 0);
        assert_eq!(channel(0x12_34_56, 0x00_ff_00), 0x34);
    }
}
