// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use crate::modules::ide_scanner::{
    load_project_activity_map, normalize_workspace_key, parse_summary_timestamp,
};
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_DEEP_SCAN_CONVOS: usize = 60;
const MAX_CHILD_TRANSCRIPTS_PER_PARENT: usize = 3;
const TAIL_BYTES: u64 = 65_536;
const STALL_THRESHOLD_SECS: i64 = 600;
const DEFAULT_WINDOW_HOURS: u64 = 24;

static RESET_DURATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)resets?\s+in\s+(?:(\d+)\s*d\s*)?(?:(\d+)\s*h\s*)?(?:(\d+)\s*m\s*)?(?:(\d+)\s*s)?")
        .expect("valid reset duration regex")
});

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchedSessionItem {
    pub conversation_id: String,
    pub title: String,
    pub project_name: String,
    pub workspace_path: String,
    pub source: String, // "ide" | "platform" | "cli"
    pub health_state: String, // "quota_blocked" | "error_halted" | "stalled" | "active"
    pub reason: String,
    pub reset_in_text: Option<String>,
    pub estimated_reset_ts: Option<i64>,
    pub ready_to_resume: bool,
    pub step_count: i64,
    pub last_activity_ts: i64,
    pub subagent_name: Option<String>,
    pub account_email: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionWatchtowerReport {
    pub scanned_at: i64,
    pub window_hours: u64,
    pub active_count: usize,
    pub attention_count: usize,
    pub quota_blocked_count: usize,
    pub error_halted_count: usize,
    pub stalled_count: usize,
    pub sessions: Vec<WatchedSessionItem>,
}

#[derive(Debug, Clone)]
struct RawConvoRow {
    cid: String,
    title: String,
    preview: String,
    step_count: i64,
    ts: i64,
    workspaces: Vec<String>,
    status: String,
    parent_cid: String,
    agent_name: String,
    not_fully_idle: bool,
    killed: bool,
    source: &'static str,
    env_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TranscriptSignal {
    health_state: &'static str, // "quota_blocked" | "error_halted" | "stalled" | "none"
    reason: String,
    reset_in_text: Option<String>,
    estimated_reset_ts: Option<i64>,
    ready_to_resume: bool,
    last_entry_ts: i64,
    error_ts: i64,
    last_recovery_ts: i64,
}

/// Parses duration text like `"Resets in 3h32m5s"` into `(display_text, total_seconds)`.
pub fn parse_reset_duration(text: &str) -> Option<(String, i64)> {
    let caps = RESET_DURATION_RE.captures(text)?;
    let days: i64 = caps.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    let hours: i64 = caps.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    let mins: i64 = caps.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
    let secs: i64 = caps.get(4).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);

    let total = days * 86_400 + hours * 3_600 + mins * 60 + secs;
    if total <= 0 {
        return None;
    }

    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{}d", days));
    }
    if hours > 0 {
        parts.push(format!("{}h", hours));
    }
    if mins > 0 {
        parts.push(format!("{}m", mins));
    }
    if days == 0 && hours == 0 && secs > 0 {
        parts.push(format!("{}s", secs));
    }
    Some((parts.join(" "), total))
}

fn format_remaining_duration(secs: i64) -> String {
    if secs <= 0 {
        return "0m".to_string();
    }
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{}d {}h", days, hours)
    } else if hours > 0 {
        format!("{}h {}m", hours, mins)
    } else if mins > 0 {
        format!("{}m", mins)
    } else {
        format!("{}s", secs)
    }
}

fn classify_env_source(dir_name: &str) -> Option<&'static str> {
    let lower = dir_name.to_lowercase();
    if lower == "antigravity" {
        Some("platform")
    } else if lower == "antigravity-cli" || lower == "antigravity_cli" {
        Some("cli")
    } else if lower == "antigravity_ide"
        || lower == "antigravity-ide"
        || lower.starts_with("antigravity_s")
    {
        Some("ide")
    } else {
        None
    }
}

fn discover_env_dirs(source_filter: Option<&str>) -> Vec<(&'static str, PathBuf)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let gemini = home.join(".gemini");
    let Ok(entries) = fs::read_dir(&gemini) else {
        return Vec::new();
    };

    let normalized_filter = source_filter
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty() && s != "all");

    let mut result = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(src) = classify_env_source(&name) else {
            continue;
        };
        if let Some(ref f) = normalized_filter {
            if f != src {
                continue;
            }
        }
        if path.join("conversation_summaries.db").exists() {
            result.push((src, path));
        }
    }
    result
}

