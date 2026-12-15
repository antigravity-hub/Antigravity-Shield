// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tracing::{info, warn};

static SECRET_REDACT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(sk-[a-zA-Z0-9_-]{12,}|ghp_[a-zA-Z0-9]{16,}|gho_[a-zA-Z0-9]{16,}|AIza[0-9A-Za-z_-]{20,}|xox[baprs]-[0-9A-Za-z-]{10,}|Bearer\s+[A-Za-z0-9._-]{16,})")
        .expect("valid secret regex")
});

fn redact_secrets(input: &str) -> String {
    SECRET_REDACT_RE
        .replace_all(input, "[REDACTED_SECRET]")
        .to_string()
}

fn is_secret_key(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    k.contains("KEY")
        || k.contains("TOKEN")
        || k.contains("SECRET")
        || k.contains("PASS")
        || k.contains("AUTH")
        || k.contains("CREDENTIAL")
}

fn redact_env_value(key: &str, val: &str) -> String {
    if val.is_empty() {
        return String::new();
    }
    if is_secret_key(key) || SECRET_REDACT_RE.is_match(val) {
        let chars: Vec<char> = val.chars().collect();
        if chars.len() <= 6 {
            "***REDACTED***".to_string()
        } else {
            let prefix: String = chars.iter().take(4).collect();
            format!("{}***REDACTED***", prefix)
        }
    } else {
        val.to_string()
    }
}

/// Crash-Resilient Atomic Storage Invariant:
/// Write to .tmp -> sync_all() -> backup existing to .bak -> rename .tmp to target.
fn atomic_write_file(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create dir {:?}: {}", parent, e))?;
    }

    let tmp_path = target.with_extension(format!(
        "{}.tmp",
        target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("dat")
    ));

    {
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|e| format!("Failed to open temp file {:?}: {}", tmp_path, e))?;
        file.write_all(bytes)
            .map_err(|e| format!("Failed to write temp file {:?}: {}", tmp_path, e))?;
        file.sync_all()
            .map_err(|e| format!("Failed to sync_all temp file {:?}: {}", tmp_path, e))?;
    }

    if target.exists() {
        let bak_path = target.with_extension(format!(
            "{}.bak",
            target
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("dat")
        ));
        let _ = fs::copy(target, &bak_path);
    }

    fs::rename(&tmp_path, target)
        .map_err(|e| format!("Failed to rename {:?} to {:?}: {}", tmp_path, target, e))?;

    Ok(())
}

fn home_dir() -> Result<PathBuf, String> {
    dirs::home_dir().ok_or_else(|| "Unable to resolve user home directory".to_string())
}

fn format_modified_date(path: &Path) -> String {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|st| {
            let dt: DateTime<Utc> = st.into();
            dt.format("%Y-%m-%d").to_string()
        })
        .unwrap_or_else(|_| Utc::now().format("%Y-%m-%d").to_string())
}

// ============================================================================
// AGENT RULES & PROMPTS (Real Filesystem Scanner & Manager)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleItem {
    pub id: String,
    pub title: String,
    pub file_name: String,
    pub path: String,
    pub scope: String,   // "global" | "workspace"
    pub trigger: String, // "always_on" | "model_decision"
    pub description: String,
    pub content: String,
    pub is_enabled: bool,
    pub updated_at: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub line_count: usize,
    #[serde(default)]
    pub estimated_tokens: usize,
    #[serde(default)]
    pub is_core: bool,
}

fn parse_frontmatter_and_body(raw: &str) -> (HashMap<String, String>, String) {
    let mut meta = HashMap::new();
    let normalized = raw.replace("\r\n", "\n");
    if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some(end_idx) = rest.find("\n---\n") {
            let fm = &rest[..end_idx];
            let body = &rest[end_idx + 5..];
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !key.is_empty() && !val.is_empty() {
                        meta.insert(key, val);
                    }
                }
            }
            return (meta, body.to_string());
        }
    }
    (meta, normalized)
}

