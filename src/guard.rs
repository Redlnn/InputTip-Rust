use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenUIAccess};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{EnumDeviceDrivers, GetDeviceDriverBaseNameW};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSOR_SUPPRESSED, CURSORINFO, GUITHREADINFO, GWL_STYLE, GetClientRect,
    GetClipCursor, GetCursorInfo, GetSystemMetrics, GetWindowLongW, GetWindowRect, IsZoomed,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SPI_GETMOUSEVANISH, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW, WS_THICKFRAME,
};
use windows::core::PCWSTR;

/// Cached flag set once if `EnumDeviceDrivers` returns all-NULL image bases
/// (Win11 24H2+ non-admin restriction) so subsequent scans short-circuit in O(1).
static PSAPI_DRIVERS_BLOCKED: AtomicBool = AtomicBool::new(false);

/// Precompiled zero-allocation anti-cheat lookup table rebuilt only on config load/reload.
#[derive(Debug, Default, Clone)]
pub struct CompiledAnticheatList {
    processes: HashSet<String>,
    scm_services: Vec<(String, Vec<u16>)>,
    drivers: HashSet<String>,
}

impl CompiledAnticheatList {
    pub fn from_list(anticheat_list: &[String]) -> Self {
        let mut processes = HashSet::new();
        let mut scm_services = Vec::new();
        let mut drivers = HashSet::new();

        for item in anticheat_list {
            let trimmed = item.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if let Some(stem) = lower.strip_suffix(".sys") {
                if !stem.is_empty() && drivers.insert(lower.clone()) {
                    let wide: Vec<u16> = stem.encode_utf16().chain(std::iter::once(0)).collect();
                    scm_services.push((lower, wide));
                }
            } else {
                processes.insert(lower);
            }
        }

        Self {
            processes,
            scm_services,
            drivers,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.processes.is_empty() && self.drivers.is_empty()
    }

    /// Scans running anti-cheat processes and game-loaded kernel drivers (`.sys`) using only
    /// read-only, zero-intrusion APIs (`TH32CS_SNAPPROCESS`, `SC_MANAGER_CONNECT` +
    /// `SERVICE_QUERY_STATUS`, and opportunistic `EnumDeviceDrivers`).
    ///
    /// Never calls `OpenProcess` or `CreateFileW` on any game or anti-cheat handle.
    pub fn detect_running(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        if !self.processes.is_empty()
            && let Some(hit) = detect_running_process(&self.processes)
        {
            return Some(hit);
        }
        if !self.drivers.is_empty()
            && let Some(hit) = detect_running_kernel_driver(&self.scm_services, &self.drivers)
        {
            return Some(hit);
        }
        None
    }
}

/// Convenience wrapper for one-off anti-cheat detection (daemon hot path uses `CompiledAnticheatList`).
pub fn detect_running_anticheat(anticheat_list: &[String]) -> Option<String> {
    CompiledAnticheatList::from_list(anticheat_list).detect_running()
}

/// Lowercases an ASCII UTF-16 filename into a stack buffer with zero heap allocations.
/// Returns `None` if the filename contains non-ASCII units or exceeds the stack buffer.
#[inline]
fn utf16_ascii_lower_stack<'a>(wide: &[u16], buf: &'a mut [u8; 260]) -> Option<&'a str> {
    if wide.len() > buf.len() {
        return None;
    }
    for (i, &u) in wide.iter().enumerate() {
        if u > 0x7F {
            return None;
        }
        buf[i] = (u as u8).to_ascii_lowercase();
    }
    std::str::from_utf8(&buf[..wide.len()]).ok()
}

fn detect_running_process(process_set: &HashSet<String>) -> Option<String> {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return None;
        };
        if snap.is_invalid() {
            return None;
        }

        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut stack_buf = [0u8; 260];
        let mut matched: Option<String> = None;

        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                if len > 0 {
                    let wide = &entry.szExeFile[..len];
                    if let Some(lower) = utf16_ascii_lower_stack(wide, &mut stack_buf) {
                        if process_set.contains(lower) {
                            matched = Some(lower.to_string());
                            break;
                        }
                    } else {
                        let lower = String::from_utf16_lossy(wide).to_ascii_lowercase();
                        if process_set.contains(&lower) {
                            matched = Some(lower);
                            break;
                        }
                    }
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }

        let _ = CloseHandle(snap);
        matched
    }
}

