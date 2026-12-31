use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::PathBuf;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_DWORD,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, RegisterWindowMessageW};
use windows::core::{PCWSTR, w};

pub const DAEMON_WINDOW_CLASS: PCWSTR = w!("InputTipRsDaemonMsgWnd");
pub const SETTINGS_MUTEX_NAME: PCWSTR = w!("Local\\InputTipRsSettingsMutex_v1");
pub const DAEMON_MUTEX_NAME: PCWSTR = w!("Local\\InputTipRsDaemonMutex_v1");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeTheme {
    Win8Classic,
    FluentCapsule,
}

impl BadgeTheme {
    pub fn label(self) -> &'static str {
        match self {
            Self::Win8Classic => "Win8 经典扁平方块",
            Self::FluentCapsule => "Fluent 现代圆角卡片",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackdropMaterial {
    #[serde(alias = "auto_system")]
    Mica,
    MicaAlt,
    Acrylic,
    Solid,
}

impl BackdropMaterial {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mica => "云母 (Mica)",
            Self::MicaAlt => "云母深色 (MicaAlt)",
            Self::Acrylic => "亚克力 (Acrylic)",
            Self::Solid => "纯色卡片",
        }
    }

    pub fn is_system_material(self) -> bool {
        !matches!(self, Self::Solid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeAnchor {
    BottomRight,
    TopRight,
    BottomLeft,
    TopLeft,
}

impl BadgeAnchor {
    pub fn label(self) -> &'static str {
        match self {
            Self::BottomRight => "光标右下方",
            Self::TopRight => "光标右上方",
            Self::BottomLeft => "光标左下方",
            Self::TopLeft => "光标左上方",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub enabled: bool,
    pub theme: BadgeTheme,
    pub backdrop: BackdropMaterial,
    pub scale: f32,
    pub font_size: f32,
    pub opacity: f32,
    pub material_tint: f32,
    pub auto_text_color: bool,
    pub duration_ms: u32,

    pub show_on_focus: bool,
    pub show_on_mode_change: bool,
    pub hide_on_typing: bool,
    pub ignore_password: bool,
    pub ignore_repeat_same_input: bool,
    pub distinguish_us_keyboard: bool,

    pub anchor: BadgeAnchor,
    pub offset_x: i32,
    pub offset_y: i32,
    pub fallback_to_mouse: bool,

    pub launch_at_startup: bool,

    // Gaming & Anti-Cheat Guards
    pub stop_on_anticheat: bool,
    pub exit_on_anticheat: bool,
    pub pause_on_fullscreen: bool,
    pub pause_on_mouse_lock: bool,

    pub color_cn: [u8; 3],
    pub color_en: [u8; 3],
    pub color_jp: [u8; 3],
    pub color_kr: [u8; 3],
    pub color_caps: [u8; 3],
    pub color_text: [u8; 3],

    pub anticheat_processes: Vec<String>,
    pub blacklist_processes: Vec<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            theme: BadgeTheme::FluentCapsule,
            backdrop: BackdropMaterial::Mica,
            scale: 1.0,
            font_size: 16.0,
            opacity: 0.96,
            material_tint: 0.0,
            auto_text_color: true,
            duration_ms: 1200,

            show_on_focus: true,
            show_on_mode_change: true,
            hide_on_typing: true,
            ignore_password: true,
            ignore_repeat_same_input: true,
            distinguish_us_keyboard: false,

            anchor: BadgeAnchor::BottomRight,
            offset_x: 6,
            offset_y: 4,
            fallback_to_mouse: true,

            launch_at_startup: false,

            stop_on_anticheat: true,
            exit_on_anticheat: false,
            pause_on_fullscreen: true,
            pause_on_mouse_lock: true,

            color_cn: [0, 120, 212],   // Win8 / Fluent Azure (#0078D4)
            color_en: [42, 46, 54],    // Sleek Charcoal (#2A2E36)
            color_jp: [16, 137, 62],   // Emerald (#10893E)
            color_kr: [122, 56, 178],  // Royal Violet (#7A38B2)
            color_caps: [212, 107, 8], // Amber (#D46B08)
            color_text: [255, 255, 255],

            anticheat_processes: default_anticheat_processes(),
            blacklist_processes: default_game_blacklist(),
        }
    }
}

pub fn default_anticheat_processes() -> Vec<String> {
    [
        // Tencent ACE (无畏契约国服 / 三角洲行动 / CF / DNF / PUBG国服等)
        "sguard64.exe",
        "sguard32.exe",
        "sguardsvc64.exe",
        "ace-guard.exe",
        "ace-tray.exe",
        // EasyAntiCheat (Apex / Elden Ring / Fortnite / Rust / VRChat)
        "easyanticheat.exe",
        "easyanticheat_eos.exe",
        "eac_launcher.exe",
        // BattlEye (PUBG / Rainbow Six / Tarkov / DayZ / Destiny 2 / GTA Online)
        "beservice.exe",
        "beservice_x64.exe",
        "belauncher.exe",
        // Riot Vanguard active game session service (starts only when game runs, unlike vgtray.exe)
        "vgc.exe",
        // EA AntiCheat (BF2042 / EA FC)
        "eaanticheat.gameservice.exe",
        // CS2 / FPS Platforms (FACEIT / 5E / 完美世界竞技平台 / ESEA)
        "faceitclient.exe",
        "faceitservice.exe",
        "5eclient.exe",
        "perfectworldarena.exe",
        "eseaclient.exe",
        // nProtect GameGuard / Nexon / PunkBuster / NetEase Neac / EQU8
        "gamemon.des",
        "gamemon64.des",
        "blackcipher64.aes",
        "ngclient64.aes",
        "pnkbstra.exe",
        "pnkbstrb.exe",
        "neacclient.exe",
        "equ8_helper.exe",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

pub fn default_game_blacklist() -> Vec<String> {
    [
        "cs2.exe",
        "csgo.exe",
        "valorant.exe",
        "valorant-win64-shipping.exe",
        "deltaforceclient-win64-shipping.exe",
        "r5apex.exe",
        "tslgame.exe",
        "rainbowsix.exe",
        "naraka.exe",
        "overwatch.exe",
        "cod.exe",
        "eldenring.exe",
        "destiny2.exe",
        "fortniteclient-win64-shipping.exe",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

impl AppConfig {
    pub fn sanitize(&mut self) {
        self.scale = self.scale.clamp(0.65, 2.00);
        self.font_size = self.font_size.clamp(10.0, 32.0);
        self.opacity = self.opacity.clamp(0.35, 1.00);
        self.material_tint = self.material_tint.clamp(0.00, 0.65);
        self.duration_ms = self.duration_ms.clamp(350, 4000);
        self.offset_x = self.offset_x.clamp(-120, 120);
        self.offset_y = self.offset_y.clamp(-120, 120);
        self.anticheat_processes = self
            .anticheat_processes
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        self.blacklist_processes = self
            .blacklist_processes
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
    }

    pub fn is_process_blacklisted(&self, process_name: &str) -> bool {
        if process_name.is_empty() {
            return false;
        }
        let lower = process_name.to_ascii_lowercase();
        self.blacklist_processes.iter().any(|p| p == &lower)
    }

    pub fn config_path() -> PathBuf {
        if let Ok(exe) = env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let portable = dir.join("config.toml");
            if portable.exists() {
                return portable;
            }
            // Prefer portable config next to exe if directory is writable
            if !dir.to_string_lossy().contains("\\Program Files") {
                return portable;
            }
        }
        if let Ok(appdata) = env::var("APPDATA") {
            let dir = PathBuf::from(appdata).join("InputTipRs");
            let _ = fs::create_dir_all(&dir);
            return dir.join("config.toml");
        }
        PathBuf::from("config.toml")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = fs::read_to_string(&path)
            && let Ok(mut cfg) = toml::from_str::<Self>(&text)
        {
            cfg.sanitize();
            return cfg;
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let mut clean = self.clone();
        clean.sanitize();
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let content = toml::to_string_pretty(&clean).map_err(|e| e.to_string())?;
        fs::write(&path, content).map_err(|e| e.to_string())?;
        sync_autostart(clean.launch_at_startup);
        Ok(())
    }
}

pub fn msg_reload_config() -> u32 {
    unsafe { RegisterWindowMessageW(w!("WM_INPUTTIP_RS_RELOAD_V1")) }
}

pub fn msg_preview_badge() -> u32 {
    unsafe { RegisterWindowMessageW(w!("WM_INPUTTIP_RS_PREVIEW_V1")) }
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

pub fn notify_daemon_preview_state(code: usize) {
    unsafe {
        if let Ok(hwnd) = FindWindowW(DAEMON_WINDOW_CLASS, PCWSTR::null())
            && !hwnd.is_invalid()
        {
            let _ = PostMessageW(Some(hwnd), msg_preview_badge(), WPARAM(code), LPARAM(0));
        }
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

pub fn detect_system_dark_mode() -> bool {
    unsafe {
        let mut val: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut _ as *mut _),
            Some(&mut size),
        );
        status.is_ok() && val == 0
    }
}

pub fn sync_autostart(enable: bool) {
    unsafe {
        let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let value_name = w!("InputTipRs");
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey,
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
        .is_ok()
        {
            if enable {
                if let Ok(exe) = env::current_exe() {
                    let quoted = format!("\"{}\"", exe.display());
                    let mut wide: Vec<u16> = quoted.encode_utf16().collect();
                    wide.push(0);
                    let bytes =
                        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                    let _ = RegSetValueExW(hkey, value_name, None, REG_SZ, Some(bytes));
                }
            } else {
                let _ = RegDeleteValueW(hkey, value_name);
            }
            let _ = RegCloseKey(hkey);
        }
    }
}
