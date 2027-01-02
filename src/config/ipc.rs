use super::platform::query_pid_exe_basename;
use std::sync::OnceLock;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumWindows, FindWindowW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, RegisterWindowMessageW,
    SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow, WM_CLOSE,
};
use windows::core::{BOOL, PCWSTR, w};

// Centralized WM_APP message IDs across daemon modules (avoid accidental collisions).
pub const WM_APP_SNAPSHOT_READY: u32 = 0x8000 + 0x41;
pub const WM_APP_WIN_FOCUS_EVENT: u32 = 0x8000 + 0x42;
pub const WM_APP_TRAY_ICON: u32 = 0x8000 + 0x45;
pub const WM_APP_ANTICHEAT_RESULT: u32 = 0x8000 + 0x46;
pub const WM_APP_OVERLAY_WATCH: u32 = 0x8000 + 0x47;
pub const WM_APP_MOUSE_VSYNC: u32 = 0x8000 + 0x48;

pub const APP_USER_MODEL_ID: &str = "Redlnn.ImeCue";
pub const APP_USER_MODEL_ID_W: PCWSTR = w!("Redlnn.ImeCue");
pub const ARG_FROM_DAEMON: &str = "--from-daemon";
pub const ARG_AUTOSTART: &str = "--autostart";
pub const ARG_SILENT: &str = "--silent";
pub const ARG_EXIT: &str = "--exit";

pub const DAEMON_WINDOW_CLASS: PCWSTR = w!("ImeCueDaemonMsgWnd");
pub const SETTINGS_WINDOW_TITLE: &str = "ImeCue 设置";
pub const SETTINGS_MUTEX_NAME: PCWSTR = w!("Local\\ImeCueSettingsMutex_v1");
pub const DAEMON_MUTEX_NAME: PCWSTR = w!("Local\\ImeCueDaemonMutex_v1");

pub const DAEMON_EXE_NAME: &str = "ime-cue.exe";
pub const SETTINGS_EXE_NAME: &str = "ime-cue-settings.exe";

const DAEMON_TITLE_RUNNING: &str = "ImeCueDaemon";
const DAEMON_TITLE_PAUSED: &str = "ImeCueDaemon|PAUSED";
const DAEMON_TITLE_AC_PREFIX: &str = "ImeCueDaemon|AC:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonRuntimeState {
    NotRunning,
    Running,
    Paused,
    AutoPaused(String),
}

pub fn format_daemon_window_title(enabled: bool, anticheat_hit: Option<&str>) -> String {
    if !enabled {
        DAEMON_TITLE_PAUSED.to_string()
    } else if let Some(ac) = anticheat_hit {
        format!("{DAEMON_TITLE_AC_PREFIX}{ac}")
    } else {
        DAEMON_TITLE_RUNNING.to_string()
    }
}

pub fn parse_daemon_window_title(title: &str) -> DaemonRuntimeState {
    if title == DAEMON_TITLE_PAUSED {
        DaemonRuntimeState::Paused
    } else if let Some(ac) = title.strip_prefix(DAEMON_TITLE_AC_PREFIX) {
        DaemonRuntimeState::AutoPaused(ac.to_string())
    } else {
        DaemonRuntimeState::Running
    }
}

pub fn query_daemon_runtime_state() -> DaemonRuntimeState {
    let Some(hwnd) = find_daemon_window() else {
        return DaemonRuntimeState::NotRunning;
    };
    unsafe {
        let mut buf = [0u16; 160];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return DaemonRuntimeState::Running;
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        parse_daemon_window_title(&title)
    }
}

pub fn msg_reload_config() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WM_IMECUE_RELOAD_V1")) })
}

pub fn msg_preview_badge() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WM_IMECUE_PREVIEW_V1")) })
}

pub fn msg_exit_daemon() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WM_IMECUE_EXIT_V1")) })
}

pub fn msg_open_settings() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WM_IMECUE_OPEN_SETTINGS_V1")) })
}

pub fn notify_daemon_reload() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(DAEMON_WINDOW_CLASS, PCWSTR::null())
            && !hwnd.is_invalid()
        {
            let _ = PostMessageW(Some(hwnd), msg_reload_config(), WPARAM(0), LPARAM(0));
        }
    }
}

