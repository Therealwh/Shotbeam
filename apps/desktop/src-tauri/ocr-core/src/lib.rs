//! Local OCR and review-only privacy suggestions for Shotbeam's in-memory PNGs.
//! Recognized text is sensitive. This crate does not log, persist, or upload it.

use std::fmt;

#[cfg(windows)]
mod image;
#[cfg(any(windows, test))]
mod limits;
#[cfg(windows)]
mod native;
mod privacy;
#[cfg(test)]
mod tests;

#[cfg(any(windows, test))]
use limits::{WordBudget, checked_dimensions, physical_bounds, working_dimensions};
pub use privacy::suggest_opaque_masks;

pub const MAX_PNG_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_IMAGE_SIDE: u32 = 8192;
pub const MAX_IMAGE_PIXELS: u64 = 32 * 1024 * 1024;
pub const MAX_LINES: usize = 4096;
pub const MAX_WORDS: usize = 16_384;
pub const MAX_WORD_BYTES: usize = 512;
/// Maximum UTF-8 bytes in a line's words and their joining spaces.
pub const MAX_LINE_BYTES: usize = 16 * 1024;
/// Applied separately to document text and to the sum of word text lengths.
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
pub const MAX_SUGGESTIONS: usize = 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum OcrError {
    UnsupportedPlatform,
    EngineUnavailable,
    LanguageUnavailable,
    InvalidLanguageTag,
    InputTooLarge,
    InvalidPng,
    AnimatedPng,
    InvalidDimensions,
    AllocationFailed,
    InvalidGeometry,
    ResultLimitExceeded,
    SuggestionLimitExceeded,
    Busy,
    Timeout,
    WorkerFailed,
    Windows { operation: &'static str, code: i32 },
}

impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnsupportedPlatform => "native OCR requires Windows",
            Self::EngineUnavailable => "Windows OCR could not be activated",
            Self::LanguageUnavailable => "no matching Windows OCR language is available",
            Self::InvalidLanguageTag => "invalid OCR language tag",
            Self::InputTooLarge => "image exceeds OCR input limits",
            Self::InvalidPng => "invalid or unsupported PNG",
            Self::AnimatedPng => "OCR requires a still PNG",
            Self::InvalidDimensions => "invalid image dimensions",
            Self::AllocationFailed => "could not allocate OCR image buffer",
            Self::InvalidGeometry => "OCR returned unusable word geometry",
            Self::ResultLimitExceeded => "OCR result exceeds output limits",
            Self::SuggestionLimitExceeded => "privacy suggestions exceed output limits",
            Self::Busy => "another OCR request is in progress",
            Self::Timeout => "Windows OCR did not finish in time",
            Self::WorkerFailed => "OCR worker could not run to completion",
            Self::Windows { operation, code } => {
                return write!(
                    f,
                    "Windows OCR {operation} failed (HRESULT 0x{:08X})",
                    *code as u32
                );
            }
        })
    }
}

impl std::error::Error for OcrError {}

/// Half-open rectangle in physical pixels of the original image, relative to
/// its top-left corner. A capture's desktop origin must be applied separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PixelRect {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

pub struct OcrWord {
    text: String,
    bounds: PixelRect,
}

impl OcrWord {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn bounds(&self) -> PixelRect {
        self.bounds
    }
}

/// Bounded, immutable OCR output. Deliberately omits `Debug` to avoid
/// accidental logging of recognized text.
pub struct OcrResult {
    dimensions: (u32, u32),
    language: String,
    text: String,
    lines: Vec<Vec<OcrWord>>,
}

impl OcrResult {
    pub fn dimensions(&self) -> (u32, u32) {
        self.dimensions
    }

    /// The language Windows actually selected.
    pub fn language(&self) -> &str {
        &self.language
    }

    /// The document text emitted by Windows, including its own separators.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Lines and their words in the order emitted by Windows.
    pub fn lines(&self) -> impl ExactSizeIterator<Item = &[OcrWord]> {
        self.lines.iter().map(Vec::as_slice)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[non_exhaustive]
pub enum SensitiveKind {
    Password,
    PaymentCard,
    Email,
    IpAddress,
    Phone,
    Identifier,
}

/// An opaque rectangle to review. Contains only category and geometry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MaskSuggestion {
    pub kind: SensitiveKind,
    pub bounds: PixelRect,
}

impl MaskSuggestion {
    pub const FILL_RGBA: [u8; 4] = [0, 0, 0, 255];
}

/// Run Windows.Media.Ocr on a single in-memory PNG. `language` is an optional
/// BCP-47 tag resolved by Windows against installed OCR languages. With `None`,
/// Windows selects a recognizer using the user's preferred languages.
///
/// Call off the UI thread. One request can run at a time. The caller's wait is
/// limited to 15 seconds after the worker starts. Windows can keep working past
/// that deadline, during which another request receives [`OcrError::Busy`].
/// Oversized or invalid results fail as a whole. Other platforms return
/// [`OcrError::UnsupportedPlatform`].
pub fn recognize_png(png: &[u8], language: Option<&str>) -> Result<OcrResult, OcrError> {
    #[cfg(windows)]
    {
        native::recognize(png, language)
    }
    #[cfg(not(windows))]
    {
        let _ = (png, language);
        Err(OcrError::UnsupportedPlatform)
    }
}
