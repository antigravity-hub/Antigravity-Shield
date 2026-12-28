// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use crate::models::Account;
use crate::modules::{db, device, process, version};
use std::fs;
use std::process::Command;
use std::time::Duration;

pub trait SystemIntegration: Send + Sync {
    /// 当Switch account时执行的系统层操作（如杀进程、写入文件、注入data库）
    async fn on_account_switch(
        &self,
        account: &crate::models::Account,
        target_ide: Option<&str>,
    ) -> Result<(), String>;

    /// Update: 系统托盘（如果适用）
    fn update_tray(&self);

    /// 发送系统通知
    fn show_notification(&self, title: &str, body: &str);
}

/// 桌面版实现：包含完整的进程控制 and UI 同步
pub struct DesktopIntegration {
    pub app_handle: tauri::AppHandle,
}

/// Pre-flight guard: verify `auth/aicode` scope before mutating any local credential store
/// or launching Platform / IDE / CLI, since `agy` signs out personal consumer accounts lacking it.
/// Self-heals stale `needs_reauth` flags when the live token already carries the scope.
async fn ensure_aicode_scope_ready(
    account: &crate::models::Account,
    target_label: &str,
) -> Result<(), String> {
    let cached_missing_aicode = account.needs_reauth
        && account.needs_reauth_reason.as_deref() == Some("missing_aicode_scope");
    let missing_aicode =
        match crate::modules::oauth::token_has_aicode_scope(&account.token.access_token).await {
            Ok(true) => {
                if cached_missing_aicode {
                    if let Ok(mut persisted) = crate::modules::account::load_account(&account.id) {
                        persisted.needs_reauth = false;
                        persisted.needs_reauth_reason = None;
                        let _ = crate::modules::account::save_account(&persisted);
                    }
                    crate::modules::logger::log_info(&format!(
                        "[Desktop] Self-healed stale needs_reauth flag for {} — live token now has auth/aicode scope.",
                        account.email
                    ));
                }
                false
            }
            Ok(false) => {
                if !cached_missing_aicode {
                    if let Ok(mut persisted) = crate::modules::account::load_account(&account.id) {
                        persisted.needs_reauth = true;
                        persisted.needs_reauth_reason = Some("missing_aicode_scope".to_string());
                        let _ = crate::modules::account::save_account(&persisted);
                    }
                }
                true
            }
            Err(_) => cached_missing_aicode,
        };

    if missing_aicode {
        crate::modules::logger::log_warn(&format!(
            "[Desktop] Blocked {} switch to {} — OAuth token lacks required auth/aicode scope (one-time re-auth required).",
            target_label, account.email
        ));
        return Err(format!(
            "NEEDS_REAUTH_SCOPE:{}:{}:OAuth token lacks required aicode scope",
            account.id, account.email
        ));
    }

    Ok(())
}

impl SystemIntegration for DesktopIntegration {
    async fn on_account_switch(
        &self,
        account: &crate::models::Account,
        target_ide: Option<&str>,
    ) -> Result<(), String> {
        crate::modules::logger::log_info(&format!(
            "[Desktop] Executing system switch for: {} (target_ide: {:?})",
            account.email, target_ide
        ));

        let preflight_target = target_ide.unwrap_or("ide");
        ensure_aicode_scope_ready(account, preflight_target).await?;

        if target_ide == Some("agy") {
            let platform_running = process::is_antigravity_running(Some("platform"));
            let platform_account_id = crate::modules::account::get_active_target_accounts()
                .ok()
                .and_then(|t| t.platform);
            let platform_uses_other_account = platform_running
                && platform_account_id
                    .as_deref()
                    .map(|id| id != account.id)
                    .unwrap_or(false);

            if platform_uses_other_account {
                // Do not overwrite the shared `gemini:antigravity` keyring slot or restart
                // Platform's running hub daemon when Platform is bound to another account.
                let _ = write_to_file_credentials(account);
                crate::modules::logger::log_warn(&format!(
                    "[Desktop] Skipping shared keyring overwrite and hub /Restart RPC on CLI switch to {} because Antigravity Platform is running on a different account ({:?}). Updated ~/.gemini/oauth_creds.json only.",
                    account.email, platform_account_id
                ));
            } else {
                // write_to_system_keyring already syncs ~/.gemini/oauth_creds.json for non-isolated targets
                if let Err(e) = write_to_system_keyring(account) {
                    let _ = write_to_file_credentials(account);
                    return Err(e);
                }
                refresh_ide_daemons();
            }

            let is_running = process::is_process_running_by_name("agy");
            let msg = if platform_uses_other_account {
                format!(
                    "Account {} saved to CLI file creds only (Platform is running on another account; shared keyring & hub untouched).",
                    account.email
                )
            } else if is_running {
                format!(
                    "Account {} activated. Agy is running, token will be picked up automatically.",
                    account.email
                )
            } else {
                format!(
                    "Account {} activated. Token is ready for your next CLI command.",
                    account.email
                )
            };
            self.show_notification("Antigravity CLI", &msg);
            self.update_tray();

            return Ok(());
        }

        // 2. Disambiguate Target: Is this switch targeted for the IDE environment?
        // If unspecified, safely prioritize "ide" if active IDE is running or default to "ide" to prevent headless platform spawning
        let resolved_target = match target_ide {
            Some(t) => t,
            None => {
                if process::is_antigravity_running(Some("ide")) {
                    "ide"
                } else if process::is_antigravity_running(Some("platform")) {
                    "platform"
                } else {
                    "ide"
                }
            }
        };
        let is_ide = resolved_target == "ide";
        let is_proxy_active = crate::modules::antigravity_network_patcher::check_antigravity_proxy_status().is_applied;

        // ====================================================================
        // TARGET 1: ANTIGRAVITY IDE (Non-disruptive hot-swap, ZERO kill, ZERO restart)
        // ====================================================================
        if is_ide {
            crate::modules::logger::log_info(&format!(
                "[Desktop] Executing non-disruptive hot-swap for IDE target: {} (proxy_active={})",
                account.email, is_proxy_active
            ));

            // A. Deliver switch command to IDE Toolkit extension (if connected)
            if crate::modules::ide_scanner::is_toolkit_connected() {
                crate::modules::ide_scanner::push_command(crate::modules::ide_scanner::ToolkitCommand {
                    id: uuid::Uuid::new_v4().to_string(),
                    action: "switch_account".to_string(),
                    account_id: account.id.clone(),
                    email: account.email.clone(),
                    timestamp: chrono::Utc::now().timestamp(),
                });
                crate::modules::logger::log_info(&format!(
                    "[Desktop] Dispatched switch_account command to IDE Toolkit extension for {}",
                    account.email
                ));
            }

            // B. Sync device profile for IDE (if storage path exists)
            if let Ok(storage_path) = device::get_storage_path(Some("ide")) {
                if let Some(ref profile) = account.device_profile {
                    let _ = device::write_profile(&storage_path, profile);
                }
            }

            // C. Dynamically inject token into IDE SQLite database (state.vscdb)
            if let Ok(db_path) = db::get_db_path(Some("ide")) {
                if db_path.exists() {
                    let backup_path = db_path.with_extension("vscdb.backup");
                    let _ = fs::copy(&db_path, &backup_path);

                    let _ = db::inject_token(
                        &db_path,
                        &account.token.access_token,
                        &account.token.refresh_token,
                        account.token.expiry_timestamp,
                        &account.email,
                        account.token.is_gcp_tos,
                        account.token.project_id.as_deref(),
                        account.token.id_token.as_deref(),
                        account.token.oauth_client_key.as_deref(),
                        Some("ide"),
                    );
                    if let Some(ref profile) = account.device_profile {
                        let _ = db::write_service_machine_id(&db_path, &profile.mac_machine_id);
                    }
                    crate::modules::logger::log_info(&format!(
                        "[Desktop] Token dynamically injected into IDE database: {:?}",
                        db_path
                    ));
                }
            }

            // D. Ensure Antigravity IDE uses isolated --app_data_dir=antigravity_ide + agy_ide.exe (gemini:antigravide)
            let newly_isolated = match ensure_ide_isolated_app_data_dir() {
                Ok(changed) => changed,
                Err(e) => {
                    crate::modules::logger::log_warn(&format!(
                        "[Desktop] IDE isolation check warning: {}",
                        e
                    ));
                    false
                }
            };

            // E. Sync token to IDE-isolated system credential store/keyring (gemini:antigravide)
            if let Err(e) = write_to_system_keyring_for_target(account, Some("ide")) {
                crate::modules::logger::log_warn(&format!(
                    "[Desktop] IDE keyring sync warning: {}",
                    e
                ));
            }

            // E.1 Refresh IDE's isolated agy.exe language server daemons (~/.gemini/antigravity_ide/daemon)
            refresh_ide_daemons_for_target(Some("ide"));

            // If Antigravity IDE is not currently running, launch it; otherwise trigger a soft window reload
            // via Toolkit extension AFTER DB/keyring writes complete so the renderer picks up the new token.
            let was_ide_running = process::is_antigravity_running(Some("ide"));
            if !was_ide_running {
                crate::modules::logger::log_info("[Desktop] Antigravity IDE is not running. Launching IDE...");
                if let Err(e) = process::start_antigravity(Some("ide")) {
                    crate::modules::logger::log_warn(&format!(
                        "[Desktop] Auto-launching Antigravity IDE failed: {}",
                        e
                    ));
                }
            } else if crate::modules::ide_scanner::is_toolkit_connected() {
                crate::modules::ide_scanner::push_command(crate::modules::ide_scanner::ToolkitCommand {
                    id: uuid::Uuid::new_v4().to_string(),
                    action: "reload_window".to_string(),
                    account_id: account.id.clone(),
                    email: account.email.clone(),
                    timestamp: chrono::Utc::now().timestamp(),
                });
                crate::modules::logger::log_info(&format!(
                    "[Desktop] Dispatched reload_window command to IDE Toolkit extension for {}",
                    account.email
                ));
            }

            // F. Touch heartbeat so IDE scanner immediately reports new active email
            crate::modules::ide_scanner::touch_heartbeat(Some("Antigravity IDE"), Some(&account.email));

            // G. Light notification & tray update (ZERO kill, ZERO restart)
            let notif_msg = if newly_isolated && was_ide_running {
                format!("⚡ Switched to {} (IDE isolated! Reload IDE window once)", account.email)
            } else {
                format!("⚡ Switched to {}", account.email)
            };
            self.show_notification("Antigravity IDE", &notif_msg);
            self.update_tray();

            return Ok(());
        }

        // ====================================================================
        // TARGET 2: ANTIGRAVITY PLATFORM (Isolated process restart, IDE protected)
        // ====================================================================
        let target_platform = Some("platform");
        let was_running = process::is_antigravity_running(target_platform);

        // 1. Close running Platform process before mutating state.vscdb so Electron reloads the new account
        //    (close_antigravity(Some("platform")) strictly targets Platform PIDs and never touches IDE)
        //    Run on blocking thread pool so it never stalls the async runtime or IPC commands.
        if was_running {
            crate::modules::logger::log_info(
                "[Desktop] Antigravity Platform is currently running. Closing Platform before account injection...",
            );
            let close_res = tokio::task::spawn_blocking(|| process::close_antigravity(10, Some("platform")))
                .await
                .map_err(|e| format!("Platform close task join error: {}", e))?;
            if let Err(e) = close_res {
                crate::modules::logger::log_warn(&format!(
                    "[Desktop] Platform graceful close warning: {}",
                    e
                ));
            }
        }

        // 2. Sync shared credentials (~/.gemini/ & system keyring)
        // Platform uses the `gemini:antigravity` keyring slot;
        // write_to_system_keyring_for_target also syncs ~/.gemini/oauth_creds.json.
        if let Err(e) = write_to_system_keyring_for_target(account, target_platform) {
            crate::modules::logger::log_warn(&format!(
                "[Desktop] Platform keyring write warning: {}",
                e
            ));
            if let Err(fe) = write_to_file_credentials(account) {
                crate::modules::logger::log_warn(&format!(
                    "[Desktop] Platform file credential sync warning: {}",
                    fe
                ));
            }
        }

        // 3. Write storage profile for platform
        if let Ok(storage_path) = device::get_storage_path(target_platform) {
            if let Some(ref profile) = account.device_profile {
                let _ = device::write_profile(&storage_path, profile);
            }
        }

        // 4. Update SQLite database for platform if state.vscdb exists (in-place hot-swap)
        if let Ok(db_path) = db::get_db_path(target_platform) {
            if db_path.exists() {
                let backup_path = db_path.with_extension("vscdb.backup");
                let _ = fs::copy(&db_path, &backup_path);

                let _ = db::inject_token(
                    &db_path,
                    &account.token.access_token,
                    &account.token.refresh_token,
                    account.token.expiry_timestamp,
                    &account.email,
                    account.token.is_gcp_tos,
                    account.token.project_id.as_deref(),
                    account.token.id_token.as_deref(),
                    account.token.oauth_client_key.as_deref(),
                    target_platform,
                );
                if let Some(ref profile) = account.device_profile {
                    let _ = db::write_service_machine_id(&db_path, &profile.mac_machine_id);
                }
            }
        }

        // 5. Update app_storage.json for platform
        let _ = db::update_app_storage_email(&account.email, target_platform);

        // 6. Refresh Platform's agy.exe language server daemons (~/.gemini/antigravity/daemon)
        let _ = tokio::task::spawn_blocking(|| refresh_ide_daemons_for_target(Some("platform"))).await;

        // 7. Launch or restart Platform so Electron loads the newly injected account
        if was_running {
            // Brief settle pause so Windows releases GPU/singleton/SQLite locks cleanly (prevents black window)
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            crate::modules::logger::log_info(
                "[Desktop] Restarting Antigravity Platform with new account...",
            );
        } else {
            crate::modules::logger::log_info(
                "[Desktop] Antigravity Platform is not running. Launching Platform with new account...",
            );
        }
        if let Err(e) = process::start_antigravity(target_platform) {
            crate::modules::logger::log_warn(&format!(
                "[Desktop] Failed to start Antigravity Platform: {}",
                e
            ));
        }

        // 8. Notification & Tray
        let notif_body = if was_running {
            format!("⚡ Switched to {} (Reloaded)", account.email)
        } else {
            format!("⚡ Switched to {} (Launched)", account.email)
        };
        self.show_notification("Antigravity Platform", &notif_body);
        self.update_tray();

        Ok(())
    }

