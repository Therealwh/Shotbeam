mod capture;
mod cloud;
mod desktop;
mod exports;
mod game;
mod hotkeys;
#[cfg(windows)]
mod launch_at_sign_in;
mod library;
mod ocr;
mod publication_history;
#[cfg(windows)]
mod region;
#[cfg(windows)]
mod rewind;
mod shelf;
#[cfg(windows)]
mod shelf_drag;
mod tray;
mod updates;
#[cfg(windows)]
mod windows_actions;

use shotbeam_storage_core::Storage;
use tauri::Manager;
#[cfg(any(windows, target_os = "macos"))]
use tauri::WindowEvent;

pub fn run() {
    let builder =
        tauri::Builder::default().plugin(tauri_plugin_single_instance::init(|app, _, _| {
            tray::show(app)
        }));
    let builder = if updates::enabled() {
        builder.plugin(tauri_plugin_updater::Builder::new().build())
    } else {
        builder
    };
    hotkeys::configure(builder)
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_opener::Builder::new()
                .open_js_links_on_click(false)
                .build(),
        )
        .setup(|app| {
            let storage = Storage::open(app.path().app_local_data_dir()?)?;
            #[cfg(any(windows, target_os = "macos"))]
            let settings = storage.get_settings().unwrap_or_else(|error| {
                eprintln!("Could not read startup settings: {error}");
                Default::default()
            });
            app.manage(desktop::Desktop::new(storage));
            app.manage(cloud::Clients::default());
            app.manage(shelf::QuickShelf::default());
            #[cfg(windows)]
            app.manage(rewind::Rewind::default());
            if let Err(error) = game::initialize(app.handle()) {
                eprintln!("Game tracking unavailable: {error}");
            }
            #[cfg(any(windows, target_os = "macos"))]
            let start_hidden = {
                if let Err(error) = tray::build(app.handle(), settings.language) {
                    eprintln!("System tray unavailable: {error}");
                }
                hotkeys::initialize(app.handle().clone());
                settings.start_in_tray && tray::is_available(app.handle())
            };
            #[cfg(not(any(windows, target_os = "macos")))]
            let start_hidden = false;
            if !start_hidden && let Some(window) = app.get_webview_window("main") {
                window.show()?;
            }
            Ok(())
        })
        .on_window_event(|_window, _event| {
            #[cfg(any(windows, target_os = "macos"))]
            if _window.label() == "main"
                && let WindowEvent::CloseRequested { api, .. } = _event
                && tray::is_available(_window.app_handle())
                && _window.hide().is_ok()
            {
                api.prevent_close();
            }
        })
        .invoke_handler(tauri::generate_handler![
            desktop::app_status,
            updates::update_status,
            updates::update_check,
            updates::update_install,
            shelf::quick_shelf_get,
            shelf::quick_shelf_preview,
            shelf::quick_shelf_ready,
            shelf::quick_shelf_open,
            shelf::quick_shelf_copy,
            shelf::quick_shelf_save,
            shelf::quick_shelf_open_folder,
            #[cfg(windows)]
            shelf_drag::quick_shelf_drag,
            shelf::quick_shelf_dismiss,
            shelf::quick_shelf_delete,
            game::game_status,
            game::game_set_tracking,
            ocr::recognize_capture,
            ocr::copy_ocr_text,
            library::save_ocr_text,
            library::search_ocr,
            library::clear_ocr_text,
            #[cfg(windows)]
            rewind::rewind_start,
            #[cfg(windows)]
            rewind::rewind_stop,
            #[cfg(windows)]
            rewind::rewind_status,
            #[cfg(windows)]
            rewind::rewind_save,
            #[cfg(windows)]
            rewind::rewind_save_video,
            #[cfg(windows)]
            rewind::rewind_indicator_ready,
            cloud::cloud_probe,
            cloud::cloud_sign_in,
            cloud::cloud_sign_out,
            cloud::cloud_upload,
            cloud::cloud_cancel_upload,
            cloud::cloud_copy_share_link,
            cloud::cloud_share,
            cloud::cloud_share_comparison,
            cloud::cloud_revoke,
            cloud::cloud_publication_history,
            cloud::local_published_capture_ids,
            desktop::capture_screen,
            #[cfg(target_os = "linux")]
            desktop::capture_wayland_screencast,
            desktop::list_captures,
            desktop::read_capture,
            desktop::get_settings,
            desktop::update_settings,
            #[cfg(windows)]
            launch_at_sign_in::get_launch_at_sign_in,
            #[cfg(windows)]
            launch_at_sign_in::set_launch_at_sign_in,
            hotkeys::update_hotkey,
            #[cfg(target_os = "linux")]
            hotkeys::set_wayland_capture_shortcut,
            exports::save_native_export,
            exports::copy_capture,
            exports::copy_export,
            exports::save_edited_capture,
            library::list_library,
            library::open_library_folder,
            library::list_recent_library_actions,
            library::read_capture_project,
            library::save_capture_project,
            library::update_capture_metadata,
            library::remove_capture,
            library::list_collections,
            library::create_collection,
            library::delete_collection,
            library::apply_capture_batch,
            #[cfg(windows)]
            region::start_region,
            #[cfg(windows)]
            region::region_info,
            #[cfg(windows)]
            region::region_frame,
            #[cfg(windows)]
            region::region_ready,
            #[cfg(windows)]
            region::commit_region,
            #[cfg(windows)]
            region::cancel_region,
            #[cfg(windows)]
            region::repeat_region,
            #[cfg(windows)]
            windows_actions::capture_monitors,
            #[cfg(windows)]
            windows_actions::capture_windows_source,
            #[cfg(windows)]
            windows_actions::capture_dxgi_display,
            #[cfg(windows)]
            windows_actions::pick_windows_source,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Shotbeam")
        .run(|app, event| {
            #[cfg(windows)]
            rewind::on_run_event(app, &event);
            if matches!(event, tauri::RunEvent::Exit) {
                #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
                hotkeys::shutdown(app);
                game::shutdown(app);
            }
        });
}