fn read_tail_lines(path: &Path) -> Vec<String> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let file_len = meta.len();
    if file_len == 0 {
        return Vec::new();
    }
    let start = file_len.saturating_sub(TAIL_BYTES);
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::with_capacity((file_len - start) as usize);
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0); // discard potentially truncated first line
    }
    lines
}

fn extract_error_snippet(content: &str) -> String {
    for marker in [
        "Individual quota reached",
        "RESOURCE_EXHAUSTED",
        "quota exceeded",
        "rate limit exceeded",
    ] {
        if let Some(idx) = content.to_lowercase().find(&marker.to_lowercase()) {
            let slice = &content[idx..];
            let end = slice
                .char_indices()
                .take(140)
                .last()
                .map(|(i, c)| i + c.len_utf8())
                .unwrap_or(slice.len());
            let clean = slice[..end].replace(['\n', '\r'], " ").trim().to_string();
            return clean;
        }
    }
    content
        .replace(['\n', '\r'], " ")
        .chars()
        .take(120)
        .collect::<String>()
        .trim()
        .to_string()
}

fn is_quota_error_text(lower: &str) -> bool {
    lower.contains("individual quota reached")
        || lower.contains("resource_exhausted")
        || lower.contains("quota exceeded")
        || lower.contains("rate limit exceeded")
        || (lower.contains("resets in ") && lower.contains("quota"))
}

fn analyze_transcript_lines(lines: &[String], now_ts: i64) -> TranscriptSignal {
    let mut signal = TranscriptSignal {
        health_state: "none",
        reason: String::new(),
        reset_in_text: None,
        estimated_reset_ts: None,
        ready_to_resume: false,
        last_entry_ts: 0,
        error_ts: 0,
        last_recovery_ts: 0,
    };

    let mut pending_quota: Option<(String, Option<i64>, i64)> = None;
    let mut pending_error: Option<(String, i64)> = None;
    let mut last_status_running = false;
    let mut last_ts = 0i64;
    let mut last_recovery_ts = 0i64;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let entry_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let status = obj.get("status").and_then(|v| v.as_str()).unwrap_or("");
        let source = obj.get("source").and_then(|v| v.as_str()).unwrap_or("");
        let content = obj.get("content").and_then(|v| v.as_str()).unwrap_or("");
        let created_raw = obj.get("created_at").and_then(|v| v.as_str()).unwrap_or("");
        let entry_ts = parse_summary_timestamp(created_raw);
        if entry_ts > last_ts {
            last_ts = entry_ts;
        }

        let is_system_or_error = status.eq_ignore_ascii_case("ERROR")
            || entry_type.eq_ignore_ascii_case("ERROR_MESSAGE")
            || entry_type.eq_ignore_ascii_case("SYSTEM_MESSAGE")
            || source.eq_ignore_ascii_case("SYSTEM");

        let lower = content.to_lowercase();
        if is_system_or_error && is_quota_error_text(&lower) {
            let reason = extract_error_snippet(content);
            let parsed_reset = parse_reset_duration(content).map(|(_, secs)| {
                let base_ts = if entry_ts > 0 { entry_ts } else { now_ts };
                base_ts + secs
            });
            pending_quota = Some((reason, parsed_reset, entry_ts));
            last_status_running = false;
            continue;
        }

        if status.eq_ignore_ascii_case("ERROR") || entry_type.eq_ignore_ascii_case("ERROR_MESSAGE") {
            let reason = extract_error_snippet(if content.is_empty() {
                "Execution halted with error"
            } else {
                content
            });
            pending_error = Some((reason, entry_ts));
            last_status_running = false;
            continue;
        }

        // Recovery clears prior pending errors once a real model response completes cleanly
        if entry_type.eq_ignore_ascii_case("PLANNER_RESPONSE") && status.eq_ignore_ascii_case("DONE") {
            pending_quota = None;
            pending_error = None;
            last_status_running = false;
            if entry_ts > last_recovery_ts {
                last_recovery_ts = entry_ts;
            }
            continue;
        }

        if status.eq_ignore_ascii_case("RUNNING") {
            last_status_running = true;
        } else if status.eq_ignore_ascii_case("DONE") {
            last_status_running = false;
        }
    }

    signal.last_entry_ts = last_ts;
    signal.last_recovery_ts = last_recovery_ts;

    if let Some((reason, est_reset_ts, err_ts)) = pending_quota {
        let ready = est_reset_ts.map(|t| now_ts >= t).unwrap_or(false);
        let reset_text = est_reset_ts.map(|t| {
            let rem = t - now_ts;
            if rem <= 0 {
                "Ready".to_string()
            } else {
                format_remaining_duration(rem)
            }
        });
        signal.health_state = "quota_blocked";
        signal.reason = reason;
        signal.estimated_reset_ts = est_reset_ts;
        signal.reset_in_text = reset_text;
        signal.ready_to_resume = ready;
        signal.error_ts = err_ts;
        return signal;
    }

    if let Some((reason, err_ts)) = pending_error {
        signal.health_state = "error_halted";
        signal.reason = reason;
        signal.error_ts = err_ts;
        return signal;
    }

    if last_status_running && last_ts > 0 && (now_ts - last_ts) >= STALL_THRESHOLD_SECS {
        signal.health_state = "stalled";
        signal.reason = format!(
            "No progress for {} while step remained running",
            format_remaining_duration(now_ts - last_ts)
        );
        return signal;
    }

    signal
}