    fn update_tray(&self) {
        let _ = crate::modules::tray::update_tray_menus(&self.app_handle);
    }

    fn show_notification(&self, title: &str, body: &str) {
        crate::modules::logger::log_info(&format!("[Notification] {}: {}", title, body));

        let config = crate::modules::config::load_app_config().unwrap_or_default();
        if config.overlay_notifications_enabled {
            let payload = crate::modules::overlay::OverlayNotificationPayload {
                notification_type: "toast".to_string(),
                title: title.to_string(),
                message: body.to_string(),
                model_name: None,
                current_email: None,
                target_email: None,
                target_quota_score: None,
                countdown_secs: None,
                target_account_id: None,
                target_env: None,
            };
            if let Err(e) = crate::modules::overlay::show_overlay_notification(&self.app_handle, payload) {
                crate::modules::logger::log_warn(&format!(
                    "[Notification] Failed to show floating HUD toast: {}, falling back to OS notification",
                    e
                ));
                show_os_notification(title, body);
            }
        } else {
            show_os_notification(title, body);
        }
    }
}

/// Trigger OS-level native desktop notification across Windows, macOS, and Linux
pub fn show_os_notification(title: &str, body: &str) {
    #[cfg(target_os = "windows")]
    {
        use crate::utils::command::CommandExtWrapper;
        let script = format!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
             $t = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
             $n = $t.GetElementsByTagName('text'); \
             $n.Item(0).AppendChild($t.CreateTextNode('{}')) | Out-Null; \
             $n.Item(1).AppendChild($t.CreateTextNode('{}')) | Out-Null; \
             $toast = [Windows.UI.Notifications.ToastNotification]::new($t); \
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Antigravity Shield').Show($toast);",
            title.replace('\'', "''").replace('"', "`\""),
            body.replace('\'', "''").replace('"', "`\"")
        );
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script]);
        cmd.creation_flags_windows();
        let _ = cmd.spawn();
    }

    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            body.replace('\\', "\\\\").replace('"', "\\\""),
            title.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn();
    }

    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("notify-send")
            .args([title, body])
            .spawn();
    }
}

/// Maps a target/slot identifier to `(agy_bin_base, app_data_subdir, keyring_service)`.
/// All isolated keyring services are strictly 6 ASCII bytes to match "gemini".
pub(crate) fn slot_config(target: Option<&str>) -> (&'static str, &'static str, &'static str) {
    match target {
        Some("slot_1") => ("agy_s1", "antigravity_s1", "gems01"),
        Some("slot_2") => ("agy_s2", "antigravity_s2", "gems02"),
        Some("slot_3") => ("agy_s3", "antigravity_s3", "gems03"),
        Some("slot_4") => ("agy_s4", "antigravity_s4", "gems04"),
        Some("ide") => ("agy_ide", "antigravity_ide", "gemide"),
        _ => ("agy", "antigravity", "gemini"),
    }
}

/// Ensure Antigravity IDE launches `agy_ide` (or slot-specific `AGY_SHIELD_BIN_NAME`)
/// with `--app_data_dir=antigravity_ide` (or `AGY_SHIELD_APP_DATA_DIR`),
/// while sharing `conversations`, `brain`, and `annotations` via zero-disk-cost NTFS Junctions / symlinks.
pub(crate) fn ensure_ide_isolated_app_data_dir() -> Result<bool, String> {
    let mut patched_any = false;

    // 1. Ensure ~/.gemini/bin/agy_ide.exe exists and is patched for gemide:antigravity
    if ensure_isolated_agy_binary_for_slot(Some("ide"))? {
        patched_any = true;
    }

    // 2. Link conversations, brain & annotations from ~/.gemini/antigravity to ~/.gemini/antigravity_ide (0 bytes extra)
    let _ = sync_agy_chat_junctions();

    // 3. Patch IDE's extensions/agy/vscode/extension.js
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();

    if let Some(exe_path) = process::get_antigravity_executable_path(Some("ide")) {
        if let Some(parent) = exe_path.parent() {
            candidates.push(
                parent
                    .join("resources")
                    .join("app")
                    .join("extensions")
                    .join("agy")
                    .join("vscode")
                    .join("extension.js"),
            );
        }
    }

    #[cfg(target_os = "windows")]
    if let Ok(local_appdata) = std::env::var("LOCALAPPDATA") {
        candidates.push(
            std::path::PathBuf::from(local_appdata)
                .join("Programs")
                .join("Antigravity IDE")
                .join("resources")
                .join("app")
                .join("extensions")
                .join("agy")
                .join("vscode")
                .join("extension.js"),
        );
    }

    #[cfg(target_os = "macos")]
    candidates.push(std::path::PathBuf::from(
        "/Applications/Antigravity IDE.app/Contents/Resources/app/extensions/agy/vscode/extension.js",
    ));

    #[cfg(target_os = "linux")]
    {
        candidates.push(std::path::PathBuf::from(
            "/usr/share/antigravity-ide/resources/app/extensions/agy/vscode/extension.js",
        ));
        candidates.push(std::path::PathBuf::from(
            "/opt/antigravity-ide/resources/app/extensions/agy/vscode/extension.js",
        ));
    }

    let mut seen = std::collections::HashSet::new();

    for path in candidates {
        if !path.exists() || !seen.insert(path.clone()) {
            continue;
        }
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read IDE extension.js ({:?}): {}", path, e))?;

        let mut updated = content.clone();
        let mut changed = false;

        let dir_repl = "`--app_data_dir=${process.env.AGY_SHIELD_APP_DATA_DIR||\"antigravity_ide\"}`";
        for needle in ["\"--app_data_dir=antigravity\"", "\"--app_data_dir=antigravity_ide\""] {
            if updated.contains(needle) {
                updated = updated.replacen(needle, dir_repl, 1);
                changed = true;
            }
        }

        let bin_repl = "`${process.env.AGY_SHIELD_BIN_NAME||\"agy_ide\"}${process.platform===\"win32\"?\".exe\":\"\"}`";
        for needle in [
            "`agy${process.platform===\"win32\"?\".exe\":\"\"}`",
            "`agy_ide${process.platform===\"win32\"?\".exe\":\"\"}`",
        ] {
            if updated.contains(needle) {
                updated = updated.replacen(needle, bin_repl, 1);
                changed = true;
            }
        }

        if !changed {
            continue;
        }

        let backup_path = path.with_extension("js.antigravity-shield.bak");
        if !backup_path.exists() {
            let _ = std::fs::copy(&path, &backup_path);
        }

        std::fs::write(&path, updated)
            .map_err(|e| format!("Failed to patch IDE extension.js ({:?}): {}", path, e))?;

        crate::modules::logger::log_info(&format!(
            "[Desktop] Isolated Antigravity IDE extension.js (app_data_dir + agy_ide) in {:?}",
            path
        ));
        patched_any = true;
    }

    Ok(patched_any)
}

/// Create/update ~/.gemini/bin/<bin_base>(.exe) from agy(.exe) and dynamically patch its
/// Go KeyringTokenStorage service from "gemini" to <keyring_service> (6 bytes, e.g. "gemide", "gems01").
pub(crate) fn ensure_isolated_agy_binary() -> Result<bool, String> {
    ensure_isolated_agy_binary_for_slot(Some("ide"))
}

