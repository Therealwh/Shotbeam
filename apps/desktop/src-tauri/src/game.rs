use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use shotbeam_game_core::{
    ExecutableMatch, ForegroundProcess, GameRule, GameSession, SessionTracker, match_game,
};
use tauri::{AppHandle, Manager};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(750);
const MAX_HISTORY: usize = 50;
const MAX_STATE_BYTES: u64 = 256 * 1024;
const MAX_GAME_NAME: usize = 120;
const MAX_EXECUTABLE: usize = 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GameRuleInput {
    name: String,
    executable: String,
}

impl GameRuleInput {
    fn validated(self) -> Result<Self, GameError> {
        let rule = Self {
            name: self.name.trim().to_owned(),
            executable: self.executable.trim().to_owned(),
        };
        let path = Path::new(&rule.executable);
        let base_name = !rule.executable.contains(['/', '\\', ':']);
        if rule.name.is_empty()
            || rule.name.chars().count() > MAX_GAME_NAME
            || rule.name.chars().any(char::is_control)
            || rule.executable.chars().count() > MAX_EXECUTABLE
            || rule.executable.chars().any(char::is_control)
            || rule.executable.contains(['*', '?', '"', '<', '>', '|'])
            || !(base_name || path.is_absolute())
            || path.file_name().is_none()
            || rule.executable.ends_with(['/', '\\'])
        {
            return Err(GameError::InvalidGameRule);
        }
        Ok(rule)
    }

