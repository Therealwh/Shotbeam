use shotbeam_storage_core::{
    DEFAULT_ACTIVE_MONITOR_HOTKEY, DEFAULT_ACTIVE_WINDOW_HOTKEY, DEFAULT_CAPTURE_HOTKEY, Settings,
};
use tauri::{AppHandle, Emitter, Manager};
#[cfg(any(windows, target_os = "macos"))]
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::desktop::{Desktop, ErrorCode, storage_error};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Action {
    Capture,
    ActiveWindow,
    ActiveMonitor,
    Region,
    OpenEditor,
    OpenRecentCaptures,
    QuickGameScreenshot,
    ToggleGameMode,
    StartReplayBuffer,
    SaveLastReplay,
}

impl Action {
    const ALL: [Self; 10] = [
        Self::Capture,
        Self::ActiveWindow,
        Self::ActiveMonitor,
        Self::Region,
        Self::OpenEditor,
        Self::OpenRecentCaptures,
        Self::QuickGameScreenshot,
        Self::ToggleGameMode,
        Self::StartReplayBuffer,
        Self::SaveLastReplay,
    ];

    fn supported(self) -> bool {
        match self {
            Self::Capture | Self::OpenEditor | Self::OpenRecentCaptures => {
                cfg!(any(windows, target_os = "macos"))
            }
            Self::ActiveWindow
            | Self::ActiveMonitor
            | Self::Region
            | Self::QuickGameScreenshot
            | Self::ToggleGameMode
            | Self::StartReplayBuffer
            | Self::SaveLastReplay => cfg!(windows),
        }
    }

    fn binding(self, settings: &Settings) -> Option<&str> {
        match self {
            Self::Capture => Some(&settings.hotkey),
            Self::ActiveWindow => Some(&settings.active_window_hotkey),
            Self::ActiveMonitor => Some(&settings.active_monitor_hotkey),
            Self::Region => settings.region_hotkey.as_deref(),
            Self::OpenEditor => settings.open_editor_hotkey.as_deref(),
            Self::OpenRecentCaptures => settings.open_recent_captures_hotkey.as_deref(),
            Self::QuickGameScreenshot => settings.quick_game_screenshot_hotkey.as_deref(),
            Self::ToggleGameMode => settings.toggle_game_mode_hotkey.as_deref(),
            Self::StartReplayBuffer => settings.start_replay_buffer_hotkey.as_deref(),
            Self::SaveLastReplay => settings.save_last_replay_hotkey.as_deref(),
        }
    }