pub(crate) fn ensure_isolated_agy_binary_for_slot(slot: Option<&str>) -> Result<bool, String> {
    let (bin_base, _app_data, keyring_service) = slot_config(slot);
    if keyring_service == "gemini" {
        return Ok(false);
    }

    let home = dirs::home_dir().ok_or_else(|| "Failed to resolve home directory".to_string())?;
    let bin_dir = home.join(".gemini").join("bin");

    #[cfg(target_os = "windows")]
    let (src_name, dst_name) = ("agy.exe".to_string(), format!("{}.exe", bin_base));
    #[cfg(not(target_os = "windows"))]
    let (src_name, dst_name) = ("agy".to_string(), bin_base.to_string());

    let src_path = bin_dir.join(&src_name);
    let dst_path = bin_dir.join(&dst_name);
    if !src_path.exists() {
        return Ok(false);
    }

    // Best-effort cleanup of previous .old binary
    let old_path = bin_dir.join(format!("{}.old", dst_name));
    if old_path.exists() {
        let _ = std::fs::remove_file(&old_path);
    }

    // Skip if dst exists and matches source length and already has the target service patched
    let src_len = std::fs::metadata(&src_path).map(|m| m.len()).unwrap_or(0);
    if dst_path.exists() {
        let dst_len = std::fs::metadata(&dst_path).map(|m| m.len()).unwrap_or(0);
        if dst_len == src_len && is_agy_binary_patched(&dst_path, keyring_service) {
            return Ok(false);
        }
    }

    // Copy to temp file then patch before replacing
    let tmp_path = bin_dir.join(format!("{}.tmp", dst_name));
    std::fs::copy(&src_path, &tmp_path)
        .map_err(|e| format!("Failed to copy {} to {:?}: {}", src_name, tmp_path, e))?;

    let patched_count = patch_agy_binary_keyring_slot(&tmp_path, keyring_service)?;
    if patched_count == 0 {
        let _ = std::fs::remove_file(&tmp_path);
        return Err("Could not locate auth keyring LEA sites in agy binary".to_string());
    }

    // Replace destination: on Windows, rename running .exe to .old (or terminate target processes)
    if dst_path.exists() {
        if std::fs::rename(&dst_path, &old_path).is_err() {
            let mut system = sysinfo::System::new();
            system.refresh_processes(sysinfo::ProcessesToUpdate::All);
            let dst_lower = dst_name.to_lowercase();
            let base_lower = bin_base.to_lowercase();
            for (_pid, proc) in system.processes() {
                let lower = proc.name().to_string_lossy().to_lowercase();
                if lower == dst_lower || lower == base_lower {
                    let _ = proc.kill();
                }
            }
            std::thread::sleep(Duration::from_millis(300));
            let _ = std::fs::remove_file(&old_path);
            if std::fs::rename(&dst_path, &old_path).is_err() {
                let _ = std::fs::remove_file(&dst_path);
            }
        }
    }

    std::fs::rename(&tmp_path, &dst_path)
        .map_err(|e| format!("Failed to finalize {:?}: {}", dst_path, e))?;

    let _ = std::fs::remove_file(&old_path);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dst_path, std::fs::Permissions::from_mode(0o755));
    }

    crate::modules::logger::log_info(&format!(
        "[Desktop] Built isolated {:?} ({} auth keyring LEA sites patched -> {}:antigravity)",
        dst_path, patched_count, keyring_service
    ));
    Ok(true)
}

#[cfg(target_os = "windows")]
fn is_agy_binary_patched(path: &std::path::Path, keyring_service: &str) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    use std::io::{Read, Seek, SeekFrom};
    let mut hdr = [0u8; 4096];
    if file.read(&mut hdr).unwrap_or(0) < 0x200 {
        return false;
    }
    if &hdr[0..2] != b"MZ" {
        return false;
    }
    let e_lfanew = u32::from_le_bytes([hdr[0x3C], hdr[0x3D], hdr[0x3E], hdr[0x3F]]) as usize;
    if e_lfanew + 24 >= hdr.len() {
        return false;
    }
    let num_sec = u16::from_le_bytes([hdr[e_lfanew + 6], hdr[e_lfanew + 7]]) as usize;
    let opt_hdr_size = u16::from_le_bytes([hdr[e_lfanew + 20], hdr[e_lfanew + 21]]) as usize;
    let sec_off = e_lfanew + 24 + opt_hdr_size;
    for i in 0..num_sec {
        let off = sec_off + i * 40;
        if off + 40 > hdr.len() {
            break;
        }
        let name = &hdr[off..off + 8];
        if name.starts_with(b".rdata\0") {
            let vsize = u32::from_le_bytes([hdr[off + 8], hdr[off + 9], hdr[off + 10], hdr[off + 11]]) as u64;
            let rptr = u32::from_le_bytes([hdr[off + 20], hdr[off + 21], hdr[off + 22], hdr[off + 23]]) as u64;
            let cave_raw = rptr + vsize;
            if file.seek(SeekFrom::Start(cave_raw)).is_ok() {
                let mut expected = [0u8; 19];
                expected[..12].copy_from_slice(b"antigravide\0");
                let svc = keyring_service.as_bytes();
                let svc_len = svc.len().min(6);
                expected[12..12 + svc_len].copy_from_slice(&svc[..svc_len]);
                expected[18] = 0;

                let mut buf = [0u8; 19];
                if file.read_exact(&mut buf).is_ok() {
                    return buf == expected;
                }
            }
        }
    }
    false
}

#[cfg(not(target_os = "windows"))]
fn is_agy_binary_patched(_path: &std::path::Path, _keyring_service: &str) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn patch_agy_binary_keyring_slot(path: &std::path::Path, keyring_service: &str) -> Result<usize, String> {
    let mut data = std::fs::read(path)
        .map_err(|e| format!("Failed to read binary for patching: {}", e))?;

    if data.len() < 0x400 || &data[0..2] != b"MZ" {
        return Err("Invalid PE header".to_string());
    }
    let e_lfanew = u32::from_le_bytes([data[0x3C], data[0x3D], data[0x3E], data[0x3F]]) as usize;
    if e_lfanew + 24 >= data.len() || &data[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return Err("Invalid PE signature".to_string());
    }
    let num_sec = u16::from_le_bytes([data[e_lfanew + 6], data[e_lfanew + 7]]) as usize;
    let opt_hdr_size = u16::from_le_bytes([data[e_lfanew + 20], data[e_lfanew + 21]]) as usize;
    let sec_off = e_lfanew + 24 + opt_hdr_size;

    let mut text_sec: Option<(u32, u32, u32, u32)> = None;
    let mut rdata_sec: Option<(u32, u32, u32, u32)> = None;

    for i in 0..num_sec {
        let off = sec_off + i * 40;
        if off + 40 > data.len() {
            break;
        }
        let name = &data[off..off + 8];
        let vsize = u32::from_le_bytes([data[off + 8], data[off + 9], data[off + 10], data[off + 11]]);
        let vaddr = u32::from_le_bytes([data[off + 12], data[off + 13], data[off + 14], data[off + 15]]);
        let rsize = u32::from_le_bytes([data[off + 16], data[off + 17], data[off + 18], data[off + 19]]);
        let rptr = u32::from_le_bytes([data[off + 20], data[off + 21], data[off + 22], data[off + 23]]);
        if name.starts_with(b".text\0") {
            text_sec = Some((vaddr, vsize, rptr, rsize));
        } else if name.starts_with(b".rdata\0") {
            rdata_sec = Some((vaddr, vsize, rptr, rsize));
        }
    }

    let (t_va, _t_vs, t_rp, t_rs) = text_sec.ok_or_else(|| "Missing .text section".to_string())?;
    let (r_va, r_vs, r_rp, r_rs) = rdata_sec.ok_or_else(|| "Missing .rdata section".to_string())?;

    let cave_raw = (r_rp + r_vs) as usize;
    let rdata_end_raw = (r_rp + r_rs) as usize;
    if cave_raw + 24 > rdata_end_raw || cave_raw + 24 > data.len() {
        return Err("Insufficient .rdata padding cave".to_string());
    }
    if !data[cave_raw..cave_raw + 19].iter().all(|&b| b == 0) {
        return Err(".rdata padding cave is not empty".to_string());
    }
    let cave_va = (r_va + r_vs) as i64;
    let gemide_cave_va = cave_va + 12;

    // Locate Go 1.20+ pclntab in .rdata
    let rdata_slice = &data[r_rp as usize..rdata_end_raw];
    let magic = [0xF1u8, 0xFF, 0xFF, 0xFF, 0x00, 0x00];
    let rel_idx = rdata_slice
        .windows(magic.len())
        .position(|w| w == magic)
        .ok_or_else(|| "Go pclntab not found".to_string())?;
    let idx = r_rp as usize + rel_idx;

    let read_u64 = |o: usize| -> u64 {
        u64::from_le_bytes(data[o..o + 8].try_into().unwrap_or([0; 8]))
    };
    let read_u32 = |o: usize| -> u32 {
        u32::from_le_bytes(data[o..o + 4].try_into().unwrap_or([0; 4]))
    };

    let nfunc = read_u64(idx + 8) as usize;
    let funcname_off = read_u64(idx + 32) as usize;
    let pcln_off = read_u64(idx + 64) as usize;
    let funcname_base = idx + funcname_off;
    let ftab_base = idx + pcln_off;

    let prefix = b"google3/third_party/jetski/cli/backend/aut";
    let kts_prefix = b"google3/third_party/jetski/language_server/code_assist_client/codeassistclient.(*KeyringTokenStorage).";
    let mut min_va: Option<u32> = None;
    let mut max_va: Option<u32> = None;
    let mut kts_min_va: Option<u32> = None;
    let mut kts_max_va: Option<u32> = None;

    for i in 0..nfunc {
        let rec = ftab_base + i * 8;
        if rec + 8 > data.len() {
            break;
        }
        let entry_off = read_u32(rec);
        let func_off = read_u32(rec + 4) as usize;
        let f_rec = ftab_base + func_off;
        if f_rec + 8 > data.len() {
            continue;
        }
        let name_off = read_u32(f_rec + 4) as usize;
        let ns = funcname_base + name_off;
        if ns + prefix.len() <= data.len() && &data[ns..ns + prefix.len()] == prefix {
            min_va = Some(min_va.map_or(entry_off, |m| m.min(entry_off)));
            max_va = Some(max_va.map_or(entry_off, |m| m.max(entry_off)));
        }
        if ns + kts_prefix.len() <= data.len() && &data[ns..ns + kts_prefix.len()] == kts_prefix {
            kts_min_va = Some(kts_min_va.map_or(entry_off, |m| m.min(entry_off)));
            kts_max_va = Some(kts_max_va.map_or(entry_off, |m| m.max(entry_off)));
        }
    }

    let mut patch_offsets: Vec<(usize, i64, i64)> = Vec::new();

    if let (Some(a), Some(b)) = (min_va, max_va) {
        let s_raw = ((a.saturating_sub(t_va)) + t_rp) as usize;
        let e_raw = (((b.saturating_add(0x3000).saturating_sub(t_va)) + t_rp) as usize).min((t_rp + t_rs) as usize);
        for off in s_raw..e_raw.saturating_sub(7) {
            if (data[off] == 0x48 || data[off] == 0x4C)
                && data[off + 1] == 0x8D
                && (data[off + 2] & 0xC7) == 0x05
            {
                let disp = i32::from_le_bytes([data[off + 3], data[off + 4], data[off + 5], data[off + 6]]) as i64;
                let instr_va = ((off - t_rp as usize) as u32 + t_va) as i64;
                let target_va = instr_va + 7 + disp;
                if target_va >= r_va as i64 && target_va < (r_va + r_vs) as i64 {
                    let tr = ((target_va - r_va as i64) + r_rp as i64) as usize;
                    if tr + 12 <= data.len() && &data[tr..tr + 12] == b"antigravity\n" {
                        patch_offsets.push((off + 3, instr_va, cave_va));
                    }
                }
            }
        }
    }

    if let (Some(a), Some(b)) = (kts_min_va, kts_max_va) {
        let s_raw = ((a.saturating_sub(t_va)) + t_rp) as usize;
        let e_raw = (((b.saturating_add(0x1500).saturating_sub(t_va)) + t_rp) as usize).min((t_rp + t_rs) as usize);
        for off in s_raw..e_raw.saturating_sub(7) {
            if (data[off] == 0x48 || data[off] == 0x4C)
                && data[off + 1] == 0x8D
                && (data[off + 2] & 0xC7) == 0x05
            {
                let disp = i32::from_le_bytes([data[off + 3], data[off + 4], data[off + 5], data[off + 6]]) as i64;
                let instr_va = ((off - t_rp as usize) as u32 + t_va) as i64;
                let target_va = instr_va + 7 + disp;
                if target_va >= r_va as i64 && target_va < (r_va + r_vs) as i64 {
                    let tr = ((target_va - r_va as i64) + r_rp as i64) as usize;
                    if tr + 6 <= data.len() && &data[tr..tr + 6] == b"gemini" {
                        patch_offsets.push((off + 3, instr_va, gemide_cave_va));
                    }
                }
            }
        }
    }

    if patch_offsets.is_empty() {
        return Ok(0);
    }

    let mut cave_bytes = [0u8; 19];
    cave_bytes[..12].copy_from_slice(b"antigravide\0");
    let svc = keyring_service.as_bytes();
    let svc_len = svc.len().min(6);
    cave_bytes[12..12 + svc_len].copy_from_slice(&svc[..svc_len]);
    cave_bytes[18] = 0;
    data[cave_raw..cave_raw + 19].copy_from_slice(&cave_bytes);
    for &(disp_off, instr_va, target_cave_va) in &patch_offsets {
        let new_disp = (target_cave_va - (instr_va + 7)) as i32;
        data[disp_off..disp_off + 4].copy_from_slice(&new_disp.to_le_bytes());
    }

    std::fs::write(path, &data)
        .map_err(|e| format!("Failed to write patched binary: {}", e))?;

    Ok(patch_offsets.len())
}

