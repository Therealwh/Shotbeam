use std::{
    fs::OpenOptions,
    io::Write,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use tauri::{Manager, WebviewWindow, async_runtime};
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::IDataObject,
            Ole::{DROPEFFECT_COPY, IDropSource, OleInitialize, OleUninitialize},
        },
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            Shell::{
                BHID_DataObject, IDataObjectAsyncCapability, IShellItem, IShellItemArray,
                SHCreateItemFromParsingName, SHCreateShellItemArrayFromShellItem, SHDoDragDrop,
            },
            WindowsAndMessaging::{GetSystemMetrics, IsWindowVisible, SM_SWAPBUTTON},
        },
    },
    core::{Interface, PCWSTR},
};

use crate::{
    exports::read_capture_png,
    shelf::{ShelfError, check},
};

const FILE_NAME: &str = "Shotbeam.png";
static DRAG_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct DragGuard;

impl DragGuard {
    fn acquire() -> Result<Self, ShelfError> {
        DRAG_IN_PROGRESS
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| ShelfError::DragFailed)
    }
}

impl Drop for DragGuard {
    fn drop(&mut self) {
        DRAG_IN_PROGRESS.store(false, Ordering::Release);
    }
}

#[tauri::command]
pub(crate) async fn quick_shelf_drag(window: WebviewWindow, id: String) -> Result<(), ShelfError> {
    check(&window, &id)?;
    let guard = DragGuard::acquire()?;
    let app = window.app_handle().clone();
    let capture_id = id.clone();
    let staged = async_runtime::spawn_blocking(move || {
        let bytes = read_capture_png(&app, &capture_id).map_err(|_| ShelfError::DragFailed)?;
        StagedPng::new(&bytes).map_err(|error| {
            eprintln!("Could not stage Quick Shelf PNG: {}", error.kind());
            ShelfError::DragFailed
        })
    })
    .await
    .map_err(|_| ShelfError::DragFailed)??;

    let (send, mut receive) = async_runtime::channel(1);
    window
        .app_handle()
        .clone()
        .run_on_main_thread(move || {
            let result = check(&window, &id).and_then(|()| drag(&window, &staged.path));
            drop(staged);
            drop(guard);
            let _ = send.try_send(result);
        })
        .map_err(|_| ShelfError::DragFailed)?;
    receive.recv().await.ok_or(ShelfError::DragFailed)?
}

struct StagedPng {
    path: PathBuf,
    _directory: tempfile::TempDir,
}

impl StagedPng {
    fn new(bytes: &[u8]) -> std::io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix("shotbeam-drag-")
            .tempdir()?;
        let path = directory.path().join(FILE_NAME);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?
            .write_all(bytes)?;
        Ok(Self {
            path,
            _directory: directory,
        })
    }
}

fn drag(window: &WebviewWindow, path: &Path) -> Result<(), ShelfError> {
    let hwnd = window.hwnd().map_err(|_| ShelfError::DragFailed)?;
    // Staging can outlast a short gesture. Treat a released button as cancellation.
    if !gesture_active(hwnd) {
        return Ok(());
    }
    drag_copy(hwnd, path).map_err(|error| {
        eprintln!(
            "Could not start Quick Shelf file drag: {:#x}",
            error.code().0
        );
        ShelfError::DragFailed
    })
}

fn gesture_active(hwnd: HWND) -> bool {
    // Windows reports the physical button state, so respect the swapped-button setting.
    unsafe {
        let primary = if GetSystemMetrics(SM_SWAPBUTTON) == 0 {
            VK_LBUTTON
        } else {
            VK_RBUTTON
        };
        IsWindowVisible(hwnd).as_bool() && GetAsyncKeyState(i32::from(primary.0)) < 0
    }
}

struct Ole;

impl Drop for Ole {
    fn drop(&mut self) {
        // The OLE reference is acquired and released on the same UI thread.
        unsafe { OleUninitialize() }
    }
}

fn drag_copy(hwnd: HWND, path: &Path) -> windows::core::Result<()> {
    // The UI thread is an STA. A null drop source uses the system implementation.
    unsafe { OleInitialize(None)? };
    let _ole = Ole;
    let data = shell_data_object(path)?;
    if gesture_active(hwnd) {
        unsafe { SHDoDragDrop(Some(hwnd), &data, None::<&IDropSource>, DROPEFFECT_COPY)? };
    }
    Ok(())
}

// Requires the calling thread to hold an OLE initialization reference.
fn shell_data_object(path: &Path) -> windows::core::Result<IDataObject> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
        let items: IShellItemArray = SHCreateShellItemArrayFromShellItem(&item)?;
        let data: IDataObject = items.BindToHandler(None, &BHID_DataObject)?;
        if let Ok(async_data) = data.cast::<IDataObjectAsyncCapability>() {
            // A drop target must finish reading before we delete the staged PNG.
            async_data.SetAsyncMode(false)?;
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::{
        Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
        Ole::CF_HDROP,
    };

    #[test]
    fn staged_png_is_available_as_a_shell_file_drop_and_then_removed() {
        let png = b"\x89PNG\r\n\x1a\n";
        let staged = StagedPng::new(png).unwrap();
        assert_eq!(std::fs::read(&staged.path).unwrap(), png);
        let path = staged.path.clone();
        {
            unsafe { OleInitialize(None).unwrap() };
            let _ole = Ole;
            let data = shell_data_object(&path).unwrap();
            let format = FORMATETC {
                cfFormat: CF_HDROP.0,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            unsafe { data.QueryGetData(&format).ok().unwrap() };
        }
        drop(staged);
        assert!(!path.exists());
    }
}
