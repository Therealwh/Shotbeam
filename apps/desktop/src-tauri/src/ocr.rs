use shotbeam_ocr_core::{OcrError, PixelRect, SensitiveKind, recognize_png, suggest_opaque_masks};
use tauri::{AppHandle, Manager};

use crate::desktop::Desktop;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum OcrCommandError {
    ConsentRequired,
    UnsupportedPlatform,
    LanguageUnavailable,
    ImageTooLarge,
    CaptureUnavailable,
    Busy,
    Timeout,
    RecognitionFailed,
    ClipboardFailed,
}

impl From<OcrError> for OcrCommandError {
    fn from(error: OcrError) -> Self {
        match error {
            OcrError::UnsupportedPlatform => Self::UnsupportedPlatform,
            OcrError::LanguageUnavailable | OcrError::InvalidLanguageTag => {
                Self::LanguageUnavailable
            }
            OcrError::InputTooLarge => Self::ImageTooLarge,
            OcrError::Busy => Self::Busy,
            OcrError::Timeout => Self::Timeout,
            _ => Self::RecognitionFailed,
        }
    }
}

#[derive(serde::Serialize)]
pub(crate) struct CaptureRecognition {
    width: u32,
    height: u32,
    language: String,
    text: String,
    suggestions: Vec<Suggestion>,
}

#[derive(serde::Serialize)]
struct Suggestion {
    kind: &'static str,
    bounds: Bounds,
}

#[derive(serde::Serialize)]
struct Bounds {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

impl From<PixelRect> for Bounds {
    fn from(rect: PixelRect) -> Self {
        Self {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }
}

#[tauri::command]
pub(crate) async fn copy_ocr_text(app: AppHandle, text: String) -> Result<(), OcrCommandError> {
    if text.is_empty() || text.len() > shotbeam_ocr_core::MAX_TEXT_BYTES || text.contains('\0') {
        return Err(OcrCommandError::ClipboardFailed);
    }
    tauri::async_runtime::spawn_blocking(move || crate::exports::write_clipboard_text(&app, text))
        .await
        .map_err(|_| OcrCommandError::ClipboardFailed)?
        .map_err(|_| OcrCommandError::ClipboardFailed)
}

fn kind_label(kind: SensitiveKind) -> &'static str {
    match kind {
        SensitiveKind::Password => "password",
        SensitiveKind::PaymentCard => "paymentCard",
        SensitiveKind::Email => "email",
        SensitiveKind::IpAddress => "ipAddress",
        SensitiveKind::Phone => "phone",
        SensitiveKind::Identifier => "identifier",
        _ => "other",
    }
}

#[tauri::command]
pub(crate) async fn recognize_capture(
    app: AppHandle,
    id: String,
    consent: bool,
    language: Option<String>,
) -> Result<CaptureRecognition, OcrCommandError> {
    if !consent {
        return Err(OcrCommandError::ConsentRequired);
    }
    if !cfg!(windows) {
        return Err(OcrCommandError::UnsupportedPlatform);
    }

    tauri::async_runtime::spawn_blocking(move || {
        let png = app
            .state::<Desktop>()
            .storage
            .read_image(&id)
            .map_err(|_| OcrCommandError::CaptureUnavailable)?;
        let result = recognize_png(&png, language.as_deref())?;
        let suggestions = suggest_opaque_masks(&result)?
            .into_iter()
            .map(|suggestion| Suggestion {
                kind: kind_label(suggestion.kind),
                bounds: suggestion.bounds.into(),
            })
            .collect();
        let (width, height) = result.dimensions();
        Ok(CaptureRecognition {
            width,
            height,
            language: result.language().to_owned(),
            text: result.text().to_owned(),
            suggestions,
        })
    })
    .await
    .map_err(|_| OcrCommandError::RecognitionFailed)?
}
