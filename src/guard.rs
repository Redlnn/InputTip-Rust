use std::mem::size_of;
use windows::Win32::Foundation::{CloseHandle, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, GUITHREADINFO, GWL_STYLE, GetClientRect, GetClipCursor,
    GetCursorInfo, GetSystemMetrics, GetWindowLongW, GetWindowRect, IsZoomed,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WS_THICKFRAME,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;

/// Scans running process names using `TH32CS_SNAPPROCESS` WITHOUT opening any process handle (`OpenProcess`).
/// Completely safe alongside kernel anti-cheats (`ObRegisterCallbacks` is never triggered).
pub fn detect_running_anticheat(anticheat_list: &[String]) -> Option<String> {
    if anticheat_list.is_empty() {
        return None;
    }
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

        let mut matched: Option<String> = None;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                if len > 0 {
                    let exe_lower = String::from_utf16_lossy(&entry.szExeFile[..len])
                        .to_ascii_lowercase();
                    if anticheat_list.iter().any(|ac| ac == &exe_lower) {
                        matched = Some(exe_lower);
                        break;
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

/// Detects exclusive Direct3D fullscreen, borderless fullscreen games, F11 fullscreen browsers,
/// and fullscreen video players, while NOT false-triggering on normal maximized desktop apps.
pub fn is_window_fullscreen(fg_hwnd: HWND, fg_class: &str) -> bool {
    if fg_hwnd.is_invalid() || fg_hwnd.0.is_null() {
        return false;
    }
    if matches!(
        fg_class,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    ) {
        return false;
    }

    unsafe {
        if let Ok(state) = SHQueryUserNotificationState()
            && state == QUNS_RUNNING_D3D_FULL_SCREEN
        {
            return true;
        }

        let mut wr = RECT::default();
        if GetWindowRect(fg_hwnd, &mut wr).is_err() {
            return false;
        }

        let hmon = MonitorFromWindow(fg_hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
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

        // Standard maximized desktop windows (e.g. Chrome/VS Code with auto-hide taskbar) have
        // IsZoomed == true AND WS_THICKFRAME != 0 (DWM overhangs monitor by 8px resize frame).
        // True fullscreen windows (borderless games, F11 browser, fullscreen video) either have
        // IsZoomed == false OR lack WS_THICKFRAME.
        let is_zoomed = IsZoomed(fg_hwnd).as_bool();
        let style = GetWindowLongW(fg_hwnd, GWL_STYLE) as u32;
        let has_thickframe = (style & WS_THICKFRAME.0) != 0;

        !is_zoomed || !has_thickframe
    }
}

/// Detects when the active window captures and locks the mouse pointer (e.g. Minecraft, CS2,
/// FPS/3D camera viewports, WebGL PointerLock), even in small windowed mode!
pub fn is_mouse_captured_or_locked(fg_hwnd: HWND, fg_class: &str, gti: &GUITHREADINFO) -> bool {
    if fg_hwnd.is_invalid() || fg_hwnd.0.is_null() {
        return false;
    }

    unsafe {
        // 1. Check Win32 ClipCursor confinement (used by CS2/SDL, Minecraft 1.13+ GLFW, Unity, Unreal,
        // DirectInput exclusive mode, and Chromium HTML5 requestPointerLock).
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

        // 2. Check cursor visibility + mouse capture / center-warping
        let mut ci = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_ok() {
            let cursor_hidden = (ci.flags.0 & CURSOR_SHOWING.0) == 0;
            if cursor_hidden {
                // 2a. Window actively holds SetCapture while hiding cursor (MMO/3D camera drag, LWJGL)
                if !gti.hwndCapture.is_invalid() && !gti.hwndCapture.0.is_null() {
                    return true;
                }

                // 2b. Known 3D / FPS game engine window classes hiding the mouse cursor (GLFW, LWJGL2, SDL, Unity, Unreal, Source)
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

                // 2c. Custom Win32/DX/OpenGL SetCursorPos center-warping games:
                // cursor is hidden, no Win32 text caret exists, not a standard desktop editor/IDE class
                // (avoids false positives from Windows "Hide pointer while typing" in Chrome/JetBrains/Qt),
                // and cursor is held near the client area center (±32px).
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
                ) || fg_class.starts_with("HwndWrapper[")
                    || fg_class.starts_with("WindowsForms10.")
                    || fg_class.starts_with("Qt");

                if !has_caret && !is_known_desktop_editor {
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
                            if dx <= 32 && dy <= 32 {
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
        // explorer.exe or svchost.exe is always running on Windows
        let hit = detect_running_anticheat(&[
            "__nonexistent_ac_12345__.exe".to_string(),
            "svchost.exe".to_string(),
        ]);
        assert_eq!(hit.as_deref(), Some("svchost.exe"));

        let miss = detect_running_anticheat(&["__nonexistent_ac_12345__.exe".to_string()]);
        assert!(miss.is_none());
    }

    #[test]
    fn legacy_config_backfills_new_guard_defaults() {
        let old_toml = r#"
            enabled = true
            scale = 0.96
            opacity = 0.47
            blacklist_processes = ["cs2.exe"]
        "#;
        let cfg: AppConfig = toml::from_str(old_toml).expect("parse legacy config");
        assert!(cfg.stop_on_anticheat);
        assert!(!cfg.exit_on_anticheat);
        assert!(cfg.pause_on_fullscreen);
        assert!(cfg.pause_on_mouse_lock);
        assert!(cfg.anticheat_processes.contains(&"sguard64.exe".to_string()));
        assert!(cfg.anticheat_processes.contains(&"easyanticheat_eos.exe".to_string()));
        assert!(cfg.anticheat_processes.contains(&"beservice.exe".to_string()));
        assert!(cfg.anticheat_processes.contains(&"vgc.exe".to_string()));
    }
}
