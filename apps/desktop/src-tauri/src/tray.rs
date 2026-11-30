#[cfg(any(windows, target_os = "macos"))]
use shotbeam_storage_core::Language;
use tauri::{AppHandle, Manager};
#[cfg(any(windows, target_os = "macos"))]
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

#[cfg(any(windows, target_os = "macos"))]
struct Items {
    open: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn build(app: &AppHandle, language: Language) -> tauri::Result<()> {
    let (open_label, quit_label) = labels(language);
    let open = MenuItem::with_id(app, "open", open_label, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", quit_label, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let icon = app.default_window_icon().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Shotbeam tray icon is missing",
        )
    })?;
    let tray = TrayIconBuilder::with_id("shotbeam")
        .icon(icon.clone())
        .tooltip("Shotbeam")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                show(tray.app_handle());
            }
        });
    let _icon = tray.build(app)?;
    #[cfg(windows)]
    // Building the icon can succeed before Explorer accepts it. Updating the
    // tooltip asks the shell to modify the existing icon and reports failure.
    if let Err(error) = _icon.set_tooltip(Some("Shotbeam")) {
        app.remove_tray_by_id("shotbeam");
        return Err(error);
    }
    app.manage(Items { open, quit });
    Ok(())
}

pub(crate) fn is_available(app: &AppHandle) -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    return app.tray_by_id("shotbeam").is_some();
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = app;
        false
    }
}

pub(crate) fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn set_language(app: &AppHandle, language: Language) {
    if let Some(items) = app.try_state::<Items>() {
        let (open, quit) = labels(language);
        let _ = items.open.set_text(open);
        let _ = items.quit.set_text(quit);
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn labels(language: Language) -> (&'static str, &'static str) {
    match language {
        Language::En => ("Open Shotbeam", "Quit Shotbeam"),
        Language::Ru => ("Открыть Shotbeam", "Выйти из Shotbeam"),
    }
}
