pub use crate::config::WM_APP_TRAY_ICON;

use crate::config::{
    ARG_FROM_DAEMON, AppConfig, BadgeTheme, SETTINGS_MUTEX_NAME, focus_existing_settings_window,
    is_single_instance_running, settings_exe_path,
};
use std::borrow::Cow;
use std::env;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HICON, IDI_APPLICATION, LoadIconW,
    MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, PostMessageW,
    RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, WM_NULL,
};
use windows::core::{PCWSTR, w};

pub const CMD_OPEN_SETTINGS: usize = 1001;
pub const CMD_PREVIEW_BADGE: usize = 1002;
pub const CMD_TOGGLE_ENABLED: usize = 1003;
pub const CMD_THEME_FLUENT: usize = 1004;
pub const CMD_THEME_WIN8: usize = 1005;
pub const CMD_OPEN_CONFIG_DIR: usize = 1006;
pub const CMD_THEME_MACOS: usize = 1007;
pub const CMD_EXIT: usize = 1009;

pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    pub msg_taskbar_created: u32,
    added: bool,
    last_tip: String,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, enabled: bool, anticheat_hit: Option<&str>) -> Self {
        let icon = unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            // Win32 MAKEINTRESOURCEW(1): loads resource ID 1 embedded by build.rs via rc/windres.
            #[allow(clippy::manual_dangling_ptr)]
            let res_id = PCWSTR(1usize as *const u16);
            LoadIconW(Some(hinst.into()), res_id)
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))
                .unwrap_or_default()
        };
        let msg_taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let mut tray = Self {
            hwnd,
            icon,
            msg_taskbar_created,
            added: false,
            last_tip: String::new(),
        };
        tray.add_or_update(true, enabled, anticheat_hit);
        tray
    }

    pub fn is_added(&self) -> bool {
        self.added
    }

    /// Adds or updates the tray icon, returning `true` when the icon is confirmed registered.
    /// If early boot `NIM_ADD` fails (Explorer shell not yet ready), keeps `added = false` and
    /// does NOT cache `last_tip` so subsequent retries recover the tray icon cleanly.
    pub fn add_or_update(
        &mut self,
        force_add: bool,
        enabled: bool,
        anticheat_hit: Option<&str>,
    ) -> bool {
        let tip: Cow<'static, str> = if !enabled {
            Cow::Borrowed("ImeCue · 光标输入法状态提示 (已暂停)")
        } else if let Some(ac) = anticheat_hit {
            Cow::Owned(format!("ImeCue · 自动暂停中 ({ac})"))
        } else {
            Cow::Borrowed("ImeCue · 光标输入法状态提示 (运行中)")
        };

        if !force_add && self.added && self.last_tip == tip.as_ref() {
            return true;
        }

        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY_ICON,
            hIcon: self.icon,
            ..Default::default()
        };
        for (i, ch) in tip.encode_utf16().take(nid.szTip.len() - 1).enumerate() {
            nid.szTip[i] = ch;
        }

        let need_add = force_add || !self.added;
        let ok = if need_add {
            unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() }
        } else if unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() } {
            true
        } else {
            // Taskbar may have restarted without delivering TaskbarCreated yet: fall back to NIM_ADD.
            unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() }
        };

        if ok {
            self.added = true;
            self.last_tip.clear();
            self.last_tip.push_str(&tip);
        } else if need_add {
            self.added = false;
        }
        self.added
    }
}

pub fn show_tray_context_menu(hwnd: HWND, cfg: &AppConfig, anticheat_hit: Option<&str>) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        let is_auto_paused = cfg.enabled && anticheat_hit.is_some();

        // Top non-clickable status banner when auto-paused by anti-cheat
        if let Some(ac) = anticheat_hit.filter(|_| cfg.enabled) {
            let banner = format!("自动暂停中 ({ac})");
            let banner_wide: Vec<u16> = banner.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = AppendMenuW(
                menu,
                MF_STRING | MF_DISABLED | MF_GRAYED,
                0,
                PCWSTR(banner_wide.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }

        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_SETTINGS, w!("打开设置面板..."));
        let _ = SetMenuDefaultItem(menu, CMD_OPEN_SETTINGS as u32, 0);
        let _ = AppendMenuW(menu, MF_STRING, CMD_PREVIEW_BADGE, w!("测试弹出状态提示"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        // Synchronized Enable / Pause toggle (disabled automatically while auto-paused!)
        let toggle_label = if cfg.enabled {
            w!("暂停状态提示")
        } else {
            w!("启用状态提示")
        };
        let toggle_flags = if is_auto_paused {
            MF_STRING | MF_DISABLED | MF_GRAYED
        } else {
            MF_STRING
        };
        let _ = AppendMenuW(menu, toggle_flags, CMD_TOGGLE_ENABLED, toggle_label);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let fluent_flag = if cfg.theme == BadgeTheme::FluentCapsule {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let macos_flag = if cfg.theme == BadgeTheme::MacOsPill {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let win8_flag = if cfg.theme == BadgeTheme::Win8Classic {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let _ = AppendMenuW(
            menu,
            fluent_flag,
            CMD_THEME_FLUENT,
            w!("预设 · Fluent 现代圆角"),
        );
        let _ = AppendMenuW(
            menu,
            macos_flag,
            CMD_THEME_MACOS,
            w!("预设 · macOS 灵动胶囊"),
        );
        let _ = AppendMenuW(menu, win8_flag, CMD_THEME_WIN8, w!("预设 · Win8 经典方块"));

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_OPEN_CONFIG_DIR,
            w!("打开配置文件位置"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, w!("退出 ImeCue"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if !self.added {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }
}

static SETTINGS_CHILD: Mutex<Option<Child>> = Mutex::new(None);

pub fn spawn_settings_subprocess() {
    if focus_existing_settings_window() {
        return;
    }

    let Ok(mut slot) = SETTINGS_CHILD.lock() else {
        return;
    };
    if let Some(child) = slot.as_mut() {
        match child.try_wait() {
            // Previous settings process is still booting/running: focus if ready and never spawn a 2nd one.
            Ok(None) => {
                let _ = focus_existing_settings_window();
                return;
            }
            Ok(Some(_)) | Err(_) => {
                *slot = None;
            }
        }
    }

    if is_single_instance_running(SETTINGS_MUTEX_NAME) {
        let _ = focus_existing_settings_window();
        return;
    }

    if let Some(exe) = settings_exe_path()
        && let Ok(child) = Command::new(exe).arg(ARG_FROM_DAEMON).spawn()
    {
        *slot = Some(child);
    }
}

fn system_explorer_path() -> PathBuf {
    env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(|root| PathBuf::from(root).join("explorer.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("explorer.exe"))
}

pub fn open_config_location() {
    let path = AppConfig::config_path();
    if !path.exists() {
        // `AppConfig::load()` creates and saves default `config.toml` when absent.
        let _ = AppConfig::load();
    }
    // Use absolute `%SystemRoot%\explorer.exe` + `raw_arg` quoting so paths containing spaces
    // or commas reliably highlight `config.toml` in File Explorer.
    let _ = Command::new(system_explorer_path())
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
}
