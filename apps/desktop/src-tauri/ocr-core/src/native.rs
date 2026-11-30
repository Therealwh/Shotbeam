use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::{CryptographicBuffer, ICryptographicBufferStatics};
use windows::Storage::Streams::IBuffer;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{Error, HSTRING, Interface, Type, factory};

use crate::{
    MAX_PNG_BYTES, MAX_TEXT_BYTES, MAX_WORD_BYTES, OcrError, OcrResult, OcrWord, WordBudget, image,
    physical_bounds,
};

const TIMEOUT: Duration = Duration::from_secs(15);
const MAX_LANGUAGE_BYTES: usize = 85;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
static WORKER_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn recognize(bytes: &[u8], language: Option<&str>) -> Result<OcrResult, OcrError> {
    if bytes.len() > MAX_PNG_BYTES {
        return Err(OcrError::InputTooLarge);
    }
    if !bytes.starts_with(PNG_SIGNATURE) {
        return Err(OcrError::InvalidPng);
    }
    if language.is_some_and(|tag| {
        tag.is_empty()
            || tag.len() > MAX_LANGUAGE_BYTES
            || !tag
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    }) {
        return Err(OcrError::InvalidLanguageTag);
    }

    // Claim the slot before copying image bytes and keep it until the worker
    // releases its resources, even when the caller times out.
    let slot = WorkerSlot::claim()?;
    let mut png = Vec::new();
    png.try_reserve_exact(bytes.len())
        .map_err(|_| OcrError::AllocationFailed)?;
    png.extend_from_slice(bytes);
    let language = language.map(str::to_owned);
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("shotbeam-ocr".into())
        .spawn(move || {
            let result = recognize_on_worker(&png, language.as_deref());
            drop(png);
            drop(slot);
            let _ = send.send(result);
        })
        .map_err(|_| OcrError::WorkerFailed)?;
    receive.recv_timeout(TIMEOUT).map_err(wait_error)?
}

struct WorkerSlot;

impl WorkerSlot {
    fn claim() -> Result<Self, OcrError> {
        WORKER_ACTIVE
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Self)
            .map_err(|_| OcrError::Busy)
    }
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        WORKER_ACTIVE.store(false, Ordering::Release);
    }
}

fn wait_error(error: mpsc::RecvTimeoutError) -> OcrError {
    match error {
        mpsc::RecvTimeoutError::Timeout => OcrError::Timeout,
        mpsc::RecvTimeoutError::Disconnected => OcrError::WorkerFailed,
    }
}

fn recognize_on_worker(
    png: &[u8],
    requested_language: Option<&str>,
) -> Result<OcrResult, OcrError> {
    let _apartment = Apartment::initialize()?;
    let max_side = OcrEngine::MaxImageDimension().map_err(|error| match error.code().0 as u32 {
        // REGDB_E_CLASSNOTREG and RO_E_METADATA_NAME_NOT_FOUND.
        0x80040154 | 0x8000000F => OcrError::EngineUnavailable,
        _ => native("query image limit", error),
    })?;
    if max_side == 0 {
        return Err(OcrError::EngineUnavailable);
    }
    let engine = create_recognizer(requested_language)?;
    let language = engine
        .RecognizerLanguage()
        .and_then(|language| language.LanguageTag())
        .map_err(|error| native("query recognizer language", error))?;
    let language = bounded_text(&language, MAX_LANGUAGE_BYTES)?;
    let image::GrayImage {
        source,
        working,
        pixels,
    } = image::decode(png, max_side)?;
    let bitmap = gray_bitmap(working, &pixels)?;
    drop(pixels);

    let result = engine
        .RecognizeAsync(&bitmap)
        .and_then(|operation| operation.join())
        .map_err(|error| native("recognize", error))?;
    let angle = match result.TextAngle() {
        Ok(angle) => angle
            .Value()
            .map_err(|error| native("get text angle", error))?,
        // A successful HRESULT plus a null IReference becomes an empty error
        // in windows-rs. Windows uses null when it cannot detect a text angle.
        Err(error) if error.code().0 == 0 => 0.0,
        Err(error) => return Err(native("get text angle", error)),
    };
    let text = result
        .Text()
        .map_err(|error| native("get result text", error))?;
    let text = bounded_text(&text, MAX_TEXT_BYTES)?;
    let native_lines = result.Lines().map_err(|error| native("get lines", error))?;
    let line_count = native_lines
        .Size()
        .map_err(|error| native("count lines", error))?;
    WordBudget::check_lines(line_count as usize)?;
    let mut budget = WordBudget::default();
    let mut lines = Vec::with_capacity(line_count as usize);
    for index in 0..line_count {
        let words = native_lines
            .GetAt(index)
            .and_then(|line| line.Words())
            .map_err(|error| native("get words", error))?;
        let word_count = words.Size().map_err(|error| native("count words", error))?;
        budget.add_words(word_count as usize)?;
        let mut line = Vec::with_capacity(word_count as usize);
        let mut line_bytes = 0;
        for index in 0..word_count {
            let word = words
                .GetAt(index)
                .map_err(|error| native("get word", error))?;
            let text = word
                .Text()
                .map_err(|error| native("get word text", error))?;
            let text = bounded_text(&text, MAX_WORD_BYTES)?;
            budget.add_word_text(text.len())?;
            if text.trim().is_empty() {
                continue;
            }
            line_bytes += text.len() + usize::from(!line.is_empty());
            WordBudget::check_line_bytes(line_bytes)?;
            let rect = word
                .BoundingRect()
                .map_err(|error| native("get word rectangle", error))?;
            let bounds = physical_bounds(
                [rect.X, rect.Y, rect.Width, rect.Height].map(f64::from),
                working,
                source,
                angle,
            )?;
            line.push(OcrWord { text, bounds });
        }
        lines.push(line);
    }
    Ok(OcrResult {
        dimensions: source,
        language,
        text,
        lines,
    })
}