pub fn notify_daemon_exit() {
    unsafe {
        if let Ok(hwnd) = FindWindowW(DAEMON_WINDOW_CLASS, PCWSTR::null())
            && !hwnd.is_invalid()
        {
            let _ = PostMessageW(Some(hwnd), msg_exit_daemon(), WPARAM(0), LPARAM(0));
        }
    }
}

fn is_settings_process_hwnd(hwnd: HWND, require_current_pid: bool) -> bool {
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return false;
    }
    if require_current_pid {
        return pid == std::process::id();
    }
    query_pid_exe_basename(pid)
        .is_some_and(|exe| exe.eq_ignore_ascii_case(SETTINGS_EXE_NAME))
}

fn settings_window_title_utf16() -> &'static [u16] {
    static TITLE_W: OnceLock<Vec<u16>> = OnceLock::new();
    TITLE_W.get_or_init(|| SETTINGS_WINDOW_TITLE.encode_utf16().collect())
}

fn is_settings_window_title(hwnd: HWND) -> bool {
    let target = settings_window_title_utf16();
    let mut buf = [0u16; 128];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    len as usize == target.len() && buf[..target.len()] == *target
}

fn find_settings_window_inner(require_current_pid: bool) -> Option<HWND> {
    struct SearchState {
        require_current_pid: bool,
        found: isize,
    }

    // Only match visible (including minimized) top-level windows titled `SETTINGS_WINDOW_TITLE`
    // AND owned by `ime-cue-settings.exe` (or the current process) so we never match a hidden
    // framework host window or an unrelated process with the same title.
    unsafe extern "system" fn enum_find_visible_settings(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let state = &mut *(lparam.0 as *mut SearchState);
            if is_settings_window_title(hwnd)
                && is_settings_process_hwnd(hwnd, state.require_current_pid)
            {
                state.found = hwnd.0 as isize;
                return BOOL(0);
            }
            BOOL(1)
        }
    }

    let mut state = SearchState {
        require_current_pid,
        found: 0,
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_find_visible_settings),
            LPARAM(&mut state as *mut SearchState as isize),
        );
    }
    if state.found != 0 {
        Some(HWND(state.found as *mut std::ffi::c_void))
    } else {
        None
    }
}

pub fn find_settings_window() -> Option<HWND> {
    find_settings_window_inner(false)
}

pub fn find_current_process_settings_window() -> Option<HWND> {
    find_settings_window_inner(true)
}

pub fn focus_existing_settings_window() -> bool {
    let Some(hwnd) = find_settings_window() else {
        return false;
    };
    unsafe {
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
    true
}

pub fn focus_existing_settings_window_with_retry() -> bool {
    for i in 0..25 {
        if focus_existing_settings_window() {
            return true;
        }
        if i < 24 {
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
    }
    false
}

/// Asks the already-running daemon to open or focus the settings window so that
/// `ime-cue-settings.exe` is spawned as a direct child of the live daemon
/// (preserving parent-child process association in Task Manager and avoiding orphans).
pub fn notify_daemon_open_settings() -> bool {
    let Some(hwnd) = find_daemon_window() else {
        return false;
    };
    unsafe {
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        PostMessageW(Some(hwnd), msg_open_settings(), WPARAM(0), LPARAM(0)).is_ok()
    }
}

/// Sends `WM_CLOSE` ONLY to windows titled `SETTINGS_WINDOW_TITLE` whose owning executable is
/// verified to be `ime-cue-settings.exe`, preventing accidental closure of unrelated windows.
pub fn close_settings_window() {
    unsafe extern "system" fn enum_close_settings(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        if is_settings_window_title(hwnd) && is_settings_process_hwnd(hwnd, false) {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(enum_close_settings), LPARAM(0));
    }
}

pub fn find_daemon_window() -> Option<HWND> {
    unsafe {
        if let Ok(hwnd) = FindWindowW(DAEMON_WINDOW_CLASS, PCWSTR::null())
            && !hwnd.is_invalid()
        {
            return Some(hwnd);
        }
        None
    }
}