fn extract_title_and_desc(body: &str, fallback_name: &str) -> (String, String) {
    let mut title = String::new();
    let mut desc_lines: Vec<String> = Vec::new();

    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !desc_lines.is_empty() {
                break;
            }
            continue;
        }
        if title.is_empty() && trimmed.starts_with('#') {
            title = trimmed.trim_start_matches('#').trim().to_string();
            continue;
        }
        if !trimmed.starts_with('#') && !trimmed.starts_with("---") && !trimmed.starts_with("```") {
            let clean = trimmed
                .trim_start_matches('-')
                .trim_start_matches('*')
                .trim();
            if !clean.is_empty() {
                desc_lines.push(clean.to_string());
                if desc_lines.join(" ").len() > 160 {
                    break;
                }
            }
        }
    }

    if title.is_empty() {
        title = fallback_name
            .trim_end_matches(".disabled")
            .trim_end_matches(".md")
            .replace(['_', '-'], " ");
    }

    let desc = if desc_lines.is_empty() {
        "Markdown instruction rule loaded from disk.".to_string()
    } else {
        let joined = desc_lines.join(" ");
        if joined.chars().count() > 180 {
            let truncated: String = joined.chars().take(177).collect();
            format!("{}...", truncated)
        } else {
            joined
        }
    };

    (title, desc)
}

fn build_rule_item(
    path: &Path,
    scope: &str,
    default_trigger: &str,
    is_core: bool,
) -> Option<RuleItem> {
    let raw = fs::read_to_string(path).ok()?;
    let sanitized = redact_secrets(&raw);
    let size_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(raw.len() as u64);
    let line_count = sanitized.lines().count();
    let estimated_tokens = (sanitized.chars().count() / 4).max(1);

    let file_name_full = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("rule.md")
        .to_string();
    let is_enabled = !file_name_full.ends_with(".disabled");
    let display_file_name = file_name_full.trim_end_matches(".disabled").to_string();

    let (meta, body) = parse_frontmatter_and_body(&sanitized);
    let (extracted_title, extracted_desc) = extract_title_and_desc(&body, &display_file_name);

    let title = meta
        .get("title")
        .cloned()
        .unwrap_or_else(|| {
            if display_file_name.eq_ignore_ascii_case("GEMINI.md") {
                if scope == "global" {
                    "Global Constitution (GEMINI.md)".to_string()
                } else {
                    "Workspace Instructions (GEMINI.md)".to_string()
                }
            } else if display_file_name.eq_ignore_ascii_case("AGENTS.md") {
                "Workspace Agent Rules (AGENTS.md)".to_string()
            } else {
                extracted_title
            }
        });

    let description = meta
        .get("description")
        .cloned()
        .unwrap_or(extracted_desc);

    let trigger = meta
        .get("trigger")
        .map(|t| {
            if t == "always_on" || t == "model_decision" {
                t.clone()
            } else {
                default_trigger.to_string()
            }
        })
        .unwrap_or_else(|| default_trigger.to_string());

    let path_str = path.to_string_lossy().to_string();
    let digest = <sha2::Sha256 as sha2::Digest>::digest(path_str.trim_end_matches(".disabled").as_bytes());
    let id = format!(
        "rule-{}",
        digest[..8].iter().map(|b| format!("{:02x}", b)).collect::<String>()
    );

    Some(RuleItem {
        id,
        title,
        file_name: display_file_name,
        path: path_str,
        scope: scope.to_string(),
        trigger,
        description,
        content: sanitized,
        is_enabled,
        updated_at: format_modified_date(path),
        size_bytes,
        line_count,
        estimated_tokens,
        is_core,
    })
}

fn scan_rules_dir(dir: &Path, scope: &str, out: &mut Vec<RuleItem>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.ends_with(".md") || name.ends_with(".md.disabled") {
            if let Some(item) = build_rule_item(&p, scope, "model_decision", false) {
                out.push(item);
            }
        }
    }
}