fn gray_bitmap((width, height): (u32, u32), pixels: &[u8]) -> Result<SoftwareBitmap, OcrError> {
    // On Windows 10, reusing this cached factory across WinRT worker
    // lifetimes can crash. Acquire the factory in the current apartment.
    let factory = factory::<CryptographicBuffer, ICryptographicBufferStatics>()
        .map_err(|error| native("activate bitmap buffer factory", error))?;
    let length = u32::try_from(pixels.len()).map_err(|_| OcrError::InputTooLarge)?;
    let mut raw = std::ptr::null_mut();
    // SAFETY: The factory lives in the current apartment, the slice is valid
    // for the advertised length, and the ABI writes an owned IBuffer to raw.
    let buffer: IBuffer = unsafe {
        (factory.vtable().CreateFromByteArray)(factory.as_raw(), length, pixels.as_ptr(), &mut raw)
            .ok()
            .and_then(|()| Type::from_abi(raw))
    }
    .map_err(|error| native("create bitmap buffer", error))?;
    SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Gray8,
        width as i32,
        height as i32,
    )
    .map_err(|error| native("create bitmap", error))
}

fn bounded_text(text: &HSTRING, limit: usize) -> Result<String, OcrError> {
    // UTF-8 is never shorter than its input's UTF-16 code-unit count. Check
    // the exact output width before allocating a Rust string.
    if text.len() > limit {
        return Err(OcrError::ResultLimitExceeded);
    }
    let bytes = char::decode_utf16(text.iter().copied())
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER).len_utf8())
        .sum::<usize>();
    if bytes > limit {
        return Err(OcrError::ResultLimitExceeded);
    }
    Ok(text.to_string_lossy())
}

fn create_recognizer(language: Option<&str>) -> Result<OcrEngine, OcrError> {
    let recognizer = if let Some(tag) = language {
        let tag = HSTRING::from(tag);
        if !Language::IsWellFormed(&tag).map_err(|error| native("validate language", error))? {
            return Err(OcrError::InvalidLanguageTag);
        }
        let language =
            Language::CreateLanguage(&tag).map_err(|error| native("create language", error))?;
        if !OcrEngine::IsLanguageSupported(&language)
            .map_err(|error| native("check OCR language", error))?
        {
            return Err(OcrError::LanguageUnavailable);
        }
        OcrEngine::TryCreateFromLanguage(&language)
    } else {
        OcrEngine::TryCreateFromUserProfileLanguages()
    };
    recognizer.map_err(|error| {
        if error.code().0 == 0 {
            OcrError::LanguageUnavailable
        } else {
            native("create recognizer", error)
        }
    })
}

fn native(operation: &'static str, error: Error) -> OcrError {
    OcrError::Windows {
        operation,
        code: error.code().0,
    }
}

struct Apartment;

impl Apartment {
    fn initialize() -> Result<Self, OcrError> {
        // SAFETY: The guard lives and balances initialization on this worker.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
            .map_err(|error| native("initialize WinRT", error))?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: WinRT resources have been dropped on this same thread.
        unsafe { RoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Storage::Streams::Buffer;
    use windows::core::Array;

    #[test]
    fn active_worker_rejects_a_second_request_and_releases_slot_on_drop() {
        let slot = WorkerSlot::claim().unwrap();
        assert_eq!(recognize(PNG_SIGNATURE, None).err(), Some(OcrError::Busy));
        drop(slot);
        assert!(WorkerSlot::claim().is_ok());
    }

    #[test]
    fn malformed_or_oversized_language_tags_fail_before_native_work() {
        for tag in ["", "en_US", "en\0US", &"x".repeat(MAX_LANGUAGE_BYTES + 1)] {
            assert_eq!(
                recognize(PNG_SIGNATURE, Some(tag)).err(),
                Some(OcrError::InvalidLanguageTag)
            );
        }
    }

    #[test]
    fn odd_width_grayscale_bitmap_preserves_pixels_across_rows() {
        let _apartment = Apartment::initialize().unwrap();
        let pixels = [1, 2, 3, 4, 5, 6];
        let bitmap = gray_bitmap((3, 2), &pixels).unwrap();
        assert_eq!(
            (bitmap.PixelWidth().unwrap(), bitmap.PixelHeight().unwrap()),
            (3, 2)
        );
        let buffer = Buffer::Create(6).unwrap();
        bitmap.CopyToBuffer(&buffer).unwrap();
        let mut copied = Array::new();
        CryptographicBuffer::CopyToByteArray(&buffer, &mut copied).unwrap();
        assert_eq!(&*copied, &pixels);
    }

    #[test]
    fn utf16_conversion_caps_utf8_size_and_replaces_invalid_units() {
        let text = HSTRING::from_wide(&[0x03bb, 0xd800]);
        assert_eq!(bounded_text(&text, 4), Err(OcrError::ResultLimitExceeded));
        assert_eq!(bounded_text(&text, 5).as_deref(), Ok("λ�"));
    }
}
