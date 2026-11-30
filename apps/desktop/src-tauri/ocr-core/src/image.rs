use std::io::Cursor;

use png::{ColorType, Decoder, Limits, Transformations};

use crate::{OcrError, checked_dimensions, working_dimensions};

pub(crate) struct GrayImage {
    pub source: (u32, u32),
    pub working: (u32, u32),
    pub pixels: Vec<u8>,
}

pub(crate) fn decode(png: &[u8], engine_side: u32) -> Result<GrayImage, OcrError> {
    let mut decoder = Decoder::new_with_limits(
        Cursor::new(png),
        Limits {
            bytes: 16 * 1024 * 1024,
        },
    );
    decoder.set_transformations(Transformations::normalize_to_color8());
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let header = decoder
        .read_header_info()
        .map_err(|_| OcrError::InvalidPng)?;
    let source = (header.width, header.height);
    checked_dimensions(source.0, source.1)?;

    let mut reader = decoder.read_info().map_err(|_| OcrError::InvalidPng)?;
    if reader.info().animation_control.is_some() {
        return Err(OcrError::AnimatedPng);
    }
    let size = reader.output_buffer_size().ok_or(OcrError::InputTooLarge)?;
    let mut decoded = Vec::new();
    decoded
        .try_reserve_exact(size)
        .map_err(|_| OcrError::AllocationFailed)?;
    decoded.resize(size, 0);
    let frame = reader
        .next_frame(&mut decoded)
        .map_err(|_| OcrError::InvalidPng)?;
    reader.finish().map_err(|_| OcrError::InvalidPng)?;
    let working = working_dimensions(source, engine_side);
    if source == working && frame.color_type == ColorType::Grayscale {
        return Ok(GrayImage {
            source,
            working,
            pixels: decoded,
        });
    }

    let samples = frame.color_type.samples();
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(working.0 as usize * working.1 as usize)
        .map_err(|_| OcrError::AllocationFailed)?;
    // Average source cells so thin glyph strokes survive downsampling better
    // than point sampling. Every source pixel contributes to exactly one cell.
    for y in 0..working.1 as usize {
        let y0 = y * source.1 as usize / working.1 as usize;
        let y1 = (y + 1) * source.1 as usize / working.1 as usize;
        for x in 0..working.0 as usize {
            let x0 = x * source.0 as usize / working.0 as usize;
            let x1 = (x + 1) * source.0 as usize / working.0 as usize;
            let mut total = 0u64;
            for row in y0..y1 {
                let offset = row * frame.line_size;
                for pixel in
                    decoded[offset + x0 * samples..offset + x1 * samples].chunks_exact(samples)
                {
                    total += u64::from(luma(pixel, frame.color_type));
                }
            }
            let count = ((x1 - x0) * (y1 - y0)) as u64;
            pixels.push(((total + count / 2) / count) as u8);
        }
    }
    Ok(GrayImage {
        source,
        working,
        pixels,
    })
}

fn luma(pixel: &[u8], color: ColorType) -> u8 {
    let (gray, alpha) = match color {
        ColorType::Grayscale => return pixel[0],
        ColorType::GrayscaleAlpha => (u32::from(pixel[0]), u32::from(pixel[1])),
        ColorType::Rgb | ColorType::Rgba => (
            (54 * u32::from(pixel[0]) + 183 * u32::from(pixel[1]) + 19 * u32::from(pixel[2]) + 128)
                / 256,
            u32::from(*pixel.get(3).unwrap_or(&255)),
        ),
        // EXPAND converts palette indices into RGB or RGBA before this point.
        ColorType::Indexed => unreachable!(),
    };
    ((gray * alpha + 255 * (255 - alpha) + 127) / 255) as u8
}