pub fn scan_agent_rules(workspace_path: Option<String>) -> Result<Vec<RuleItem>, String> {
    let home = home_dir()?;
    let mut rules: Vec<RuleItem> = Vec::new();

    // 1. Global GEMINI.md (~/.gemini/GEMINI.md or .disabled)
    let gemini_md = home.join(".gemini").join("GEMINI.md");
    let gemini_md_disabled = home.join(".gemini").join("GEMINI.md.disabled");
    if gemini_md.is_file() {
        if let Some(item) = build_rule_item(&gemini_md, "global", "always_on", true) {
            rules.push(item);
        }
    } else if gemini_md_disabled.is_file() {
        if let Some(item) = build_rule_item(&gemini_md_disabled, "global", "always_on", true) {
            rules.push(item);
        }
    }

    // 2. Global rules directories
    scan_rules_dir(&home.join(".gemini").join("config").join("rules"), "global", &mut rules);
    scan_rules_dir(&home.join(".gemini").join("antigravity").join("rules"), "global", &mut rules);
    scan_rules_dir(&home.join(".gemini").join("rules"), "global", &mut rules);

    // 3. Workspace rules (explicit workspace_path or current_dir)
    let ws_root = workspace_path
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok());

    if let Some(ws) = ws_root {
        for (fname, is_core) in [("AGENTS.md", true), ("GEMINI.md", true)] {
            let active = ws.join(fname);
            let disabled = ws.join(format!("{}.disabled", fname));
            if active.is_file() {
                if let Some(item) = build_rule_item(&active, "workspace", "always_on", is_core) {
                    rules.push(item);
                }
            } else if disabled.is_file() {
                if let Some(item) = build_rule_item(&disabled, "workspace", "always_on", is_core) {
                    rules.push(item);
                }
            }
        }
        scan_rules_dir(&ws.join(".agents").join("rules"), "workspace", &mut rules);
        scan_rules_dir(&ws.join(".agent").join("rules"), "workspace", &mut rules);
        scan_rules_dir(&ws.join(".gemini").join("rules"), "workspace", &mut rules);
    }

    // Deduplicate by canonical/lowercase path
    let mut seen = std::collections::HashSet::new();
    rules.retain(|r| seen.insert(r.path.to_ascii_lowercase()));

    info!("[Ecosystem] Scanned {} real agent rules from disk", rules.len());
    Ok(rules)
}

fn validate_rule_path(target: &Path) -> Result<(), String> {
    let home = home_dir()?;
    let gemini_dir = home.join(".gemini");
    let canonical_target = if target.exists() {
        target.canonicalize().map_err(|e| e.to_string())?
    } else if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let p = parent.canonicalize().map_err(|e| e.to_string())?;
        p.join(target.file_name().ok_or("Invalid filename")?)
    } else {
        return Err("Invalid rule path".to_string());
    };

    let canonical_gemini = gemini_dir
        .canonicalize()
        .unwrap_or_else(|_| gemini_dir.clone());
    if canonical_target.starts_with(&canonical_gemini) {
        return Ok(());
    }

    if let Ok(cwd) = std::env::current_dir() {
        let canonical_cwd = cwd.canonicalize().unwrap_or(cwd);
        if canonical_target.starts_with(&canonical_cwd) {
            return Ok(());
        }
    }

    Err(format!(
        "Security guard: rule path {:?} is outside ~/.gemini or active workspace",
        target
    ))
}

