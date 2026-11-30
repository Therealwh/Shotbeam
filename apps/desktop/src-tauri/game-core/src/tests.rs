use super::*;
use std::time::{Duration, UNIX_EPOCH};

fn time(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

fn process(path: &str) -> ForegroundProcess {
    ForegroundProcess {
        process_id: 42,
        executable: path.into(),
        started_at: time(1),
    }
}

fn rule(id: &str, executable: &str) -> GameRule {
    GameRule {
        game_id: id.into(),
        executable: ExecutableMatch::FileName(executable.into()),
    }
}

#[test]
fn matches_only_an_exact_configured_executable_name() {
    let rules = [rule("game", "arena.exe")];
    assert!(match_game(&rules, &process("apps/arena.exe")).is_some());
    assert!(match_game(&rules, &process("apps/not-arena.exe")).is_none());
    assert!(match_game(&rules, &process("apps/arena.exe.bak")).is_none());
    assert!(match_game(&[rule("game", "*.exe")], &process("arena.exe")).is_none());
}

#[test]
fn matches_full_paths_without_falling_back_to_the_filename() {
    let root = if cfg!(windows) { "C:/" } else { "/" };
    let rules = [GameRule {
        game_id: "game".into(),
        executable: ExecutableMatch::FullPath(format!("{root}games/arena.exe").into()),
    }];
    assert!(match_game(&rules, &process(&format!("{root}games/arena.exe"))).is_some());
    assert!(match_game(&rules, &process(&format!("{root}other/arena.exe"))).is_none());
    assert!(match_game(&rules, &process("games/arena.exe")).is_none());
}

#[cfg(windows)]
#[test]
fn matches_windows_case_and_path_separators() {
    let process = process(r"C:\Games\Écran.EXE");
    assert!(match_game(&[rule("game", "écran.exe")], &process).is_some());
    let rules = [GameRule {
        game_id: "game".into(),
        executable: ExecutableMatch::FullPath("c:/games/écran.exe".into()),
    }];
    assert!(match_game(&rules, &process).is_some());
}

#[cfg(windows)]
#[test]
fn reads_its_own_executable_and_creation_time_with_limited_access() {
    let process_id = std::process::id();
    let process = windows::process_by_id(process_id).unwrap();
    assert_eq!(process.process_id, process_id);
    assert!(windows::same_executable(
        process.executable.as_os_str(),
        std::env::current_exe().unwrap().as_os_str(),
    ));
    assert!(process.started_at.elapsed().unwrap() < Duration::from_secs(300));
    assert!(windows::process_by_id(0).is_none());
}

#[test]
fn first_matching_rule_supplies_the_game_id() {
    let rules = [rule("first", "arena.exe"), rule("second", "arena.exe")];
    assert_eq!(
        match_game(&rules, &process("arena.exe")).map(|rule| rule.game_id.as_str()),
        Some("first"),
    );
}

#[test]
fn ends_a_matched_foreground_interval_on_focus_loss() {
    let rules = [rule("game", "arena.exe")];
    let game = process("games/arena.exe");
    let mut tracker = SessionTracker::default();
    assert!(!tracker.record_capture());
    assert!(tracker.observe(&rules, Some(&game), time(2)).is_none());
    assert!(tracker.record_capture());
    assert!(tracker.observe(&rules, Some(&game), time(3)).is_none());
    assert!(tracker.record_capture());
    assert_eq!(
        tracker.observe(&rules, None, time(5)),
        Some(GameSession {
            game_id: "game".into(),
            process_id: 42,
            process_started_at: time(1),
            started_at: time(2),
            ended_at: Some(time(5)),
            screenshot_count: 2,
        }),
    );
    assert!(tracker.active().is_none());
    assert!(!tracker.record_capture());
}

#[test]
fn a_reused_pid_starts_a_fresh_session() {
    let rules = [rule("game", "arena.exe")];
    let mut game = process("arena.exe");
    let mut tracker = SessionTracker::default();
    tracker.observe(&rules, Some(&game), time(2));
    tracker.record_capture();
    game.started_at = time(3);
    let ended = tracker.observe(&rules, Some(&game), time(4)).unwrap();
    assert_eq!(ended.ended_at, Some(time(4)));
    let active = tracker.active().unwrap();
    assert_eq!(active.process_started_at, time(3));
    assert_eq!(active.started_at, time(4));
    assert_eq!(active.screenshot_count, 0);
}

#[test]
fn a_different_configured_game_switches_sessions() {
    let rules = [rule("one", "arena.exe"), rule("two", "racing.exe")];
    let mut tracker = SessionTracker::default();
    tracker.observe(&rules, Some(&process("arena.exe")), time(2));
    let ended = tracker
        .observe(&rules, Some(&process("racing.exe")), time(4))
        .unwrap();
    assert_eq!(ended.game_id, "one");
    assert_eq!(tracker.active().unwrap().game_id, "two");
}

#[test]
fn closing_the_tracker_cannot_end_a_session_before_it_started() {
    let rules = [rule("game", "arena.exe")];
    let mut tracker = SessionTracker::default();
    tracker.observe(&rules, Some(&process("arena.exe")), time(5));
    assert_eq!(tracker.finish(time(4)).unwrap().ended_at, Some(time(5)));
    assert!(tracker.finish(time(6)).is_none());
}