    fn core_rule(&self) -> GameRule {
        let path = Path::new(&self.executable);
        GameRule {
            game_id: self.name.clone(),
            executable: if path.is_absolute() {
                ExecutableMatch::FullPath(path.to_path_buf())
            } else {
                ExecutableMatch::FileName(self.executable.clone())
            },
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionSummary {
    game_id: String,
    started_at_ms: u64,
    ended_at_ms: Option<u64>,
    screenshot_count: u64,
}

impl From<&GameSession> for SessionSummary {
    fn from(session: &GameSession) -> Self {
        fn unix_ms(time: SystemTime) -> u64 {
            u64::try_from(
                time.duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis(),
            )
            .unwrap_or(u64::MAX)
        }

        Self {
            game_id: session.game_id.clone(),
            started_at_ms: unix_ms(session.started_at),
            ended_at_ms: session.ended_at.map(unix_ms),
            screenshot_count: session.screenshot_count,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GameStatus {
    supported: bool,
    enabled: bool,
    rule: Option<GameRuleInput>,
    active: Option<SessionSummary>,
    history: Vec<SessionSummary>,
    persistence_available: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum GameError {
    GameTrackingUnavailable,
    InvalidGameRule,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    rule: Option<GameRuleInput>,
    history: Vec<SessionSummary>,
}

struct State {
    path: PathBuf,
    saved: Saved,
    enabled_rule: Option<GameRule>,
    tracker: SessionTracker,
    stopped: bool,
    persistence_available: bool,
}

impl State {
    fn new(path: PathBuf) -> Self {
        let loaded = load(&path);
        let persistence_available = loaded.is_ok();
        let mut saved = loaded.unwrap_or_default();
        saved.history.truncate(MAX_HISTORY);
        Self {
            path,
            saved,
            enabled_rule: None,
            tracker: SessionTracker::default(),
            stopped: false,
            persistence_available,
        }
    }

    fn status(&self) -> GameStatus {
        GameStatus {
            supported: cfg!(windows),
            enabled: self.enabled_rule.is_some(),
            rule: self.saved.rule.clone(),
            active: self.tracker.active().map(SessionSummary::from),
            history: self.saved.history.clone(),
            persistence_available: self.persistence_available,
        }
    }

    fn persist(&mut self) {
        self.persistence_available = save(&self.path, &self.saved).is_ok();
    }

    fn remember(&mut self, session: GameSession) {
        self.saved.history.insert(0, SessionSummary::from(&session));
        self.saved.history.truncate(MAX_HISTORY);
    }

    fn finish(&mut self) -> bool {
        let Some(session) = self.tracker.finish(SystemTime::now()) else {
            return false;
        };
        self.remember(session);
        true
    }

    fn set_tracking(
        &mut self,
        enabled: bool,
        rule: Option<GameRuleInput>,
    ) -> Result<(), GameError> {
        if self.stopped {
            return Err(GameError::GameTrackingUnavailable);
        }
        let enabled_rule = if enabled {
            Some(
                rule.as_ref()
                    .or(self.saved.rule.as_ref())
                    .ok_or(GameError::InvalidGameRule)?
                    .core_rule(),
            )
        } else {
            None
        };
        let finished = self.enabled_rule != enabled_rule && self.finish();
        self.enabled_rule = enabled_rule;
        let rule_changed = rule.is_some();
        if let Some(rule) = rule {
            self.saved.rule = Some(rule);
        }
        if finished || rule_changed || !self.persistence_available {
            self.persist();
        }
        Ok(())
    }

    #[cfg(windows)]
    fn toggle_configured_tracking(&mut self) -> Result<(), GameError> {
        self.set_tracking(self.enabled_rule.is_none(), None)
    }

    fn game_name_for_capture(
        &self,
        foreground_process: impl FnOnce() -> Option<ForegroundProcess>,
    ) -> Option<String> {
        let rule = self.enabled_rule.as_ref()?;
        let process = foreground_process()?;
        match_game(std::slice::from_ref(rule), &process).map(|rule| rule.game_id.clone())
    }

    fn sample(&mut self) {
        let Some(rule) = &self.enabled_rule else {
            return;
        };
        let process = shotbeam_game_core::foreground_process();
        if let Some(session) = self.tracker.observe(
            std::slice::from_ref(rule),
            process.as_ref(),
            SystemTime::now(),
        ) {
            self.remember(session);
            self.persist();
        }
    }
}

fn load(path: &Path) -> io::Result<Saved> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_STATE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "game data exceeds its limit",
        ));
    }
    let mut saved: Saved = serde_json::from_slice(&bytes)?;
    saved.rule = saved
        .rule
        .map(GameRuleInput::validated)
        .transpose()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid saved game rule"))?;
    const MAX_JS_DATE_MS: u64 = 8_640_000_000_000_000;
    saved.history.retain(|session| {
        session
            .ended_at_ms
            .is_some_and(|ended| session.started_at_ms <= ended && ended <= MAX_JS_DATE_MS)
    });
    Ok(saved)
}

fn save(path: &Path, saved: &Saved) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    match fs::remove_file(&temp) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let result = (|| {
        let bytes = serde_json::to_vec(saved)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

type Shared = (Mutex<State>, Condvar);

struct Game {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Game {
    fn stop(&self) {
        let (lock, wake) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.stopped = true;
            state.enabled_rule = None;
            if state.finish() {
                state.persist();
            }
        }
        wake.notify_all();
        if let Ok(mut worker) = self.worker.lock()
            && let Some(worker) = worker.take()
        {
            let _ = worker.join();
        }
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        self.stop();
    }
}

fn observe_foreground(shared: &Shared) {
    let (lock, wake) = shared;
    let Ok(mut state) = lock.lock() else { return };
    loop {
        let Ok(enabled) = wake.wait_while(state, |state| {
            !state.stopped && state.enabled_rule.is_none()
        }) else {
            return;
        };
        state = enabled;
        if state.stopped {
            return;
        }
        state.sample();
        let Ok((waiting, _)) = wake.wait_timeout_while(state, SAMPLE_INTERVAL, |state| {
            !state.stopped && state.enabled_rule.is_some()
        }) else {
            return;
        };
        state = waiting;
    }
}

pub(crate) fn initialize(app: &AppHandle) -> tauri::Result<()> {
    let shared = Arc::new((
        Mutex::new(State::new(
            app.path().app_local_data_dir()?.join("game-mode.json"),
        )),
        Condvar::new(),
    ));
    let worker = if cfg!(windows) {
        let shared = Arc::clone(&shared);
        Some(
            thread::Builder::new()
                .name("shotbeam-game".into())
                .spawn(move || observe_foreground(&shared))?,
        )
    } else {
        None
    };
    app.manage(Game {
        shared,
        worker: Mutex::new(worker),
    });
    Ok(())
}

/// Resolve the opted-in display label while the capture's source is still in the foreground.
/// This read does not count the capture. Call `record_capture` after a successful save.
pub(crate) fn game_name_for_capture(app: &AppHandle) -> Option<String> {
    let game = app.try_state::<Game>()?;
    let state = game.shared.0.lock().ok()?;
    state.game_name_for_capture(shotbeam_game_core::foreground_process)
}

pub(crate) fn tracking_enabled(app: &AppHandle) -> bool {
    app.try_state::<Game>().is_some_and(|game| {
        game.shared
            .0
            .lock()
            .map_or(true, |state| state.enabled_rule.is_some())
    })
}

/// Call after a capture has been saved successfully and before sending the saved event.
pub(crate) fn record_capture(app: &AppHandle) {
    let Some(game) = app.try_state::<Game>() else {
        return;
    };
    if let Ok(mut state) = game.shared.0.lock()
        && state.enabled_rule.is_some()
    {
        state.sample();
        state.tracker.record_capture();
    }
}

/// Close the active interval when the process exits, rather than when a window is hidden.
pub(crate) fn shutdown(app: &AppHandle) {
    if let Some(game) = app.try_state::<Game>() {
        game.stop();
    }
}

#[tauri::command]
pub(crate) async fn game_status(app: AppHandle) -> Result<GameStatus, GameError> {
    tauri::async_runtime::spawn_blocking(move || {
        let game = app
            .try_state::<Game>()
            .ok_or(GameError::GameTrackingUnavailable)?;
        let state = game
            .shared
            .0
            .lock()
            .map_err(|_| GameError::GameTrackingUnavailable)?;
        Ok(state.status())
    })
    .await
    .map_err(|_| GameError::GameTrackingUnavailable)?
}

#[tauri::command]
pub(crate) async fn game_set_tracking(
    app: AppHandle,
    enabled: bool,
    rule: Option<GameRuleInput>,
) -> Result<GameStatus, GameError> {
    if !cfg!(windows) {
        return Err(GameError::GameTrackingUnavailable);
    }
    let rule = rule.map(GameRuleInput::validated).transpose()?;
    tauri::async_runtime::spawn_blocking(move || {
        let game = app
            .try_state::<Game>()
            .ok_or(GameError::GameTrackingUnavailable)?;
        let (lock, wake) = &*game.shared;
        let mut state = lock
            .lock()
            .map_err(|_| GameError::GameTrackingUnavailable)?;
        state.set_tracking(enabled, rule)?;
        wake.notify_one();
        Ok(state.status())
    })
    .await
    .map_err(|_| GameError::GameTrackingUnavailable)?
}

#[cfg(windows)]
pub(crate) fn toggle_from_shortcut(app: AppHandle) {
    use tauri::Emitter;

    tauri::async_runtime::spawn_blocking(move || {
        let result: Result<(), GameError> = (|| {
            let game = app
                .try_state::<Game>()
                .ok_or(GameError::GameTrackingUnavailable)?;
            let (lock, wake) = &*game.shared;
            lock.lock()
                .map_err(|_| GameError::GameTrackingUnavailable)?
                .toggle_configured_tracking()?;
            wake.notify_one();
            Ok(())
        })();
        match result {
            Ok(()) => {
                let _ = app.emit_to("main", "game-tracking-changed", ());
            }
            Err(error) => {
                let _ = app.emit_to("main", "capture-error", error);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use shotbeam_game_core::ForegroundProcess;

    #[test]
    fn restart_keeps_the_rule_and_finished_count_but_requires_new_opt_in() {
        let now = SystemTime::now();
        let directory = std::env::temp_dir().join(format!(
            "shotbeam-game-{}-{}",
            std::process::id(),
            now.duration_since(UNIX_EPOCH).unwrap().as_nanos(),
        ));
        fs::create_dir(&directory).unwrap();
        let path = directory.join("game-mode.json");
        let mut state = State::new(path.clone());
        let rule = GameRuleInput {
            name: " Game ".into(),
            executable: "Game.exe".into(),
        }
        .validated()
        .unwrap();
        state.saved.rule = Some(rule.clone());
        state.enabled_rule = Some(rule.core_rule());
        state.persist();
        assert!(state.persistence_available);

        let process = ForegroundProcess {
            process_id: 42,
            executable: PathBuf::from("Game.exe"),
            started_at: now,
        };
        assert!(
            state
                .tracker
                .observe(&[rule.core_rule()], Some(&process), now)
                .is_none()
        );
        assert!(state.tracker.record_capture());
        assert!(state.finish());
        state.persist();
        assert!(state.persistence_available);

        let reloaded = State::new(path).status();
        fs::remove_dir_all(directory).unwrap();
        assert!(reloaded.persistence_available);
        assert!(!reloaded.enabled);
        assert!(reloaded.active.is_none());
        assert_eq!(reloaded.rule.unwrap().name, "Game");
        assert_eq!(reloaded.history.len(), 1);
        assert_eq!(reloaded.history[0].screenshot_count, 1);
    }

    #[cfg(windows)]
    #[test]
    fn shortcut_requires_an_explicitly_configured_rule_and_never_enables_at_startup() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("game-mode.json");
        let mut state = State::new(path.clone());
        assert!(matches!(
            state.toggle_configured_tracking(),
            Err(GameError::InvalidGameRule)
        ));
        assert!(!state.status().enabled);
        assert!(!path.exists());

        let rule = GameRuleInput {
            name: "Game".into(),
            executable: "Game.exe".into(),
        }
        .validated()
        .unwrap();
        state.set_tracking(true, Some(rule.clone())).unwrap();
        assert!(state.status().enabled);

        let mut reloaded = State::new(path);
        assert!(!reloaded.status().enabled);
        reloaded.toggle_configured_tracking().unwrap();
        assert_eq!(reloaded.enabled_rule, Some(rule.core_rule()));
        let now = SystemTime::now();
        let process = ForegroundProcess {
            process_id: 42,
            executable: "Game.exe".into(),
            started_at: now,
        };
        reloaded
            .tracker
            .observe(&[rule.core_rule()], Some(&process), now);
        reloaded.toggle_configured_tracking().unwrap();
        assert!(!reloaded.status().enabled);
        assert_eq!(reloaded.status().history.len(), 1);
        assert_eq!(reloaded.status().rule.unwrap().executable, "Game.exe");
    }

    #[test]
    fn capture_attribution_requires_opt_in_and_a_fresh_foreground_match() {
        let mut state = State::new(PathBuf::new());
        let rule = GameRuleInput {
            name: "Display label".into(),
            executable: "Game.exe".into(),
        };
        state.saved.rule = Some(rule.clone());
        let now = SystemTime::now();
        let game = ForegroundProcess {
            process_id: 42,
            executable: PathBuf::from("Game.exe"),
            started_at: now,
        };
        let other = ForegroundProcess {
            executable: PathBuf::from("Other.exe"),
            ..game.clone()
        };
        assert_eq!(
            state.game_name_for_capture(|| panic!("tracking disabled")),
            None
        );

        state.enabled_rule = Some(rule.core_rule());
        assert_eq!(
            state
                .game_name_for_capture(|| Some(game.clone()))
                .as_deref(),
            Some("Display label")
        );
        state.tracker.observe(&[rule.core_rule()], Some(&game), now);
        assert_eq!(state.game_name_for_capture(|| Some(other)), None);
        assert_eq!(state.game_name_for_capture(|| None), None);
        assert_eq!(state.tracker.active().unwrap().screenshot_count, 0);
    }

    #[test]
    fn executable_rules_reject_patterns_and_relative_paths() {
        for executable in ["", "*.exe", "games/Game.exe", r"games\Game.exe", ".."] {
            assert!(matches!(
                (GameRuleInput {
                    name: "Game".into(),
                    executable: executable.into()
                })
                .validated(),
                Err(GameError::InvalidGameRule)
            ));
        }
    }
}