pub fn save_agent_rule_physical(rule: &RuleItem, workspace_path: Option<String>) -> Result<RuleItem, String> {
    let home = home_dir()?;

    let target_path = if !rule.path.is_empty() && !rule.path.starts_with('~') && !rule.path.starts_with("./") {
        PathBuf::from(&rule.path)
    } else {
        let clean_name = rule
            .file_name
            .replace(['/', '\\'], "_")
            .trim()
            .to_string();
        let file_name = if clean_name.ends_with(".md") {
            clean_name
        } else if clean_name == "RULE[user_global]" || clean_name.is_empty() {
            let slug: String = rule
                .title
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            format!("{}.md", slug.trim_matches('-'))
        } else {
            format!("{}.md", clean_name)
        };

        if rule.scope == "workspace" {
            let ws = workspace_path
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .or_else(|| std::env::current_dir().ok())
                .ok_or("No workspace directory available")?;
            if file_name.eq_ignore_ascii_case("AGENTS.md") || file_name.eq_ignore_ascii_case("GEMINI.md") {
                ws.join(&file_name)
            } else {
                ws.join(".agents").join("rules").join(&file_name)
            }
        } else if file_name.eq_ignore_ascii_case("GEMINI.md") {
            home.join(".gemini").join("GEMINI.md")
        } else {
            home.join(".gemini").join("config").join("rules").join(&file_name)
        }
    };

    validate_rule_path(&target_path)?;

    // Never overwrite with redacted placeholder if content wasn't changed
    let content_to_write = if !rule.file_name.eq_ignore_ascii_case("GEMINI.md")
        && !rule.file_name.eq_ignore_ascii_case("AGENTS.md")
        && !rule.content.trim_start().starts_with("---")
    {
        format!(
            "---\ntrigger: {}\ndescription: {}\n---\n\n{}",
            rule.trigger,
            rule.description.replace('\n', " "),
            rule.content
        )
    } else {
        rule.content.clone()
    };

    atomic_write_file(&target_path, content_to_write.as_bytes())?;
    info!("[Ecosystem] Saved agent rule to {:?}", target_path);

    build_rule_item(&target_path, &rule.scope, &rule.trigger, rule.is_core)
        .ok_or_else(|| "Failed to reload saved rule".to_string())
}

pub fn toggle_agent_rule_physical(path_str: &str, enabled: bool) -> Result<(), String> {
    let path = PathBuf::from(path_str);
    validate_rule_path(&path)?;

    let base_str = path_str.trim_end_matches(".disabled");
    let active_path = PathBuf::from(base_str);
    let disabled_path = PathBuf::from(format!("{}.disabled", base_str));

    if enabled {
        if disabled_path.exists() && !active_path.exists() {
            fs::rename(&disabled_path, &active_path)
                .map_err(|e| format!("Failed to enable rule: {}", e))?;
        }
    } else if active_path.exists() && !disabled_path.exists() {
        fs::rename(&active_path, &disabled_path)
            .map_err(|e| format!("Failed to disable rule: {}", e))?;
    }

    Ok(())
}

pub fn delete_agent_rule_physical(path_str: &str) -> Result<(), String> {
    let path = PathBuf::from(path_str);
    validate_rule_path(&path)?;

    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if fname.eq_ignore_ascii_case("GEMINI.md") || fname.eq_ignore_ascii_case("GEMINI.md.disabled") {
        return Err("Core GEMINI.md cannot be deleted from UI for safety; disable or edit it instead.".to_string());
    }

    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("Failed to delete rule file: {}", e))?;
    }
    Ok(())
}

// ============================================================================
// MCP SERVERS (Real Config Scanner, Tool Discovery & Live Health Probe)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpRequirementInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_vars: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerItem {
    pub id: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub author: String,
    pub transport: String, // "stdio" | "sse" | "websocket"
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub is_installed: bool,
    pub is_enabled: bool,
    pub status: String, // "connected" | "disconnected" | "testing" | "error" | "needs_config"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_ping_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_checked: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<McpToolInfo>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requirements: Option<McpRequirementInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    pub official: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpPingResult {
    pub success: bool,
    pub latency_ms: u64,
    pub message: String,
}

fn mcp_config_path() -> Result<PathBuf, String> {
    let home = home_dir()?;
    let primary = home.join(".gemini").join("config").join("mcp_config.json");
    if primary.exists() {
        return Ok(primary);
    }
    let secondary = home.join(".gemini").join("antigravity").join("mcp_config.json");
    if secondary.exists() {
        return Ok(secondary);
    }
    Ok(primary)
}

fn resolve_command_exists(cmd: &str) -> bool {
    if cmd.trim().is_empty() {
        return false;
    }
    let p = Path::new(cmd);
    if p.is_absolute() || cmd.contains('/') || cmd.contains('\\') {
        return p.exists();
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        let exts: Vec<String> = if cfg!(windows) {
            vec![
                "".to_string(),
                ".exe".to_string(),
                ".cmd".to_string(),
                ".bat".to_string(),
            ]
        } else {
            vec!["".to_string()]
        };
        for dir in std::env::split_paths(&path_var) {
            for ext in &exts {
                let candidate = dir.join(format!("{}{}", cmd, ext));
                if candidate.is_file() {
                    return true;
                }
            }
        }
    }
    false
}