fn inspect_transcript(env_dir: &Path, cid: &str, now_ts: i64) -> TranscriptSignal {
    let path = env_dir
        .join("brain")
        .join(cid)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    if !path.exists() {
        return TranscriptSignal {
            health_state: "none",
            reason: String::new(),
            reset_in_text: None,
            estimated_reset_ts: None,
            ready_to_resume: false,
            last_entry_ts: 0,
            error_ts: 0,
            last_recovery_ts: 0,
        };
    }
    let lines = read_tail_lines(&path);
    analyze_transcript_lines(&lines, now_ts)
}

fn read_summaries_from_db(source: &'static str, env_dir: &Path, cutoff_ts: i64) -> Vec<RawConvoRow> {
    let db_path = env_dir.join("conversation_summaries.db");
    let Ok(conn) = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return Vec::new();
    };

    let mut available_cols = HashSet::new();
    if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(conversation_summaries)") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
            for col in rows.flatten() {
                available_cols.insert(col);
            }
        }
    }
    if !available_cols.contains("conversation_id") || !available_cols.contains("last_modified_time") {
        return Vec::new();
    }

    let sel = |col: &str, fallback: &str| {
        if available_cols.contains(col) {
            col.to_string()
        } else {
            format!("{} AS {}", fallback, col)
        }
    };

    let sql = format!(
        "SELECT conversation_id, {}, {}, {}, last_modified_time, {}, {}, {}, {}, {}, {} FROM conversation_summaries",
        sel("title", "''"),
        sel("preview", "''"),
        sel("step_count", "0"),
        sel("workspace_uris", "'[]'"),
        sel("status", "''"),
        sel("parent_conversation_id", "''"),
        sel("agent_name", "''"),
        sel("not_fully_idle", "0"),
        sel("killed", "0"),
    );

    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };

    let Ok(rows) = stmt.query_map([], |row| {
        let cid: String = row.get(0)?;
        let title: String = row.get(1).unwrap_or_default();
        let preview: String = row.get(2).unwrap_or_default();
        let step_count: i64 = row.get(3).unwrap_or(0);
        let lmt: String = row.get(4).unwrap_or_default();
        let ws_raw: String = row.get(5).unwrap_or_default();
        let status: String = row.get(6).unwrap_or_default();
        let parent_cid: String = row.get(7).unwrap_or_default();
        let agent_name: String = row.get(8).unwrap_or_default();
        let nfi: i64 = row.get(9).unwrap_or(0);
        let killed: i64 = row.get(10).unwrap_or(0);
        Ok((cid, title, preview, step_count, lmt, ws_raw, status, parent_cid, agent_name, nfi, killed))
    }) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for r in rows.flatten() {
        let ts = parse_summary_timestamp(&r.4);
        if ts < cutoff_ts {
            continue;
        }
        let workspaces: Vec<String> = serde_json::from_str(&r.5).unwrap_or_default();
        out.push(RawConvoRow {
            cid: r.0,
            title: r.1,
            preview: r.2,
            step_count: r.3,
            ts,
            workspaces,
            status: r.6,
            parent_cid: r.7,
            agent_name: r.8,
            not_fully_idle: r.9 != 0,
            killed: r.10 != 0,
            source,
            env_dir: env_dir.to_path_buf(),
        });
    }
    out
}