fn detect_running_kernel_driver(
    scm_services: &[(String, Vec<u16>)],
    driver_set: &HashSet<String>,
) -> Option<String> {
    // Layer 1: Read-only Service Control Manager check (works non-admin on Win10 & Win11 24H2+)
    if let Some(hit) = detect_running_driver_via_scm(scm_services) {
        return Some(hit);
    }
    // Layer 2: Opportunistic EnumDeviceDrivers fallback (catches renamed service names where allowed)
    detect_running_driver_via_psapi(driver_set)
}

fn detect_running_driver_via_scm(scm_services: &[(String, Vec<u16>)]) -> Option<String> {
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else {
            return None;
        };
        if scm.is_invalid() {
            return None;
        }

        let mut matched: Option<String> = None;
        for (drv_name, wide_stem) in scm_services {
            if let Ok(svc) = OpenServiceW(scm, PCWSTR(wide_stem.as_ptr()), SERVICE_QUERY_STATUS)
                && !svc.is_invalid()
            {
                let mut status = SERVICE_STATUS::default();
                let ok = QueryServiceStatus(svc, &mut status).is_ok();
                let _ = CloseServiceHandle(svc);
                if ok
                    && (status.dwCurrentState == SERVICE_RUNNING
                        || status.dwCurrentState == SERVICE_START_PENDING)
                {
                    matched = Some(drv_name.clone());
                    break;
                }
            }
        }

        let _ = CloseServiceHandle(scm);
        matched
    }
}

fn detect_running_driver_via_psapi(driver_set: &HashSet<String>) -> Option<String> {
    if PSAPI_DRIVERS_BLOCKED.load(Ordering::Relaxed) {
        return None;
    }
    unsafe {
        let mut stack_drivers = [null_mut::<c_void>(); 512];
        let mut heap_drivers: Vec<*mut c_void> = Vec::new();
        let mut needed: u32 = 0;
        let cb = (stack_drivers.len() * size_of::<*mut c_void>()) as u32;
        if EnumDeviceDrivers(stack_drivers.as_mut_ptr(), cb, &mut needed).is_err() {
            return None;
        }

        let total = (needed as usize) / size_of::<*mut c_void>();
        let slice: &[*mut c_void] = if total > stack_drivers.len() && total <= 8192 {
            heap_drivers.resize(total, null_mut());
            let cb2 = (heap_drivers.len() * size_of::<*mut c_void>()) as u32;
            if EnumDeviceDrivers(heap_drivers.as_mut_ptr(), cb2, &mut needed).is_err() {
                return None;
            }
            let count = ((needed as usize) / size_of::<*mut c_void>()).min(heap_drivers.len());
            &heap_drivers[..count]
        } else {
            let count = total.min(stack_drivers.len());
            &stack_drivers[..count]
        };

        let mut saw_non_null = false;
        let mut name_buf = [0u16; 260];
        let mut ascii_buf = [0u8; 260];
        for &addr in slice {
            if addr.is_null() {
                continue;
            }
            saw_non_null = true;
            let len = GetDeviceDriverBaseNameW(addr, &mut name_buf);
            if len > 0 {
                let wide = &name_buf[..len as usize];
                if let Some(lower) = utf16_ascii_lower_stack(wide, &mut ascii_buf) {
                    if driver_set.contains(lower) {
                        return Some(lower.to_string());
                    }
                } else {
                    let lower = String::from_utf16_lossy(wide).to_ascii_lowercase();
                    if driver_set.contains(&lower) {
                        return Some(lower);
                    }
                }
            }
        }

        if !slice.is_empty() && !saw_non_null {
            // Win11 24H2+ zeroes all driver addresses for non-admin callers; skip future retries.
            PSAPI_DRIVERS_BLOCKED.store(true, Ordering::Relaxed);
        }
        None
    }
}

/// Returns `true` when the active process is a dedicated Windows Shell Search / Start Menu /
/// Action Center flyout host (excluding `explorer.exe` so regular File Explorer and Desktop
/// clicks do not trigger search-flyout retries or Chromium child-window scans).
pub fn is_shell_search_host_process(process_name: &str) -> bool {
    matches!(
        process_name,
        "searchhost.exe"
            | "searchapp.exe"
            | "searchui.exe"
            | "startmenuexperiencehost.exe"
            | "shellexperiencehost.exe"
    )
}

/// Returns `true` when Windows Shell host processes own the active window (Taskbar,
/// Start Menu, Windows Search, Action Center). These borderless XAML `CoreWindow` hosts
/// must never be mistaken for fullscreen games/videos.
pub fn is_windows_shell_ui_process(process_name: &str) -> bool {
    process_name == "explorer.exe" || is_shell_search_host_process(process_name)
}