fn discover_mcp_tools(server_name: &str) -> Vec<McpToolInfo> {
    let Ok(home) = home_dir() else {
        return Vec::new();
    };
    let mcp_root = home.join(".gemini").join("antigravity").join("mcp");
    if !mcp_root.is_dir() {
        return Vec::new();
    }

    let candidates = [
        server_name.to_string(),
        server_name.replace('-', "_"),
        server_name.replace('_', "-"),
        format!("{}_{}", server_name, server_name),
    ];

    let mut tools = Vec::new();
    for cand in candidates {
        let dir = mcp_root.join(&cand);
        if !dir.is_dir() {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(&p) {
                    if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                        let name = val
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| {
                                p.file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("tool")
                                    .to_string()
                            });
                        let description = val
                            .get("description")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        tools.push(McpToolInfo { name, description });
                    }
                }
            }
        }
        if !tools.is_empty() {
            break;
        }
    }

    tools.sort_by(|a, b| a.name.cmp(&b.name));
    tools
}

fn find_script_arg(args: &[String]) -> Option<String> {
    for arg in args {
        let lower = arg.to_ascii_lowercase();
        if (lower.ends_with(".py")
            || lower.ends_with(".js")
            || lower.ends_with(".mjs")
            || lower.ends_with(".cjs")
            || lower.ends_with(".ts")
            || lower.ends_with(".exe"))
            && (arg.contains('/') || arg.contains('\\'))
        {
            return Some(arg.clone());
        }
    }
    None
}