fn resolve_root_parent<'a>(cid: &'a str, parents: &'a HashMap<String, String>) -> &'a str {
    let mut current = cid;
    let mut visited = HashSet::new();
    while let Some(parent) = parents.get(current) {
        if parent.is_empty() || !visited.insert(current) {
            break;
        }
        current = parent.as_str();
    }
    current
}

fn is_superseded_by_parent_recovery(parent_recovery_ts: i64, child_sig: &TranscriptSignal) -> bool {
    if parent_recovery_ts <= 0 {
        return false;
    }
    let child_ts = if child_sig.error_ts > 0 {
        child_sig.error_ts
    } else {
        child_sig.last_entry_ts
    };
    child_ts > 0 && parent_recovery_ts > child_ts
}

fn signal_severity(state: &str) -> u8 {
    match state {
        "quota_blocked" => 0,
        "error_halted" => 1,
        "stalled" => 2,
        "active" => 3,
        _ => 4,
    }
}

fn resolve_project_from_workspaces(workspaces: &[String]) -> (String, String, String) {
    for ws in workspaces {
        let (key, display) = normalize_workspace_key(ws);
        if !key.is_empty() {
            let name = Path::new(&display)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&display)
                .to_string();
            return (key, display, name);
        }
    }
    (String::new(), String::new(), "Unknown Project".to_string())
}

