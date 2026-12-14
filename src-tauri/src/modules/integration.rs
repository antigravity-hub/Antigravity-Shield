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

/// Ensure Antigravity IDE launches `agy_ide` with `--app_data_dir=antigravity_ide`
/// so its daemon, PE-patched keyring slot (`gemini:antigravide`), and runtime stay isolated from Platform,
/// while sharing `conversations` and `brain` via zero-disk-cost NTFS Junctions / symlinks.
pub(crate) fn ensure_ide_isolated_app_data_dir() -> Result<bool, String> {
    let mut patched_any = false;

    // 1. Ensure ~/.gemini/bin/agy_ide.exe exists and is patched for gemini:antigravide
    if ensure_isolated_agy_binary()? {
        patched_any = true;
    }

    // 2. Link conversations & brain from ~/.gemini/antigravity to ~/.gemini/antigravity_ide (0 bytes extra)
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

        let dir_needle = "\"--app_data_dir=antigravity\"";
        let dir_repl = "\"--app_data_dir=antigravity_ide\"";
        if updated.contains(dir_needle) {
            updated = updated.replacen(dir_needle, dir_repl, 1);
            changed = true;
        }

        let bin_needle = "`agy${process.platform===\"win32\"?\".exe\":\"\"}`";
        let bin_repl = "`agy_ide${process.platform===\"win32\"?\".exe\":\"\"}`";
        if updated.contains(bin_needle) {
            updated = updated.replacen(bin_needle, bin_repl, 1);
            changed = true;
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

/// Create/update ~/.gemini/bin/agy_ide(.exe) from agy(.exe) and dynamically patch its
/// Go auth keyring user string from "antigravity" to "antigravide" (gemini:antigravide).
pub(crate) fn ensure_isolated_agy_binary() -> Result<bool, String> {
    let home = dirs::home_dir().ok_or_else(|| "Failed to resolve home directory".to_string())?;
    let bin_dir = home.join(".gemini").join("bin");

    #[cfg(target_os = "windows")]
    let (src_name, dst_name) = ("agy.exe", "agy_ide.exe");
    #[cfg(not(target_os = "windows"))]
    let (src_name, dst_name) = ("agy", "agy_ide");

    let src_path = bin_dir.join(src_name);
    let dst_path = bin_dir.join(dst_name);
    if !src_path.exists() {
        return Ok(false);
    }

    // Best-effort cleanup of previous .old binary
    let old_path = bin_dir.join(format!("{}.old", dst_name));
    if old_path.exists() {
        let _ = std::fs::remove_file(&old_path);
    }

    // Skip if dst exists and matches source length and already has "antigravide\0gemide\0" patched
    let src_len = std::fs::metadata(&src_path).map(|m| m.len()).unwrap_or(0);
    if dst_path.exists() {
        let dst_len = std::fs::metadata(&dst_path).map(|m| m.len()).unwrap_or(0);
        if dst_len == src_len && is_agy_binary_patched(&dst_path) {
            return Ok(false);
        }
    }

    // Copy to temp file then patch before replacing
    let tmp_path = bin_dir.join(format!("{}.tmp", dst_name));
    std::fs::copy(&src_path, &tmp_path)
        .map_err(|e| format!("Failed to copy {} to {:?}: {}", src_name, tmp_path, e))?;

    let patched_count = patch_agy_binary_keyring_slot(&tmp_path)?;
    if patched_count == 0 {
        let _ = std::fs::remove_file(&tmp_path);
        return Err("Could not locate auth keyring LEA sites in agy binary".to_string());
    }

    // Replace destination: on Windows, rename running .exe to .old (or terminate agy_ide processes)
    if dst_path.exists() {
        if std::fs::rename(&dst_path, &old_path).is_err() {
            let mut system = sysinfo::System::new();
            system.refresh_processes(sysinfo::ProcessesToUpdate::All);
            for (_pid, proc) in system.processes() {
                let lower = proc.name().to_string_lossy().to_lowercase();
                if lower == "agy_ide.exe" || lower == "agy_ide" {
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
        "[Desktop] Built isolated {:?} ({} auth keyring LEA sites patched -> gemide:antigravity)",
        dst_path, patched_count
    ));
    Ok(true)
}

#[cfg(target_os = "windows")]
fn is_agy_binary_patched(path: &std::path::Path) -> bool {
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
                let mut buf = [0u8; 19];
                if file.read_exact(&mut buf).is_ok() {
                    return &buf == b"antigravide\0gemide\0";
                }
            }
        }
    }
    false
}

#[cfg(not(target_os = "windows"))]
fn is_agy_binary_patched(_path: &std::path::Path) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn patch_agy_binary_keyring_slot(path: &std::path::Path) -> Result<usize, String> {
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

    data[cave_raw..cave_raw + 19].copy_from_slice(b"antigravide\0gemide\0");
    for &(disp_off, instr_va, target_cave_va) in &patch_offsets {
        let new_disp = (target_cave_va - (instr_va + 7)) as i32;
        data[disp_off..disp_off + 4].copy_from_slice(&new_disp.to_le_bytes());
    }

    std::fs::write(path, &data)
        .map_err(|e| format!("Failed to write patched binary: {}", e))?;

    Ok(patch_offsets.len())
}

#[cfg(not(target_os = "windows"))]
fn patch_agy_binary_keyring_slot(_path: &std::path::Path) -> Result<usize, String> {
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

/// Link ~/.gemini/antigravity_ide/{conversations,brain} -> ~/.gemini/antigravity/{conversations,brain}
/// using zero-disk NTFS Junctions (Windows) or symlinks (Unix) so chats & projects are shared cleanly.
pub fn sync_agy_chat_junctions() -> Result<bool, String> {
    let home = dirs::home_dir().ok_or_else(|| "Failed to resolve home directory".to_string())?;
    let plat_dir = home.join(".gemini").join("antigravity");
    let ide_dir = home.join(".gemini").join("antigravity_ide");
    if !plat_dir.exists() {
        return Ok(false);
    }
    let _ = std::fs::create_dir_all(&ide_dir);

    let mut changed = false;
    for sub in ["conversations", "brain", "annotations"] {
        let src = plat_dir.join(sub);
        let dst = ide_dir.join(sub);
        if !src.exists() {
            continue;
        }
        if dst.exists() {
            if is_junction_or_symlink(&dst) {
                continue;
            }
            // Safely migrate any non-conflicting entries from dst -> src before linking
            if let Ok(entries) = std::fs::read_dir(&dst) {
                for entry in entries.flatten() {
                    let target_file = src.join(entry.file_name());
                    if !target_file.exists() {
                        let _ = std::fs::rename(entry.path(), target_file);
                    }
                }
            }
            if std::fs::remove_dir_all(&dst).is_err() {
                continue;
            }
        }

        #[cfg(target_os = "windows")]
        {
            use crate::utils::command::CommandExtWrapper;
            let status = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&dst)
                .arg(&src)
                .creation_flags_windows()
                .status()
                .map_err(|e| format!("Failed to create junction for {}: {}", sub, e))?;
            if status.success() {
                changed = true;
            }
        }

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&src, &dst)
                .map_err(|e| format!("Failed to create symlink for {}: {}", sub, e))?;
            changed = true;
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
            let app_data_dir = if cmd_str.contains("antigravity_ide") {
                "antigravity_ide".to_string()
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

    let is_ide_isolated = agy_ide_path.exists() && is_agy_binary_patched(&agy_ide_path);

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
        if lower == "agy.exe" || lower == "agy" || lower == "agy_ide.exe" || lower == "agy_ide" {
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
    let keyring_service = if target_ide == Some("ide") {
        "gemide"
    } else {
        "gemini"
    };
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