/// Returns `true` when the active foreground window belongs to Windows Taskbar Search,
/// Start Menu, or an immersive Shell flyout band (`ZBID_IMMERSIVE_*` / `Shell_TrayWnd`)
/// whose Z-order sits above non-`uiAccess` `HWND_TOPMOST` windows on Windows 10/11.
///
/// Regular File Explorer windows (`explorer.exe` / `CabinetWClass`, desktop rename) return
/// `false` so they keep working normally without code signing or `uiAccess`.
pub fn is_elevated_shell_search_surface(process_name: &str, fg_class: &str) -> bool {
    is_shell_search_host_process(process_name)
        || (process_name == "explorer.exe"
            && matches!(fg_class, "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"))
}

/// Returns `true` if the current process token actually holds Windows `TokenUIAccess`
/// (granted only to signed `uiAccess="true"` binaries launched from a trusted location such
/// as `Program Files`). Cached once per process lifetime.
pub fn has_process_ui_access() -> bool {
    static UI_ACCESS: OnceLock<bool> = OnceLock::new();
    *UI_ACCESS.get_or_init(|| unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut ui_access: u32 = 0;
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenUIAccess,
            Some(&mut ui_access as *mut u32 as *mut c_void),
            size_of::<u32>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && ui_access != 0
    })
}

/// Returns `true` when Windows is suppressing the mouse cursor because the user is
/// currently interacting via touch or pen (`CURSOR_SUPPRESSED`, 0x00000002).
pub fn is_cursor_suppressed_by_touch() -> bool {
    unsafe {
        let mut ci = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        GetCursorInfo(&mut ci).is_ok() && (ci.flags.0 & CURSOR_SUPPRESSED.0) != 0
    }
}

/// Returns `true` only when the cursor was explicitly hidden by software (e.g. `ShowCursor(FALSE)`
/// in a 3D/FPS game), and NOT when Windows merely suppressed it for touch/pen input.
#[inline]
pub(crate) fn is_cursor_programmatically_hidden(cursor_flags: u32) -> bool {
    (cursor_flags & (CURSOR_SHOWING.0 | CURSOR_SUPPRESSED.0)) == 0
}