pub fn scan_session_watchtower(
    hours: Option<u64>,
    source_filter: Option<String>,
    include_active: Option<bool>,
) -> Result<SessionWatchtowerReport, String> {
    let window_hours = hours.unwrap_or(DEFAULT_WINDOW_HOURS).max(1).min(720);
    let show_active = include_active.unwrap_or(true);
    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let cutoff_ts = now_ts.saturating_sub((window_hours * 3_600) as i64);

    let normalized_filter = source_filter
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty() && s != "all");

    // Always scan all environments first so a newer snapshot in Platform/CLI
    // supersedes a stale failed snapshot of the same conversation_id in IDE.
    let envs = discover_env_dirs(None);
    let mut merged: HashMap<String, RawConvoRow> = HashMap::new();

    for (src, dir) in envs {
        for row in read_summaries_from_db(src, &dir, cutoff_ts) {
            let replace = merged
                .get(&row.cid)
                .map(|existing| {
                    row.ts > existing.ts
                        || (row.ts == existing.ts && row.step_count > existing.step_count)
                        || (row.ts == existing.ts
                            && row.step_count == existing.step_count
                            && row.source == "ide")
                })
                .unwrap_or(true);
            if replace {
                merged.insert(row.cid.clone(), row);
            }
        }
    }

    let parent_map: HashMap<String, String> = merged
        .iter()
        .filter(|(_, r)| !r.parent_cid.is_empty())
        .map(|(cid, r)| (cid.clone(), r.parent_cid.clone()))
        .collect();

    let mut children_by_root: HashMap<String, Vec<RawConvoRow>> = HashMap::new();
    let mut top_level: Vec<RawConvoRow> = Vec::new();

    for row in merged.values() {
        if row.parent_cid.is_empty() {
            top_level.push(row.clone());
        } else {
            let root = resolve_root_parent(&row.cid, &parent_map);
            children_by_root
                .entry(root.to_string())
                .or_default()
                .push(row.clone());
        }
    }

    top_level.sort_by(|a, b| b.ts.cmp(&a.ts));
    top_level.truncate(MAX_DEEP_SCAN_CONVOS);

    let activity_map = load_project_activity_map();
    let mut sessions = Vec::new();
    let mut active_count = 0usize;
    let mut quota_blocked_count = 0usize;
    let mut error_halted_count = 0usize;
    let mut stalled_count = 0usize;

    for row in top_level {
        if let Some(ref f) = normalized_filter {
            if f != row.source {
                continue;
            }
        }
        let mut best_signal = inspect_transcript(&row.env_dir, &row.cid, now_ts);
        let parent_recovery_ts = best_signal.last_recovery_ts;
        let mut matched_subagent: Option<String> = None;
        let mut latest_ts = row.ts.max(best_signal.last_entry_ts);
        let mut total_steps = row.step_count;

        if let Some(children) = children_by_root.get_mut(&row.cid) {
            children.sort_by(|a, b| b.ts.cmp(&a.ts));
            for child in children.iter().take(MAX_CHILD_TRANSCRIPTS_PER_PARENT) {
                if child.ts > latest_ts {
                    latest_ts = child.ts;
                }
                total_steps += child.step_count;
                let child_sig = inspect_transcript(&child.env_dir, &child.cid, now_ts);
                if child_sig.last_entry_ts > latest_ts {
                    latest_ts = child_sig.last_entry_ts;
                }
                // Ignore stale child errors when the parent completed a clean model turn afterward
                if child_sig.health_state != "none"
                    && is_superseded_by_parent_recovery(parent_recovery_ts, &child_sig)
                {
                    continue;
                }
                if signal_severity(child_sig.health_state) < signal_severity(best_signal.health_state) {
                    best_signal = child_sig;
                    if !child.agent_name.trim().is_empty() {
                        matched_subagent = Some(child.agent_name.clone());
                    }
                }
            }
        }

        // Fallback to SQLite state flags when transcript tail has no explicit error
        let (health_state, reason, reset_in_text, estimated_reset_ts, ready_to_resume) =
            if best_signal.health_state != "none" {
                (
                    best_signal.health_state,
                    best_signal.reason,
                    best_signal.reset_in_text,
                    best_signal.estimated_reset_ts,
                    best_signal.ready_to_resume,
                )
            } else if row.killed && row.not_fully_idle {
                (
                    "error_halted",
                    "Session terminated before reaching idle state".to_string(),
                    None,
                    None,
                    false,
                )
            } else if row.status == "CASCADE_RUN_STATUS_RUNNING" || row.not_fully_idle {
                let idle_secs = now_ts.saturating_sub(latest_ts);
                if idle_secs >= STALL_THRESHOLD_SECS {
                    (
                        "stalled",
                        format!(
                            "Waiting or stuck without activity for {}",
                            format_remaining_duration(idle_secs)
                        ),
                        None,
                        None,
                        false,
                    )
                } else {
                    (
                        "active",
                        "Running normally".to_string(),
                        None,
                        None,
                        false,
                    )
                }
            } else {
                continue;
            };

        match health_state {
            "quota_blocked" => quota_blocked_count += 1,
            "error_halted" => error_halted_count += 1,
            "stalled" => stalled_count += 1,
            "active" => {
                active_count += 1;
                if !show_active {
                    continue;
                }
            }
            _ => continue,
        }

        let (ws_key, workspace_path, project_name) = resolve_project_from_workspaces(&row.workspaces);
        let account_email = if !ws_key.is_empty() {
            activity_map
                .get(&ws_key)
                .and_then(|list| list.iter().max_by_key(|a| a.last_seen_ts))
                .map(|a| a.email.clone())
        } else {
            None
        };

        let title = if !row.title.trim().is_empty() {
            row.title.trim().to_string()
        } else if !row.preview.trim().is_empty() {
            row.preview.chars().take(72).collect::<String>()
        } else {
            "Untitled Session".to_string()
        };

        sessions.push(WatchedSessionItem {
            conversation_id: row.cid,
            title,
            project_name,
            workspace_path,
            source: row.source.to_string(),
            health_state: health_state.to_string(),
            reason,
            reset_in_text,
            estimated_reset_ts,
            ready_to_resume,
            step_count: total_steps,
            last_activity_ts: latest_ts,
            subagent_name: matched_subagent,
            account_email,
        });
    }

    sessions.sort_by(|a, b| {
        signal_severity(&a.health_state)
            .cmp(&signal_severity(&b.health_state))
            .then_with(|| b.ready_to_resume.cmp(&a.ready_to_resume))
            .then_with(|| b.last_activity_ts.cmp(&a.last_activity_ts))
    });

    let attention_count = quota_blocked_count + error_halted_count + stalled_count;

    Ok(SessionWatchtowerReport {
        scanned_at: now_ts,
        window_hours,
        active_count,
        attention_count,
        quota_blocked_count,
        error_halted_count,
        stalled_count,
        sessions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_reset_duration_hms() {
        let (text, secs) = parse_reset_duration("Individual quota reached. Resets in 3h32m5s.").unwrap();
        assert_eq!(text, "3h 32m");
        assert_eq!(secs, 3 * 3600 + 32 * 60 + 5);
    }

    #[test]
    fn test_parse_reset_duration_ms() {
        let (text, secs) = parse_reset_duration("Resets in 45m10s").unwrap();
        assert_eq!(text, "45m");
        assert_eq!(secs, 45 * 60 + 10);
    }

    #[test]
    fn test_classify_env_source() {
        assert_eq!(classify_env_source("antigravity"), Some("platform"));
        assert_eq!(classify_env_source("antigravity_ide"), Some("ide"));
        assert_eq!(classify_env_source("antigravity-ide"), Some("ide"));
        assert_eq!(classify_env_source("antigravity_s1"), Some("ide"));
        assert_eq!(classify_env_source("antigravity-cli"), Some("cli"));
        assert_eq!(classify_env_source("logs"), None);
    }

    #[test]
    fn test_transcript_detects_quota_and_recovery() {
        let lines = vec![
            r#"{"type":"SYSTEM_MESSAGE","status":"DONE","source":"SYSTEM","created_at":"2026-12-23T10:00:00Z","content":"Error Individual quota reached. Please upgrade. Resets in 2h0m0s."}"#.to_string(),
        ];
        let sig = analyze_transcript_lines(&lines, 1_798_020_000 + 100);
        assert_eq!(sig.health_state, "quota_blocked");
        assert!(sig.estimated_reset_ts.is_some());

        let mut recovered = lines;
        recovered.push(
            r#"{"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","created_at":"2026-12-23T12:05:00Z","content":"Continuing work now."}"#.to_string(),
        );
        let sig2 = analyze_transcript_lines(&recovered, 1_798_027_600);
        assert_eq!(sig2.health_state, "none");
    }

    #[test]
    fn test_transcript_ignores_normal_quota_discussion() {
        let lines = vec![
            r#"{"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","created_at":"2026-12-23T10:00:00Z","content":"Checking Individual quota reached handling in code."}"#.to_string(),
        ];
        let sig = analyze_transcript_lines(&lines, 1_798_020_100);
        assert_eq!(sig.health_state, "none");
    }

    #[test]
    fn test_resolve_project_from_uri() {
        let uris = vec!["file:///d%3A/Ershad%20Zolfi/programming/coding%20with%20Gemini/Guidegram".to_string()];
        let (_key, display, name) = resolve_project_from_workspaces(&uris);
        assert_eq!(name, "Guidegram");
        assert!(display.to_lowercase().contains("guidegram"));
    }

    #[test]
    fn test_child_error_superseded_by_parent_recovery() {
        let child_lines = vec![
            r#"{"type":"GENERIC","status":"ERROR","source":"MODEL","created_at":"2026-12-22T18:31:24Z","content":"Encountered error in step execution: no edits were applied"}"#.to_string(),
        ];
        let child_sig = analyze_transcript_lines(&child_lines, 1_798_050_000);
        assert_eq!(child_sig.health_state, "error_halted");
        assert!(child_sig.error_ts > 0);

        let parent_recovered_lines = vec![
            r#"{"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","created_at":"2026-12-22T19:40:57Z","content":"Pushed cleanly."}"#.to_string(),
        ];
        let parent_sig = analyze_transcript_lines(&parent_recovered_lines, 1_798_050_000);
        assert!(is_superseded_by_parent_recovery(parent_sig.last_recovery_ts, &child_sig));

        let parent_earlier_lines = vec![
            r#"{"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","created_at":"2026-12-22T18:00:00Z","content":"Started worker."}"#.to_string(),
        ];
        let parent_earlier = analyze_transcript_lines(&parent_earlier_lines, 1_798_050_000);
        assert!(!is_superseded_by_parent_recovery(parent_earlier.last_recovery_ts, &child_sig));
    }
}
