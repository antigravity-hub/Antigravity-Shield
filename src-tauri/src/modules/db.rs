// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use crate::utils::protobuf;
use rusqlite::Connection;
use std::path::PathBuf;

fn get_antigravity_path(target_ide: Option<&str>) -> Option<PathBuf> {
    crate::modules::process::get_antigravity_executable_path(target_ide)
}

/// Get all possible Antigravity database candidate paths
pub fn get_all_candidate_db_paths(target_ide: Option<&str>) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    if let Some(user_data_dir) = crate::modules::process::get_user_data_dir_from_process(target_ide)
    {
        paths.push(
            user_data_dir
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }

    if let Some(antigravity_path) = get_antigravity_path(target_ide) {
        if let Some(parent_dir) = antigravity_path.parent() {
            paths.push(
                PathBuf::from(parent_dir)
                    .join("data")
                    .join("user-data")
                    .join("User")
                    .join("globalStorage")
                    .join("state.vscdb"),
            );
        }
    }

    let folder_names: &[&str] = if target_ide == Some("ide") {
        &["Antigravity IDE"]
    } else if target_ide == Some("platform") || target_ide == Some("code") || target_ide == Some("cursor") {
        &["Antigravity"]
    } else {
        &["Antigravity", "Antigravity IDE"]
    };

    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        for folder_name in folder_names {
            paths.push(home.join(format!(
                "Library/Application Support/{}/User/globalStorage/state.vscdb",
                folder_name
            )));
        }
    }

    #[cfg(target_os = "windows")]
    if let Ok(appdata) = std::env::var("APPDATA") {
        for folder_name in folder_names {
            paths.push(
                PathBuf::from(&appdata)
                    .join(folder_name)
                    .join("User\\globalStorage\\state.vscdb"),
            );
        }
    }

    #[cfg(target_os = "linux")]
    if let Some(home) = dirs::home_dir() {
        for folder_name in folder_names {
            paths.push(home.join(format!(
                ".config/{}/User/globalStorage/state.vscdb",
                folder_name
            )));
        }
    }

    paths
}

/// Get Antigravity database path (cross-platform)
pub fn get_db_path(target_ide: Option<&str>) -> Result<PathBuf, String> {
    let candidates = get_all_candidate_db_paths(target_ide);
    for path in &candidates {
        if path.exists() {
            return Ok(path.clone());
        }
    }
    candidates
        .into_iter()
        .next()
        .ok_or_else(|| "Failed to locate database path".to_string())
}

/// Get all possible Antigravity app_storage.json candidate paths
pub fn get_all_candidate_app_storage_paths(target_ide: Option<&str>) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    if let Some(user_data_dir) = crate::modules::process::get_user_data_dir_from_process(target_ide) {
        paths.push(user_data_dir.join("app_storage.json"));
    }

    if let Some(antigravity_path) = get_antigravity_path(target_ide) {
        if let Some(parent_dir) = antigravity_path.parent() {
            paths.push(
                PathBuf::from(parent_dir)
                    .join("data")
                    .join("user-data")
                    .join("app_storage.json"),
            );
        }
    }

    let folder_names: &[&str] = if target_ide == Some("ide") {
        &["Antigravity IDE"]
    } else if target_ide == Some("platform") || target_ide == Some("code") || target_ide == Some("cursor") {
        &["Antigravity"]
    } else {
        &["Antigravity", "Antigravity IDE"]
    };

    #[cfg(target_os = "macos")]
    if let Some(home) = dirs::home_dir() {
        for folder_name in folder_names {
            paths.push(home.join(format!(
                "Library/Application Support/{}/app_storage.json",
                folder_name
            )));
        }
    }

    #[cfg(target_os = "windows")]
    if let Ok(appdata) = std::env::var("APPDATA") {
        for folder_name in folder_names {
            paths.push(
                PathBuf::from(&appdata)
                    .join(folder_name)
                    .join("app_storage.json"),
            );
        }
    }

    #[cfg(target_os = "linux")]
    if let Some(home) = dirs::home_dir() {
        for folder_name in folder_names {
            paths.push(home.join(format!(
                ".config/{}/app_storage.json",
                folder_name
            )));
        }
    }

    paths
}

