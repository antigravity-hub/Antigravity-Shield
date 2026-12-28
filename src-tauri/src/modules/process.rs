// Antigravity Shield — AI Proxy & Fleet Management Engine
// Repository: https://github.com/antigravity-hub/Antigravity-Shield

use serde::{Deserialize, Serialize};
use std::process::Command;
use std::thread;
use std::time::Duration;
use sysinfo::System;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
mod win_graceful {
    use std::ffi::c_void;
    type HWND = *mut c_void;
    type BOOL = i32;
    type LPARAM = isize;
    type DWORD = u32;
    type UINT = u32;
    type HDESK = *mut c_void;

    const WM_CLOSE: UINT = 0x0010;
    const DESKTOP_ENUMERATE: DWORD = 0x0040;

    extern "system" {
        fn EnumWindows(
            lpEnumFunc: unsafe extern "system" fn(HWND, LPARAM) -> BOOL,
            lParam: LPARAM,
        ) -> BOOL;
        fn OpenDesktopW(
            lpszDesktop: *const u16,
            dwFlags: DWORD,
            fInherit: BOOL,
            dwDesiredAccess: DWORD,
        ) -> HDESK;
        fn CloseDesktop(hDesktop: HDESK) -> BOOL;
        fn EnumDesktopWindows(
            hDesktop: HDESK,
            lpfn: unsafe extern "system" fn(HWND, LPARAM) -> BOOL,
            lParam: LPARAM,
        ) -> BOOL;
        fn GetWindowThreadProcessId(hWnd: HWND, lpdwProcessId: *mut DWORD) -> DWORD;
        fn PostMessageW(hWnd: HWND, Msg: UINT, wParam: usize, lParam: isize) -> BOOL;
        fn IsWindowVisible(hWnd: HWND) -> BOOL;
        fn ShowWindow(hWnd: HWND, nCmdShow: i32) -> BOOL;
        fn SetForegroundWindow(hWnd: HWND) -> BOOL;
        fn BringWindowToTop(hWnd: HWND) -> BOOL;
    }

    const SW_RESTORE: i32 = 9;

    struct WindowMatchData<'a> {
        target_pids: &'a [u32],
        matched_hwnds: Vec<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let data = &mut *(lparam as *mut WindowMatchData);
        let mut pid: DWORD = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if data.target_pids.contains(&pid) && IsWindowVisible(hwnd) != 0 {
            data.matched_hwnds.push(hwnd);
        }
        1
    }

    pub fn post_wm_close_to_windows(pids: &[u32]) -> usize {
        let mut data = WindowMatchData {
            target_pids: pids,
            matched_hwnds: Vec::new(),
        };

        unsafe {
            // 1. Enumerate top-level windows on the current desktop
            EnumWindows(enum_proc, &mut data as *mut _ as LPARAM);

            // 2. Also enumerate on the interactive "Default" desktop to cover separated desktop sessions
            let default_desktop_name: Vec<u16> = "Default\0".encode_utf16().collect();
            let hdesk = OpenDesktopW(default_desktop_name.as_ptr(), 0, 0, DESKTOP_ENUMERATE);
            if !hdesk.is_null() {
                EnumDesktopWindows(hdesk, enum_proc, &mut data as *mut _ as LPARAM);
                CloseDesktop(hdesk);
            }

            // Deduplicate window handles
            data.matched_hwnds.sort();
            data.matched_hwnds.dedup();

            let count = data.matched_hwnds.len();
            for &hwnd in &data.matched_hwnds {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            count
        }
    }

    pub fn focus_windows(pids: &[u32]) -> bool {
        let mut data = WindowMatchData {
            target_pids: pids,
            matched_hwnds: Vec::new(),
        };

        unsafe {
            EnumWindows(enum_proc, &mut data as *mut _ as LPARAM);

            let default_desktop_name: Vec<u16> = "Default\0".encode_utf16().collect();
            let hdesk = OpenDesktopW(default_desktop_name.as_ptr(), 0, 0, DESKTOP_ENUMERATE);
            if !hdesk.is_null() {
                EnumDesktopWindows(hdesk, enum_proc, &mut data as *mut _ as LPARAM);
                CloseDesktop(hdesk);
            }

            data.matched_hwnds.sort();
            data.matched_hwnds.dedup();

            if let Some(&hwnd) = data.matched_hwnds.first() {
                ShowWindow(hwnd, SW_RESTORE);
                BringWindowToTop(hwnd);
                SetForegroundWindow(hwnd);
                return true;
            }
        }
        false
    }
}

#[cfg(target_os = "windows")]
pub mod win_mem {
    use std::ffi::c_void;
    type HANDLE = *mut c_void;
    type BOOL = i32;
    type DWORD = u32;

    const PROCESS_QUERY_INFORMATION: DWORD = 0x0400;
    const PROCESS_SET_QUOTA: DWORD = 0x0100;

    extern "system" {
        fn OpenProcess(dwDesiredAccess: DWORD, bInheritHandle: BOOL, dwProcessId: DWORD) -> HANDLE;
        fn CloseHandle(hObject: HANDLE) -> BOOL;
        fn SetProcessWorkingSetSize(
            hProcess: HANDLE,
            dwMinimumWorkingSetSize: usize,
            dwMaximumWorkingSetSize: usize,
        ) -> BOOL;
    }

    /// Trims the process working set to zero (paging out idle memory to standby list)
    pub fn trim_process_working_set(pid: u32) -> bool {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
            if handle.is_null() {
                return false;
            }
            // Passing (usize::MAX, usize::MAX) tells the Windows memory manager to strip working set to bare minimum
            let res = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
            CloseHandle(handle);
            res != 0
        }
    }
}

/// Get normalized path of the current running executable
fn get_current_exe_path() -> Option<std::path::PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
}

/// Helper to extract executable paths of Antigravity IDE instances
/// Uses config path as primary, and falls back to cmd() arg scanning (works on macOS/Linux)
fn get_ide_exe_paths(system: &System) -> std::collections::HashSet<String> {
    let mut immune_exe_paths = std::collections::HashSet::new();

    // Primary: load from explicit config setting (most reliable on Windows)
    if let Ok(config) = crate::modules::config::load_app_config() {
        if let Some(ide_path) = config.antigravity_ide_executable {
            if let Ok(canonical) = std::path::PathBuf::from(&ide_path).canonicalize() {
                immune_exe_paths.insert(canonical.to_string_lossy().to_lowercase());
            } else {
                immune_exe_paths.insert(ide_path.to_lowercase());
            }
        }
    }

    // Fallback: scan process cmd() args (works on macOS/Linux, may be empty on Windows)
    for (_pid, process) in system.processes() {
        let args = process.cmd();
        let args_str = args
            .iter()
            .map(|arg| arg.to_string_lossy().to_lowercase())
            .collect::<Vec<String>>()
            .join(" ");

        if args_str.contains("antigravity ide") || args_str.contains("antigravity-ide") {
            if let Some(exe_path) = process.exe().and_then(|p| p.to_str()) {
                immune_exe_paths.insert(exe_path.to_lowercase());
            }
        }
    }
    immune_exe_paths
}

/// Check if a process with the given name is running (case-insensitive, strips .exe on Windows).
pub fn is_process_running_by_name(target_name: &str) -> bool {
    let mut system = System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let target_lower = target_name.to_lowercase();
    for (_pid, process) in system.processes() {
        let mut name = process.name().to_string_lossy().to_lowercase();
        if name.ends_with(".exe") {
            name.truncate(name.len() - 4);
        }
        if name == target_lower {
            return true;
        }
    }
    false
}

