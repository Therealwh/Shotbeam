use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::SystemTime;

#[cfg(windows)]
mod windows;

#[cfg(test)]
mod tests;

/// Metadata for one foreground process. Resolve it only when tracking is enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundProcess {
    pub process_id: u32,
    pub executable: PathBuf,
    pub started_at: SystemTime,
}

/// An exact executable base name or absolute path. Windows comparisons ignore case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutableMatch {
    FileName(String),
    FullPath(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameRule {
    pub game_id: String,
    pub executable: ExecutableMatch,
}

/// Returns the first matching rule in the user's configuration order.
pub fn match_game<'a>(rules: &'a [GameRule], process: &ForegroundProcess) -> Option<&'a GameRule> {
    rules.iter().find(|rule| match &rule.executable {
        ExecutableMatch::FileName(name) => process
            .executable
            .file_name()
            .is_some_and(|actual| same_executable(OsStr::new(name), actual)),
        ExecutableMatch::FullPath(path) => {
            path.is_absolute()
                && process.executable.is_absolute()
                && same_executable(path.as_os_str(), process.executable.as_os_str())
        }
    })
}

#[cfg(windows)]
fn same_executable(left: &OsStr, right: &OsStr) -> bool {
    windows::same_executable(left, right)
}

#[cfg(not(windows))]
fn same_executable(left: &OsStr, right: &OsStr) -> bool {
    left == right
}

/// Returns `None` if there is no readable foreground process or Windows is unavailable.
pub fn foreground_process() -> Option<ForegroundProcess> {
    #[cfg(windows)]
    return windows::foreground_process();
    #[cfg(not(windows))]
    None
}

/// Serializable metadata for a contiguous, sampled foreground interval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameSession {
    pub game_id: String,
    pub process_id: u32,
    pub process_started_at: SystemTime,
    pub started_at: SystemTime,
    pub ended_at: Option<SystemTime>,
    pub screenshot_count: u64,
}

/// Receives foreground samples and keeps one active session in memory.
#[derive(Debug, Default)]
pub struct SessionTracker {
    active: Option<GameSession>,
}

impl SessionTracker {
    pub fn active(&self) -> Option<&GameSession> {
        self.active.as_ref()
    }

    /// Starts or extends a matched interval, returning any session that ended.
    pub fn observe(
        &mut self,
        rules: &[GameRule],
        process: Option<&ForegroundProcess>,
        observed_at: SystemTime,
    ) -> Option<GameSession> {
        let matched =
            process.and_then(|process| match_game(rules, process).map(|rule| (rule, process)));
        if let (Some(active), Some((rule, process))) = (&self.active, matched)
            && active.game_id == rule.game_id
            && active.process_id == process.process_id
            && active.process_started_at == process.started_at
        {
            return None;
        }

        let ended = self.finish(observed_at);
        if let Some((rule, process)) = matched {
            self.active = Some(GameSession {
                game_id: rule.game_id.clone(),
                process_id: process.process_id,
                process_started_at: process.started_at,
                started_at: observed_at,
                ended_at: None,
                screenshot_count: 0,
            });
        }
        ended
    }

    /// Counts a successful capture if a matched session is active.
    pub fn record_capture(&mut self) -> bool {
        let Some(active) = &mut self.active else {
            return false;
        };
        active.screenshot_count = active.screenshot_count.saturating_add(1);
        true
    }

    pub fn finish(&mut self, observed_at: SystemTime) -> Option<GameSession> {
        let mut ended = self.active.take()?;
        ended.ended_at = Some(observed_at.max(ended.started_at));
        Some(ended)
    }
}