/// Detect active email from app_storage.json (used in modern Antigravity 2.x Jetski onboarding)
pub fn detect_active_email_from_app_storage(target_ide: Option<&str>) -> Option<(String, std::time::SystemTime)> {
    let candidates = get_all_candidate_app_storage_paths(target_ide);
    for storage_path in candidates {
        if !storage_path.exists() {
            continue;
        }

        let mtime = std::fs::metadata(&storage_path)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);

        let content = match std::fs::read_to_string(&storage_path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
            if let Some(obj) = val.as_object() {
                let check_keys = [
                    "jetski.onboarding.lastLoginUsername",
                    "jetski.auth.email",
                    "lastLoginUsername",
                    "user.email",
                    "auth.email",
                ];
                for key in check_keys {
                    if let Some(email_val) = obj.get(key).and_then(|v| v.as_str()) {
                        let trimmed = email_val.trim();
                        if !trimmed.is_empty() && trimmed.contains('@') {
                            return Some((trimmed.to_string(), mtime));
                        }
                    }
                }
            }
        }
    }
    None
}

/// Detect active email from state.vscdb with file modified timestamp
pub fn detect_active_email_from_db_with_mtime(target_ide: Option<&str>) -> Option<(String, std::time::SystemTime)> {
    let candidates = get_all_candidate_db_paths(target_ide);
    for db_path in candidates {
        if !db_path.exists() {
            continue;
        }

        let mtime = std::fs::metadata(&db_path)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);

        // Open in read-only mode with URI flag to prevent database locking
        let conn = match rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        ) {
            Ok(c) => {
                let _ = c.busy_timeout(std::time::Duration::from_millis(500));
                c
            }
            Err(_) => continue,
        };

        // 1. Direct JSON check from modern antigravityAuthStatus (used by Platform 2.0+ and latest IDE)
        let auth_status: Option<String> = conn
            .query_row(
                "SELECT value FROM ItemTable WHERE key = ?",
                ["antigravityAuthStatus"],
                |row| row.get(0),
            )
            .ok();

        if let Some(raw_json) = auth_status {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_json) {
                if let Some(email) = val.get("email").and_then(|v| v.as_str()) {
                    let trimmed = email.trim();
                    if !trimmed.is_empty() && trimmed.contains('@') {
                        return Some((trimmed.to_string(), mtime));
                    }
                }
            }
        }

        // 2. Protobuf / Unified state check (userStatus)
        let user_status_b64: Option<String> = conn
            .query_row(
                "SELECT value FROM ItemTable WHERE key = ?",
                ["antigravityUnifiedStateSync.userStatus"],
                |row| row.get(0),
            )
            .ok();

        if let Some(b64) = user_status_b64 {
            if let Ok((sentinel, payload)) = crate::utils::protobuf::decode_unified_state_entry(&b64) {
                if sentinel == "userStatusSentinelKey" {
                    if let Ok(text) = String::from_utf8(payload) {
                        static EMAIL_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                            regex::Regex::new(r"[\w\.-]+@[\w\.-]+\.\w+").unwrap()
                        });
                        if let Some(mat) = EMAIL_RE.find(&text) {
                            return Some((mat.as_str().to_string(), mtime));
                        }
                    }
                }
            }
        }
    }

    None
}

/// Detect active email from ~/.gemini/google_accounts.json (used by modern Antigravity IDE and Gemini CLI)
pub fn detect_active_email_from_gemini_accounts() -> Option<String> {
    let home = dirs::home_dir()?;
    let accounts_path = home.join(".gemini").join("google_accounts.json");
    if !accounts_path.exists() {
        return None;
    }

    let content = std::fs::read_to_string(&accounts_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&content).ok()?;
    let active = val.get("active").and_then(|v| v.as_str())?.trim();
    if !active.is_empty() && active.contains('@') {
        Some(active.to_string())
    } else {
        None
    }
}