/// Check if Antigravity is running
pub fn is_antigravity_running(target_ide: Option<&str>) -> bool {
    let mut system = System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let ide_exe_paths = get_ide_exe_paths(&system);

    let current_exe = get_current_exe_path();
    let current_pid = std::process::id();

    // Load both manual paths from config
    let config = crate::modules::config::load_app_config().ok();
    let manual_path = config
        .as_ref()
        .and_then(|c| c.antigravity_executable.as_ref())
        .and_then(|p| std::path::PathBuf::from(p).canonicalize().ok());
    let ide_manual_path = config
        .as_ref()
        .and_then(|c| c.antigravity_ide_executable.as_ref())
        .and_then(|p| std::path::PathBuf::from(p).canonicalize().ok());

    for (pid, process) in system.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 == current_pid {
            continue;
        }

        let name = process.name().to_string_lossy().to_lowercase();
        let exe_path = process
            .exe()
            .and_then(|p| p.to_str())
            .unwrap_or("")
            .to_lowercase();

        // Fast-filter unrelated OS processes before touching filesystem canonicalize()
        // so hung/network/exiting handles from unrelated apps cannot stall the loop.
        let might_be_self_or_target = name.contains("antigravity")
            || exe_path.contains("antigravity")
            || name.contains("shield")
            || exe_path.contains("shield")
            || ide_exe_paths.contains(&exe_path)
            || manual_path.is_some()
            || ide_manual_path.is_some();
        if !might_be_self_or_target {
            continue;
        }

        // Exclude own path (handles case where manager is mistaken for Antigravity on Linux)
        if name.contains("shield") || exe_path.contains("shield") || name.contains("manager") {
            if let (Some(ref my_path), Some(p_exe)) = (&current_exe, process.exe()) {
                if let Ok(p_path) = p_exe.canonicalize() {
                    if my_path == &p_path {
                        continue;
                    }
                }
            }
        }

        // Common helper process exclusion logic
        let args = process.cmd();
        let args_str = args
            .iter()
            .map(|arg| arg.to_string_lossy().to_lowercase())
            .collect::<Vec<String>>()
            .join(" ");

        let is_helper = args_str.contains("--type=")
            || args_str.contains("conpty_console_list_agent")
            || name.contains("helper")
            || name.contains("plugin")
            || name.contains("renderer")
            || name.contains("gpu")
            || name.contains("crashpad")
            || name.contains("utility")
            || name.contains("audio")
            || name.contains("sandbox")
            || name.contains("language_server")
            || exe_path.contains("crashpad");

        if is_helper {
            continue;
        }

        // Recognition ref 2: If targeting IDE and ide_manual_path is configured, check it first
        if target_ide == Some("ide") {
            if let (Some(ref ide_m_path), Some(p_exe)) = (&ide_manual_path, process.exe()) {
                if let Ok(p_path) = p_exe.canonicalize() {
                    #[cfg(target_os = "macos")]
                    {
                        let m = ide_m_path.to_string_lossy();
                        let p = p_path.to_string_lossy();
                        if let (Some(mi), Some(pi)) = (m.find(".app"), p.find(".app")) {
                            if m[..mi + 4] == p[..pi + 4] {
                                return true;
                            }
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    if ide_m_path == &p_path {
                        return true;
                    }
                }
            }
        }

        // Recognition ref 3: Priority check for manual path match (client)
        if target_ide != Some("ide") {
            if let (Some(ref m_path), Some(p_exe)) = (&manual_path, process.exe()) {
                if let Ok(p_path) = p_exe.canonicalize() {
                    // macOS: Check if within the same .app bundle
                    #[cfg(target_os = "macos")]
                    {
                        let m_path_str = m_path.to_string_lossy();
                        let p_path_str = p_path.to_string_lossy();
                        if let (Some(m_idx), Some(p_idx)) =
                            (m_path_str.find(".app"), p_path_str.find(".app"))
                        {
                            if m_path_str[..m_idx + 4] == p_path_str[..p_idx + 4] {
                                return true;
                            }
                        }
                    }

                    #[cfg(not(target_os = "macos"))]
                    if m_path == &p_path {
                        return true;
                    }
                }
            }
        }

        // 3. Strict mode: If the relevant manual path is configured, we strictly enforce it
        // and DO NOT fallback to fuzzy string matching.
        if manual_path.is_some() && target_ide != Some("ide") {
            continue;
        }
        if ide_manual_path.is_some() && target_ide == Some("ide") {
            continue;
        }

        // Check if the process matches target_ide
        let is_ide_match = if target_ide == Some("ide") {
            exe_path.contains("antigravity ide")
                || exe_path.contains("antigravity-ide")
                || name.contains("antigravity ide")
                || name.contains("antigravity-ide")
                || ide_exe_paths.contains(&exe_path)
        } else {
            if ide_exe_paths.contains(&exe_path) {
                false // Explicitly immune (it is an IDE)
            } else {
                (exe_path.contains("antigravity") || name.contains("antigravity"))
                    && !exe_path.contains("antigravity ide")
                    && !exe_path.contains("antigravity-ide")
                    && !name.contains("antigravity ide")
                    && !name.contains("antigravity-ide")
            }
        };

        if is_ide_match {
            return true;
        }
    }

    false
}

#[cfg(target_os = "linux")]
/// Get PID set of current process and all ancestors.
/// Only ancestors (parents/grandparents) are excluded to prevent accidentally killing
/// the launcher or shell that started the Manager.
/// Child processes spawned by the Manager (e.g., the IDE) must remain killable, so
/// descendants are intentionally NOT included here.
fn get_self_family_pids(system: &sysinfo::System) -> std::collections::HashSet<u32> {
    let current_pid = std::process::id();
    let mut family_pids = std::collections::HashSet::new();
    family_pids.insert(current_pid);

    // Traverse upward to find all ancestors - prevent killing the launcher/shell
    let mut next_pid = current_pid;
    // Prevent infinite loop, max depth 10
    for _ in 0..10 {
        let pid_val = sysinfo::Pid::from_u32(next_pid);
        if let Some(process) = system.process(pid_val) {
            if let Some(parent) = process.parent() {
                let parent_id = parent.as_u32();
                // Avoid cycles or duplicates
                if !family_pids.insert(parent_id) {
                    break;
                }
                next_pid = parent_id;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    family_pids
}

/// Get PIDs of all Antigravity processes (including main and helper processes)
fn get_antigravity_pids(target_ide: Option<&str>) -> Vec<u32> {
    let mut system = System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let ide_exe_paths = get_ide_exe_paths(&system);

    // Linux: Enable family process tree exclusion
    #[cfg(target_os = "linux")]
    let family_pids = get_self_family_pids(&system);

    let mut pids = Vec::new();
    let current_pid = std::process::id();
    let current_exe = get_current_exe_path();

    // Load both manual paths from config
    let config = crate::modules::config::load_app_config().ok();
    let manual_path = config
        .as_ref()
        .and_then(|c| c.antigravity_executable.as_ref())
        .and_then(|p| std::path::PathBuf::from(p).canonicalize().ok());
    let ide_manual_path = config
        .as_ref()
        .and_then(|c| c.antigravity_ide_executable.as_ref())
        .and_then(|p| std::path::PathBuf::from(p).canonicalize().ok());

    for (pid, process) in system.processes() {
        let pid_u32 = pid.as_u32();

        // Exclude own PID
        if pid_u32 == current_pid {
            continue;
        }

        // Exclude own executable path (hardened against broad name matching)
        if let (Some(ref my_path), Some(p_exe)) = (&current_exe, process.exe()) {
            if let Ok(p_path) = p_exe.canonicalize() {
                if my_path == &p_path {
                    continue;
                }
            }
        }

        let name = process.name().to_string_lossy().to_lowercase();

        #[cfg(target_os = "linux")]
        {
            // 1. Exclude family processes (self, children, parents)
            if family_pids.contains(&pid_u32) {
                continue;
            }
            // 2. Extra protection: match "tools" likely manager if not a child
            if name.contains("tools") {
                continue;
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            // Other platforms: exclude only self
            if pid_u32 == current_pid {
                continue;
            }
        }

        // Recognition ref IDE manual path: If the process exactly matches the configured IDE path,
        // NEVER add it to kill list regardless of target_ide
        if let (Some(ref ide_m_path), Some(p_exe)) = (&ide_manual_path, process.exe()) {
            if let Ok(p_path) = p_exe.canonicalize() {
                #[cfg(target_os = "macos")]
                let matches = {
                    let m = ide_m_path.to_string_lossy();
                    let p = p_path.to_string_lossy();
                    matches!(m.find(".app").zip(p.find(".app")), Some((mi, pi)) if m[..mi + 4] == p[..pi + 4])
                };
                #[cfg(not(target_os = "macos"))]
                let matches = ide_m_path == &p_path;

                if matches && target_ide != Some("ide") {
                    // This is explicitly the IDE we must NOT kill when switching client
                    continue;
                }
                if matches && target_ide == Some("ide") {
                    // This is the IDE we WANT to close
                    pids.push(pid_u32);
                    continue;
                }
            }
        }

        // Recognition ref 3: Check manual config path match (client)
        if let (Some(ref m_path), Some(p_exe)) = (&manual_path, process.exe()) {
            if let Ok(p_path) = p_exe.canonicalize() {
                #[cfg(target_os = "macos")]
                let matches = {
                    let m_path_str = m_path.to_string_lossy();
                    let p_path_str = p_path.to_string_lossy();
                    matches!(m_path_str.find(".app").zip(p_path_str.find(".app")), Some((m_idx, p_idx)) if m_path_str[..m_idx + 4] == p_path_str[..p_idx + 4])
                };
                #[cfg(not(target_os = "macos"))]
                let matches = m_path == &p_path;

                if matches {
                    #[cfg(target_os = "macos")]
                    let is_main = {
                        let args = process.cmd();
                        let is_helper_by_args = args
                            .iter()
                            .any(|arg| arg.to_string_lossy().contains("--type="));
                        let is_helper_by_name = name.contains("helper")
                            || name.contains("plugin")
                            || name.contains("renderer")
                            || name.contains("gpu")
                            || name.contains("crashpad")
                            || name.contains("utility")
                            || name.contains("audio")
                            || name.contains("sandbox");
                        !is_helper_by_args && !is_helper_by_name
                    };
                    #[cfg(not(target_os = "macos"))]
                    let is_main = true;

                    if is_main {
                        if target_ide == Some("ide") {
                            // This is explicitly the client we must NOT kill when switching IDE
                            continue;
                        } else {
                            // This is the client we WANT to close
                            pids.push(pid_u32);
                            continue;
                        }
                    }
                }
            }
        }

        // 4. Strict mode: If the relevant manual path is configured, we strictly enforce it
        // and DO NOT fallback to fuzzy string matching.
        if manual_path.is_some() && target_ide != Some("ide") {
            continue;
        }
        if ide_manual_path.is_some() && target_ide == Some("ide") {
            continue;
        }

        // Get executable path
        let exe_path = process
            .exe()
            .and_then(|p| p.to_str())
            .unwrap_or("")
            .to_lowercase();

        // Common helper process exclusion logic
        let args = process.cmd();
        let args_str = args
            .iter()
            .map(|arg| arg.to_string_lossy().to_lowercase())
            .collect::<Vec<String>>()
            .join(" ");

        let is_helper = args_str.contains("--type=")
            || args_str.contains("conpty_console_list_agent")
            || name.contains("helper")
            || name.contains("plugin")
            || name.contains("renderer")
            || name.contains("gpu")
            || name.contains("crashpad")
            || name.contains("utility")
            || name.contains("audio")
            || name.contains("sandbox")
            || name.contains("language_server")
            || exe_path.contains("crashpad");

        // Check if the process matches target_ide
        let is_ide_match = if target_ide == Some("ide") {
            exe_path.contains("antigravity ide")
                || exe_path.contains("antigravity-ide")
                || name.contains("antigravity ide")
                || name.contains("antigravity-ide")
                || ide_exe_paths.contains(&exe_path)
        } else {
            if ide_exe_paths.contains(&exe_path) {
                false // Explicitly immune (it is an IDE)
            } else {
                (exe_path.contains("antigravity") || name.contains("antigravity"))
                    && !exe_path.contains("antigravity ide")
                    && !exe_path.contains("antigravity-ide")
                    && !name.contains("antigravity ide")
                    && !name.contains("antigravity-ide")
            }
        };

        if is_ide_match && !is_helper {
            pids.push(pid_u32);
        }
    }

    if !pids.is_empty() {
        crate::modules::logger::log_info(&format!(
            "Found {} Antigravity ({:?}) processes: {:?}",
            pids.len(),
            target_ide,
            pids
        ));
    }

    pids
}

/// Close Antigravity processes
pub fn close_antigravity(timeout_secs: u64, target_ide: Option<&str>) -> Result<(), String> {
    if target_ide == Some("ide") {
        crate::modules::logger::log_info(
            "[Process] Protection invariant: IDE close request intercepted. IDE processes will NOT be terminated."
        );
        return Ok(());
    }

    crate::modules::logger::log_info(&format!("Closing Antigravity ({:?})...", target_ide));

    #[cfg(target_os = "windows")]
    let mut win_access_denied = false;

    #[cfg(target_os = "windows")]
    {
        let pids = get_antigravity_pids(target_ide);
        if !pids.is_empty() {
            crate::modules::logger::log_info(&format!(
                "[Windows] Closing {} identified Antigravity ({:?}) processes with graceful priority...",
                pids.len(),
                target_ide
            ));

            // Identify root main process(es) to prioritize closing window coordinators
            let mut system = System::new();
            system.refresh_processes(sysinfo::ProcessesToUpdate::All);
            let pid_set: std::collections::HashSet<u32> = pids.iter().cloned().collect();
            let mut main_pids = Vec::new();
            for &pid_u32 in &pids {
                let pid = sysinfo::Pid::from_u32(pid_u32);
                if let Some(proc) = system.process(pid) {
                    let parent_in_set = proc
                        .parent()
                        .map(|p| pid_set.contains(&p.as_u32()))
                        .unwrap_or(false);
                    if !parent_in_set {
                        main_pids.push(pid_u32);
                    }
                }
            }
            if main_pids.is_empty() {
                main_pids = pids.clone();
            }

            crate::modules::logger::log_info(&format!(
                "[Windows] Main process(es) identified: {:?}",
                main_pids
            ));

            // Phase 1: Graceful window close (WM_CLOSE) + graceful taskkill
            let closed_win_count = win_graceful::post_wm_close_to_windows(&pids);
            crate::modules::logger::log_info(&format!(
                "[Windows] Posted WM_CLOSE to {} window(s)",
                closed_win_count
            ));

            for pid in &main_pids {
                // Use non-blocking spawn so a hung Electron process tree cannot stall
                // Phase 1 indefinitely beyond `graceful_timeout`.
                let _ = Command::new("taskkill")
                    .args(["/T", "/PID", &pid.to_string()])
                    .creation_flags(0x08000000) // CREATE_NO_WINDOW
                    .spawn();
            }

            // Wait for graceful exit of ALL matching processes including GPU/renderer helpers
            // (is_antigravity_running excludes --type= helpers, which can leave a black window on relaunch)
            let graceful_timeout = std::cmp::min(timeout_secs, 5);
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(graceful_timeout) {
                if get_antigravity_pids(target_ide).is_empty() {
                    crate::modules::logger::log_info(
                        "[Windows] All Antigravity processes (including helpers) gracefully closed. Conversation history and workspace state preserved."
                    );
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(400));
            }

            // Phase 2: Force kill tree (taskkill /F /T) with bounded timeout if any main or helper process lingers
            if !get_antigravity_pids(target_ide).is_empty() {
                let remaining_pids = get_antigravity_pids(target_ide);
                if !remaining_pids.is_empty() {
                    crate::modules::logger::log_warn(&format!(
                        "[Windows] Graceful exit timed out after {:?}, force killing {} remaining processes in batch (taskkill /F /T)...",
                        start.elapsed(),
                        remaining_pids.len()
                    ));
                    
                    // Batch PIDs in chunks of up to 16 to execute rapidly with a 4s hard timeout
                    for chunk in remaining_pids.chunks(16) {
                        let mut kill_cmd = Command::new("taskkill");
                        kill_cmd.arg("/F").arg("/T");
                        for pid in chunk {
                            kill_cmd.arg("/PID").arg(pid.to_string());
                        }
                        kill_cmd
                            .creation_flags(0x08000000) // CREATE_NO_WINDOW
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::piped());
                        match kill_cmd.spawn() {
                            Ok(mut child) => {
                                let kill_start = std::time::Instant::now();
                                let kill_timeout = Duration::from_secs(4);
                                loop {
                                    match child.try_wait() {
                                        Ok(Some(status)) => {
                                            if !status.success() {
                                                let mut stderr = String::new();
                                                if let Some(mut err_pipe) = child.stderr.take() {
                                                    use std::io::Read;
                                                    let _ = err_pipe.read_to_string(&mut stderr);
                                                }
                                                if !stderr.trim().is_empty() {
                                                    crate::modules::logger::log_warn(&format!(
                                                        "[Windows] Batch taskkill reported: {}",
                                                        stderr.trim()
                                                    ));
                                                    if stderr.to_lowercase().contains("access is denied") {
                                                        win_access_denied = true;
                                                    }
                                                }
                                            }
                                            break;
                                        }
                                        Ok(None) => {
                                            if kill_start.elapsed() >= kill_timeout {
                                                crate::modules::logger::log_warn(
                                                    "[Windows] Batch taskkill timed out after 4s; aborting taskkill and falling back to TerminateProcess.",
                                                );
                                                let _ = child.kill();
                                                let _ = child.wait();
                                                break;
                                            }
                                            thread::sleep(Duration::from_millis(100));
                                        }
                                        Err(_) => break,
                                    }
                                }
                            }
                            Err(e) => {
                                crate::modules::logger::log_warn(&format!(
                                    "[Windows] Failed to spawn batch taskkill: {}",
                                    e
                                ));
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(300));
                }
            }

            // Phase 3: Direct sysinfo TerminateProcess fallback for any lingering processes
            if is_antigravity_running(target_ide) {
                let remaining_pids = get_antigravity_pids(target_ide);
                if !remaining_pids.is_empty() {
                    let mut fresh_system = System::new();
                    fresh_system.refresh_processes(sysinfo::ProcessesToUpdate::All);
                    for pid_u32 in remaining_pids {
                        if let Some(proc) = fresh_system.process(sysinfo::Pid::from_u32(pid_u32)) {
                            let _ = proc.kill();
                        }
                    }
                    thread::sleep(Duration::from_millis(500));
                }
            }

            if !is_antigravity_running(target_ide) {
                crate::modules::logger::log_info("[Windows] All processes exited after forced cleanup");
                return Ok(());
            }
        } else {
            crate::modules::logger::log_info("Antigravity not running, no need to close");
            return Ok(());
        }
    }

    #[cfg(target_os = "macos")]
    {
        // macOS: Optimize closing strategy to avoid "Window terminated unexpectedly" popups
        // Strategy: SEND SIGTERM to main process only, let it coordinate closing children

        let pids = get_antigravity_pids(target_ide);
        if !pids.is_empty() {
            // 1. Identify main process (PID)
            let mut system = System::new();
            system.refresh_processes(sysinfo::ProcessesToUpdate::All);

            let mut main_pid = None;

            // Load manual configuration path as highest priority reference
            let manual_path = crate::modules::config::load_app_config()
                .ok()
                .and_then(|c| c.antigravity_executable)
                .and_then(|p| std::path::PathBuf::from(p).canonicalize().ok());

            crate::modules::logger::log_info("Analyzing process list to identify main process:");
            for pid_u32 in &pids {
                let pid = sysinfo::Pid::from_u32(*pid_u32);
                if let Some(process) = system.process(pid) {
                    let name = process.name().to_string_lossy();
                    let args = process.cmd();
                    let args_str = args
                        .iter()
                        .map(|arg| arg.to_string_lossy().into_owned())
                        .collect::<Vec<String>>()
                        .join(" ");

                    crate::modules::logger::log_info(&format!(
                        " - PID: {} | Name: {} | Args: {}",
                        pid_u32, name, args_str
                    ));

                    // 1. Priority to manual path matching
                    if let (Some(ref m_path), Some(p_exe)) = (&manual_path, process.exe()) {
                        if let Ok(p_path) = p_exe.canonicalize() {
                            let m_path_str = m_path.to_string_lossy();
                            let p_path_str = p_path.to_string_lossy();
                            if let (Some(m_idx), Some(p_idx)) =
                                (m_path_str.find(".app"), p_path_str.find(".app"))
                            {
                                if m_path_str[..m_idx + 4] == p_path_str[..p_idx + 4] {
                                    // Deep validation: even if path matches, must exclude Helper keywords and arguments
                                    let is_helper_by_args = args_str.contains("--type=");
                                    let is_helper_by_name = name.to_lowercase().contains("helper")
                                        || name.to_lowercase().contains("plugin")
                                        || name.to_lowercase().contains("renderer")
                                        || name.to_lowercase().contains("gpu")
                                        || name.to_lowercase().contains("crashpad")
                                        || name.to_lowercase().contains("utility")
                                        || name.to_lowercase().contains("audio")
                                        || name.to_lowercase().contains("sandbox")
                                        || name.to_lowercase().contains("language_server");

                                    if !is_helper_by_args && !is_helper_by_name {
                                        main_pid = Some(pid_u32);
                                        crate::modules::logger::log_info(&format!(
                                            "   => Identified as main process (manual path match)"
                                        ));
                                        break;
                                    }
                                }
                            }
                        }
                    }

                    // 2. Feature analysis matching (fallback)
                    let is_helper_by_name = name.to_lowercase().contains("helper")
                        || name.to_lowercase().contains("crashpad")
                        || name.to_lowercase().contains("utility")
                        || name.to_lowercase().contains("audio")
                        || name.to_lowercase().contains("sandbox")
                        || name.to_lowercase().contains("language_server")
                        || name.to_lowercase().contains("plugin")
                        || name.to_lowercase().contains("renderer");

                    let is_helper_by_args = args_str.contains("--type=");

                    if !is_helper_by_name && !is_helper_by_args {
                        if main_pid.is_none() {
                            main_pid = Some(pid_u32);
                            crate::modules::logger::log_info(&format!(
                                "   => Identified as main process (Name/Args analysis)"
                            ));
                        }
                    } else {
                        crate::modules::logger::log_info(&format!(
                            "   => Identified as helper process (Helper/Args)"
                        ));
                    }
                }
            }

            // Phase 1: Graceful exit (SIGTERM)
            if let Some(pid) = main_pid {
                crate::modules::logger::log_info(&format!(
                    "Sending SIGTERM to main process PID: {}",
                    pid
                ));
                let _ = Command::new("kill")
                    .args(["-15", &pid.to_string()])
                    .output();
            } else {
                crate::modules::logger::log_warn(
                    "No main process identified, sending SIGTERM to all associated processes",
                );
                for pid in &pids {
                    let _ = Command::new("kill")
                        .args(["-15", &pid.to_string()])
                        .output();
                }
            }

            // Wait for graceful exit (max 70% of timeout_secs)
            let graceful_timeout = (timeout_secs * 7) / 10;
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(graceful_timeout) {
                if !is_antigravity_running(target_ide) {
                    crate::modules::logger::log_info("All Antigravity processes gracefully closed");
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(500));
            }

            // Phase 2: Force kill (SIGKILL) - targeting all remaining processes (Helpers)
            if is_antigravity_running(target_ide) {
                let remaining_pids = get_antigravity_pids(target_ide);
                if !remaining_pids.is_empty() {
                    crate::modules::logger::log_warn(&format!(
                        "Graceful exit timeout, force killing {} remaining processes (SIGKILL)",
                        remaining_pids.len()
                    ));
                    for pid in &remaining_pids {
                        let output = Command::new("kill").args(["-9", &pid.to_string()]).output();

                        if let Ok(result) = output {
                            if !result.status.success() {
                                let error = String::from_utf8_lossy(&result.stderr);
                                if !error.contains("No such process") {
                                    // "No matching processes" for killall, "No such process" for kill
                                    crate::modules::logger::log_error(&format!(
                                        "SIGKILL process {} failed: {}",
                                        pid, error
                                    ));
                                }
                            }
                        }
                    }
                    thread::sleep(Duration::from_secs(1));
                }

                // Final check
                if !is_antigravity_running(target_ide) {
                    crate::modules::logger::log_info("All processes exited after forced cleanup");
                    return Ok(());
                }
            } else {
                crate::modules::logger::log_info("All processes exited after SIGTERM");
                return Ok(());
            }
        } else {
            // Only consider not running when pids is empty, don't error here as it might already be closed
            crate::modules::logger::log_info("Antigravity not running, no need to close");
            return Ok(());
        }
    }

    #[cfg(target_os = "linux")]
    {
        // Linux: precise closing
        let pids = get_antigravity_pids(target_ide);
        if !pids.is_empty() {
            let mut system = System::new();
            system.refresh_processes(sysinfo::ProcessesToUpdate::All);

            let mut main_pid = None;

            for pid_u32 in &pids {
                let pid = sysinfo::Pid::from_u32(*pid_u32);
                if let Some(process) = system.process(pid) {
                    let name = process.name().to_string_lossy();
                    let args = process.cmd();
                    let args_str = args
                        .iter()
                        .map(|arg| arg.to_string_lossy().into_owned())
                        .collect::<Vec<String>>()
                        .join(" ");

                    let is_helper_by_name = name.to_lowercase().contains("helper")
                        || name.to_lowercase().contains("crashpad")
                        || name.to_lowercase().contains("utility")
                        || name.to_lowercase().contains("audio")
                        || name.to_lowercase().contains("sandbox")
                        || name.to_lowercase().contains("plugin")
                        || name.to_lowercase().contains("renderer");

                    let is_helper_by_args = args_str.contains("--type=");

                    if !is_helper_by_name && !is_helper_by_args {
                        main_pid = Some(pid_u32);
                        break;
                    }
                }
            }

            // Phase 1: SIGTERM
            if let Some(pid) = main_pid {
                let _ = Command::new("kill")
                    .args(["-15", &pid.to_string()])
                    .output();
            } else {
                crate::modules::logger::log_warn(
                    "No clear Linux main process identified, sending SIGTERM to all associated processes",
                );
                for pid in &pids {
                    let _ = Command::new("kill")
                        .args(["-15", &pid.to_string()])
                        .output();
                }
            }

            // Wait for graceful exit
            let graceful_timeout = (timeout_secs * 7) / 10;
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(graceful_timeout) {
                if !is_antigravity_running(target_ide) {
                    crate::modules::logger::log_info("Antigravity gracefully closed");
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(500));
            }

            // Phase 2: SIGKILL
            if is_antigravity_running(target_ide) {
                let remaining_pids = get_antigravity_pids(target_ide);
                if !remaining_pids.is_empty() {
                    crate::modules::logger::log_warn(&format!(
                        "Graceful exit timeout, force killing {} remaining processes (SIGKILL)",
                        remaining_pids.len()
                    ));
                    for pid in &remaining_pids {
                        let _ = Command::new("kill").args(["-9", &pid.to_string()]).output();
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            }
        } else {
            crate::modules::logger::log_info(
                "No Antigravity processes found to close (possibly filtered or not running)",
            );
        }
    }

    // Final check
    if is_antigravity_running(target_ide) {
        #[cfg(target_os = "windows")]
        if win_access_denied {
            return Err(
                "Unable to close Antigravity process (Access Denied). Please run Antigravity Shield as Administrator or close Antigravity manually.".to_string(),
            );
        }

        return Err(
            "Unable to close Antigravity process, please close manually and retry".to_string(),
        );
    }

    crate::modules::logger::log_info("Antigravity closed successfully");
    Ok(())
}

/// Clean AppImage-specific environment variables before spawning external processes on Linux
#[cfg(target_os = "linux")]
pub fn clean_appimage_env(cmd: &mut Command) {
    let appimage_vars = [
        "APPIMAGE",
        "APPDIR",
        "ARGV0",
        "OWD",
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "GTK_PATH",
        "GIO_EXTRA_MODULES",
        "GI_TYPELIB_PATH",
        "QT_PLUGIN_PATH",
        "QT_QPA_PLATFORM_PLUGIN_PATH",
    ];
    for var in &appimage_vars {
        cmd.env_remove(var);
    }

    if let Ok(xdg_data_dirs) = std::env::var("XDG_DATA_DIRS") {
        let filtered_dirs: Vec<&str> = xdg_data_dirs
            .split(':')
            .filter(|dir| !dir.starts_with("/tmp/.mount_"))
            .collect();
        cmd.env("XDG_DATA_DIRS", filtered_dirs.join(":"));
    }
}

/// Brings the Antigravity (or IDE) window to the foreground, or starts it if not running
pub fn focus_antigravity(target_ide: Option<&str>) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let pids = get_antigravity_pids(target_ide);
        if !pids.is_empty() {
            if win_graceful::focus_windows(&pids) {
                crate::modules::logger::log_info(&format!(
                    "[Process] Brought Antigravity ({:?}) to foreground",
                    target_ide
                ));
                return Ok(());
            }
        }
        start_antigravity(target_ide)
    }

    #[cfg(target_os = "macos")]
    {
        let app_name = if target_ide == Some("ide") {
            "Antigravity IDE"
        } else {
            "Antigravity"
        };
        let _ = std::process::Command::new("open").args(["-a", app_name]).spawn();
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        start_antigravity(target_ide)
    }
}

/// Start Antigravity
#[allow(unused_mut)]
pub fn start_antigravity(target_ide: Option<&str>) -> Result<(), String> {
    if target_ide == Some("ide") && is_antigravity_running(Some("ide")) {
        crate::modules::logger::log_info(
            "[Process] Protection invariant: Antigravity IDE is already running. Process launch skipped to prevent duplicate windows."
        );
        return Ok(());
    }

    crate::modules::logger::log_info(&format!("Starting Antigravity ({:?})...", target_ide));

    // Prefer manually specified path and args from configuration
    let config = crate::modules::config::load_app_config().ok();
    let manual_path = if target_ide == Some("ide") {
        config
            .as_ref()
            .and_then(|c| c.antigravity_ide_executable.clone())
    } else {
        config
            .as_ref()
            .and_then(|c| c.antigravity_executable.clone())
    };
    let args = config.and_then(|c| c.antigravity_args.clone());

    if let Some(mut path_str) = manual_path {
        let mut path = std::path::PathBuf::from(&path_str);

        #[cfg(target_os = "macos")]
        {
            // Fault tolerance: If path is inside .app bundle (e.g. misselected Helper), auto-correct to .app directory
            if let Some(app_idx) = path_str.find(".app") {
                let corrected_app = &path_str[..app_idx + 4];
                if corrected_app != path_str {
                    crate::modules::logger::log_info(&format!(
                        "Detected macOS path inside .app bundle, auto-correcting to: {}",
                        corrected_app
                    ));
                    path_str = corrected_app.to_string();
                    path = std::path::PathBuf::from(&path_str);
                }
            }
        }

        if path.exists() {
            crate::modules::logger::log_info(&format!(
                "Starting with manual configuration path: {}",
                path_str
            ));

            #[cfg(target_os = "macos")]
            {
                // macOS: if .app directory, use open
                if path_str.ends_with(".app") || path.is_dir() {
                    let mut cmd = Command::new("open");
                    cmd.arg("-a").arg(&path_str);

                    // Add startup arguments
                    if let Some(ref args) = args {
                        for arg in args {
                            cmd.arg(arg);
                        }
                    }

                    cmd.spawn()
                        .map_err(|e| format!("Startup failed (open): {}", e))?;
                } else {
                    let mut cmd = Command::new(&path_str);

                    // Add startup arguments
                    if let Some(ref args) = args {
                        for arg in args {
                            cmd.arg(arg);
                        }
                    }

                    cmd.spawn()
                        .map_err(|e| format!("Startup failed (direct): {}", e))?;
                }
            }

            #[cfg(not(target_os = "macos"))]
            {
                let mut cmd = Command::new(&path_str);

                // Add startup arguments
                if let Some(ref args) = args {
                    for arg in args {
                        cmd.arg(arg);
                    }
                }

                #[cfg(target_os = "linux")]
                clean_appimage_env(&mut cmd);

                // Note: Do NOT set CREATE_NO_WINDOW for GUI application on Windows,
                // so the application window can be properly displayed and focused.

                cmd.spawn().map_err(|e| format!("Startup failed: {}", e))?;
            }

            crate::modules::logger::log_info(&format!(
                "Antigravity startup command sent (manual path: {}, args: {:?})",
                path_str, args
            ));
            return Ok(());
        } else {
            crate::modules::logger::log_warn(&format!(
                "Manual configuration path does not exist: {}, falling back to auto-detection",
                path_str
            ));
        }
    }

    #[cfg(target_os = "macos")]
    {
        // Improvement: Use output() to wait for open command completion and capture "app not found" error
        let mut cmd = Command::new("open");
        let app_name = if target_ide == Some("ide") {
            "Antigravity IDE"
        } else {
            "Antigravity"
        };
        cmd.args(["-a", app_name]);

        // Add startup arguments
        if let Some(ref args) = args {
            for arg in args {
                cmd.arg(arg);
            }
        }

        let output = cmd
            .output()
            .map_err(|e| format!("Execute open command failed: {}", e))?;
        if !output.status.success() {
            let err_msg = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Startup failed: {}", err_msg.trim()));
        }

        crate::modules::logger::log_info("Antigravity startup command sent (macOS open)");
        return Ok(());
    }

    #[cfg(not(target_os = "macos"))]
    {
        // Windows/Linux Auto-detection and Startup
        if let Some(detected_path) = get_antigravity_executable_path(target_ide) {
            let mut cmd = Command::new(&detected_path);

            // Add startup arguments
            if let Some(ref args) = args {
                for arg in args {
                    cmd.arg(arg);
                }
            }

            #[cfg(target_os = "linux")]
            clean_appimage_env(&mut cmd);

            // Note: Do NOT set CREATE_NO_WINDOW for GUI application on Windows,
            // so the application window can be properly displayed and focused.

            cmd.spawn().map_err(|e| {
                format!("Startup failed (detected path {:?}): {}", detected_path, e)
            })?;

            crate::modules::logger::log_info(&format!(
                "Antigravity startup command sent (detected path: {:?})",
                detected_path
            ));
            Ok(())
        } else {
            Err("Unable to start Antigravity: executable not found".to_string())
        }
    }
}

fn get_process_info(target_ide: Option<&str>) -> (Option<std::path::PathBuf>, Option<Vec<String>>) {
    let mut system = System::new_all();
    system.refresh_all();

    let current_exe = get_current_exe_path();
    let current_pid = std::process::id();

    for (pid, process) in system.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 == current_pid {
            continue;
        }

        // Exclude manager process itself
        if let (Some(ref my_path), Some(p_exe)) = (&current_exe, process.exe()) {
            if let Ok(p_path) = p_exe.canonicalize() {
                if my_path == &p_path {
                    continue;
                }
            }
        }

        let name = process.name().to_string_lossy().to_lowercase();

        // Get executable path and command line arguments
        if let Some(exe) = process.exe() {
            let mut args = process.cmd().iter();
            let exe_path = args
                .next()
                .map_or(exe.to_string_lossy(), |arg| arg.to_string_lossy())
                .to_lowercase();

            // Extract actual arguments from command line (skipping exe path)
            let args = args
                .map(|arg| arg.to_string_lossy().to_lowercase())
                .collect::<Vec<String>>();

            let args_str = args.join(" ");

            // Common helper process exclusion logic
            let is_helper = args_str.contains("--type=")
                || args_str.contains("node-ipc")
                || args_str.contains("nodeipc")
                || args_str.contains("max-old-space-size")
                || args_str.contains("node_modules")
                || name.contains("helper")
                || name.contains("plugin")
                || name.contains("renderer")
                || name.contains("gpu")
                || name.contains("crashpad")
                || name.contains("utility")
                || name.contains("audio")
                || name.contains("sandbox")
                || name.contains("language_server")
                || name.contains("languageserver")
                || exe_path.contains("language_server")
                || exe_path.contains("languageserver")
                || exe_path.contains("resources\\app")
                || exe_path.contains("resources/app")
                || exe_path.contains("extensions\\")
                || exe_path.contains("extensions/")
                || exe_path.contains("crashpad");

            let path = Some(exe.to_path_buf());
            let args = Some(args);

            // Exclude isolated IDE slot instances (e.g. --user-data-dir=.../ide_slots/slot_1)
            // so main IDE resolution always targets the primary IDE profile
            let is_isolated_slot = args_str.contains("ide_slots");

            // Is the process a match for target_ide?
            let is_ide_match = if is_isolated_slot {
                false
            } else if target_ide == Some("ide") {
                exe_path.contains("antigravity ide")
                    || exe_path.contains("antigravity-ide")
                    || name.contains("antigravity ide")
                    || name.contains("antigravity-ide")
            } else {
                (exe_path.contains("antigravity") || name.contains("antigravity"))
                    && !exe_path.contains("antigravity ide")
                    && !exe_path.contains("antigravity-ide")
                    && !name.contains("antigravity ide")
                    && !name.contains("antigravity-ide")
            };

            if is_ide_match && !is_helper {
                #[cfg(target_os = "macos")]
                {
                    if !exe_path.contains("frameworks") {
                        if let Some(app_idx) = exe_path.find(".app") {
                            let app_path_str = &exe.to_string_lossy()[..app_idx + 4];
                            let path = Some(std::path::PathBuf::from(app_path_str));
                            return (path, args);
                        }
                    }
                    return (path, args);
                }

                #[cfg(target_os = "windows")]
                {
                    return (path, args);
                }

                #[cfg(target_os = "linux")]
                {
                    return (path, args);
                }
            }
        }
    }
    (None, None)
}

/// Get Antigravity executable path from running processes
///
/// Most reliable method to find installation anywhere
pub fn get_path_from_running_process(target_ide: Option<&str>) -> Option<std::path::PathBuf> {
    let (path, _) = get_process_info(target_ide);
    path
}

/// Get Antigravity startup arguments from running processes
pub fn get_args_from_running_process(target_ide: Option<&str>) -> Option<Vec<String>> {
    let (_, args) = get_process_info(target_ide);
    args
}

/// Get --user-data-dir argument value (if exists)
pub fn get_user_data_dir_from_process(target_ide: Option<&str>) -> Option<std::path::PathBuf> {
    // Prefer getting startup arguments from config (only for Platform as config.antigravity_args belongs to Platform)
    if target_ide != Some("ide") {
        if let Ok(config) = crate::modules::config::load_app_config() {
            if let Some(args) = config.antigravity_args {
                // Check arguments in config
                for i in 0..args.len() {
                    if args[i] == "--user-data-dir" && i + 1 < args.len() {
                        // Next argument is the path
                        let path = std::path::PathBuf::from(&args[i + 1]);
                        if path.exists() {
                            return Some(path);
                        }
                    } else if args[i].starts_with("--user-data-dir=") {
                        // Argument and value in same string, e.g. --user-data-dir=/path/to/data
                        let parts: Vec<&str> = args[i].splitn(2, '=').collect();
                        if parts.len() == 2 {
                            let path_str = parts[1];
                            let path = std::path::PathBuf::from(path_str);
                            if path.exists() {
                                return Some(path);
                            }
                        }
                    }
                }
            }
        }
    }

    // If not in config, get arguments from running process
    if let Some(args) = get_args_from_running_process(target_ide) {
        for i in 0..args.len() {
            if args[i] == "--user-data-dir" && i + 1 < args.len() {
                // Next argument is the path
                let path = std::path::PathBuf::from(&args[i + 1]);
                if path.exists() {
                    return Some(path);
                }
            } else if args[i].starts_with("--user-data-dir=") {
                // Argument and value in same string, e.g. --user-data-dir=/path/to/data
                let parts: Vec<&str> = args[i].splitn(2, '=').collect();
                if parts.len() == 2 {
                    let path_str = parts[1];
                    let path = std::path::PathBuf::from(path_str);
                    if path.exists() {
                        return Some(path);
                    }
                }
            }
        }
    }

    None
}

/// Get Antigravity executable path (cross-platform)
///
/// Search strategy (highest to lowest priority):
/// 1. Get path from running process (most reliable, supports any location)
/// 2. Iterate standard installation locations
/// 3. Return None
pub fn get_antigravity_executable_path(target_ide: Option<&str>) -> Option<std::path::PathBuf> {
    // Strategy 1: Get from running process (supports any location)
    if let Some(path) = get_path_from_running_process(target_ide) {
        return Some(path);
    }

    // Strategy 2: Check config paths (supports user-configured locations)
    if let Ok(config) = crate::modules::config::load_app_config() {
        match target_ide {
            Some("ide") => {
                if let Some(ref p) = config.antigravity_ide_executable {
                    let path = std::path::PathBuf::from(p);
                    if path.exists() {
                        return Some(path);
                    }
                }
            }
            _ => {
                // Try antigravity_executable first (closest match for target_ide=None)
                if let Some(ref p) = config.antigravity_executable {
                    let path = std::path::PathBuf::from(p);
                    if path.exists() {
                        return Some(path);
                    }
                }
            }
        }
    }

    // Strategy 3: Check standard installation locations
    check_standard_locations(target_ide)
}

/// Check standard installation locations
fn check_standard_locations(target_ide: Option<&str>) -> Option<std::path::PathBuf> {
    let folder_names: &[&str] = if target_ide == Some("ide") {
        &["Antigravity IDE", "antigravity-ide"]
    } else if target_ide == Some("platform") || target_ide == Some("code") || target_ide == Some("cursor") {
        &["Antigravity"]
    } else {
        &["Antigravity"]
    };

    #[cfg(target_os = "macos")]
    {
        for folder_name in folder_names {
            let path = std::path::PathBuf::from(format!("/Applications/{}.app", folder_name));
            if path.exists() {
                return Some(path);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        use std::env;

        // Get environment variables
        let local_appdata = env::var("LOCALAPPDATA").ok();
        let program_files =
            env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
        let program_files_x86 =
            env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".to_string());

        for folder_name in folder_names {
            let mut possible_paths = Vec::new();

            // User installation location (preferred)
            if let Some(local) = &local_appdata {
                possible_paths.push(
                    std::path::PathBuf::from(local)
                        .join("Programs")
                        .join(folder_name)
                        .join(format!("{}.exe", folder_name)),
                );
                if target_ide == Some("ide") {
                    possible_paths.push(
                        std::path::PathBuf::from(local)
                            .join("Programs")
                            .join(folder_name)
                            .join("Antigravity.exe"),
                    );
                }
            }

            // System installation location
            possible_paths.push(
                std::path::PathBuf::from(&program_files)
                    .join(folder_name)
                    .join(format!("{}.exe", folder_name)),
            );

            // 32-bit compatibility location
            possible_paths.push(
                std::path::PathBuf::from(&program_files_x86)
                    .join(folder_name)
                    .join(format!("{}.exe", folder_name)),
            );

            // Return the first existing path
            for path in possible_paths {
                if path.exists() {
                    return Some(path);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        for folder_name in folder_names {
            let exe_name = if *folder_name == "Antigravity IDE" {
                "antigravity-ide"
            } else {
                "antigravity"
            };

            let possible_paths = vec![
                std::path::PathBuf::from(format!("/usr/bin/{}", exe_name)),
                std::path::PathBuf::from(format!("/opt/{}/{}", folder_name, exe_name)),
                std::path::PathBuf::from(format!("/usr/share/{}/{}", folder_name, exe_name)),
            ];

            // User local installation
            if let Some(home) = dirs::home_dir() {
                let user_local = home.join(format!(".local/bin/{}", exe_name));
                if user_local.exists() {
                    return Some(user_local);
                }
            }

            for path in possible_paths {
                if path.exists() {
                    return Some(path);
                }
            }
        }
    }

    None
}

/// Get:  Antigravity CLI (agy) 的安装/可执行文件路径
pub fn get_antigravity_cli_executable_path() -> Option<std::path::PathBuf> {
    // 1. 优先从config查询
    if let Ok(config) = crate::modules::config::load_app_config() {
        if let Some(ref p) = config.antigravity_cli_executable {
            let path = std::path::PathBuf::from(p);
            if path.exists() {
                return Some(path);
            }
        }
    }

    // 2. check标准user本地目录 (Windows: %LOCALAPPDATA%\agy\bin\agy.exe 或 ~/.local/bin/agy)
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_appdata) = std::env::var("LOCALAPPDATA") {
            let path = std::path::PathBuf::from(local_appdata)
                .join("agy")
                .join("bin")
                .join("agy.exe");
            if path.exists() {
                return Some(path);
            }
        }
    }

    if let Some(home) = dirs::home_dir() {
        let local_bin = home.join(".local").join("bin");
        let path = if cfg!(target_os = "windows") {
            local_bin.join("agy.exe")
        } else {
            local_bin.join("agy")
        };
        if path.exists() {
            return Some(path);
        }
    }

    // 3. 在系统环境变量 PATH 中查找
    let cmd = if cfg!(target_os = "windows") {
        "agy.exe"
    } else {
        "agy"
    };
    if let Ok(path_var) = std::env::var("PATH") {
        for p in std::env::split_paths(&path_var) {
            let p_cmd = p.join(cmd);
            if p_cmd.exists() {
                return Some(p_cmd);
            }
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Antigravity Memory & Working Set Optimization Engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessMemoryDetail {
    pub pid: u32,
    pub name: String,
    pub process_type: String,
    pub memory_before_mb: f64,
    pub memory_after_mb: f64,
    pub freed_mb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntigravityMemorySummary {
    pub total_processes: usize,
    pub total_memory_mb: f64,
    pub ide_memory_mb: f64,
    pub cli_memory_mb: f64,
    pub sidecar_memory_mb: f64,
    pub other_memory_mb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AntigravityMemoryPurgeResult {
    pub success: bool,
    pub total_processes_trimmed: usize,
    pub zombie_processes_killed: usize,
    pub memory_before_mb: f64,
    pub memory_after_mb: f64,
    pub memory_freed_mb: f64,
    pub details: Vec<ProcessMemoryDetail>,
    pub message: String,
}

fn classify_antigravity_process(name_lower: &str, cmd_lower: &str) -> &'static str {
    if cmd_lower.contains("sidecar_sdk")
        || cmd_lower.contains("device-hub")
        || cmd_lower.contains("compose-preview")
    {
        "Sidecar Plugin"
    } else if name_lower.contains("agy") || cmd_lower.contains("agy.exe") || cmd_lower.contains("--hub") {
        "AGY CLI Hub"
    } else if cmd_lower.contains("--type=renderer") {
        "IDE Renderer"
    } else if cmd_lower.contains("--type=gpu-process") {
        "GPU Process"
    } else if cmd_lower.contains("extensionhost") {
        "Extension Host"
    } else if cmd_lower.contains("--type=utility") {
        "Utility Service"
    } else if name_lower.contains("antigravity ide") || cmd_lower.contains("antigravity ide") {
        "Antigravity IDE"
    } else if name_lower.contains("antigravity") || cmd_lower.contains("antigravity") {
        "Antigravity Core"
    } else {
        "Background Task"
    }
}

/// Retrieve current live memory footprint of all Antigravity processes
pub fn get_antigravity_memory_summary() -> AntigravityMemorySummary {
    let mut system = System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let current_pid = std::process::id();

    let mut total_processes = 0;
    let mut total_memory_bytes = 0u64;
    let mut ide_memory_bytes = 0u64;
    let mut cli_memory_bytes = 0u64;
    let mut sidecar_memory_bytes = 0u64;
    let mut other_memory_bytes = 0u64;

    for (pid, process) in system.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 == current_pid {
            continue;
        }

        let name = process.name().to_string_lossy();
        let name_lower = name.to_lowercase();
        let cmd_lower = process
            .cmd()
            .iter()
            .map(|s| s.to_string_lossy().to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");

        let is_target = name_lower.contains("antigravity")
            || name_lower.contains("agy")
            || cmd_lower.contains("antigravity")
            || cmd_lower.contains("agy.exe")
            || cmd_lower.contains("sidecar_sdk");

        if !is_target {
            continue;
        }

        total_processes += 1;
        let mem = process.memory();
        total_memory_bytes += mem;

        let p_type = classify_antigravity_process(&name_lower, &cmd_lower);
        match p_type {
            "Sidecar Plugin" => sidecar_memory_bytes += mem,
            "AGY CLI Hub" => cli_memory_bytes += mem,
            "IDE Renderer" | "Antigravity IDE" | "Extension Host" => ide_memory_bytes += mem,
            _ => other_memory_bytes += mem,
        }
    }

    AntigravityMemorySummary {
        total_processes,
        total_memory_mb: ((total_memory_bytes as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0,
        ide_memory_mb: ((ide_memory_bytes as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0,
        cli_memory_mb: ((cli_memory_bytes as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0,
        sidecar_memory_mb: ((sidecar_memory_bytes as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0,
        other_memory_mb: ((other_memory_bytes as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0,
    }
}

/// Trims physical working set for all Antigravity processes & reaps orphaned zombie sidecars
pub fn purge_antigravity_memory() -> AntigravityMemoryPurgeResult {
    let mut system = System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All);
    let current_pid = std::process::id();

    let mut target_pids: Vec<(u32, String, String, u64)> = Vec::new();
    let mut zombie_pids: Vec<u32> = Vec::new();

    for (pid, process) in system.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 == current_pid {
            continue;
        }

        let name = process.name().to_string_lossy().to_string();
        let name_lower = name.to_lowercase();
        let cmd_lower = process
            .cmd()
            .iter()
            .map(|s| s.to_string_lossy().to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");

        let is_target = name_lower.contains("antigravity")
            || name_lower.contains("agy")
            || cmd_lower.contains("antigravity")
            || cmd_lower.contains("agy.exe")
            || cmd_lower.contains("sidecar_sdk");

        if !is_target {
            continue;
        }

        let p_type = classify_antigravity_process(&name_lower, &cmd_lower).to_string();

        // Detect orphaned zombie sidecar: sidecar whose parent process no longer exists
        if p_type == "Sidecar Plugin" {
            if let Some(parent) = process.parent() {
                if system.process(parent).is_none() {
                    zombie_pids.push(pid_u32);
                }
            }
        }

        target_pids.push((pid_u32, name, p_type, process.memory()));
    }

    if target_pids.is_empty() {
        return AntigravityMemoryPurgeResult {
            success: true,
            total_processes_trimmed: 0,
            zombie_processes_killed: 0,
            memory_before_mb: 0.0,
            memory_after_mb: 0.0,
            memory_freed_mb: 0.0,
            details: Vec::new(),
            message: "No Antigravity processes currently active to trim.".to_string(),
        };
    }

    let memory_before_bytes: u64 = target_pids.iter().map(|(_, _, _, m)| *m).sum();
    let mut zombie_killed_count = 0;

    // Reap zombie sidecars
    for zpid in &zombie_pids {
        if let Some(proc) = system.process(sysinfo::Pid::from_u32(*zpid)) {
            let _ = proc.kill();
            zombie_killed_count += 1;
        }
    }

    let mut trimmed_count = 0;

    #[cfg(target_os = "windows")]
    {
        for (pid, _, _, _) in &target_pids {
            if win_mem::trim_process_working_set(*pid) {
                trimmed_count += 1;
            }
        }
    }

    // Refresh system processes to accurately measure memory after trimming
    let mut refreshed_system = System::new();
    refreshed_system.refresh_processes(sysinfo::ProcessesToUpdate::All);

    let mut details = Vec::new();
    let mut memory_after_bytes: u64 = 0;

    for (pid, name, p_type, before_mem) in target_pids {
        let after_mem = refreshed_system
            .process(sysinfo::Pid::from_u32(pid))
            .map(|p| p.memory())
            .unwrap_or(0);
        memory_after_bytes += after_mem;

        let before_mb = (before_mem as f64) / (1024.0 * 1024.0);
        let after_mb = (after_mem as f64) / (1024.0 * 1024.0);
        let freed_mb = (before_mb - after_mb).max(0.0);

        details.push(ProcessMemoryDetail {
            pid,
            name,
            process_type: p_type,
            memory_before_mb: (before_mb * 10.0).round() / 10.0,
            memory_after_mb: (after_mb * 10.0).round() / 10.0,
            freed_mb: (freed_mb * 10.0).round() / 10.0,
        });
    }

    let mem_before_mb = (memory_before_bytes as f64) / (1024.0 * 1024.0);
    let mem_after_mb = (memory_after_bytes as f64) / (1024.0 * 1024.0);
    let freed_mb = (mem_before_mb - mem_after_mb).max(0.0);

    let message = format!(
        "Successfully optimized {} processes. Freed {:.1} MB of RAM ({} zombies reaped).",
        trimmed_count,
        freed_mb,
        zombie_killed_count
    );

    AntigravityMemoryPurgeResult {
        success: true,
        total_processes_trimmed: trimmed_count,
        zombie_processes_killed: zombie_killed_count,
        memory_before_mb: (mem_before_mb * 10.0).round() / 10.0,
        memory_after_mb: (mem_after_mb * 10.0).round() / 10.0,
        memory_freed_mb: (freed_mb * 10.0).round() / 10.0,
        details,
        message,
    }
}