#[cfg(not(target_os = "windows"))]
fn patch_agy_binary_keyring_slot(_path: &std::path::Path, _keyring_service: &str) -> Result<usize, String> {
    Ok(0)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgyProcessInfo {
    pub pid: u32,
    pub name: String,
    pub app_data_dir: String,
    pub memory_mb: f64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgyIsolationStatus {
    pub is_ide_isolated: bool,
    pub ide_keyring_slot: String,
    pub platform_keyring_slot: String,
    pub conversations_linked: bool,
    pub brain_linked: bool,
    pub active_agy_processes: Vec<AgyProcessInfo>,
    pub agy_binary_size_mb: f64,
}

fn is_junction_or_symlink(path: &std::path::Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::MetadataExt;
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            return (meta.file_attributes() & 0x0400) != 0; // FILE_ATTRIBUTE_REPARSE_POINT
        }
        false
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::fs::symlink_metadata(path)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    }
}

/// Link ~/.gemini/<app_data_subdir>/{conversations,brain,annotations} -> ~/.gemini/antigravity/...
/// using zero-disk NTFS Junctions (Windows) or symlinks (Unix) so chats & projects are shared cleanly.
pub fn sync_agy_chat_junctions() -> Result<bool, String> {
    sync_agy_chat_junctions_for_dir("antigravity_ide")
}

fn ensure_dir_junction(src: &std::path::Path, dst: &std::path::Path) -> Result<bool, String> {
    if !src.exists() {
        return Ok(false);
    }
    if dst.exists() {
        if is_junction_or_symlink(dst) {
            return Ok(false);
        }
        // Safely migrate any non-conflicting entries from dst -> src before linking
        if let Ok(entries) = std::fs::read_dir(dst) {
            for entry in entries.flatten() {
                let target_file = src.join(entry.file_name());
                if !target_file.exists() {
                    let _ = std::fs::rename(entry.path(), target_file);
                }
            }
        }
        if std::fs::remove_dir_all(dst).is_err() {
            return Ok(false);
        }
    }

    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    #[cfg(target_os = "windows")]
    {
        use crate::utils::command::CommandExtWrapper;
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(dst)
            .arg(src)
            .creation_flags_windows()
            .status()
            .map_err(|e| format!("Failed to create junction {:?} -> {:?}: {}", dst, src, e))?;
        return Ok(status.success());
    }

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst)
            .map_err(|e| format!("Failed to create symlink {:?} -> {:?}: {}", dst, src, e))?;
        return Ok(true);
    }
}

pub fn sync_agy_chat_junctions_for_dir(app_data_subdir: &str) -> Result<bool, String> {
    let home = dirs::home_dir().ok_or_else(|| "Failed to resolve home directory".to_string())?;
    let plat_dir = home.join(".gemini").join("antigravity");
    let ide_dir = home.join(".gemini").join(app_data_subdir);
    if !plat_dir.exists() {
        return Ok(false);
    }
    let _ = std::fs::create_dir_all(&ide_dir);

    let mut changed = false;
    for sub in ["conversations", "brain", "annotations", "implicit"] {
        let src = plat_dir.join(sub);
        let dst = ide_dir.join(sub);
        if ensure_dir_junction(&src, &dst)? {
            changed = true;
        }
    }

    // Seed/refresh conversation index & state files from the newest available source
    // without hardlinking SQLite WAL across concurrent processes.
    if app_data_subdir != "antigravity" {
        let ide_main_dir = home.join(".gemini").join("antigravity_ide");
        let candidates = [&plat_dir, &ide_main_dir];
        let newest_source_dir = candidates
            .iter()
            .filter(|dir| dir.join("conversation_summaries.db").exists())
            .max_by_key(|dir| {
                std::fs::metadata(dir.join("conversation_summaries.db"))
                    .and_then(|m| m.modified())
                    .ok()
            })
            .copied()
            .unwrap_or(&plat_dir);

        let src_db = newest_source_dir.join("conversation_summaries.db");
        let dst_db = ide_dir.join("conversation_summaries.db");
        if src_db.exists() && src_db != dst_db {
            let src_meta = std::fs::metadata(&src_db).ok();
            let dst_meta = std::fs::metadata(&dst_db).ok();
            let src_mtime = src_meta.as_ref().and_then(|m| m.modified().ok());
            let dst_mtime = dst_meta.as_ref().and_then(|m| m.modified().ok());
            let src_len = src_meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let dst_len = dst_meta.as_ref().map(|m| m.len()).unwrap_or(0);

            let is_newer = match (src_mtime, dst_mtime) {
                (Some(s), Some(d)) => s > d,
                _ => false,
            };
            let needs_seed = !dst_db.exists()
                || is_newer
                || (dst_len < 4_500_000 && src_len > dst_len + 1_000_000);

            if needs_seed && std::fs::copy(&src_db, &dst_db).is_ok() {
                for suffix in ["-wal", "-shm"] {
                    let src_side = newest_source_dir.join(format!("conversation_summaries.db{}", suffix));
                    let dst_side = ide_dir.join(format!("conversation_summaries.db{}", suffix));
                    if src_side.exists() {
                        let _ = std::fs::copy(&src_side, &dst_side);
                    } else if dst_side.exists() {
                        let _ = std::fs::remove_file(&dst_side);
                    }
                }
                changed = true;
            }
        }

        for state_file in ["agyhub_summaries_proto.pb", "antigravity_state.pbtxt"] {
            let src_f = plat_dir.join(state_file);
            let dst_f = ide_dir.join(state_file);
            if src_f.exists() {
                let src_len = std::fs::metadata(&src_f).map(|m| m.len()).unwrap_or(0);
                let dst_len = std::fs::metadata(&dst_f).map(|m| m.len()).unwrap_or(0);
                if (!dst_f.exists() || (dst_len < 1024 && src_len > dst_len))
                    && std::fs::copy(&src_f, &dst_f).is_ok()
                {
                    changed = true;
                }
            }
        }
    }

    Ok(changed)
}

pub fn get_agy_isolation_status() -> AgyIsolationStatus {
    let home = dirs::home_dir().unwrap_or_default();
    let bin_dir = home.join(".gemini").join("bin");
    let agy_path = bin_dir.join(if cfg!(target_os = "windows") { "agy.exe" } else { "agy" });
    let agy_ide_path = bin_dir.join(if cfg!(target_os = "windows") { "agy_ide.exe" } else { "agy_ide" });

    let size_bytes = std::fs::metadata(&agy_path).map(|m| m.len()).unwrap_or(0)
        + std::fs::metadata(&agy_ide_path).map(|m| m.len()).unwrap_or(0);

    let ide_dir = home.join(".gemini").join("antigravity_ide");
    let conversations_linked = is_junction_or_symlink(&ide_dir.join("conversations"));
    let brain_linked = is_junction_or_symlink(&ide_dir.join("brain"));

    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let mut active_agy_processes = Vec::new();

    for (pid, proc) in system.processes() {
        let name = proc.name().to_string_lossy().to_string();
        let lower = name.to_lowercase();
        if lower.contains("agy") || lower.contains("language_server") {
            let cmd_str = proc
                .cmd()
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" ");
            let app_data_dir = if let Some(s) = ["antigravity_s1", "antigravity_s2", "antigravity_s3", "antigravity_s4", "antigravity_ide"]
                .iter()
                .find(|&&tag| cmd_str.contains(tag))
            {
                (*s).to_string()
            } else if cmd_str.contains("antigravity") {
                "antigravity".to_string()
            } else {
                "default".to_string()
            };
            active_agy_processes.push(AgyProcessInfo {
                pid: pid.as_u32(),
                name,
                app_data_dir,
                memory_mb: (proc.memory() as f64) / (1024.0 * 1024.0),
            });
        }
    }

    let is_ide_isolated = agy_ide_path.exists() && is_agy_binary_patched(&agy_ide_path, "gemide");

    AgyIsolationStatus {
        is_ide_isolated,
        ide_keyring_slot: if is_ide_isolated {
            "gemide:antigravity".to_string()
        } else {
            "gemini:antigravity".to_string()
        },
        platform_keyring_slot: "gemini:antigravity".to_string(),
        conversations_linked,
        brain_linked,
        active_agy_processes,
        agy_binary_size_mb: (size_bytes as f64) / (1024.0 * 1024.0),
    }
}