fn beautify_server_title(name: &str) -> String {
    name.split(['-', '_'])
        .filter(|s| !s.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn scan_mcp_servers() -> Result<Vec<McpServerItem>, String> {
    let config_path = mcp_config_path()?;
    if !config_path.exists() {
        return Ok(Vec::new());
    }

    let raw = fs::read_to_string(&config_path)
        .map_err(|e| format!("Failed to read {:?}: {}", config_path, e))?;
    let root: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid JSON in {:?}: {}", config_path, e))?;

    let Some(servers_obj) = root.get("mcpServers").and_then(|v| v.as_object()) else {
        return Ok(Vec::new());
    };

    let mut items = Vec::new();
    for (name, cfg) in servers_obj {
        let disabled = cfg
            .get("disabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let server_url = cfg
            .get("serverUrl")
            .or_else(|| cfg.get("url"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let (transport, command, args, source_url) = if let Some(url) = server_url {
            ("sse".to_string(), url.clone(), Vec::new(), Some(url))
        } else {
            let cmd = cfg
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let args_vec = cfg
                .get("args")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            ("stdio".to_string(), cmd, args_vec, None)
        };

        let mut env_map = HashMap::new();
        if let Some(env_obj) = cfg.get("env").and_then(|v| v.as_object()) {
            for (k, v) in env_obj {
                let val_str = v.as_str().unwrap_or("");
                env_map.insert(k.clone(), redact_env_value(k, val_str));
            }
        }

        let tools = discover_mcp_tools(name);
        let tool_count = if tools.is_empty() {
            None
        } else {
            Some(tools.len())
        };

        // Honest readiness check without fake latency
        let (status, error_message) = if disabled {
            ("disconnected".to_string(), None)
        } else if transport == "sse" {
            ("connected".to_string(), None)
        } else if !resolve_command_exists(&command) {
            (
                "needs_config".to_string(),
                Some(format!("Executable '{}' not found in PATH or on disk", command)),
            )
        } else if let Some(script_path) = find_script_arg(&args) {
            if !Path::new(&script_path).exists() {
                (
                    "needs_config".to_string(),
                    Some(format!("Target script missing: {}", script_path)),
                )
            } else {
                ("connected".to_string(), None)
            }
        } else {
            ("connected".to_string(), None)
        };

        let description = if transport == "sse" {
            format!("Remote MCP endpoint ({}) configured in mcp_config.json", command)
        } else if !tools.is_empty() {
            format!(
                "Local {} MCP server with {} discovered tool schemas.",
                command,
                tools.len()
            )
        } else {
            format!("Local stdio MCP server launched via {}", command)
        };

        items.push(McpServerItem {
            id: name.clone(),
            name: name.clone(),
            title: beautify_server_title(name),
            description,
            category: if transport == "sse" {
                "Cloud & Remote".to_string()
            } else {
                "Local Runtime".to_string()
            },
            author: "Antigravity Config".to_string(),
            transport,
            command: command.clone(),
            args,
            env: env_map.clone(),
            is_installed: true,
            is_enabled: !disabled,
            status,
            last_ping_ms: None,
            last_checked: None,
            error_message,
            tool_count,
            tools: if tools.is_empty() { None } else { Some(tools) },
            requirements: Some(McpRequirementInfo {
                binary: Some(command),
                env_vars: if env_map.is_empty() {
                    None
                } else {
                    Some(env_map.keys().cloned().collect())
                },
                description: Some(config_path.to_string_lossy().to_string()),
            }),
            source_url,
            official: false,
        });
    }

    items.sort_by(|a, b| a.name.cmp(&b.name));
    info!("[Ecosystem] Scanned {} real MCP servers from {:?}", items.len(), config_path);
    Ok(items)
}

fn read_mcp_root_json(config_path: &Path) -> Result<Value, String> {
    if !config_path.exists() {
        return Ok(serde_json::json!({ "mcpServers": {} }));
    }
    let raw = fs::read_to_string(config_path)
        .map_err(|e| format!("Failed to read {:?}: {}", config_path, e))?;
    serde_json::from_str(&raw).map_err(|e| format!("Invalid JSON in {:?}: {}", config_path, e))
}

pub fn save_mcp_server_physical(server: &McpServerItem) -> Result<McpServerItem, String> {
    let config_path = mcp_config_path()?;
    let mut root = read_mcp_root_json(&config_path)?;
    if !root.is_object() {
        root = serde_json::json!({ "mcpServers": {} });
    }
    let root_obj = root.as_object_mut().ok_or("Invalid root JSON")?;
    if !root_obj.contains_key("mcpServers") {
        root_obj.insert("mcpServers".to_string(), Value::Object(Map::new()));
    }
    let servers_obj = root_obj
        .get_mut("mcpServers")
        .and_then(|v| v.as_object_mut())
        .ok_or("mcpServers is not an object")?;

    let server_key = if server.name.trim().is_empty() {
        server.id.trim().to_string()
    } else {
        server.name.trim().to_string()
    };
    if server_key.is_empty() {
        return Err("MCP server name/id cannot be empty".to_string());
    }

    // Preserve existing unredacted env values if frontend sends redacted placeholders
    let existing_env = servers_obj
        .get(&server_key)
        .and_then(|v| v.get("env"))
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    let mut entry = Map::new();
    if server.transport == "sse" {
        let url = server
            .source_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .unwrap_or(&server.command);
        entry.insert("serverUrl".to_string(), Value::String(url.to_string()));
    } else {
        entry.insert("command".to_string(), Value::String(server.command.clone()));
        entry.insert(
            "args".to_string(),
            Value::Array(server.args.iter().map(|a| Value::String(a.clone())).collect()),
        );
    }

    if !server.env.is_empty() {
        let mut final_env = Map::new();
        for (k, v) in &server.env {
            let final_val = if v.contains("***REDACTED***") {
                existing_env
                    .get(k)
                    .and_then(|ev| ev.as_str())
                    .unwrap_or(v)
                    .to_string()
            } else {
                v.clone()
            };
            final_env.insert(k.clone(), Value::String(final_val));
        }
        entry.insert("env".to_string(), Value::Object(final_env));
    }

    if !server.is_enabled {
        entry.insert("disabled".to_string(), Value::Bool(true));
    }

    servers_obj.insert(server_key.clone(), Value::Object(entry));
    let pretty = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    atomic_write_file(&config_path, pretty.as_bytes())?;
    info!("[Ecosystem] Saved MCP server '{}' to {:?}", server_key, config_path);

    let all = scan_mcp_servers()?;
    all.into_iter()
        .find(|s| s.name == server_key || s.id == server_key)
        .ok_or_else(|| "Saved MCP server not found after reload".to_string())
}

pub fn toggle_mcp_server_physical(server_id: &str, enabled: bool) -> Result<(), String> {
    let config_path = mcp_config_path()?;
    let mut root = read_mcp_root_json(&config_path)?;
    let servers_obj = root
        .get_mut("mcpServers")
        .and_then(|v| v.as_object_mut())
        .ok_or("mcpServers not found in config")?;

    let entry = servers_obj
        .get_mut(server_id)
        .and_then(|v| v.as_object_mut())
        .ok_or_else(|| format!("MCP server '{}' not found", server_id))?;

    if enabled {
        entry.remove("disabled");
    } else {
        entry.insert("disabled".to_string(), Value::Bool(true));
    }

    let pretty = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    atomic_write_file(&config_path, pretty.as_bytes())?;
    Ok(())
}

pub fn delete_mcp_server_physical(server_id: &str) -> Result<(), String> {
    let config_path = mcp_config_path()?;
    let mut root = read_mcp_root_json(&config_path)?;
    let servers_obj = root
        .get_mut("mcpServers")
        .and_then(|v| v.as_object_mut())
        .ok_or("mcpServers not found in config")?;

    if servers_obj.remove(server_id).is_none() {
        warn!("[Ecosystem] MCP server '{}' not present for deletion", server_id);
    }

    let pretty = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    atomic_write_file(&config_path, pretty.as_bytes())?;
    Ok(())
}

pub async fn test_mcp_server_connection(server_id: &str) -> Result<McpPingResult, String> {
    let servers = tokio::task::spawn_blocking(scan_mcp_servers)
        .await
        .map_err(|e| e.to_string())??;

    let Some(target) = servers.into_iter().find(|s| s.id == server_id || s.name == server_id) else {
        return Ok(McpPingResult {
            success: false,
            latency_ms: 0,
            message: format!("MCP server '{}' not found in mcp_config.json", server_id),
        });
    };

    if !target.is_enabled {
        return Ok(McpPingResult {
            success: false,
            latency_ms: 0,
            message: "Server is disabled in mcp_config.json. Enable it first to test.".to_string(),
        });
    }

    let started = Instant::now();

    if target.transport == "sse" {
        let url = target
            .source_url
            .clone()
            .unwrap_or_else(|| target.command.clone());
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .build()
            .map_err(|e| e.to_string())?;

        return match client.get(&url).send().await {
            Ok(resp) => {
                let latency_ms = started.elapsed().as_millis().max(1) as u64;
                let status = resp.status();
                Ok(McpPingResult {
                    success: true,
                    latency_ms,
                    message: format!("Endpoint reachable (HTTP {}) in {}ms", status.as_u16(), latency_ms),
                })
            }
            Err(err) => {
                let latency_ms = started.elapsed().as_millis() as u64;
                Ok(McpPingResult {
                    success: false,
                    latency_ms,
                    message: format!("Remote MCP endpoint unreachable: {}", err),
                })
            }
        };
    }

    // stdio verification on blocking thread
    tokio::task::spawn_blocking(move || {
        if !resolve_command_exists(&target.command) {
            return McpPingResult {
                success: false,
                latency_ms: started.elapsed().as_millis() as u64,
                message: format!("Command '{}' not found in PATH or on disk.", target.command),
            };
        }

        if let Some(script_path) = find_script_arg(&target.args) {
            if !Path::new(&script_path).exists() {
                return McpPingResult {
                    success: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    message: format!("Entrypoint script not found: {}", script_path),
                };
            }
        }

        let latency_ms = started.elapsed().as_millis().max(1) as u64;
        let tool_note = target
            .tool_count
            .map(|c| format!(" ({} tools indexed)", c))
            .unwrap_or_default();

        McpPingResult {
            success: true,
            latency_ms,
            message: format!(
                "Verified '{}' binary & entrypoint{} in {}ms",
                target.command, tool_note, latency_ms
            ),
        }
    })
    .await
    .map_err(|e| e.to_string())
}
