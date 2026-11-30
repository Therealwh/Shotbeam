use shotbeam_storage_core::{
    CaptureBatchAction, CaptureCollection, CaptureMetadata, LibraryAction, LibraryCapture,
};
use tauri::{AppHandle, Emitter, Manager};

use crate::desktop::{Desktop, ErrorCode, storage_error};

#[tauri::command]
pub(crate) async fn list_library(app: AppHandle) -> Result<Vec<LibraryCapture>, ErrorCode> {
    blocking(app, |desktop| desktop.storage.list_library()).await
}

#[tauri::command]
pub(crate) async fn open_library_folder(window: tauri::WebviewWindow) -> Result<(), ErrorCode> {
    if window.label() != "main" {
        return Err(ErrorCode::StorageFailed);
    }
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        use tauri_plugin_opener::OpenerExt;

        let folder = app
            .path()
            .app_local_data_dir()
            .map_err(|_| ErrorCode::StorageFailed)?
            .join("shotbeam-storage")
            .join("images");
        if !folder.is_dir() {
            return Err(ErrorCode::StorageFailed);
        }
        app.opener()
            .open_path(
                folder.to_str().ok_or(ErrorCode::StorageFailed)?,
                None::<&str>,
            )
            .map_err(|_| ErrorCode::StorageFailed)
    })
    .await
    .map_err(|_| ErrorCode::StorageFailed)?
}

#[tauri::command]
pub(crate) async fn list_recent_library_actions(
    app: AppHandle,
) -> Result<Vec<LibraryAction>, ErrorCode> {
    blocking(app, |desktop| desktop.storage.list_recent_library_actions()).await
}

#[tauri::command]
pub(crate) async fn read_capture_project(
    app: AppHandle,
    id: String,
) -> Result<Option<String>, ErrorCode> {
    blocking(app, move |desktop| desktop.storage.read_project(&id)).await
}

#[tauri::command]
pub(crate) async fn save_capture_project(
    app: AppHandle,
    id: String,
    document: String,
) -> Result<(), ErrorCode> {
    mutate_library(app, move |desktop| {
        desktop.storage.save_project(&id, &document)
    })
    .await
}

#[tauri::command]
pub(crate) async fn update_capture_metadata(
    app: AppHandle,
    id: String,
    metadata: CaptureMetadata,
) -> Result<CaptureMetadata, ErrorCode> {
    mutate_library(app, move |desktop| {
        desktop.storage.set_capture_metadata(&id, &metadata)
    })
    .await
}

#[tauri::command]
pub(crate) async fn remove_capture(app: AppHandle, id: String) -> Result<(), ErrorCode> {
    mutate_library(app, move |desktop| desktop.storage.remove_capture(&id)).await
}

#[tauri::command]
pub(crate) async fn list_collections(app: AppHandle) -> Result<Vec<CaptureCollection>, ErrorCode> {
    blocking(app, |desktop| desktop.storage.list_collections()).await
}

#[tauri::command]
pub(crate) async fn create_collection(
    app: AppHandle,
    name: String,
) -> Result<CaptureCollection, ErrorCode> {
    mutate_library(app, move |desktop| desktop.storage.create_collection(&name)).await
}

#[tauri::command]
pub(crate) async fn delete_collection(
    app: AppHandle,
    collection_id: String,
) -> Result<(), ErrorCode> {
    mutate_library(app, move |desktop| {
        desktop.storage.delete_collection(&collection_id)
    })
    .await
}

#[tauri::command]
pub(crate) async fn apply_capture_batch(
    app: AppHandle,
    action: CaptureBatchAction,
) -> Result<(), ErrorCode> {
    mutate_library(app, move |desktop| {
        desktop.storage.apply_capture_batch(&action)
    })
    .await
}

#[tauri::command]
pub(crate) async fn save_ocr_text(
    app: AppHandle,
    id: String,
    text: String,
    consent: bool,
) -> Result<(), ErrorCode> {
    blocking(app, move |desktop| {
        desktop.storage.save_ocr_text(&id, &text, consent)
    })
    .await
}

#[tauri::command]
pub(crate) async fn search_ocr(
    app: AppHandle,
    query: String,
) -> Result<Vec<shotbeam_storage_core::OcrSearchHit>, ErrorCode> {
    blocking(app, move |desktop| desktop.storage.search_ocr(&query)).await
}

#[tauri::command]
pub(crate) async fn clear_ocr_text(app: AppHandle, id: Option<String>) -> Result<(), ErrorCode> {
    blocking(app, move |desktop| {
        desktop.storage.clear_ocr_text(id.as_deref())
    })
    .await
}

async fn mutate_library<T: Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&Desktop) -> Result<T, shotbeam_storage_core::Error> + Send + 'static,
) -> Result<T, ErrorCode> {
    let result = blocking(app.clone(), work).await?;
    let _ = app.emit_to("main", "library-actions-changed", ());
    Ok(result)
}

async fn blocking<T: Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&Desktop) -> Result<T, shotbeam_storage_core::Error> + Send + 'static,
) -> Result<T, ErrorCode> {
    tauri::async_runtime::spawn_blocking(move || {
        work(&app.state::<Desktop>()).map_err(storage_error)
    })
    .await
    .map_err(|_| ErrorCode::StorageFailed)?
}