pub fn cleanup_stale_agy_daemons() -> usize {
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let mut killed = 0;
    for (_pid, proc) in system.processes() {
        let lower = proc.name().to_string_lossy().to_lowercase();
        if lower.starts_with("agy") {
            if proc.kill() {
                killed += 1;
            }
        }
    }
    killed
}

/// 辅助方法：向宿主操作系统的 Keychain/Credentials Manager 写入 Token
pub(crate) fn write_to_system_keyring(account: &crate::models::Account) -> Result<(), String> {
    write_to_system_keyring_for_target(account, None)
}

pub(crate) fn write_to_system_keyring_for_target(
    account: &crate::models::Account,
    target_ide: Option<&str>,
) -> Result<(), String> {
    let (_bin, _dir, keyring_service) = slot_config(target_ide);
    let keyring_account = "antigravity";
    // 1. 构建 Token 的 JSON Payload，并将过期时间戳格式化为符合 RFC3339 的带微s格式
    let expiry_datetime = chrono::DateTime::from_timestamp(account.token.expiry_timestamp, 0)
        .unwrap_or_else(|| chrono::Utc::now());
    let expiry_str = expiry_datetime.to_rfc3339_opts(chrono::SecondsFormat::Micros, true);

    #[derive(serde::Serialize)]
    struct KeyringTokenDetails {
        access_token: String,
        token_type: String,
        refresh_token: String,
        expiry: String,
    }

    #[derive(serde::Serialize)]
    struct KeyringPayload {
        token: KeyringTokenDetails,
        auth_method: String,
        id_token_email: String,
    }

    let payload_json = serde_json::to_string(&KeyringPayload {
        token: KeyringTokenDetails {
            access_token: account.token.access_token.clone(),
            token_type: "Bearer".to_string(),
            refresh_token: account.token.refresh_token.clone(),
            expiry: expiry_str,
        },
        auth_method: "consumer".to_string(),
        id_token_email: account.email.clone(),
    })
    .map_err(|e| format!("Failed to serialize keyring JSON: {}", e))?;

    crate::modules::logger::log_info(&format!(
        "[Desktop] Writing token to system credential store for: {}",
        account.email
    ));

    // 2. 跨平台凭据注入
    #[cfg(target_os = "macos")]
    {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let encoded_payload = STANDARD.encode(&payload_json);
        let full_keyring_value = format!("go-keyring-base64:{}", encoded_payload);

        // 2.1 macOS Keychain Access
        // Delete: 旧的
        let _ = Command::new("security")
            .args([
                "delete-generic-password",
                "-s",
                keyring_service,
                "-a",
                keyring_account,
            ])
            .output();

        // 写入新的 (-A 参数允许所有本地应用免密码、none感直接读取凭据)
        let output = Command::new("security")
            .args([
                "add-generic-password",
                "-s",
                keyring_service,
                "-a",
                keyring_account,
                "-w",
                &full_keyring_value,
                "-A",
            ])
            .output()
            .map_err(|e| format!("Failed to execute security command: {}", e))?;

        if !output.status.success() {
            let err_msg = String::from_utf8_lossy(&output.stderr);
            return Err(format!("macOS security command failed: {}", err_msg.trim()));
        }
    }

    #[cfg(target_os = "windows")]
    {
        // 2.2 Windows Credential Manager direct Win32 API calls to write raw UTF-8 bytes
        use std::os::windows::ffi::OsStrExt;
        use std::ptr;

        #[repr(C)]
        struct FILETIME {
            dw_low_date_time: u32,
            dw_high_date_time: u32,
        }

        #[repr(C)]
        struct CREDENTIALW {
            flags: u32,
            cred_type: u32,
            target_name: *const u16,
            comment: *const u16,
            last_written: FILETIME,
            credential_blob_size: u32,
            credential_blob: *const u8,
            persist: u32,
            attribute_count: u32,
            attributes: *const std::ffi::c_void,
            target_alias: *const u16,
            user_name: *const u16,
        }

        #[link(name = "advapi32")]
        extern "system" {
            fn CredWriteW(credential: *const CREDENTIALW, flags: u32) -> i32;
            fn CredDeleteW(target_name: *const u16, type_: u32, flags: u32) -> i32;
        }

        let target_str = format!("{}:{}", keyring_service, keyring_account);
        let target = target_str.as_str();
        let user = keyring_account;
        let secret = payload_json.as_bytes();

        let target_wide: Vec<u16> = std::ffi::OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let user_wide: Vec<u16> = std::ffi::OsStr::new(user)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let cred = CREDENTIALW {
            flags: 0,
            cred_type: 1, // CRED_TYPE_GENERIC
            target_name: target_wide.as_ptr(),
            comment: ptr::null(),
            last_written: FILETIME {
                dw_low_date_time: 0,
                dw_high_date_time: 0,
            },
            credential_blob_size: secret.len() as u32,
            credential_blob: secret.as_ptr(),
            persist: 2, // CRED_PERSIST_LOCAL_MACHINE
            attribute_count: 0,
            attributes: ptr::null(),
            target_alias: ptr::null(),
            user_name: user_wide.as_ptr(),
        };

        unsafe {
            // Delete first to ensure we write clean
            let _ = CredDeleteW(target_wide.as_ptr(), 1, 0);

            let res = CredWriteW(&cred, 0);
            if res == 0 {
                let err = std::io::Error::last_os_error();
                return Err(format!("Windows CredWriteW failed: {}", err));
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        // 2.3 Linux Secret Service API
        use std::io::Write;
        use std::sync::mpsc;

        let label_arg = format!("--label={}", keyring_service);
        let mut child = Command::new("secret-tool")
            .args([
                "store",
                &label_arg,
                "service",
                keyring_service,
                "username",
                keyring_account,
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn secret-tool: {}", e))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(payload_json.as_bytes())
                .map_err(|e| format!("Failed to write to secret-tool stdin: {}", e))?;
            // stdin is dropped here, closing the pipe and signalling EOF to secret-tool
        }

        // Protect against indefinite blocking when D-Bus is unavailable (common on Wayland
        // sessions where DBUS_SESSION_BUS_ADDRESS is not inherited by the Tauri process).
        let child_pid = child.id();
        let (tx, rx) = mpsc::channel::<Result<std::process::Output, std::io::Error>>();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });

        let output = match rx.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(result) => result.map_err(|e| format!("Failed to wait for secret-tool: {}", e))?,
            Err(_) => {
                // secret-tool has been blocked for more than 10 seconds.
                // Most likely cause: D-Bus session bus is not reachable from the Tauri process
                // (typical on Wayland without proper DBUS_SESSION_BUS_ADDRESS propagation).
                // Kill the hung subprocess before returning the error.
                let _ = Command::new("kill")
                    .args(["-9", &child_pid.to_string()])
                    .output();
                crate::modules::logger::log_error(
                    "[Desktop] secret-tool store blocked for >10s — D-Bus session bus unreachable. \
                     Ensure gnome-keyring/kwallet is running and DBUS_SESSION_BUS_ADDRESS is exported.",
                );
                return Err(
                    "Keyring write timed out (10s). The D-Bus session bus is not reachable from this process, \
                     which is common on Wayland without proper session setup. \
                     Please ensure gnome-keyring or kwallet is running."
                        .to_string(),
                );
            }
        };

        if !output.status.success() {
            let err_msg = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Linux secret-tool failed: {}", err_msg.trim()));
        }
    }

    crate::modules::logger::log_info(
        "[Desktop] Successfully wrote token to system credential store.",
    );

    // Synchronize ~/.gemini/ file credentials for Platform/CLI (IDE & isolated slots use dedicated keyring slots)
    let is_isolated_target = matches!(
        target_ide,
        Some("ide") | Some("slot_1") | Some("slot_2") | Some("slot_3") | Some("slot_4")
    );
    if !is_isolated_target {
        if let Err(e) = write_to_file_credentials(account) {
            crate::modules::logger::log_warn(&format!(
                "[Desktop] File credential sync warning: {}",
                e
            ));
        }
    }

    Ok(())
}

/// 辅助方法：同步写入本地文件凭据 (~/.gemini/oauth_creds.json 以及 ~/.gemini/google_accounts.json)
/// 用于在 SSH 会话、容器环境或none系统 Keyring / D-Bus 的场景下保障 CLI/工具的凭据兼容性
pub(crate) fn write_to_file_credentials(account: &crate::models::Account) -> Result<(), String> {
    let home = match dirs::home_dir() {
        Some(h) => h,
        None => return Err("Failed to resolve user home directory".to_string()),
    };
    let gemini_dir = home.join(".gemini");

    if !gemini_dir.exists() {
        if let Err(e) = std::fs::create_dir_all(&gemini_dir) {
            crate::modules::logger::log_warn(&format!(
                "[Desktop] Failed to create .gemini directory: {}",
                e
            ));
            return Err(format!("Failed to create .gemini directory: {}", e));
        }
    }

    let expiry_ms = if account.token.expiry_timestamp > 10_000_000_000 {
        account.token.expiry_timestamp
    } else {
        account.token.expiry_timestamp * 1000
    };

    #[derive(serde::Serialize)]
    struct OAuthCredsFile {
        access_token: String,
        refresh_token: String,
        token_type: String,
        expiry_date: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        id_token: Option<String>,
        scope: String,
    }

    let creds = OAuthCredsFile {
        access_token: account.token.access_token.clone(),
        refresh_token: account.token.refresh_token.clone(),
        token_type: "Bearer".to_string(),
        expiry_date: expiry_ms,
        id_token: account.token.id_token.clone(),
        scope: "https://www.googleapis.com/auth/userinfo.email openid https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.profile".to_string(),
    };

    let creds_path = gemini_dir.join("oauth_creds.json");
    let json_str = serde_json::to_string_pretty(&creds)
        .map_err(|e| format!("Failed to serialize oauth_creds JSON: {}", e))?;

    let creds_unchanged = std::fs::read_to_string(&creds_path)
        .map(|existing| existing == json_str)
        .unwrap_or(false);

    if !creds_unchanged {
        if let Err(e) = std::fs::write(&creds_path, &json_str) {
            crate::modules::logger::log_warn(&format!(
                "[Desktop] Failed to write oauth_creds.json: {}",
                e
            ));
            return Err(format!("Failed to write oauth_creds.json: {}", e));
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&creds_path, std::fs::Permissions::from_mode(0o600));
        }
    }

    #[derive(serde::Serialize)]
    struct GoogleAccountsFile {
        active: String,
        old: Vec<String>,
    }

    let accounts_info = GoogleAccountsFile {
        active: account.email.clone(),
        old: vec![],
    };

    let accounts_path = gemini_dir.join("google_accounts.json");
    if let Ok(accounts_json_str) = serde_json::to_string_pretty(&accounts_info) {
        let accounts_unchanged = std::fs::read_to_string(&accounts_path)
            .map(|existing| existing == accounts_json_str)
            .unwrap_or(false);
        if !accounts_unchanged {
            let _ = std::fs::write(&accounts_path, accounts_json_str);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&accounts_path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }

    crate::modules::logger::log_info(&format!(
        "[Desktop] Successfully synced file-based credentials to ~/.gemini/oauth_creds.json for: {}",
        account.email
    ));

    Ok(())
}