    fn default_binding(self) -> Option<&'static str> {
        match self {
            Self::Capture => Some(DEFAULT_CAPTURE_HOTKEY),
            Self::ActiveWindow => Some(DEFAULT_ACTIVE_WINDOW_HOTKEY),
            Self::ActiveMonitor => Some(DEFAULT_ACTIVE_MONITOR_HOTKEY),
            Self::Region
            | Self::OpenEditor
            | Self::OpenRecentCaptures
            | Self::QuickGameScreenshot
            | Self::ToggleGameMode
            | Self::StartReplayBuffer
            | Self::SaveLastReplay => None,
        }
    }

    fn set_binding(self, settings: &mut Settings, binding: Option<String>) {
        match self {
            Self::Capture => settings.hotkey = binding.unwrap_or_default(),
            Self::ActiveWindow => settings.active_window_hotkey = binding.unwrap_or_default(),
            Self::ActiveMonitor => settings.active_monitor_hotkey = binding.unwrap_or_default(),
            Self::Region => settings.region_hotkey = binding,
            Self::OpenEditor => settings.open_editor_hotkey = binding,
            Self::OpenRecentCaptures => settings.open_recent_captures_hotkey = binding,
            Self::QuickGameScreenshot => settings.quick_game_screenshot_hotkey = binding,
            Self::ToggleGameMode => settings.toggle_game_mode_hotkey = binding,
            Self::StartReplayBuffer => settings.start_replay_buffer_hotkey = binding,
            Self::SaveLastReplay => settings.save_last_replay_hotkey = binding,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Change {
    Set { binding: String },
    Reset,
}

#[derive(serde::Serialize)]
pub(crate) struct Status {
    action: Action,
    active: bool,
    portal: bool,
    pending: bool,
}

#[derive(Default)]
pub(crate) struct Hotkey {
    #[cfg(any(windows, target_os = "macos"))]
    registered: [Option<Shortcut>; Action::ALL.len()],
    #[cfg(target_os = "linux")]
    wayland: Option<WaylandRegistration>,
}

#[cfg(target_os = "linux")]
struct WaylandRegistration {
    // Dropping the only sender wakes the listener so it can close the session.
    stop: Option<tauri::async_runtime::Sender<()>>,
    closed: std::sync::mpsc::Receiver<()>,
    active: bool,
}

impl Hotkey {
    pub fn statuses(hotkey: Option<&Self>) -> Vec<Status> {
        #[cfg(target_os = "linux")]
        if shotbeam_platform_core::wayland_shortcuts::is_wayland() {
            let registration = hotkey.and_then(|hotkey| hotkey.wayland.as_ref());
            let active = registration.is_some_and(|registration| registration.active);
            return vec![Status {
                action: Action::Capture,
                active,
                portal: true,
                pending: registration.is_some() && !active,
            }];
        }
        Action::ALL
            .into_iter()
            .filter(|action| action.supported())
            .map(|action| Status {
                action,
                active: hotkey.is_some_and(|hotkey| hotkey.active(action)),
                portal: false,
                pending: false,
            })
            .collect()
    }

    fn active(&self, _action: Action) -> bool {
        #[cfg(any(windows, target_os = "macos"))]
        return self.registered[_action as usize].is_some();
        #[cfg(not(any(windows, target_os = "macos")))]
        false
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn configure(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(|app, shortcut, event| {
                if event.state != ShortcutState::Pressed {
                    return;
                }
                // Registration waits on the event loop. Never block it on this lock.
                let action = app.try_state::<Desktop>().and_then(|desktop| {
                    let hotkey = desktop.hotkey.try_lock().ok()?;
                    Action::ALL
                        .into_iter()
                        .find(|action| hotkey.registered[*action as usize] == Some(*shortcut))
                });
                match action {
                    Some(Action::Capture) => crate::desktop::capture_from_shortcut(app.clone()),
                    #[cfg(windows)]
                    Some(Action::ActiveWindow) => crate::windows_actions::active_shortcut(
                        app.clone(),
                        crate::windows_actions::ActiveShortcut::Window,
                    ),
                    #[cfg(windows)]
                    Some(Action::ActiveMonitor) => crate::windows_actions::active_shortcut(
                        app.clone(),
                        crate::windows_actions::ActiveShortcut::Monitor,
                    ),
                    #[cfg(windows)]
                    Some(Action::Region) => crate::region::capture_from_shortcut(app.clone()),
                    #[cfg(windows)]
                    Some(Action::QuickGameScreenshot) => crate::windows_actions::active_shortcut(
                        app.clone(),
                        crate::windows_actions::ActiveShortcut::QuickGameScreenshot,
                    ),
                    #[cfg(windows)]
                    Some(Action::ToggleGameMode) => crate::game::toggle_from_shortcut(app.clone()),
                    #[cfg(windows)]
                    Some(action @ (Action::StartReplayBuffer | Action::SaveLastReplay)) => {
                        crate::tray::show(app);
                        let _ = app.emit_to("main", "open-workspace-shortcut", action);
                    }
                    Some(action @ (Action::OpenEditor | Action::OpenRecentCaptures)) => {
                        crate::tray::show(app);
                        let _ = app.emit_to("main", "open-workspace-shortcut", action);
                    }
                    _ => {}
                }
            })
            .build(),
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn configure(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn initialize(app: AppHandle) {
    tauri::async_runtime::spawn_blocking(move || {
        let desktop = app.state::<Desktop>();
        if let Ok(mut hotkey) = desktop.hotkey.lock()
            && let Ok(settings) = desktop.storage.get_settings()
        {
            let global = app.global_shortcut();
            for action in Action::ALL.into_iter().filter(|action| action.supported()) {
                let Some(binding) = action.binding(&settings) else {
                    continue;
                };
                if let Ok(shortcut) = parse_shortcut(binding)
                    && !hotkey.registered.contains(&Some(shortcut))
                    && global.register(shortcut).is_ok()
                {
                    hotkey.registered[action as usize] = Some(shortcut);
                } else {
                    eprintln!("Could not register the {action:?} shortcut");
                }
            }
        }
        let _ = app.emit_to("main", "settings-changed", ());
    });
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn shutdown(app: &AppHandle) {
    let desktop = app.state::<Desktop>();
    // An in-flight update may still be waiting on the event loop. The OS releases
    // any remaining registrations when this process exits.
    if let Ok(hotkey) = desktop.hotkey.try_lock() {
        for shortcut in hotkey.registered.into_iter().flatten() {
            let _ = app.global_shortcut().unregister(shortcut);
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn shutdown(app: &AppHandle) {
    let desktop = app.state::<Desktop>();
    let registration = desktop.hotkey.lock().ok().and_then(|mut hotkey| {
        let mut registration = hotkey.wayland.take()?;
        registration.stop.take();
        Some(registration)
    });
    if let Some(registration) = registration {
        // Wait briefly for the listener to send Close before the event loop exits.
        let _ = registration
            .closed
            .recv_timeout(std::time::Duration::from_millis(350));
    }
}

#[cfg(target_os = "linux")]
#[tauri::command]
pub(crate) async fn set_wayland_capture_shortcut(
    app: AppHandle,
    enabled: bool,
) -> Result<(), ErrorCode> {
    use shotbeam_platform_core::wayland_shortcuts::{self, Error};

    if !wayland_shortcuts::is_wayland() {
        return Err(ErrorCode::HotkeyUnavailable);
    }
    let desktop = app.state::<Desktop>();
    let (stop, mut stopped) = tauri::async_runtime::channel(1);
    let (done, closed) = std::sync::mpsc::channel();
    {
        let mut hotkey = desktop
            .hotkey
            .lock()
            .map_err(|_| ErrorCode::HotkeyUnavailable)?;
        if !enabled {
            if let Some(registration) = hotkey.wayland.as_mut() {
                registration.active = false;
                registration.stop.take();
            }
            return Ok(());
        }
        if hotkey.wayland.is_some() {
            return Err(ErrorCode::HotkeyUnavailable);
        }
        hotkey.wayland = Some(WaylandRegistration {
            stop: Some(stop),
            closed,
            active: false,
        });
    }

    // Own the operation independently of the invoking webview. The sole sender
    // above controls its lifetime and the adapter owns the dedicated connection.
    tauri::async_runtime::spawn(async move {
        let result = wayland_shortcuts::run(
            "Shotbeam: Choose what to capture",
            async {
                let _ = stopped.recv().await;
            },
            || {
                let desktop = app.state::<Desktop>();
                if let Ok(mut hotkey) = desktop.hotkey.lock()
                    && let Some(registration) = hotkey.wayland.as_mut()
                    && registration.stop.is_some()
                {
                    registration.active = true;
                }
                let _ = app.emit_to("main", "settings-changed", ());
            },
            || {
                let desktop = app.state::<Desktop>();
                if desktop.hotkey.lock().is_ok_and(|hotkey| {
                    hotkey
                        .wayland
                        .as_ref()
                        .is_some_and(|registration| registration.active)
                }) {
                    crate::desktop::capture_from_shortcut(app.clone());
                }
            },
        )
        .await;
        let desktop = app.state::<Desktop>();
        if let Ok(mut hotkey) = desktop.hotkey.lock() {
            hotkey.wayland.take();
        }
        let _ = done.send(());
        let _ = app.emit_to("main", "settings-changed", ());
        if let Err(error) = result {
            eprintln!("Could not use the Wayland capture shortcut: {error}");
            let code = match error {
                Error::Cancelled => ErrorCode::HotkeyCancelled,
                Error::TimedOut => ErrorCode::HotkeyTimedOut,
                Error::NotBound => ErrorCode::HotkeyConflict,
                _ => ErrorCode::HotkeyUnavailable,
            };
            let _ = app.emit_to("main", "capture-error", code);
        }
    });
    Ok(())
}

#[tauri::command]
pub(crate) async fn update_hotkey(
    app: AppHandle,
    action: Action,
    change: Change,
) -> Result<Settings, ErrorCode> {
    if !action.supported() {
        return Err(ErrorCode::HotkeyUnavailable);
    }
    let binding = match change {
        Change::Set { binding } => Some(binding),
        Change::Reset => action.default_binding().map(str::to_owned),
    };
    tauri::async_runtime::spawn_blocking(move || update(&app, action, binding))
        .await
        .map_err(|_| ErrorCode::HotkeyUnavailable)?
}

#[cfg(any(windows, target_os = "macos"))]
fn update(app: &AppHandle, action: Action, binding: Option<String>) -> Result<Settings, ErrorCode> {
    let desktop = app.state::<Desktop>();
    let mut hotkey = desktop
        .hotkey
        .lock()
        .map_err(|_| ErrorCode::HotkeyUnavailable)?;
    let mut settings = desktop.storage.get_settings().map_err(storage_error)?;
    let next = checked_shortcut(&settings, action, binding.as_deref())?;
    let slot = &mut hotkey.registered[action as usize];
    let global = app.global_shortcut();
    action.set_binding(&mut settings, binding);
    replace_shortcut(
        slot,
        next,
        |shortcut| global.register(shortcut).is_ok(),
        |shortcut| global.unregister(shortcut).is_ok(),
        || {
            desktop
                .storage
                .set_settings(&settings)
                .map_err(storage_error)
        },
    )?;
    Ok(settings)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn update(_: &AppHandle, _: Action, _: Option<String>) -> Result<Settings, ErrorCode> {
    Err(ErrorCode::HotkeyUnavailable)
}

#[cfg(any(windows, target_os = "macos"))]
fn checked_shortcut(
    settings: &Settings,
    action: Action,
    binding: Option<&str>,
) -> Result<Option<Shortcut>, ErrorCode> {
    let next = binding.map(parse_shortcut).transpose()?;
    if let Some(next) = next
        && Action::ALL.into_iter().any(|other| {
            other != action
                && other.supported()
                && other
                    .binding(settings)
                    .and_then(|value| parse_shortcut(value).ok())
                    == Some(next)
        })
    {
        return Err(ErrorCode::HotkeyConflict);
    }
    Ok(next)
}

#[cfg(any(windows, target_os = "macos"))]
fn replace_shortcut(
    slot: &mut Option<Shortcut>,
    next: Option<Shortcut>,
    register: impl Fn(Shortcut) -> bool,
    unregister: impl Fn(Shortcut) -> bool,
    persist: impl FnOnce() -> Result<(), ErrorCode>,
) -> Result<(), ErrorCode> {
    let old = *slot;
    if old == next {
        return persist();
    }
    if let Some(next) = next
        && !register(next)
    {
        return Err(ErrorCode::HotkeyConflict);
    }
    if let Some(old) = old
        && !unregister(old)
    {
        if let Some(next) = next {
            unregister(next);
        }
        return Err(ErrorCode::HotkeyUnavailable);
    }
    if let Err(error) = persist() {
        *slot = old.filter(|old| register(*old));
        if let Some(next) = next {
            unregister(next);
        }
        return Err(error);
    }
    *slot = next;
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn parse_shortcut(value: &str) -> Result<Shortcut, ErrorCode> {
    if value.len() > 128 || value.chars().any(char::is_control) {
        return Err(ErrorCode::HotkeyInvalid);
    }
    let shortcut: Shortcut = value.parse().map_err(|_| ErrorCode::HotkeyInvalid)?;
    if shortcut.mods.is_empty() {
        return Err(ErrorCode::HotkeyInvalid);
    }
    Ok(shortcut)
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashSet};

    #[test]
    fn global_shortcut_requires_a_modifier_and_a_recognized_key() {
        assert!(parse_shortcut("Ctrl+Alt+F8").is_ok());
        assert!(matches!(parse_shortcut("S"), Err(ErrorCode::HotkeyInvalid)));
        assert!(matches!(
            parse_shortcut("Ctrl+NotAKey"),
            Err(ErrorCode::HotkeyInvalid)
        ));
    }

    #[cfg(windows)]
    #[test]
    fn different_spellings_of_the_same_shortcut_conflict_between_actions() {
        assert!(matches!(
            checked_shortcut(
                &Settings::default(),
                Action::Region,
                Some("Shift+Control+W")
            ),
            Err(ErrorCode::HotkeyConflict)
        ));
        assert!(
            checked_shortcut(
                &Settings::default(),
                Action::ActiveWindow,
                Some("Shift+Control+W")
            )
            .is_ok()
        );
    }

    #[test]
    fn navigation_shortcuts_conflict_with_capture_and_each_other_until_reset() {
        let mut settings = Settings::default();
        assert!(matches!(
            checked_shortcut(&settings, Action::OpenEditor, Some(DEFAULT_CAPTURE_HOTKEY)),
            Err(ErrorCode::HotkeyConflict)
        ));
        Action::OpenEditor.set_binding(&mut settings, Some("Ctrl+Alt+F8".into()));
        assert!(matches!(
            checked_shortcut(
                &settings,
                Action::OpenRecentCaptures,
                Some("Alt+Control+F8")
            ),
            Err(ErrorCode::HotkeyConflict)
        ));
        let reset = Action::OpenEditor.default_binding().map(str::to_owned);
        Action::OpenEditor.set_binding(&mut settings, reset);
        assert!(matches!(
            checked_shortcut(&settings, Action::OpenRecentCaptures, Some("Ctrl+Alt+F8")),
            Ok(Some(_))
        ));
        assert_eq!(Action::OpenRecentCaptures.default_binding(), None);
    }

    #[cfg(windows)]
    #[test]
    fn game_and_replay_shortcuts_default_to_unassigned_and_share_conflict_checks() {
        let actions = [
            Action::QuickGameScreenshot,
            Action::ToggleGameMode,
            Action::StartReplayBuffer,
            Action::SaveLastReplay,
        ];
        for action in actions {
            let mut settings = Settings::default();
            assert!(action.supported());
            assert_eq!(action.default_binding(), None);
            assert_eq!(action.binding(&settings), None);
            assert!(matches!(
                checked_shortcut(&settings, action, Some(DEFAULT_CAPTURE_HOTKEY)),
                Err(ErrorCode::HotkeyConflict)
            ));
            action.set_binding(&mut settings, Some("Ctrl+Alt+F8".into()));
            assert_eq!(action.binding(&settings), Some("Ctrl+Alt+F8"));
            for other in actions.into_iter().filter(|other| *other != action) {
                assert_eq!(other.binding(&settings), None);
                assert!(matches!(
                    checked_shortcut(&settings, other, Some("Alt+Control+F8")),
                    Err(ErrorCode::HotkeyConflict)
                ));
            }
            action.set_binding(&mut settings, action.default_binding().map(str::to_owned));
            assert_eq!(action.binding(&settings), None);
            assert!(checked_shortcut(&settings, Action::OpenEditor, Some("Ctrl+Alt+F8")).is_ok());
        }
    }

    #[test]
    fn registration_conflict_preserves_previous_binding_without_saving() {
        let old = parse_shortcut("Ctrl+Alt+F8").ok();
        let next = parse_shortcut("Ctrl+Alt+F9").ok();
        let mut slot = old;
        let result = replace_shortcut(
            &mut slot,
            next,
            |_| false,
            |_| panic!("must retain the previous registration"),
            || panic!("must not write settings"),
        );
        assert!(matches!(result, Err(ErrorCode::HotkeyConflict)));
        assert_eq!(slot, old);
    }

    #[test]
    fn storage_failure_restores_previous_binding_and_releases_candidate() {
        let old = "Ctrl+Alt+F8".parse::<Shortcut>().unwrap();
        let next = "Ctrl+Alt+F9".parse::<Shortcut>().unwrap();
        let registered = RefCell::new(HashSet::from([old]));
        let mut slot = Some(old);
        let result = replace_shortcut(
            &mut slot,
            Some(next),
            |key| registered.borrow_mut().insert(key),
            |key| registered.borrow_mut().remove(&key),
            || Err(ErrorCode::StorageFailed),
        );
        assert!(matches!(result, Err(ErrorCode::StorageFailed)));
        assert_eq!(slot, Some(old));
        assert_eq!(registered.into_inner(), HashSet::from([old]));
    }
}
