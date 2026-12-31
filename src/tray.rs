use crate::config::{AppConfig, BadgeTheme};
use std::cell::RefCell;
use std::env;
use std::mem::size_of;
use std::process::Command;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HICON, IDI_APPLICATION, LoadIconW,
    MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
};
use windows::core::{PCWSTR, w};

pub const WM_APP_TRAY_ICON: u32 = 0x8000 + 0x45;

pub const CMD_OPEN_SETTINGS: usize = 1001;
pub const CMD_PREVIEW_BADGE: usize = 1002;
pub const CMD_TOGGLE_ENABLED: usize = 1003;
pub const CMD_THEME_FLUENT: usize = 1004;
pub const CMD_THEME_WIN8: usize = 1005;
pub const CMD_OPEN_CONFIG_DIR: usize = 1006;
pub const CMD_EXIT: usize = 1009;

pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    pub msg_taskbar_created: u32,
    last_tip: RefCell<String>,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, enabled: bool, anticheat_hit: Option<&str>) -> Self {
        let icon = unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            // Resource ID 1 embedded by build.rs via windres
            LoadIconW(Some(hinst.into()), PCWSTR(1usize as *const u16))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))
                .unwrap_or_default()
        };
        let msg_taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let tray = Self {
            hwnd,
            icon,
            msg_taskbar_created,
            last_tip: RefCell::new(String::new()),
        };
        tray.add_or_update(true, enabled, anticheat_hit);
        tray
    }

    pub fn add_or_update(&self, is_add: bool, enabled: bool, anticheat_hit: Option<&str>) {
        let tip = if !enabled {
            "InputTip · Win8 CJK 状态提示 (已暂停)".to_string()
        } else if let Some(ac) = anticheat_hit {
            format!("InputTip · 检测到反作弊 [{ac}] 已自动停止")
        } else {
            "InputTip · Win8 CJK 状态提示 (运行中)".to_string()
        };

        if !is_add && *self.last_tip.borrow() == tip {
            return;
        }
        *self.last_tip.borrow_mut() = tip.clone();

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
        unsafe {
            let _ = Shell_NotifyIconW(if is_add { NIM_ADD } else { NIM_MODIFY }, &nid);
        }
    }
}

pub fn show_tray_context_menu(hwnd: HWND, cfg: &AppConfig, anticheat_hit: Option<&str>) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };

        if let Some(ac) = anticheat_hit {
            let banner = format!("反作弊避让已停止 ({ac})");
            let banner_wide: Vec<u16> = banner.encode_utf16().chain(std::iter::once(0)).collect();
            let _ = AppendMenuW(
                menu,
                MF_STRING | MF_DISABLED | MF_GRAYED,
                0,
                PCWSTR(banner_wide.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        }

        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_OPEN_SETTINGS,
            w!("打开设置面板..."),
        );
        let _ = SetMenuDefaultItem(menu, CMD_OPEN_SETTINGS as u32, 0);
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_PREVIEW_BADGE,
            w!("测试弹出状态提示"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let enable_flag = if cfg.enabled {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let _ = AppendMenuW(
            menu,
            enable_flag,
            CMD_TOGGLE_ENABLED,
            w!("启用光标旁状态提示"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

        let fluent_flag = if cfg.theme == BadgeTheme::FluentCapsule {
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
            w!("主题 · Fluent 现代圆角"),
        );
        let _ = AppendMenuW(
            menu,
            win8_flag,
            CMD_THEME_WIN8,
            w!("主题 · Win8 经典扁平方块"),
        );

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            CMD_OPEN_CONFIG_DIR,
            w!("打开配置文件位置"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, w!("退出 InputTip"));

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
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(hwnd),
            windows::Win32::UI::WindowsAndMessaging::WM_NULL,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        );
        let _ = DestroyMenu(menu);
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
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

pub fn spawn_settings_subprocess() {
    if let Ok(exe) = env::current_exe() {
        let _ = Command::new(exe).arg("--settings").spawn();
    }
}

pub fn open_config_location() {
    let path = AppConfig::config_path();
    if !path.exists() {
        let _ = AppConfig::load().save();
    }
    let _ = Command::new("explorer.exe")
        .arg(format!("/select,{}", path.display()))
        .spawn();
}