/// Helper: Send /Restart RPC to active agy.exe language server daemons
/// or safely terminate/restart stale daemons to ensure credentials are not cached in RAM.
#[derive(serde::Deserialize)]
struct HubDiscovery {
    pid: Option<u32>,
    #[serde(rename = "httpPort")]
    http_port: Option<u16>,
    #[serde(rename = "csrfToken")]
    csrf_token: Option<String>,
}

fn is_hub_process_alive(pid_val: u32, system: &sysinfo::System) -> bool {
    let pid_sys = sysinfo::Pid::from_u32(pid_val);
    match system.process(pid_sys) {
        Some(proc) => {
            let proc_name = proc.name().to_string_lossy().to_lowercase();
            proc_name.contains("agy") || proc_name.contains("language_server")
        }
        None => false,
    }
}

fn cleanup_stale_hub_files_in_dir(daemon_dir: &std::path::Path, system: &sysinfo::System) -> usize {
    if !daemon_dir.exists() {
        return 0;
    }
    let entries = match std::fs::read_dir(daemon_dir) {
        Ok(e) => e,
        Err(_) => return 0,
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !(filename.starts_with("hub_") && filename.ends_with(".json")) {
            continue;
        }
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let should_remove = match serde_json::from_str::<HubDiscovery>(&content) {
            Ok(hub_data) => match hub_data.pid {
                Some(pid_val) => !is_hub_process_alive(pid_val, system),
                None => true,
            },
            Err(_) => {
                // Corrupt or 0-byte discovery file: remove if older than 10s so we never race a writer
                std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|age| age > Duration::from_secs(10))
                    .unwrap_or(false)
            }
        };
        if should_remove && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

pub(crate) fn cleanup_stale_hub_discovery_files_for_target(target_ide: Option<&str>) {
    let home = match dirs::home_dir() {
        Some(h) => h,
        None => return,
    };
    let (_bin, app_data_subdir, _svc) = slot_config(target_ide);
    let daemon_dir = home.join(".gemini").join(app_data_subdir).join("daemon");
    if !daemon_dir.exists() || !has_hub_discovery_files(&daemon_dir) {
        return;
    }
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let removed = cleanup_stale_hub_files_in_dir(&daemon_dir, &system);
    if removed > 0 {
        crate::modules::logger::log_info(&format!(
            "[Desktop] Cleaned up {} stale hub discovery file(s) in {:?}",
            removed, daemon_dir
        ));
    }
}

fn has_hub_discovery_files(daemon_dir: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(daemon_dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if !path.is_file() {
            return false;
        }
        let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        filename.starts_with("hub_") && filename.ends_with(".json")
    })
}

pub(crate) fn cleanup_all_stale_hub_discovery_files() {
    let home = match dirs::home_dir() {
        Some(h) => h,
        None => return,
    };
    let candidate_dirs: Vec<_> = [
        None,
        Some("ide"),
        Some("slot_1"),
        Some("slot_2"),
        Some("slot_3"),
        Some("slot_4"),
    ]
    .into_iter()
    .map(|target| {
        let (_bin, app_data_subdir, _svc) = slot_config(target);
        home.join(".gemini").join(app_data_subdir).join("daemon")
    })
    .filter(|dir| has_hub_discovery_files(dir))
    .collect();

    if candidate_dirs.is_empty() {
        return;
    }

    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);

    let mut total_removed = 0usize;
    for daemon_dir in &candidate_dirs {
        total_removed += cleanup_stale_hub_files_in_dir(daemon_dir, &system);
    }
    if total_removed > 0 {
        crate::modules::logger::log_info(&format!(
            "[Desktop] Background reaper cleaned up {} stale hub discovery file(s)",
            total_removed
        ));
    }
}

pub(crate) fn refresh_ide_daemons() {
    refresh_ide_daemons_for_target(None);
}

pub(crate) fn refresh_ide_daemons_for_target(target_ide: Option<&str>) {
    let home = match dirs::home_dir() {
        Some(h) => h,
        None => return,
    };
    let (_bin, app_data_subdir, _svc) = slot_config(target_ide);
    let daemon_dir = home.join(".gemini").join(app_data_subdir).join("daemon");
    if !daemon_dir.exists() || !has_hub_discovery_files(&daemon_dir) {
        return;
    }

    let entries = match std::fs::read_dir(&daemon_dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(2000))
        .build()
        .ok();

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if filename.starts_with("hub_") && filename.ends_with(".json") {
                let content = match std::fs::read_to_string(&path) {
                    Ok(c) => c,
                    Err(_) => continue,
                };

                let hub_data: HubDiscovery = match serde_json::from_str(&content) {
                    Ok(d) => d,
                    Err(_) => {
                        let is_old_corrupt = std::fs::metadata(&path)
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.elapsed().ok())
                            .map(|age| age > Duration::from_secs(10))
                            .unwrap_or(false);
                        if is_old_corrupt {
                            let _ = std::fs::remove_file(&path);
                        }
                        continue;
                    }
                };

                if let Some(pid_val) = hub_data.pid {
                    let pid_sys = sysinfo::Pid::from_u32(pid_val);
                    if let Some(proc) = system.process(pid_sys) {
                        let proc_name = proc.name().to_string_lossy().to_lowercase();
                        let is_agy = proc_name.contains("agy") || proc_name.contains("language_server");

                        if is_agy {
                            let mut rpc_success = false;
                            if let (Some(ref cli), Some(port), Some(ref token)) = (&client, hub_data.http_port, &hub_data.csrf_token) {
                                let connect_url = format!("http://127.0.0.1:{}/exa.language_server_pb.LanguageServerService/Restart", port);
                                let restart_url = format!("http://127.0.0.1:{}/Restart", port);

                                crate::modules::logger::log_info(&format!(
                                    "[Desktop] Sending /Restart RPC to {} hub (PID: {}, Port: {}, target: {:?})",
                                    proc_name, pid_val, port, target_ide
                                ));

                                // Try Connect-RPC / LanguageServerService/Restart first
                                if let Ok(resp) = cli.post(&connect_url)
                                    .header("Content-Type", "application/json")
                                    .header("x-codeium-csrf-token", token)
                                    .body("{}")
                                    .send()
                                {
                                    if resp.status().is_success() {
                                        rpc_success = true;
                                        crate::modules::logger::log_info(&format!(
                                            "[Desktop] {} (PID: {}) gracefully acknowledged LanguageServerService/Restart",
                                            proc_name, pid_val
                                        ));
                                    }
                                }

                                if !rpc_success {
                                    if let Ok(resp) = cli.post(&restart_url)
                                        .header("Content-Type", "application/json")
                                        .header("x-codeium-csrf-token", token)
                                        .body("{}")
                                        .send()
                                    {
                                        if resp.status().is_success() {
                                            rpc_success = true;
                                            crate::modules::logger::log_info(&format!(
                                                "[Desktop] {} (PID: {}) acknowledged /Restart RPC",
                                                proc_name, pid_val
                                            ));
                                        }
                                    }
                                }
                            }

                            // If RPC didn't succeed, fallback to safe termination so stale tokens don't remain in RAM
                            if !rpc_success {
                                crate::modules::logger::log_warn(&format!(
                                    "[Desktop] RPC signal unavailable for {} (PID: {}). Safely restarting daemon...",
                                    proc_name, pid_val
                                ));
                                let _ = proc.kill();
                            }
                        } else {
                            // PID reused by an unrelated process: remove stale discovery file
                            let _ = std::fs::remove_file(&path);
                        }
                    } else {
                        // Stale discovery file from dead process: clean it up
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
        }
    }
}

/// 辅助方法：从宿主操作系统的 Keychain/Credentials Manager 读取 Token
pub fn read_from_system_keyring() -> Result<crate::modules::migration::ImportedOAuthState, String> {
    #[cfg(target_os = "macos")]
    {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let output = Command::new("security")
            .args([
                "find-generic-password",
                "-s",
                "gemini",
                "-a",
                "antigravity",
                "-w",
            ])
            .output()
            .map_err(|e| format!("Failed to execute security command: {}", e))?;

        if !output.status.success() {
            return Err("No credential found in macOS Keychain".to_string());
        }

        let secret_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let payload_str = if secret_str.starts_with("go-keyring-base64:") {
            let b64_part = &secret_str["go-keyring-base64:".len()..];
            let decoded = STANDARD.decode(b64_part).map_err(|e| format!("Base64 decode failed: {}", e))?;
            String::from_utf8(decoded).map_err(|e| format!("UTF-8 decode failed: {}", e))?
        } else {
            secret_str
        };

        return parse_keyring_payload(&payload_str);
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr;

        #[repr(C)]
        struct FILETIME {
            dw_low_date_time: u32,
            dw_high_date_time: u32,
        }

        #[repr(C)]
        struct CREDENTIALW {
            flags: u32,
            cred_type: u32,
            target_name: *const u16,
            comment: *const u16,
            last_written: FILETIME,
            credential_blob_size: u32,
            credential_blob: *mut u8,
            persist: u32,
            attribute_count: u32,
            attributes: *const std::ffi::c_void,
            target_alias: *const u16,
            user_name: *const u16,
        }

        #[link(name = "advapi32")]
        extern "system" {
            fn CredReadW(
                target_name: *const u16,
                type_: u32,
                flags: u32,
                credential: *mut *mut CREDENTIALW,
            ) -> i32;
            fn CredFree(buffer: *mut std::ffi::c_void);
        }

        let target = "gemini:antigravity";
        let target_wide: Vec<u16> = std::ffi::OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();
        unsafe {
            let res = CredReadW(target_wide.as_ptr(), 1, 0, &mut cred_ptr);
            if res == 0 || cred_ptr.is_null() {
                return Err("No credential found in Windows Credential Manager".to_string());
            }

            let cred = &*cred_ptr;
            let blob = std::slice::from_raw_parts(
                cred.credential_blob,
                cred.credential_blob_size as usize,
            );
            let payload_str = String::from_utf8_lossy(blob).to_string();
            CredFree(cred_ptr as *mut std::ffi::c_void);

            return parse_keyring_payload(&payload_str);
        }
    }

    #[cfg(target_os = "linux")]
    {
        let output = Command::new("secret-tool")
            .args([
                "lookup",
                "service",
                "gemini",
                "username",
                "antigravity",
            ])
            .output()
            .map_err(|e| format!("Failed to execute secret-tool: {}", e))?;

        if !output.status.success() {
            return Err("No credential found in Linux secret-tool".to_string());
        }

        let payload_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return parse_keyring_payload(&payload_str);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Err("Keyring not supported on this operating system".to_string())
    }
}