/// Detect active email across modern app_storage.json, state.vscdb, and ~/.gemini/google_accounts.json
pub fn detect_active_email(target_ide: Option<&str>) -> Option<String> {
    // For Platform (Antigravity 2.x), app_storage.json is the authoritative canonical store for Jetski login
    if target_ide == Some("platform") {
        if let Some((email_app, _)) = detect_active_email_from_app_storage(target_ide) {
            return Some(email_app);
        }
        // If app_storage.json candidate exists on disk for Platform, do NOT fall back to stale state.vscdb
        let has_storage = get_all_candidate_app_storage_paths(target_ide)
            .iter()
            .any(|p| p.exists());
        if has_storage {
            return None;
        }
    } else if target_ide == Some("ide") {
        // For IDE: prioritize IDE's own isolated state.vscdb and app_storage.json.
        // ~/.gemini/google_accounts.json is shared with Platform/CLI, so reading it first
        // causes Platform switches to falsely overwrite the IDE active badge.
        if let Some((email_db, _)) = detect_active_email_from_db_with_mtime(target_ide) {
            return Some(email_db);
        }
        if let Some((email_app, _)) = detect_active_email_from_app_storage(target_ide) {
            return Some(email_app);
        }
        if let Some(email_gemini) = detect_active_email_from_gemini_accounts() {
            return Some(email_gemini);
        }
        return None;
    } else {
        if let Some((email_app, _)) = detect_active_email_from_app_storage(target_ide) {
            return Some(email_app);
        }
    }

    // Fallback to SQLite state.vscdb (used by Antigravity IDE and legacy installations)
    if let Some((email_db, _)) = detect_active_email_from_db_with_mtime(target_ide) {
        return Some(email_db);
    }

    None
}

/// Detect active email currently logged into the local Antigravity database for a given target ("platform", "ide", etc.)
pub fn detect_active_email_from_db(target_ide: Option<&str>) -> Option<String> {
    detect_active_email(target_ide)
}

