// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

// Autostart 命令
use tauri::Emitter;
use tauri_plugin_autostart::ManagerExt;

#[cfg(target_os = "windows")]
const STARTUP_APPS: &[&str] = &["Antigravity Shield", "Antigravity Tools", "antigravity-shield"];

/// Synchronizes Windows Task Manager's StartupApproved registry entry.
/// Windows 10/11 uses HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run
/// to track whether an application is enabled (byte 0 = 0x03 / absent) or disabled (byte 0 = 0x02) by the user in Task Manager.
#[cfg(target_os = "windows")]
pub fn sync_windows_startup_approved(enable: bool) {
    use winreg::enums::*;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let subkey_path = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

    if let Ok((key, _)) = hkcu.create_subkey(subkey_path) {
        for &app_name in STARTUP_APPS {
            if enable {
                if let Ok(data) = key.get_raw_value(app_name) {
                    if !data.bytes.is_empty() && data.bytes[0] == 0x02 {
                        let mut updated_bytes = data.bytes.clone();
                        updated_bytes[0] = 0x03;
                        let reg_val = winreg::RegValue {
                            vtype: REG_BINARY,
                            bytes: updated_bytes,
                        };
                        let _ = key.set_raw_value(app_name, &reg_val);
                    }
                } else {
                    let default_approved = [
                        0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                    ];
                    let reg_val = winreg::RegValue {
                        vtype: REG_BINARY,
                        bytes: default_approved.to_vec(),
                    };
                    let _ = key.set_raw_value(app_name, &reg_val);
                }
            } else {
                let _ = key.delete_value(app_name);
            }
        }
    }
}

/// Enforces quotes around executable paths in HKCU\...\Run.
/// When paths contain spaces (e.g. "D:\Program Files\..."), unquoted registry keys
/// cause Windows Explorer to fail launching on boot (attempting to launch "D:\Program.exe").
#[cfg(target_os = "windows")]
pub fn fix_windows_autostart_quotes() {
    use winreg::enums::*;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let subkey_path = r"Software\Microsoft\Windows\CurrentVersion\Run";

    if let Ok(key) = hkcu.open_subkey_with_flags(subkey_path, KEY_READ | KEY_WRITE) {
        for &app_name in STARTUP_APPS {
            if let Ok(val) = key.get_value::<String, _>(app_name) {
                if !val.starts_with('"') && val.contains(' ') {
                    if let Some(exe_idx) = val.to_lowercase().find(".exe") {
                        let exe_path = &val[..exe_idx + 4];
                        let args = &val[exe_idx + 4..];
                        let quoted = format!("\"{}\"{}", exe_path, args);
                        let _ = key.set_value(app_name, &quoted);
                    }
                }
            }
        }
    }
}

/// Applies auto-launch state to the underlying operating system.
pub fn set_system_autostart(app: &tauri::AppHandle, enable: bool) -> Result<(), String> {
    let manager = app.autolaunch();

    if enable {
        manager
            .enable()
            .map_err(|e| format!("Failed to enable autostart: {}", e))?;

        #[cfg(target_os = "windows")]
        {
            sync_windows_startup_approved(true);
            fix_windows_autostart_quotes();
        }

        crate::modules::logger::log_info("System autostart enabled and registry state synchronized");
    } else {
        match manager.disable() {
            Ok(_) => {
                #[cfg(target_os = "windows")]
                sync_windows_startup_approved(false);

                crate::modules::logger::log_info("System autostart disabled");
            }
            Err(e) => {
                let err_msg = e.to_string();
                // On Windows, if the registry key does not exist, disable() returns os error 2.
                if err_msg.contains("os error 2") || err_msg.contains("找不到指定的文件") {
                    #[cfg(target_os = "windows")]
                    sync_windows_startup_approved(false);

                    crate::modules::logger::log_info("System autostart entry already absent; treated as disabled");
                } else {
                    return Err(format!("Failed to disable autostart: {}", e));
                }
            }
        }
    }

    Ok(())
}

#[tauri::command]
pub async fn toggle_auto_launch(app: tauri::AppHandle, enable: bool) -> Result<(), String> {
    set_system_autostart(&app, enable)?;

    // Synchronize持久化到 gui_config.json
    if let Ok(mut config) = crate::modules::config::load_app_config() {
        if config.auto_launch != enable {
            config.auto_launch = enable;
            let _ = crate::modules::config::save_app_config(&config);
            let _ = app.emit("config://updated", ());
        }
    }

    Ok(())
}

#[tauri::command]
pub async fn is_auto_launch_enabled(app: tauri::AppHandle) -> Result<bool, String> {
    let manager = app.autolaunch();
    let enabled = manager.is_enabled().map_err(|e| e.to_string())?;

    #[cfg(target_os = "windows")]
    {
        if enabled {
            use winreg::enums::*;
            use winreg::RegKey;

            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let subkey_path =
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
            if let Ok(key) = hkcu.open_subkey(subkey_path) {
                for &app_name in STARTUP_APPS {
                    if let Ok(data) = key.get_raw_value(app_name) {
                        if !data.bytes.is_empty() && data.bytes[0] == 0x02 {
                            return Ok(false);
                        }
                    }
                }
            }
        }
    }

    Ok(enabled)
}