fn parse_keyring_payload(payload_str: &str) -> Result<crate::modules::migration::ImportedOAuthState, String> {
    let json: serde_json::Value = serde_json::from_str(payload_str)
        .map_err(|e| format!("Failed to parse keyring payload JSON: {}", e))?;

    let refresh_token = json
        .get("token")
        .and_then(|t| t.get("refresh_token"))
        .and_then(|v| v.as_str())
        .or_else(|| json.get("refresh_token").and_then(|v| v.as_str()))
        .ok_or_else(|| "Refresh Token not found in keyring payload".to_string())?
        .to_string();

    Ok(crate::modules::migration::ImportedOAuthState {
        refresh_token,
        is_gcp_tos: true,
        project_id: None,
    })
}

/// Headless/Docker 实现：仅执行data层操作，忽略 UI 和进程控制
pub struct HeadlessIntegration;

impl SystemIntegration for HeadlessIntegration {
    async fn on_account_switch(
        &self,
        account: &crate::models::Account,
        _target_ide: Option<&str>,
    ) -> Result<(), String> {
        if _target_ide == Some("agy") {
            return Err(
                "Switching to the agy CLI is not supported in headless mode (no host keyring access)."
                    .to_string(),
            );
        }

        crate::modules::logger::log_info(&format!(
            "[Headless] Account switched in memory: {}",
            account.email
        ));
        // Docker 模式下通常不直接控制宿主机的 VS Code 进程
        // If 需要同步config to 某个 volume，可以在此处add逻辑
        Ok(())
    }

    fn update_tray(&self) {
        // No-op
    }

    fn show_notification(&self, title: &str, body: &str) {
        crate::modules::logger::log_info(&format!("[Log Notification] {}: {}", title, body));
    }
}

/// 系统集成管理器：替代 Arc<dyn SystemIntegration> 以解决 async trait 的 dyn 兼容性问题
#[derive(Clone)]
pub enum SystemManager {
    Desktop(tauri::AppHandle),
    Headless,
}

impl SystemManager {
    pub async fn on_account_switch(
        &self,
        account: &Account,
        target_ide: Option<&str>,
    ) -> Result<(), String> {
        match self {
            SystemManager::Desktop(handle) => {
                let integration = DesktopIntegration {
                    app_handle: handle.clone(),
                };
                integration.on_account_switch(account, target_ide).await
            }
            SystemManager::Headless => {
                let integration = HeadlessIntegration;
                integration.on_account_switch(account, target_ide).await
            }
        }
    }

    pub fn update_tray(&self) {
        if let SystemManager::Desktop(handle) = self {
            let integration = DesktopIntegration {
                app_handle: handle.clone(),
            };
            integration.update_tray();
        }
    }

    pub fn show_notification(&self, title: &str, body: &str) {
        match self {
            SystemManager::Desktop(handle) => {
                let integration = DesktopIntegration {
                    app_handle: handle.clone(),
                };
                integration.show_notification(title, body);
            }
            SystemManager::Headless => {
                let integration = HeadlessIntegration;
                integration.show_notification(title, body);
            }
        }
    }
}

impl SystemIntegration for SystemManager {
    async fn on_account_switch(
        &self,
        account: &crate::models::Account,
        target_ide: Option<&str>,
    ) -> Result<(), String> {
        match self {
            SystemManager::Desktop(handle) => {
                let integration = DesktopIntegration {
                    app_handle: handle.clone(),
                };
                integration.on_account_switch(account, target_ide).await
            }
            SystemManager::Headless => {
                let integration = HeadlessIntegration;
                integration.on_account_switch(account, target_ide).await
            }
        }
    }

    fn update_tray(&self) {
        self.update_tray();
    }

    fn show_notification(&self, title: &str, body: &str) {
        self.show_notification(title, body);
    }
}

// ============================================================================
// Multi-Slot Isolated IDE Management (Slot 1..4)
// ============================================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IdeSlotInfo {
    pub slot_id: String,
    pub account_id: String,
    pub email: String,
    pub project_path: Option<String>,
    pub project_name: Option<String>,
    pub keyring_slot: String,
    pub is_running: bool,
    pub pid: Option<u32>,
    pub memory_mb: f64,
    pub updated_at: i64,
}

fn ide_slots_root() -> Result<std::path::PathBuf, String> {
    Ok(crate::modules::account::get_data_dir()?.join("ide_slots"))
}

fn ide_slots_index_path() -> Result<std::path::PathBuf, String> {
    Ok(ide_slots_root()?.join("slots.json"))
}

fn load_ide_slots_map() -> std::collections::HashMap<String, IdeSlotInfo> {
    let Ok(path) = ide_slots_index_path() else {
        return std::collections::HashMap::new();
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return std::collections::HashMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_ide_slots_map(map: &std::collections::HashMap<String, IdeSlotInfo>) -> Result<(), String> {
    let path = ide_slots_index_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Failed to create ide_slots dir: {}", e))?;
    }
    let json_str = serde_json::to_string_pretty(map)
        .map_err(|e| format!("Failed to serialize ide_slots: {}", e))?;
    let tmp = path.with_extension("json.tmp");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp).map_err(|e| format!("Failed to create slots tmp: {}", e))?;
        f.write_all(json_str.as_bytes()).map_err(|e| format!("Failed to write slots tmp: {}", e))?;
        f.sync_all().map_err(|e| format!("Failed to sync slots tmp: {}", e))?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| format!("Failed to finalize slots.json: {}", e))?;
    Ok(())
}

