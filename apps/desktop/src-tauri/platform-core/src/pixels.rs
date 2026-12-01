use crate::{CaptureError, CapturedFrame, PhysicalBounds, native};

// Bound decoded allocations before asking an OS or PNG decoder for pixel data.
const MAX_PIXELS: usize = 40_000_000;

pub(crate) fn pixel_count(width: u32, height: u32) -> Result<usize, CaptureError> {
    if width == 0 || height == 0 {
        return Err(CaptureError::FrameUnavailable);
    }
    (width as usize)
        .checked_mul(height as usize)
        .filter(|&pixels| pixels <= MAX_PIXELS)
        .ok_or(CaptureError::FrameTooLarge)
}

pub(crate) fn buffer(capacity: usize) -> Result<Vec<u8>, CaptureError> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(capacity)
        .map_err(|_| CaptureError::FrameTooLarge)?;
    Ok(bytes)
}

pub(crate) fn encode_rgb(
    width: u32,
    height: u32,
    rgb: &[u8],
    source_bounds: Option<PhysicalBounds>,
) -> Result<CapturedFrame, CaptureError> {
    if rgb.len() != pixel_count(width, height)? * 3 {
        return Err(CaptureError::FrameUnavailable);
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder
        .write_header()
        .map_err(|err| native("write PNG header", err))?;
    writer
        .write_image_data(rgb)
        .map_err(|err| native("encode PNG", err))?;
    writer.finish().map_err(|err| native("finish PNG", err))?;
    Ok(CapturedFrame {
        png: bytes,
        width,
        height,
        source_bounds,
    })
}

/// Byte order of a single packed pixel, independent of host endianness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackedSdrLayout {
    Rgb,
    Bgr,
    /// RGB followed by an unused byte of any value.
    Rgbx,
    /// BGR followed by an unused byte of any value.
    Bgrx,
    /// RGB followed by alpha, which must be 255 in every pixel.
    Rgba,
    /// BGR followed by alpha, which must be 255 in every pixel.
    Bgra,
    /// Any other layout, including unknown, planar, or higher-bit-depth formats.
    Unsupported,
}

/// Color classification supplied by the caller from the source or negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackedSdrColor {
    /// Confirmed sRGB SDR samples.
    Srgb,
    /// Full-range SDR with BT.709 primaries and a pure gamma 2.2 transfer.
    Gamma22,
    /// Color encoding could not be established.
    Unverified,
    /// Known color encoding that requires conversion, such as HDR or non-sRGB.
    Unsupported,
}

/// Encode an already accessible, single-plane packed frame as an opaque sRGB PNG.
///
/// `data` starts at the first pixel. Rows run top to bottom, with a positive
/// `stride` in bytes between row starts. Row padding and trailing bytes are
/// ignored, and only pixel bytes are required on the last row. The caller must
/// validate native buffer offsets and sizes before slicing, and apply any crop
/// or transform before passing the resulting view. Full-range gamma 2.2 SDR
/// with BT.709 primaries is converted to sRGB. The result has no desktop bounds.
pub fn encode_packed_sdr(
    width: u32,
    height: u32,
    stride: usize,
    layout: PackedSdrLayout,
    color: PackedSdrColor,
    data: &[u8],
) -> Result<CapturedFrame, CaptureError> {
    use PackedSdrLayout::*;

    let count = pixel_count(width, height)?;
    let gamma22 = match color {
        PackedSdrColor::Srgb => false,
        PackedSdrColor::Gamma22 => true,
        PackedSdrColor::Unverified | PackedSdrColor::Unsupported => {
            return Err(CaptureError::UnsupportedImage(
                "Packed capture requires a supported SDR color encoding",
            ));
        }
    };
    let (bytes_per_pixel, swap_red_blue, has_alpha) = match layout {
        Rgb => (3, false, false),
        Bgr => (3, true, false),
        Rgbx => (4, false, false),
        Bgrx => (4, true, false),
        Rgba => (4, false, true),
        Bgra => (4, true, true),
        Unsupported => {
            return Err(CaptureError::UnsupportedImage(
                "Unsupported packed capture pixel layout",
            ));
        }
    };

    let row_bytes = width as usize * bytes_per_pixel;
    if stride < row_bytes {
        return Err(CaptureError::FrameUnavailable);
    }
    let required = stride
        .checked_mul(height as usize - 1)
        .and_then(|last_row| last_row.checked_add(row_bytes))
        .ok_or(CaptureError::FrameTooLarge)?;
    let data = data.get(..required).ok_or(CaptureError::FrameUnavailable)?;
    if !gamma22 && layout == Rgb && stride == row_bytes {
        return encode_rgb(width, height, data, None);
    }

    let transfer = gamma22.then(|| {
        std::array::from_fn::<_, 256, _>(|value| {
            let linear = (value as f64 / 255.0).powf(2.2);
            let srgb = if linear <= 0.0031308 {
                12.92 * linear
            } else {
                1.055 * linear.powf(1.0 / 2.4) - 0.055
            };
            (srgb * 255.0).round() as u8
        })
    });
    let mut rgb = buffer(count * 3)?;
    for row in data.chunks(stride) {
        for pixel in row[..row_bytes].chunks_exact(bytes_per_pixel) {
            if has_alpha && pixel[3] != 255 {
                return Err(CaptureError::UnsupportedImage(
                    "Packed capture contains transparency",
                ));
            }
            let mut channels = [pixel[0], pixel[1], pixel[2]];
            if swap_red_blue {
                channels.swap(0, 2);
            }
            if let Some(transfer) = &transfer {
                channels = channels.map(|value| transfer[value as usize]);
            }
            rgb.extend_from_slice(&channels);
        }
    }
    encode_rgb(width, height, &rgb, None)
}

