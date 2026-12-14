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

        if target_ide == Some("agy") {
            write_to_system_keyring(account)?;
            let _ = write_to_file_credentials(account);

            if let Ok(storage_path) = device::get_storage_path(target_ide) {
                if let Some(ref profile) = account.device_profile {
                    let _ = device::write_profile(&storage_path, profile);
                }
            }

            refresh_ide_daemons();

            let is_running = process::is_process_running_by_name("agy");
            let msg = if is_running {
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

            // D. Ensure Antigravity IDE uses isolated --app_data_dir=antigravity_ide (separate from Platform's antigravity)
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

            // E. Sync token to IDE-isolated system credential store/keyring (gemini:antigravity_ide)
            if let Err(e) = write_to_system_keyring_for_target(account, Some("ide")) {
                crate::modules::logger::log_warn(&format!(
                    "[Desktop] IDE keyring sync warning: {}",
                    e
                ));
            }

            // E.1 Refresh IDE's isolated agy.exe language server daemons (~/.gemini/antigravity_ide/daemon)
            refresh_ide_daemons_for_target(Some("ide"));

            // If Antigravity IDE is not currently running, launch it
            let was_ide_running = process::is_antigravity_running(Some("ide"));
            if !was_ide_running {
                crate::modules::logger::log_info("[Desktop] Antigravity IDE is not running. Launching IDE...");
                if let Err(e) = process::start_antigravity(Some("ide")) {
                    crate::modules::logger::log_warn(&format!(
                        "[Desktop] Auto-launching Antigravity IDE failed: {}",
                        e
                    ));
                }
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
        if was_running {
            crate::modules::logger::log_info(
                "[Desktop] Antigravity Platform is currently running. Closing Platform before account injection...",
            );
            if let Err(e) = process::close_antigravity(10, target_platform) {
                crate::modules::logger::log_warn(&format!(
                    "[Desktop] Platform graceful close warning: {}",
                    e
                ));
            }
        }

        // 2. Sync shared credentials (~/.gemini/ & system keyring)
        // Platform and IDE share the `agy.exe` hub and `gemini:antigravity` keyring slot;
        // skipping this when IDE is active leaves Platform stuck on the previous account.
        if let Err(e) = write_to_file_credentials(account) {
            crate::modules::logger::log_warn(&format!(
                "[Desktop] Platform file credential sync warning: {}",
                e
            ));
        }
        if let Err(e) = write_to_system_keyring_for_target(account, target_platform) {
            crate::modules::logger::log_warn(&format!(
                "[Desktop] Platform keyring write warning: {}",
                e
            ));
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
        refresh_ide_daemons_for_target(target_platform);

        // 7. Restart Platform if it was running so Electron loads the newly injected account
        if was_running {
            crate::modules::logger::log_info(
                "[Desktop] Restarting Antigravity Platform with new account...",
            );
            if let Err(e) = process::start_antigravity(target_platform) {
                crate::modules::logger::log_warn(&format!(
                    "[Desktop] Failed to restart Antigravity Platform: {}",
                    e
                ));
            }
        }

        // 6. Notification & Tray
        let notif_body = if was_running {
            format!("⚡ Switched to {} (Reloaded)", account.email)
        } else {
            format!("⚡ Switched to {}", account.email)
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

/// Ensure Antigravity IDE launches agy.exe with --app_data_dir=antigravity_ide
/// so its daemon and Windows/OS keyring slot (gemini:antigravity_ide) stay isolated from Platform.
pub(crate) fn ensure_ide_isolated_app_data_dir() -> Result<bool, String> {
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
    let mut patched_any = false;

    for path in candidates {
        if !path.exists() || !seen.insert(path.clone()) {
            continue;
        }
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read IDE extension.js ({:?}): {}", path, e))?;

        let needle = "\"--app_data_dir=antigravity\"";
        let replacement = "\"--app_data_dir=antigravity_ide\"";

        if !content.contains(needle) {
            continue;
        }

        let backup_path = path.with_extension("js.antigravity-shield.bak");
        if !backup_path.exists() {
            let _ = std::fs::copy(&path, &backup_path);
        }

        let updated = content.replacen(needle, replacement, 1);
        std::fs::write(&path, updated)
            .map_err(|e| format!("Failed to patch IDE extension.js ({:?}): {}", path, e))?;

        crate::modules::logger::log_info(&format!(
            "[Desktop] Isolated Antigravity IDE app_data_dir in {:?}",
            path
        ));
        patched_any = true;
    }

    Ok(patched_any)
}

/// 辅助方法：向宿主操作系统的 Keychain/Credentials Manager 写入 Token
pub(crate) fn write_to_system_keyring(account: &crate::models::Account) -> Result<(), String> {
    write_to_system_keyring_for_target(account, None)
}

pub(crate) fn write_to_system_keyring_for_target(
    account: &crate::models::Account,
    target_ide: Option<&str>,
) -> Result<(), String> {
    let keyring_account = if target_ide == Some("ide") {
        "antigravity_ide"
    } else {
        "antigravity"
    };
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
    }

    let payload_json = serde_json::to_string(&KeyringPayload {
        token: KeyringTokenDetails {
            access_token: account.token.access_token.clone(),
            token_type: "Bearer".to_string(),
            refresh_token: account.token.refresh_token.clone(),
            expiry: expiry_str,
        },
        auth_method: "consumer".to_string(),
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
                "gemini",
                "-a",
                keyring_account,
            ])
            .output();

        // 写入新的 (-A 参数允许所有本地应用免密码、none感直接读取凭据)
        let output = Command::new("security")
            .args([
                "add-generic-password",
                "-s",
                "gemini",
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

        let target_str = format!("gemini:{}", keyring_account);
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

        let mut child = Command::new("secret-tool")
            .args([
                "store",
                "--label=gemini",
                "service",
                "gemini",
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

    // Synchronize ~/.gemini/ file credentials for Platform/CLI (IDE uses isolated keyring slot)
    if target_ide != Some("ide") {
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
pub(crate) fn refresh_ide_daemons() {
    refresh_ide_daemons_for_target(None);
}

pub(crate) fn refresh_ide_daemons_for_target(target_ide: Option<&str>) {
    let home = match dirs::home_dir() {
        Some(h) => h,
        None => return,
    };
    let app_data_subdir = if target_ide == Some("ide") {
        "antigravity_ide"
    } else {
        "antigravity"
    };
    let daemon_dir = home.join(".gemini").join(app_data_subdir).join("daemon");
    if !daemon_dir.exists() {
        return;
    }

    let entries = match std::fs::read_dir(&daemon_dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    #[derive(serde::Deserialize)]
    struct HubDiscovery {
        pid: Option<u32>,
        #[serde(rename = "httpPort")]
        http_port: Option<u16>,
        #[serde(rename = "csrfToken")]
        csrf_token: Option<String>,
    }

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
                    Err(_) => continue,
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
                                    "[Desktop] Sending /Restart RPC to agy.exe hub (PID: {}, Port: {})",
                                    pid_val, port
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
                                            "[Desktop] agy.exe (PID: {}) gracefully acknowledged LanguageServerService/Restart",
                                            pid_val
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
                                                "[Desktop] agy.exe (PID: {}) acknowledged /Restart RPC",
                                                pid_val
                                            ));
                                        }
                                    }
                                }
                            }

                            // If RPC didn't succeed, fallback to safe termination so stale tokens don't remain in RAM
                            if !rpc_success {
                                crate::modules::logger::log_warn(&format!(
                                    "[Desktop] RPC signal unavailable for agy.exe (PID: {}). Safely restarting daemon...",
                                    pid_val
                                ));
                                let _ = proc.kill();
                            }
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