fn find_running_slot_processes_in_system(
    system: &sysinfo::System,
    slot_id: &str,
) -> Vec<(u32, f64)> {
    let marker = format!("ide_slots{}{}", std::path::MAIN_SEPARATOR, slot_id).to_lowercase();
    let marker_fwd = format!("ide_slots/{}", slot_id).to_lowercase();
    let (_bin, app_data_subdir, _svc) = slot_config(Some(slot_id));

    let mut result = Vec::new();
    for (pid, proc) in system.processes() {
        let cmd_str = proc
            .cmd()
            .iter()
            .map(|a| a.to_string_lossy().to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        if cmd_str.contains(&marker) || cmd_str.contains(&marker_fwd) || cmd_str.contains(app_data_subdir) {
            result.push((pid.as_u32(), (proc.memory() as f64) / (1024.0 * 1024.0)));
        }
    }
    result
}

fn find_running_slot_processes(slot_id: &str) -> Vec<(u32, f64)> {
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    find_running_slot_processes_in_system(&system, slot_id)
}

pub fn get_active_ide_slots() -> Vec<IdeSlotInfo> {
    let mut map = load_ide_slots_map();
    if map.is_empty() {
        return Vec::new();
    }
    let slot_ids: Vec<&str> = ["slot_1", "slot_2", "slot_3", "slot_4"]
        .into_iter()
        .filter(|id| map.contains_key(*id))
        .collect();
    if slot_ids.is_empty() {
        return Vec::new();
    }
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let mut result = Vec::new();
    for slot_id in slot_ids {
        if let Some(mut info) = map.remove(slot_id) {
            let procs = find_running_slot_processes_in_system(&system, slot_id);
            info.is_running = !procs.is_empty();
            info.pid = procs.first().map(|p| p.0);
            info.memory_mb = procs.iter().map(|p| p.1).sum();
            result.push(info);
        }
    }
    result
}

fn prepare_slot_credentials_and_db(
    slot_id: &str,
    account: &crate::models::Account,
) -> Result<(std::path::PathBuf, &'static str, &'static str, &'static str), String> {
    let (bin_base, app_data_subdir, keyring_service) = slot_config(Some(slot_id));

    // 1. Ensure extension.js supports AGY_SHIELD_APP_DATA_DIR & AGY_SHIELD_BIN_NAME
    let _ = ensure_ide_isolated_app_data_dir()?;

    // 2. Build & patch agy_sN(.exe) -> gems0N:antigravity
    let _ = ensure_isolated_agy_binary_for_slot(Some(slot_id))?;

    // 3. Link conversations, brain & annotations via 0-KB junction
    let _ = sync_agy_chat_junctions_for_dir(app_data_subdir);

    // 4. Write token to slot-isolated keyring (gems0N:antigravity)
    write_to_system_keyring_for_target(account, Some(slot_id))?;

    // 5. Prepare isolated --user-data-dir and inject state.vscdb + storage.json
    let slot_dir = ide_slots_root()?.join(slot_id);
    let slot_user_dir = slot_dir.join("User");
    let global_storage = slot_user_dir.join("globalStorage");
    std::fs::create_dir_all(&global_storage)
        .map_err(|e| format!("Failed to create slot globalStorage: {}", e))?;

    // Link workspaceStorage & History via zero-disk NTFS junctions so opening a project
    // in an isolated slot preserves its workspace state, open tabs, and file edit history.
    if let Ok(base_db) = db::get_db_path(Some("ide")) {
        if let Some(base_user_dir) = base_db.parent().and_then(|p| p.parent()) {
            for sub in ["workspaceStorage", "History"] {
                let src = base_user_dir.join(sub);
                let dst = slot_user_dir.join(sub);
                let _ = ensure_dir_junction(&src, &dst);
            }
        }
    }

    let slot_db = global_storage.join("state.vscdb");
    if !slot_db.exists() {
        if let Ok(base_db) = db::get_db_path(Some("ide")) {
            if base_db.exists() {
                let _ = std::fs::copy(&base_db, &slot_db);
            }
        }
    }

    if slot_db.exists() {
        let _ = db::inject_token(
            &slot_db,
            &account.token.access_token,
            &account.token.refresh_token,
            account.token.expiry_timestamp,
            &account.email,
            account.token.is_gcp_tos,
            account.token.project_id.as_deref(),
            account.token.id_token.as_deref(),
            account.token.oauth_client_key.as_deref(),
            Some("ide"),
        );
        if let Some(ref profile) = account.device_profile {
            let _ = db::write_service_machine_id(&slot_db, &profile.mac_machine_id);
        }
    }

    let slot_storage = global_storage.join("storage.json");
    if !slot_storage.exists() {
        if let Ok(base_storage) = device::get_storage_path(Some("ide")) {
            if base_storage.exists() {
                let _ = std::fs::copy(&base_storage, &slot_storage);
            }
        }
    }
    if let Some(ref profile) = account.device_profile {
        let _ = device::write_profile(&slot_storage, profile);
    }

    Ok((slot_dir, bin_base, app_data_subdir, keyring_service))
}

pub async fn launch_isolated_ide_slot(
    account_id: String,
    slot_id: Option<String>,
    project_path: Option<String>,
) -> Result<IdeSlotInfo, String> {
    let mut account = crate::modules::account::load_account(&account_id)?;
    if account.validation_blocked {
        return Err(format!("Account {} requires verification.", account.email));
    }

    let fresh_token = crate::modules::oauth::ensure_fresh_token(&account.token, Some(&account.id)).await?;
    if fresh_token.access_token != account.token.access_token {
        account.token = fresh_token;
        crate::modules::account::save_account(&account)?;
    }

    if let Ok(false) = crate::modules::oauth::token_has_aicode_scope(&account.token.access_token).await {
        return Err(format!(
            "NEEDS_REAUTH_SCOPE:{}:{}:OAuth token lacks required aicode scope",
            account.id, account.email
        ));
    }

    // Choose slot: explicit or first free slot in slot_1..slot_4
    let chosen_slot = match slot_id.filter(|s| matches!(s.as_str(), "slot_1" | "slot_2" | "slot_3" | "slot_4")) {
        Some(s) => s,
        None => {
            let active = get_active_ide_slots();
            let free = ["slot_1", "slot_2", "slot_3", "slot_4"]
                .iter()
                .find(|&&cand| !active.iter().any(|a| a.slot_id == cand && a.is_running))
                .copied()
                .unwrap_or("slot_1");
            free.to_string()
        }
    };

    let (slot_dir, bin_base, app_data_subdir, keyring_service) =
        prepare_slot_credentials_and_db(&chosen_slot, &account)?;

    let ide_exe = process::get_antigravity_executable_path(Some("ide"))
        .ok_or_else(|| "Antigravity IDE executable not found.".to_string())?;

    let home = dirs::home_dir().ok_or_else(|| "Failed to resolve home directory".to_string())?;
    let shared_ext_dir = home.join(".antigravity-ide").join("extensions");

    let mut cmd = Command::new(&ide_exe);
    cmd.arg("--user-data-dir").arg(&slot_dir);
    if shared_ext_dir.exists() {
        cmd.arg("--extensions-dir").arg(&shared_ext_dir);
    }
    if let Some(ref proj) = project_path {
        if !proj.trim().is_empty() {
            cmd.arg(proj);
        }
    }
    cmd.env("AGY_SHIELD_APP_DATA_DIR", app_data_subdir);
    cmd.env("AGY_SHIELD_BIN_NAME", bin_base);
    cmd.env("AGY_SHIELD_SLOT_ID", &chosen_slot);

    #[cfg(target_os = "windows")]
    {
        use crate::utils::command::CommandExtWrapper;
        cmd.creation_flags_windows();
    }

    // Clean stale hub_*.json files before spawning so the new IDE window never connects to a dead port
    cleanup_stale_hub_discovery_files_for_target(Some(&chosen_slot));

    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to launch isolated IDE slot {}: {}", chosen_slot, e))?;

    let proj_name = project_path.as_ref().and_then(|p| {
        std::path::Path::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
    });

    let now_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let info = IdeSlotInfo {
        slot_id: chosen_slot.clone(),
        account_id: account.id.clone(),
        email: account.email.clone(),
        project_path,
        project_name: proj_name,
        keyring_slot: format!("{}:antigravity", keyring_service),
        is_running: true,
        pid: Some(child.id()),
        memory_mb: 0.0,
        updated_at: now_ts,
    };

    let mut map = load_ide_slots_map();
    map.insert(chosen_slot, info.clone());
    save_ide_slots_map(&map)?;

    Ok(info)
}

pub async fn switch_ide_slot_account(slot_id: String, account_id: String) -> Result<IdeSlotInfo, String> {
    if !matches!(slot_id.as_str(), "slot_1" | "slot_2" | "slot_3" | "slot_4") {
        return Err(format!("Invalid slot_id: {}", slot_id));
    }
    let mut account = crate::modules::account::load_account(&account_id)?;
    let fresh_token = crate::modules::oauth::ensure_fresh_token(&account.token, Some(&account.id)).await?;
    if fresh_token.access_token != account.token.access_token {
        account.token = fresh_token;
        crate::modules::account::save_account(&account)?;
    }

    if let Ok(false) = crate::modules::oauth::token_has_aicode_scope(&account.token.access_token).await {
        return Err(format!(
            "NEEDS_REAUTH_SCOPE:{}:{}:OAuth token lacks required aicode scope",
            account.id, account.email
        ));
    }

    let (_slot_dir, _bin_base, _app_data, keyring_service) =
        prepare_slot_credentials_and_db(&slot_id, &account)?;

    // Refresh only this slot's isolated agy_sN daemon
    refresh_ide_daemons_for_target(Some(&slot_id));

    let now_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut map = load_ide_slots_map();
    let existing_proj = map.get(&slot_id).and_then(|s| s.project_path.clone());
    let existing_name = map.get(&slot_id).and_then(|s| s.project_name.clone());
    let procs = find_running_slot_processes(&slot_id);

    let info = IdeSlotInfo {
        slot_id: slot_id.clone(),
        account_id: account.id,
        email: account.email,
        project_path: existing_proj,
        project_name: existing_name,
        keyring_slot: format!("{}:antigravity", keyring_service),
        is_running: !procs.is_empty(),
        pid: procs.first().map(|p| p.0),
        memory_mb: procs.iter().map(|p| p.1).sum(),
        updated_at: now_ts,
    };
    map.insert(slot_id, info.clone());
    save_ide_slots_map(&map)?;

    Ok(info)
}

pub fn close_ide_slot(slot_id: String) -> Result<usize, String> {
    let procs = find_running_slot_processes(&slot_id);
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let mut killed = 0;
    for (pid_u32, _) in procs {
        if let Some(proc) = system.process(sysinfo::Pid::from_u32(pid_u32)) {
            if proc.kill() {
                killed += 1;
            }
        }
    }
    Ok(killed)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct IdeHubRecoveryResult {
    pub killed_daemons: usize,
    pub removed_hub_files: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct IdeHubHealth {
    pub giving_up_detected: bool,
    pub daemon_running: bool,
    pub last_error: Option<String>,
    pub last_port: Option<u16>,
}

fn ide_logs_root_dir() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var("APPDATA")
            .ok()
            .map(|d| std::path::PathBuf::from(d).join("Antigravity IDE").join("logs"))
    }
    #[cfg(target_os = "macos")]
    {
        dirs::home_dir().map(|h| h.join("Library/Application Support/Antigravity IDE/logs"))
    }
    #[cfg(target_os = "linux")]
    {
        dirs::home_dir().map(|h| h.join(".config/Antigravity IDE/logs"))
    }
}

fn find_newest_file_named(dir: &std::path::Path, target_name: &str) -> Option<(std::path::PathBuf, std::time::SystemTime)> {
    let mut newest: Option<(std::path::PathBuf, std::time::SystemTime)> = None;
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_newest_file_named(&path, target_name) {
                if newest.as_ref().map(|(_, t)| found.1 > *t).unwrap_or(true) {
                    newest = Some(found);
                }
            }
        } else if path.file_name().and_then(|n| n.to_str()) == Some(target_name) {
            if let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) {
                if newest.as_ref().map(|(_, t)| mtime > *t).unwrap_or(true) {
                    newest = Some((path, mtime));
                }
            }
        }
    }
    newest
}

/// Detect whether Antigravity IDE's shared `agy_ide` hub hit the watchdog `Giving up` state
/// (e.g. multiple windows contending on the same `--app_data_dir=antigravity_ide`).
pub fn check_ide_hub_health() -> IdeHubHealth {
    let (bin_base, _subdir, _svc) = slot_config(Some("ide"));
    let target_exe = if cfg!(target_os = "windows") {
        format!("{}.exe", bin_base)
    } else {
        bin_base.to_string()
    };

    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let daemon_running = system.processes().values().any(|p| {
        let name = p.name().to_string_lossy();
        name.eq_ignore_ascii_case(&target_exe) || name.eq_ignore_ascii_case(bin_base)
    });

    if daemon_running {
        return IdeHubHealth {
            giving_up_detected: false,
            daemon_running: true,
            last_error: None,
            last_port: None,
        };
    }

    let Some(logs_root) = ide_logs_root_dir().filter(|p| p.exists()) else {
        return IdeHubHealth {
            giving_up_detected: false,
            daemon_running: false,
            last_error: None,
            last_port: None,
        };
    };

    let Ok(mut dirs_with_mtime) = std::fs::read_dir(&logs_root).map(|it| {
        it.flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.metadata().and_then(|m| m.modified()).ok().map(|t| (e.path(), t)))
            .collect::<Vec<_>>()
    }) else {
        return IdeHubHealth {
            giving_up_detected: false,
            daemon_running: false,
            last_error: None,
            last_port: None,
        };
    };
    dirs_with_mtime.sort_by(|a, b| b.1.cmp(&a.1));

    let Some((session_dir, _)) = dirs_with_mtime.into_iter().next() else {
        return IdeHubHealth {
            giving_up_detected: false,
            daemon_running: false,
            last_error: None,
            last_port: None,
        };
    };

    let Some((log_file, _)) = find_newest_file_named(&session_dir, "2-Antigravity.log") else {
        return IdeHubHealth {
            giving_up_detected: false,
            daemon_running: false,
            last_error: None,
            last_port: None,
        };
    };

    let content = std::fs::read_to_string(&log_file).unwrap_or_default();
    let tail_lines: Vec<&str> = content.lines().rev().take(60).collect();
    let giving_up_line = tail_lines
        .iter()
        .find(|line| line.contains("[RECOVERY] Giving up:"))
        .copied();

    if let Some(reason) = giving_up_line {
        let port_re = regex::Regex::new(r"127\.0\.0\.1:(\d+)").ok();
        let last_port = tail_lines.iter().find_map(|line| {
            port_re
                .as_ref()
                .and_then(|re| re.captures(line))
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse::<u16>().ok())
        });
        return IdeHubHealth {
            giving_up_detected: true,
            daemon_running: false,
            last_error: Some(reason.trim().to_string()),
            last_port,
        };
    }

    IdeHubHealth {
        giving_up_detected: false,
        daemon_running: false,
        last_error: None,
        last_port: None,
    }
}

/// Stop hung `agy_ide` daemon processes (never touching Platform or Isolated Slots)
/// and clear stale `hub_*.json` discovery files under `~/.gemini/antigravity_ide/daemon`.
pub fn recover_ide_hub() -> Result<IdeHubRecoveryResult, String> {
    let (bin_base, app_data_subdir, _svc) = slot_config(Some("ide"));
    let target_exe = if cfg!(target_os = "windows") {
        format!("{}.exe", bin_base)
    } else {
        bin_base.to_string()
    };

    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let mut killed_daemons = 0usize;
    for proc in system.processes().values() {
        let name = proc.name().to_string_lossy();
        if name.eq_ignore_ascii_case(&target_exe) || name.eq_ignore_ascii_case(bin_base) {
            if proc.kill() {
                killed_daemons += 1;
            }
        }
    }

    if killed_daemons > 0 {
        std::thread::sleep(Duration::from_millis(350));
    }

    let mut removed_hub_files = 0usize;
    if let Some(home) = dirs::home_dir() {
        let daemon_dir = home.join(".gemini").join(app_data_subdir).join("daemon");
        if let Ok(entries) = std::fs::read_dir(&daemon_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.starts_with("hub_") && name.ends_with(".json") && std::fs::remove_file(&path).is_ok() {
                    removed_hub_files += 1;
                }
            }
        }
    }

    crate::modules::logger::log_info(&format!(
        "[Desktop] Recovered IDE hub: stopped {} daemon(s), removed {} stale hub discovery file(s).",
        killed_daemons, removed_hub_files
    ));

    Ok(IdeHubRecoveryResult {
        killed_daemons,
        removed_hub_files,
    })
}