#[cfg(any(test, target_os = "linux"))]
pub(crate) fn portal_png(
    reader: impl std::io::BufRead + std::io::Seek,
) -> Result<CapturedFrame, CaptureError> {
    use png::{BitDepth, ColorType, Decoder, Transformations};

    let mut decoder = Decoder::new_with_limits(
        reader,
        png::Limits {
            bytes: 32 * 1024 * 1024,
        },
    );
    decoder.set_transformations(Transformations::EXPAND);
    let mut reader = decoder
        .read_info()
        .map_err(|err| native("read portal PNG header", err))?;
    let info = reader.info();
    let (width, height) = info.size();
    let pixels = pixel_count(width, height)?;
    if info.animation_control.is_some() || info.bit_depth == BitDepth::Sixteen {
        return Err(CaptureError::UnsupportedImage(
            "Portal capture must be a static SDR PNG with at most 8 bits per channel",
        ));
    }
    if info.icc_profile.is_some()
        || info.coding_independent_code_points.is_some()
        || info.mastering_display_color_volume.is_some()
        || info.content_light_level.is_some()
        || (info.srgb.is_none() && (info.gama_chunk.is_some() || info.chrm_chunk.is_some()))
    {
        return Err(CaptureError::UnsupportedImage(
            "Portal PNG has a color profile this adapter cannot convert to sRGB",
        ));
    }
    let size = reader
        .output_buffer_size()
        .filter(|&len| len <= pixels * 4)
        .ok_or(CaptureError::FrameTooLarge)?;
    let mut decoded = buffer(size)?;
    decoded.resize(size, 0);
    let frame = reader
        .next_frame(&mut decoded)
        .map_err(|err| native("decode portal PNG", err))?;
    reader
        .finish()
        .map_err(|err| native("validate portal PNG", err))?;
    if frame.bit_depth != BitDepth::Eight || frame.buffer_size() != size {
        return Err(CaptureError::UnsupportedImage(
            "Portal PNG did not decode to an 8-bit image",
        ));
    }
    if frame.color_type == ColorType::Rgb {
        return encode_rgb(width, height, &decoded, None);
    }
    let mut rgb = buffer(pixels * 3)?;
    for pixel in decoded.chunks_exact(frame.color_type.samples()) {
        match pixel {
            [gray] | [gray, 255] => rgb.extend_from_slice(&[*gray; 3]),
            [r, g, b, 255] => rgb.extend_from_slice(&[*r, *g, *b]),
            _ => {
                return Err(CaptureError::UnsupportedImage(
                    "Portal PNG contains transparency",
                ));
            }
        }
    }
    encode_rgb(width, height, &rgb, None)
}
