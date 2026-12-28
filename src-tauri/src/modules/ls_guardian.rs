// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield
//
// Language-server guardian: detects repeated host language-server crashes from the
// IDE's own main.log and clears orphaned language-server processes that keep the IDE
// in a reload loop. It NEVER terminates the IDE itself (protection invariant).

use chrono::{Duration as ChronoDuration, Local, NaiveDateTime};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::Duration;
use sysinfo::{Pid, System};

const TAIL_BYTES: u64 = 262_144;
const POLL_SECS: u64 = 30;
const CRASH_WINDOW_MIN: i64 = 10;
const CRASH_THRESHOLD: usize = 2;
const MAX_CLEANUPS_PER_WINDOW: usize = 3;
const ALERT_COOLDOWN_MIN: i64 = 15;
const TS_FORMAT: &str = "%Y-%m-%d %H:%M:%S%.3f";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashAssessment {
    pub crashes_in_window: usize,
    pub restarts_exhausted: bool,
    pub unstable: bool,
}

fn parse_line_ts(line: &str) -> Option<NaiveDateTime> {
    let rest = line.strip_prefix('[')?;
    let end = rest.find(']')?;
    NaiveDateTime::parse_from_str(&rest[..end], TS_FORMAT).ok()
}

/// Pure function: scans log text and assesses crash-loop state relative to `now`.
/// The crash message is on the line after its timestamped `[error]` header, so the
/// most recent timestamp seen is attributed to it.
pub fn assess_log(text: &str, now: NaiveDateTime) -> CrashAssessment {
    let cutoff = now - ChronoDuration::minutes(CRASH_WINDOW_MIN);
    let mut last_ts: Option<NaiveDateTime> = None;
    let mut crashes = 0usize;
    let mut exhausted = false;

    for line in text.lines() {
        if let Some(ts) = parse_line_ts(line) {
            last_ts = Some(ts);
        }
        let in_window = last_ts.map(|t| t >= cutoff && t <= now).unwrap_or(false);
        if !in_window {
            continue;
        }
        if line.contains("Language server crashed") {
            crashes += 1;
        }
        if line.contains("Failed to restart language server") || line.contains("Attempting restart 3/3") {
            exhausted = true;
        }
    }

    CrashAssessment {
        crashes_in_window: crashes,
        restarts_exhausted: exhausted,
        unstable: crashes >= CRASH_THRESHOLD || exhausted,
    }
}

fn ide_main_log_path() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("Antigravity").join("logs").join("main.log"))
}

fn read_tail(path: &PathBuf) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES))).ok()?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Kills language-server processes whose parent process no longer exists.
/// Healthy language servers (live parent) are never touched. Returns the kill count.
fn kill_orphan_language_servers() -> usize {
    let mut system = System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let live: std::collections::HashSet<Pid> = system.processes().keys().copied().collect();

    let mut killed = 0;
    for (pid, process) in system.processes() {
        let name = process.name().to_string_lossy().to_lowercase();
        if !name.contains("language_server") {
            continue;
        }
        let orphan = match process.parent() {
            Some(parent) => !live.contains(&parent),
            None => true,
        };
        if orphan && process.kill() {
            crate::modules::logger::log_warn(&format!(
                "[LS-Guardian] Terminated orphaned language server (pid {})",
                pid
            ));
            killed += 1;
        }
    }
    killed
}

pub fn start_ls_guardian(app: Option<tauri::AppHandle>) {
    tauri::async_runtime::spawn(async move {
        let mut cleanups: Vec<NaiveDateTime> = Vec::new();
        let mut last_alert: Option<NaiveDateTime> = None;
        let poll_secs = if crate::constants::is_lite_mode() {
            POLL_SECS * 2
        } else {
            POLL_SECS
        };
        let mut interval = tokio::time::interval(Duration::from_secs(poll_secs));

        loop {
            interval.tick().await;
            let Some(path) = ide_main_log_path() else { continue };
            let Some(text) = tokio::task::spawn_blocking(move || read_tail(&path)).await.ok().flatten()
            else {
                continue;
            };

            let now = Local::now().naive_local();
            let assessment = assess_log(&text, now);
            if !assessment.unstable {
                continue;
            }

            cleanups.retain(|t| *t >= now - ChronoDuration::minutes(CRASH_WINDOW_MIN));
            if cleanups.len() < MAX_CLEANUPS_PER_WINDOW {
                let killed = tokio::task::spawn_blocking(kill_orphan_language_servers)
                    .await
                    .unwrap_or(0);
                if killed > 0 {
                    cleanups.push(now);
                }
            }

            let alert_due = last_alert
                .map(|t| now - t >= ChronoDuration::minutes(ALERT_COOLDOWN_MIN))
                .unwrap_or(true);
            if alert_due {
                last_alert = Some(now);
                crate::modules::logger::log_warn(&format!(
                    "[LS-Guardian] Language server unstable: {} crashes in {}m, restarts_exhausted={}",
                    assessment.crashes_in_window, CRASH_WINDOW_MIN, assessment.restarts_exhausted
                ));
                if let Some(handle) = &app {
                    use tauri::Emitter;
                    let _ = handle.emit(
                        "ls-guardian-alert",
                        serde_json::json!({
                            "crashes": assessment.crashes_in_window,
                            "restartsExhausted": assessment.restarts_exhausted,
                        }),
                    );
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> NaiveDateTime {
        NaiveDateTime::parse_from_str("2026-12-23 22:30:00.000", TS_FORMAT).unwrap()
    }

    #[test]
    fn two_recent_crashes_are_unstable() {
        let log = "[2026-12-23 22:25:00.100] [error] \nLanguage server crashed: exited with code 3221225477\n\
                   [2026-12-23 22:27:00.100] [error] \nLanguage server crashed: exited with code 3221225477\n";
        let a = assess_log(log, now());
        assert_eq!(a.crashes_in_window, 2);
        assert!(a.unstable);
    }

    #[test]
    fn old_crashes_are_ignored() {
        let log = "[2026-12-23 20:00:00.100] [error] \nLanguage server crashed: exited with code 1\n\
                   [2026-12-23 20:01:00.100] [error] \nLanguage server crashed: exited with code 1\n";
        assert!(!assess_log(log, now()).unstable);
    }

    #[test]
    fn exhausted_restarts_flag_instability() {
        let log = "[2026-12-23 22:28:00.100] [error] Failed to restart language server: exited (code=2)\n";
        let a = assess_log(log, now());
        assert!(a.restarts_exhausted && a.unstable);
    }

    #[test]
    fn single_crash_is_tolerated() {
        let log = "[2026-12-23 22:28:00.100] [error] \nLanguage server crashed: exited with code 1\n";
        assert!(!assess_log(log, now()).unstable);
    }
}