fn is_mouse_vanish_enabled() -> bool {
    let mut vanish: i32 = 0;
    unsafe {
        SystemParametersInfoW(
            SPI_GETMOUSEVANISH,
            0,
            Some(&mut vanish as *mut i32 as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && vanish != 0
    }
}

/// Evaluates whether a window's geometry + style + D3D notification state indicates fullscreen.
/// Requires `covers_monitor == true` FIRST so a fullscreen D3D app on one monitor never silences
/// normal desktop apps focused on a secondary monitor.
#[inline]
pub(crate) fn evaluate_fullscreen_state(
    covers_monitor: bool,
    quns_d3d_fullscreen: bool,
    is_zoomed: bool,
    has_thickframe: bool,
) -> bool {
    if !covers_monitor {
        return false;
    }
    quns_d3d_fullscreen || !is_zoomed || !has_thickframe
}

/// Detects exclusive Direct3D fullscreen, borderless fullscreen games, F11 fullscreen browsers,
/// and fullscreen video players, while NOT false-triggering on normal maximized desktop apps,
/// secondary-monitor apps, or Windows Shell flyouts (Start Menu, Taskbar Search, Action Center).
pub fn is_window_fullscreen(fg_hwnd: HWND, fg_class: &str, process_name: &str) -> bool {
    if fg_hwnd.is_invalid() || fg_hwnd.0.is_null() {
        return false;
    }
    if matches!(
        fg_class,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) || is_windows_shell_ui_process(process_name)
    {
        return false;
    }

    let mut wr = RECT::default();
    if unsafe { GetWindowRect(fg_hwnd, &mut wr) }.is_err() {
        return false;
    }

    let hmon = unsafe { MonitorFromWindow(fg_hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
        return false;
    }
    let mon = mi.rcMonitor;

    let covers_monitor = wr.left <= mon.left
        && wr.top <= mon.top
        && wr.right >= mon.right
        && wr.bottom >= mon.bottom;
    if !covers_monitor {
        return false;
    }

    let quns_d3d = unsafe { SHQueryUserNotificationState() }
        .map(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN)
        .unwrap_or(false);
    let is_zoomed = unsafe { IsZoomed(fg_hwnd).as_bool() };
    let style = unsafe { GetWindowLongW(fg_hwnd, GWL_STYLE) as u32 };
    let has_thickframe = (style & WS_THICKFRAME.0) != 0;

    evaluate_fullscreen_state(covers_monitor, quns_d3d, is_zoomed, has_thickframe)
}

/// Detects when the active window captures and locks the mouse pointer (e.g. Minecraft, CS2,
/// FPS/3D camera viewports, WebGL PointerLock), even in small windowed mode!
pub fn is_mouse_captured_or_locked(fg_hwnd: HWND, fg_class: &str, gti: &GUITHREADINFO) -> bool {
    if fg_hwnd.is_invalid() || fg_hwnd.0.is_null() {
        return false;
    }

    unsafe {
        let mut clip = RECT::default();
        if GetClipCursor(&mut clip).is_ok() {
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            if vw > 0 && vh > 0 {
                let clip_w = clip.right - clip.left;
                let clip_h = clip.bottom - clip.top;
                let is_unclipped = clip.left <= vx + 2
                    && clip.top <= vy + 2
                    && clip_w >= vw - 4
                    && clip_h >= vh - 4;
                if !is_unclipped {
                    return true;
                }
            }
        }

        let mut ci = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_ok() {
            let cursor_hidden = is_cursor_programmatically_hidden(ci.flags.0);
            if cursor_hidden {
                if !gti.hwndCapture.is_invalid() && !gti.hwndCapture.0.is_null() {
                    return true;
                }

                let is_game_engine_cls = matches!(
                    fg_class,
                    "LWJGL"
                        | "GLFW30"
                        | "SDL_app"
                        | "UnityWndClass"
                        | "UnrealWindow"
                        | "Valve001"
                        | "CryENGINE"
                );
                if is_game_engine_cls {
                    return true;
                }

                let has_caret = !gti.hwndCaret.is_invalid() && !gti.hwndCaret.0.is_null();
                let is_known_desktop_editor = matches!(
                    fg_class,
                    "Chrome_WidgetWin_1"
                        | "MozillaWindowClass"
                        | "SunAwtFrame"
                        | "Notepad"
                        | "WinUIDesktopWin32WindowClass"
                        | "ApplicationFrameWindow"
                        | "CASCADIA_HOSTING_WINDOW_CLASS"
                        | "ConsoleWindowClass"
                        | "Zed::Window"
                        | "OpusApp"
                        | "XLMAIN"
                        | "PPTFrameClass"
                        | "PX_WINDOW_CLASS"
                ) || fg_class.starts_with("HwndWrapper[")
                    || fg_class.starts_with("WindowsForms10.")
                    || fg_class.starts_with("Qt");

                if !has_caret && !is_known_desktop_editor {
                    // When Windows "Hide pointer while typing" (`SPI_GETMOUSEVANISH`) is active,
                    // ordinary desktop editors may hide the cursor at its last resting point;
                    // tighten the center-warp tolerance so only genuine FPS camera locks match.
                    let center_tol = if is_mouse_vanish_enabled() { 6 } else { 32 };
                    let mut cr = RECT::default();
                    if GetClientRect(fg_hwnd, &mut cr).is_ok()
                        && cr.right >= 160
                        && cr.bottom >= 120
                    {
                        let mut center = POINT {
                            x: cr.right / 2,
                            y: cr.bottom / 2,
                        };
                        if ClientToScreen(fg_hwnd, &mut center).as_bool() {
                            let dx = (ci.ptScreenPos.x - center.x).abs();
                            let dy = (ci.ptScreenPos.y - center.y).abs();
                            if dx <= center_tol && dy <= center_tol {
                                return true;
                            }
                        }
                    }
                }
            }
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn toolhelp_snapshot_detects_running_process_without_open_process() {
        let hit = detect_running_anticheat(&[
            "__nonexistent_ac_12345__.exe".to_string(),
            "svchost.exe".to_string(),
        ]);
        assert_eq!(hit.as_deref(), Some("svchost.exe"));

        let miss = detect_running_anticheat(&["__nonexistent_ac_12345__.exe".to_string()]);
        assert!(miss.is_none());
    }

    #[test]
    fn guard_config_defaults_enable_protections() {
        let partial_toml = r#"
            enabled = true
            opacity = 0.47
            blacklist_processes = ["demo_game.exe"]
        "#;
        let cfg: AppConfig = toml::from_str(partial_toml).expect("parse partial config");
        assert!(cfg.stop_on_anticheat);
        assert!(!cfg.exit_on_anticheat);
        assert!(cfg.pause_on_fullscreen);
        assert!(cfg.pause_on_mouse_lock);
        assert_eq!(cfg.blacklist_processes, vec!["demo_game.exe".to_string()]);
        assert_eq!(
            cfg.anticheat_processes,
            crate::config::default_anticheat_processes()
        );
        assert!(!cfg.anticheat_processes.is_empty());
    }

    #[test]
    fn compiled_list_splits_processes_and_drivers_and_handles_missing_drivers_gracefully() {
        let compiled = CompiledAnticheatList::from_list(&[
            "AlphaGuard.exe".to_string(),
            "SampleDrv.sys".to_string(),
            "BetaDrv.sys".to_string(),
            "demo_ac.exe".to_string(),
            "sampledrv.sys".to_string(), // duplicate deduped
        ]);
        assert!(compiled.processes.contains("alphaguard.exe"));
        assert!(compiled.processes.contains("demo_ac.exe"));
        assert_eq!(compiled.processes.len(), 2);
        assert!(compiled.drivers.contains("sampledrv.sys"));
        assert!(compiled.drivers.contains("betadrv.sys"));
        assert_eq!(compiled.scm_services.len(), 2);

        let mut buf = [0u8; 260];
        let wide: Vec<u16> = "SampleDrv.SYS".encode_utf16().collect();
        assert_eq!(
            utf16_ascii_lower_stack(&wide, &mut buf),
            Some("sampledrv.sys")
        );

        let hit = detect_running_anticheat(&["__nonexistent_driver_9981__.sys".to_string()]);
        assert!(hit.is_none());
    }

    #[test]
    fn touch_suppressed_cursor_is_not_treated_as_game_hidden_and_shell_hosts_exempt_from_fullscreen()
    {
        assert!(is_cursor_programmatically_hidden(0));
        assert!(!is_cursor_programmatically_hidden(CURSOR_SHOWING.0));
        assert!(!is_cursor_programmatically_hidden(CURSOR_SUPPRESSED.0));
        assert!(!is_cursor_programmatically_hidden(
            CURSOR_SHOWING.0 | CURSOR_SUPPRESSED.0
        ));

        assert!(is_windows_shell_ui_process("searchhost.exe"));
        assert!(is_windows_shell_ui_process("startmenuexperiencehost.exe"));
        assert!(is_windows_shell_ui_process("searchapp.exe"));
        assert!(is_windows_shell_ui_process("explorer.exe"));
        assert!(!is_windows_shell_ui_process("cs2.exe"));
        assert!(!is_windows_shell_ui_process("applicationframehost.exe"));

        // Elevated Shell search / Start Menu surfaces require uiAccess to render on top,
        // while ordinary File Explorer & desktop rename windows do NOT.
        assert!(is_elevated_shell_search_surface(
            "searchhost.exe",
            "Windows.UI.Core.CoreWindow"
        ));
        assert!(is_elevated_shell_search_surface(
            "startmenuexperiencehost.exe",
            "Windows.UI.Core.CoreWindow"
        ));
        assert!(is_elevated_shell_search_surface(
            "explorer.exe",
            "Shell_TrayWnd"
        ));
        assert!(is_elevated_shell_search_surface(
            "explorer.exe",
            "Shell_SecondaryTrayWnd"
        ));
        assert!(!is_elevated_shell_search_surface(
            "explorer.exe",
            "CabinetWClass"
        ));
        assert!(!is_elevated_shell_search_surface("explorer.exe", "Progman"));
        assert!(!is_elevated_shell_search_surface("notepad.exe", "Notepad"));

        // Multi-monitor: QUNS_RUNNING_D3D_FULL_SCREEN must NEVER silence a window on a secondary
        // monitor that does not cover its own monitor.
        assert!(!evaluate_fullscreen_state(false, true, false, false));
        assert!(evaluate_fullscreen_state(true, true, true, true));
        assert!(!evaluate_fullscreen_state(true, false, true, true));
        assert!(evaluate_fullscreen_state(true, false, true, false));
        assert!(evaluate_fullscreen_state(true, false, false, true));

        assert!(is_shell_search_host_process("searchhost.exe"));
        assert!(!is_shell_search_host_process("explorer.exe"));

        // Normal test runner process never holds TokenUIAccess
        assert!(!has_process_ui_access());
    }
}