/// Update app_storage.json when switching account on Platform
pub fn update_app_storage_email(email: &str, target_ide: Option<&str>) -> Result<(), String> {
    let candidates = get_all_candidate_app_storage_paths(target_ide);
    for storage_path in candidates {
        if storage_path.exists() {
            if let Ok(content) = std::fs::read_to_string(&storage_path) {
                if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&content) {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert(
                            "jetski.onboarding.lastLoginUsername".to_string(),
                            serde_json::Value::String(email.to_string()),
                        );
                        if let Ok(serialized) = serde_json::to_string_pretty(&val) {
                            let _ = std::fs::write(&storage_path, serialized);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Inject Token and Email into database
pub fn inject_token(
    db_path: &PathBuf,
    access_token: &str,
    refresh_token: &str,
    expiry: i64,
    email: &str,
    mut is_gcp_tos: bool,
    project_id: Option<&str>,
    id_token: Option<&str>,
    oauth_client_key: Option<&str>,
    target_ide: Option<&str>,
) -> Result<String, String> {
    crate::modules::logger::log_info("Starting Token injection...");

    // If 使用的是本项目的内置 Client ID (antigravity_enterprise 实际上是标准版)
    // 则强制关闭 GCP TOS 标志，以确保 IDE 使用标准 Client ID 进行刷新
    if let Some(key) = oauth_client_key {
        if key == "antigravity_enterprise" {
            if is_gcp_tos {
                crate::modules::logger::log_info(
                    "[DB] Built-in client detected, forcing Standard mode for injection.",
                );
                is_gcp_tos = false;
            }
        }
    }

    crate::modules::logger::log_info(
        "Skipping version detection, using new format injection directly (antigravityUnifiedStateSync.oauthToken)",
    );

    inject_new_format(
        db_path,
        access_token,
        refresh_token,
        expiry,
        email,
        is_gcp_tos,
        project_id,
        id_token,
    )
}

/// New format injection (>= 1.16.5)
fn inject_new_format(
    db_path: &PathBuf,
    access_token: &str,
    refresh_token: &str,
    expiry: i64,
    email: &str,
    is_gcp_tos: bool,
    project_id: Option<&str>,
    id_token: Option<&str>,
) -> Result<String, String> {
    let conn = Connection::open(db_path).map_err(|e| format!("Failed to open database: {}", e))?;

    // Create OAuthTokenInfo (binary)
    let oauth_info = protobuf::create_oauth_info(
        access_token,
        refresh_token,
        expiry,
        is_gcp_tos,
        id_token,
        Some(email),
    );

    use base64::{engine::general_purpose, Engine as _};
    use rusqlite::OptionalExtension;

    let current_topic = conn
        .query_row(
            "SELECT value FROM ItemTable WHERE key = ?",
            ["antigravityUnifiedStateSync.oauthToken"],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|e| format!("Failed to read oauthToken: {}", e))?
        .map(|val| general_purpose::STANDARD.decode(val).unwrap_or_default())
        .unwrap_or_default();

    let mut topic =
        protobuf::remove_unified_topic_entry(&current_topic, "oauthTokenInfoSentinelKey")?;
    topic = protobuf::remove_unified_topic_entry(&topic, "authStateWithContextSentinelKey")?;

    let auth_state_json = r#"{"state":"signedIn","context":{"project":"","showProjectError":false,"errorMessage":"","ineligibleMessage":"","verificationUrl":"","isGcpTos":false,"browserOpenFailed":false,"appealUrl":"","appealLinkText":""}}"#;
    topic.extend(protobuf::create_unified_topic_entry_str(
        "authStateWithContextSentinelKey",
        auth_state_json,
    ));

    topic.extend(protobuf::create_unified_topic_entry(
        "oauthTokenInfoSentinelKey",
        &oauth_info,
    ));

    let topic_b64 = general_purpose::STANDARD.encode(&topic);

    conn.execute(
        "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?, ?)",
        ["antigravityUnifiedStateSync.oauthToken", &topic_b64],
    )
    .map_err(|e| format!("Failed to write new format: {}", e))?;

    inject_user_status(&conn, email)?;

    if let Some(project_id) = project_id.map(str::trim).filter(|pid| !pid.is_empty()) {
        inject_enterprise_project_preference(&conn, project_id)?;
    } else {
        clear_enterprise_project_preference(&conn)?;
    }

    // Also inject modern antigravityAuthStatus JSON for Antigravity Platform & IDE consistency
    let auth_status_json = serde_json::json!({
        "name": email.split('@').next().unwrap_or(email),
        "apiKey": access_token,
        "email": email,
    });
    let _ = conn.execute(
        "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?, ?)",
        ["antigravityAuthStatus", &auth_status_json.to_string()],
    );

    // Inject Onboarding flag
    conn.execute(
        "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?, ?)",
        ["antigravityOnboarding", "true"],
    )
    .map_err(|e| format!("Failed to write onboarding flag: {}", e))?;

    // Fix for missing history: Delete the old format state to prevent the IDE from reading a stale UserID
    // which causes history fetching to fail.
    let _ = conn.execute(
        "DELETE FROM ItemTable WHERE key = ?",
        ["jetskiStateSync.agentManagerInitState"],
    );

    Ok("Token injection successful (new format)".to_string())
}

fn inject_user_status(conn: &Connection, email: &str) -> Result<(), String> {
    let payload = protobuf::create_minimal_user_status_payload(email);
    let entry_b64 = protobuf::create_unified_state_entry("userStatusSentinelKey", &payload);

    conn.execute(
        "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?, ?)",
        ["antigravityUnifiedStateSync.userStatus", &entry_b64],
    )
    .map_err(|e| format!("Failed to write user status: {}", e))?;

    Ok(())
}

fn inject_enterprise_project_preference(conn: &Connection, project_id: &str) -> Result<(), String> {
    let payload = protobuf::create_string_value_payload(project_id);
    let entry_b64 = protobuf::create_unified_state_entry("enterpriseGcpProjectId", &payload);

    conn.execute(
        "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?, ?)",
        [
            "antigravityUnifiedStateSync.enterprisePreferences",
            &entry_b64,
        ],
    )
    .map_err(|e| format!("Failed to write enterprise preferences: {}", e))?;

    Ok(())
}

fn clear_enterprise_project_preference(conn: &Connection) -> Result<(), String> {
    conn.execute(
        "DELETE FROM ItemTable WHERE key = ?",
        ["antigravityUnifiedStateSync.enterprisePreferences"],
    )
    .map_err(|e| format!("Failed to clear enterprise preferences: {}", e))?;

    Ok(())
}

/// 注入 Service Machine ID 到data库，解决 VS Code 缓存指纹不匹配导致 Token 失效的问题
pub fn write_service_machine_id(
    db_path: &std::path::Path,
    service_machine_id: &str,
) -> Result<(), String> {
    let conn = Connection::open(db_path).map_err(|e| format!("Failed to open database: {}", e))?;

    conn.execute(
        "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?, ?)",
        ["telemetry.serviceMachineId", service_machine_id],
    )
    .map_err(|e| format!("Failed to write serviceMachineId: {}", e))?;

    crate::modules::logger::log_info(&format!(
        "Successfully injected serviceMachineId: {}",
        service_machine_id
    ));

    Ok(())
}
