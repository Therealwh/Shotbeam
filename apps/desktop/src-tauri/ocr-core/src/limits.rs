use crate::{
    MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE, MAX_LINE_BYTES, MAX_LINES, MAX_TEXT_BYTES, MAX_WORD_BYTES,
    MAX_WORDS, OcrError, PixelRect,
};

pub(crate) fn checked_dimensions(width: u32, height: u32) -> Result<(), OcrError> {
    if width == 0 || height == 0 {
        return Err(OcrError::InvalidDimensions);
    }
    if width > MAX_IMAGE_SIDE
        || height > MAX_IMAGE_SIDE
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(OcrError::InputTooLarge);
    }
    Ok(())
}

pub(crate) fn working_dimensions((width, height): (u32, u32), side: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= side {
        return (width, height);
    }
    let scale = |value| ((u64::from(value) * u64::from(side)) / u64::from(longest)).max(1) as u32;
    (scale(width), scale(height))
}

pub(crate) fn physical_bounds(
    [x, y, width, height]: [f64; 4],
    working: (u32, u32),
    source: (u32, u32),
    angle: f64,
) -> Result<PixelRect, OcrError> {
    let right = x + width;
    let bottom = y + height;
    if ![x, y, right, bottom, angle].into_iter().all(f64::is_finite)
        || width <= 0.0
        || height <= 0.0
    {
        return Err(OcrError::InvalidGeometry);
    }

    // The engine reports deskewed rectangles. Rotate all four corners around
    // its bitmap center before applying the independent source pixel scales.
    let (cx, cy) = (f64::from(working.0) / 2.0, f64::from(working.1) / 2.0);
    let (sin, cos) = angle.rem_euclid(360.0).to_radians().sin_cos();
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (px, py) in [(x, y), (right, y), (x, bottom), (right, bottom)] {
        let rx = (px - cx) * cos - (py - cy) * sin + cx;
        let ry = (px - cx) * sin + (py - cy) * cos + cy;
        min_x = min_x.min(rx);
        min_y = min_y.min(ry);
        max_x = max_x.max(rx);
        max_y = max_y.max(ry);
    }
    let x_scale = f64::from(source.0) / f64::from(working.0);
    let y_scale = f64::from(source.1) / f64::from(working.1);
    let bounds = PixelRect {
        left: (min_x * x_scale).floor().clamp(0.0, f64::from(source.0)) as u32,
        top: (min_y * y_scale).floor().clamp(0.0, f64::from(source.1)) as u32,
        right: (max_x * x_scale).ceil().clamp(0.0, f64::from(source.0)) as u32,
        bottom: (max_y * y_scale).ceil().clamp(0.0, f64::from(source.1)) as u32,
    };
    if bounds.left >= bounds.right || bounds.top >= bounds.bottom {
        return Err(OcrError::InvalidGeometry);
    }
    Ok(bounds)
}

#[derive(Default)]
pub(crate) struct WordBudget {
    words: usize,
    bytes: usize,
}

impl WordBudget {
    pub(crate) fn check_lines(count: usize) -> Result<(), OcrError> {
        check(count, MAX_LINES)
    }

    pub(crate) fn check_line_bytes(count: usize) -> Result<(), OcrError> {
        check(count, MAX_LINE_BYTES)
    }

    pub(crate) fn add_words(&mut self, count: usize) -> Result<(), OcrError> {
        let total = self.words.saturating_add(count);
        check(total, MAX_WORDS)?;
        self.words = total;
        Ok(())
    }

    pub(crate) fn add_word_text(&mut self, bytes: usize) -> Result<(), OcrError> {
        check(bytes, MAX_WORD_BYTES)?;
        let total = self.bytes.saturating_add(bytes);
        check(total, MAX_TEXT_BYTES)?;
        self.bytes = total;
        Ok(())
    }
}

fn check(count: usize, limit: usize) -> Result<(), OcrError> {
    if count > limit {
        return Err(OcrError::ResultLimitExceeded);
    }
    Ok(())
}
