use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM,
    WPARAM,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_DWORD,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumWindows, FindWindowW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, RegisterWindowMessageW,
    SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow, WM_CLOSE,
};
use windows::core::{BOOL, PCWSTR, w};

pub const APP_USER_MODEL_ID: &str = "Redlnn.InputTip";
pub const APP_USER_MODEL_ID_W: PCWSTR = w!("Redlnn.InputTip");
pub const ARG_FROM_DAEMON: &str = "--from-daemon";

pub const DAEMON_WINDOW_CLASS: PCWSTR = w!("InputTipRsDaemonMsgWnd");
pub const SETTINGS_WINDOW_TITLE: &str = "InputTip 设置";
pub const SETTINGS_MUTEX_NAME: PCWSTR = w!("Local\\InputTipRsSettingsMutex_v1");
pub const DAEMON_MUTEX_NAME: PCWSTR = w!("Local\\InputTipRsDaemonMutex_v1");

pub const DAEMON_EXE_NAME: &str = "input-tip.exe";
pub const SETTINGS_EXE_NAME: &str = "input-tip-settings.exe";

/// Processes always excluded by the daemon regardless of the user's editable blacklist.
pub const BUILTIN_BLACKLIST_PROCESSES: &[&str] = &[SETTINGS_EXE_NAME];

pub fn is_builtin_blacklisted_process(process_name: &str) -> bool {
    !process_name.is_empty()
        && BUILTIN_BLACKLIST_PROCESSES
            .iter()
            .any(|p| p.eq_ignore_ascii_case(process_name))
}

pub fn init_process_app_user_model_id() {
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(APP_USER_MODEL_ID_W);
    }
}

pub struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub enum SingleInstanceLock {
    Acquired(SingleInstanceGuard),
    AlreadyRunning,
    Unavailable,
}

/// Acquires a per-session named Win32 mutex for single-instance enforcement.
/// Treats both `ERROR_ALREADY_EXISTS` and `ERROR_ACCESS_DENIED` (e.g. an elevated instance
/// already owns the mutex in the same session) as `AlreadyRunning`.
pub fn acquire_single_instance_mutex(name: PCWSTR) -> SingleInstanceLock {
    unsafe {
        match CreateMutexW(None, false, name) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    SingleInstanceLock::AlreadyRunning
                } else {
                    SingleInstanceLock::Acquired(SingleInstanceGuard(handle))
                }
            }
            Err(err) => {
                if err.code() == ERROR_ACCESS_DENIED.to_hresult()
                    || GetLastError() == ERROR_ACCESS_DENIED
                {
                    SingleInstanceLock::AlreadyRunning
                } else {
                    SingleInstanceLock::Unavailable
                }
            }
        }
    }
}

/// Returns `true` if another process currently holds the named single-instance mutex
/// (including an elevated/UIAccess instance that returns `ERROR_ACCESS_DENIED`).
pub fn is_single_instance_running(name: PCWSTR) -> bool {
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, name) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(err) => {
                err.code() == ERROR_ACCESS_DENIED.to_hresult()
                    || GetLastError() == ERROR_ACCESS_DENIED
            }
        }
    }
}

const DAEMON_TITLE_RUNNING: &str = "InputTipRsDaemon";
const DAEMON_TITLE_PAUSED: &str = "InputTipRsDaemon|PAUSED";
const DAEMON_TITLE_AC_PREFIX: &str = "InputTipRsDaemon|AC:";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeTheme {
    FluentCapsule,
    MacOsPill,
    Win8Classic,
}

impl BadgeTheme {
    pub fn label(self) -> &'static str {
        match self {
            Self::FluentCapsule => "Fluent",
            Self::MacOsPill => "macOS",
            Self::Win8Classic => "Win8",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackdropMaterial {
    System,
    Solid,
}

impl BackdropMaterial {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "系统材质",
            Self::Solid => "纯色卡片",
        }
    }

    pub fn is_system_material(self) -> bool {
        matches!(self, Self::System)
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
            Self::BottomRight => "右下方",
            Self::TopRight => "右上方",
            Self::BottomLeft => "左下方",
            Self::TopLeft => "左上方",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImeDetectionMode {
    /// 智能识别：优先命中启用的自定义覆盖规则 -> TSF 内置输入法特征表 -> 自适应差分学习
    #[default]
    Auto,
    /// 纯自定义模式：按顺序匹配自定义规则，未命中回退到默认状态（规则为空时自动回退智能识别）
    Custom,
}

impl ImeDetectionMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "智能识别 + 规则覆盖",
            Self::Custom => "纯自定义规则",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImeRuleTarget {
    Cn,
    #[default]
    En,
}

impl ImeRuleTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cn => "中文 (中)",
            Self::En => "英文 (a)",
        }
    }

    pub fn short_glyph(self) -> &'static str {
        match self {
            Self::Cn => "中",
            Self::En => "a",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImeCustomRule {
    pub enabled: bool,
    /// Optional IME filter: empty matches all Chinese IMEs; otherwise matches TSF CLSID,
    /// Profile GUID, display name, or DLL basename (case-insensitive substring).
    pub ime_filter: String,
    /// OpenStatus (`IMC_GETOPENSTATUS`) matcher: "", "odd", "even", "1", "1/3", "&1", etc.
    pub open_rule: String,
    /// ConversionMode (`IMC_GETCONVERSIONMODE`) matcher: "", "odd", "even", "0", "1/1025", "&1", etc.
    pub conv_rule: String,
    /// Target input status when matched.
    pub target: ImeRuleTarget,
}

impl Default for ImeCustomRule {
    fn default() -> Self {
        Self {
            enabled: true,
            ime_filter: String::new(),
            open_rule: String::new(),
            conv_rule: String::new(),
            target: ImeRuleTarget::Cn,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub enabled: bool,
    pub theme: BadgeTheme,
    pub backdrop: BackdropMaterial,
    pub badge_height: f32,
    pub font_size: f32,
    pub aspect_ratio: f32,
    pub corner_radius: f32,
    pub inner_border: bool,
    pub opacity: f32,
    pub material_tint: f32,
    pub auto_text_color: bool,
    pub duration_ms: u32,

    pub show_on_focus: bool,
    pub show_on_mode_change: bool,
    pub hide_on_typing: bool,
    pub ignore_password: bool,
    pub ignore_repeat_same_input: bool,
    pub fallback_to_mouse: bool,

    pub anchor: BadgeAnchor,
    pub offset_x: i32,
    pub offset_y: i32,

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

    // IME Detection (TSF + Built-in Profiles + Custom Rule Overrides)
    pub ime_detection_mode: ImeDetectionMode,
    pub ime_custom_base_state: ImeRuleTarget,
    pub ime_custom_rules: Vec<ImeCustomRule>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            theme: BadgeTheme::FluentCapsule,
            backdrop: BackdropMaterial::System,
            badge_height: 26.0,
            font_size: 12.0,
            aspect_ratio: 1.0,
            corner_radius: 0.58,
            inner_border: false,
            opacity: 0.96,
            material_tint: 0.0,
            auto_text_color: true,
            duration_ms: 1200,

            show_on_focus: true,
            show_on_mode_change: true,
            hide_on_typing: true,
            ignore_password: true,
            ignore_repeat_same_input: true,
            fallback_to_mouse: false,

            anchor: BadgeAnchor::BottomRight,
            offset_x: 6,
            offset_y: 4,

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

            ime_detection_mode: ImeDetectionMode::Auto,
            ime_custom_base_state: ImeRuleTarget::En,
            ime_custom_rules: Vec::new(),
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
        // Game-loaded session kernel drivers (.sys, loaded when game starts & unloaded on exit;
        // boot-persistent 24/7 drivers like vgk.sys are intentionally excluded so desktop use isn't blocked)
        // "hoyokprotect.sys", // HoYoKProtect.sys 注册服务名为 HoYoProtect，Win11 24H2+ 封锁了非管理员驱动枚举
        "mhyprot2.sys",
        "mhyprot3.sys",
        "bedaisy.sys",
        "easyanticheat_eos.sys",
        "easyanticheat.sys",
        "ace-game.sys",
        "neacsafe64.sys",
        "randgrid.sys",
        "xhunter1.sys",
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
    pub fn apply_theme_preset(&mut self, theme: BadgeTheme) {
        self.theme = theme;
        self.badge_height = 26.0;
        self.font_size = 12.0;
        match theme {
            BadgeTheme::FluentCapsule => {
                self.backdrop = BackdropMaterial::System;
                self.aspect_ratio = 1.0;
                self.corner_radius = 0.58;
                self.inner_border = false;
                self.opacity = 0.96;
                self.material_tint = 0.0;
                self.auto_text_color = true;
                self.color_cn = [0, 120, 212];
                self.color_en = [42, 46, 54];
                self.color_jp = [16, 137, 62];
                self.color_kr = [122, 56, 178];
                self.color_caps = [212, 107, 8];
                self.color_text = [255, 255, 255];
            }
            BadgeTheme::MacOsPill => {
                self.backdrop = BackdropMaterial::Solid;
                self.aspect_ratio = 1.3;
                self.corner_radius = 1.0;
                self.inner_border = false;
                self.opacity = 0.98;
                self.material_tint = 0.0;
                self.auto_text_color = false;
                self.color_cn = [0, 122, 255]; // macOS Vibrant Blue (#007AFF)
                self.color_en = [58, 58, 60]; // macOS Dark Gray (#3A3A3C)
                self.color_jp = [52, 199, 89]; // macOS Green (#34C759)
                self.color_kr = [175, 82, 222]; // macOS Purple (#AF52DE)
                self.color_caps = [255, 149, 0]; // macOS Orange (#FF9500)
                self.color_text = [255, 255, 255];
            }
            BadgeTheme::Win8Classic => {
                self.backdrop = BackdropMaterial::System;
                self.aspect_ratio = 1.0;
                self.corner_radius = 0.0;
                self.inner_border = true;
                self.opacity = 0.96;
                self.material_tint = 0.0;
                self.auto_text_color = true;
                self.color_cn = [0, 120, 212];
                self.color_en = [42, 46, 54];
                self.color_jp = [16, 137, 62];
                self.color_kr = [122, 56, 178];
                self.color_caps = [212, 107, 8];
                self.color_text = [255, 255, 255];
            }
        }
    }

    pub fn sanitize(&mut self) {
        self.badge_height = self.badge_height.clamp(18.0, 64.0);
        self.font_size = self.font_size.clamp(8.0, 32.0);
        self.aspect_ratio = self.aspect_ratio.clamp(0.75, 2.20);
        self.corner_radius = self.corner_radius.clamp(0.0, 1.0);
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
        for rule in &mut self.ime_custom_rules {
            rule.ime_filter = rule.ime_filter.trim().to_string();
            rule.open_rule = rule.open_rule.trim().to_string();
            rule.conv_rule = rule.conv_rule.trim().to_string();
        }
    }

    pub fn is_process_blacklisted(&self, process_name: &str) -> bool {
        if process_name.is_empty() {
            return false;
        }
        is_builtin_blacklisted_process(process_name)
            || self
                .blacklist_processes
                .iter()
                .any(|p| p.eq_ignore_ascii_case(process_name))
    }

    pub fn config_path() -> &'static PathBuf {
        static CACHE: OnceLock<PathBuf> = OnceLock::new();
        CACHE.get_or_init(|| {
            if let Ok(exe) = env::current_exe()
                && let Some(dir) = exe.parent()
            {
                let portable = dir.join("config.toml");
                if portable.exists() {
                    return portable;
                }
                if !dir
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("\\program files")
                {
                    return portable;
                }
            }
            if let Ok(appdata) = env::var("APPDATA") {
                let dir = PathBuf::from(appdata).join("InputTipRs");
                let _ = fs::create_dir_all(&dir);
                return dir.join("config.toml");
            }
            PathBuf::from("config.toml")
        })
    }

    pub fn config_mtime() -> Option<std::time::SystemTime> {
        fs::metadata(Self::config_path())
            .ok()
            .and_then(|m| m.modified().ok())
    }

    pub fn load() -> Self {
        Self::load_from_path(Self::config_path())
    }

    /// Loads config from `path` safely:
    /// - Missing file: creates and persists default config.
    /// - Transient I/O error: falls back to in-memory defaults without overwriting user's file.
    /// - Corrupt/invalid TOML: backs up the broken file to `<file>.bak` and returns in-memory
    ///   defaults without silently wiping the user's configuration.
    pub fn load_from_path(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<Self>(&text) {
                Ok(mut cfg) => {
                    cfg.sanitize();
                    cfg
                }
                Err(_) => {
                    let mut bak_os = path.as_os_str().to_os_string();
                    bak_os.push(".bak");
                    let bak_path = PathBuf::from(bak_os);
                    let _ = fs::copy(path, &bak_path);
                    Self::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let cfg = Self::default();
                let _ = cfg.save_to_path(path);
                cfg
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save_config_only(&self) -> Result<(), String> {
        self.save_to_path(Self::config_path())
    }

    /// Atomically persists TOML config via a sibling temp file + `sync_all` + rename so
    /// concurrent daemon/settings reads or sudden power loss never observe a truncated file.
    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        let mut clean = self.clone();
        clean.sanitize();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = fs::create_dir_all(parent);
        }
        let content = toml::to_string_pretty(&clean).map_err(|e| e.to_string())?;
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let pid = std::process::id();
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp.{pid}.{seq}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("config.toml")
        );
        let tmp_path = path.with_file_name(tmp_name);
        {
            let mut file = fs::File::create(&tmp_path).map_err(|e| e.to_string())?;
            if let Err(err) = file
                .write_all(content.as_bytes())
                .and_then(|_| file.sync_all())
            {
                let _ = fs::remove_file(&tmp_path);
                return Err(err.to_string());
            }
        }
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.to_string());
        }
        Ok(())
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_config_only()?;
        sync_autostart(self.launch_at_startup);
        Ok(())
    }
}

/// Resolves the sibling `input-tip.exe` daemon binary path regardless of whether called from
/// `input-tip.exe` or `input-tip-settings.exe`.
pub fn daemon_exe_path() -> Option<PathBuf> {
    let cur = env::current_exe().ok()?;
    let sibling = cur.parent()?.join(DAEMON_EXE_NAME);
    if sibling.exists() {
        Some(sibling)
    } else {
        Some(cur)
    }
}

/// Resolves the sibling `input-tip-settings.exe` GUI binary path.
pub fn settings_exe_path() -> Option<PathBuf> {
    let cur = env::current_exe().ok()?;
    let sibling = cur.parent()?.join(SETTINGS_EXE_NAME);
    if sibling.exists() {
        Some(sibling)
    } else {
        None
    }
}

/// Computes shared badge card dimensions `(card_w, card_h, font_size)` for both the live
/// overlay and settings preview. Preserves 1:1 squares for compact ASCII labels like `"EN"`
/// at default sizes while expanding automatically when large font sizes would otherwise clip.
pub fn compute_badge_card_size(
    text: &str,
    is_caps_arrow: bool,
    badge_height: f32,
    font_size_logical: f32,
    aspect_ratio: f32,
    dpi_scale: f32,
) -> (i32, i32, f32) {
    let char_count = if is_caps_arrow {
        1
    } else {
        text.chars().count()
    };
    let card_h = (badge_height.clamp(18.0, 64.0) * dpi_scale)
        .round()
        .max(16.0);
    let font_size = if char_count <= 1 {
        font_size_logical * dpi_scale
    } else {
        font_size_logical * dpi_scale * 0.85
    };
    let desired_w = (card_h * aspect_ratio.clamp(0.75, 2.20)).round().max(16.0);
    let card_w = if char_count <= 1 {
        desired_w as i32
    } else {
        let text_advance: f32 = text
            .chars()
            .map(|c| {
                if c.is_ascii() {
                    font_size * 0.65
                } else {
                    font_size * 1.02
                }
            })
            .sum();
        let min_text_w = (text_advance + (6.0 * dpi_scale).max(font_size * 0.55)).round();
        desired_w.max(min_text_w) as i32
    };
    (card_w, card_h as i32, font_size)
}

pub fn msg_reload_config() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WM_INPUTTIP_RS_RELOAD_V1")) })
}

pub fn msg_preview_badge() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WM_INPUTTIP_RS_PREVIEW_V1")) })
}

pub fn msg_exit_daemon() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WM_INPUTTIP_RS_EXIT_V1")) })
}

pub fn msg_open_settings() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WM_INPUTTIP_RS_OPEN_SETTINGS_V1")) })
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

pub fn find_settings_window() -> Option<HWND> {
    // Only match visible (including minimized) top-level settings windows so we never
    // match and unhide an internal hidden framework host window via `ShowWindow(SW_SHOW)`.
    unsafe extern "system" fn enum_find_visible_settings(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut buf = [0u16; 128];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len > 0 && String::from_utf16_lossy(&buf[..len as usize]) == SETTINGS_WINDOW_TITLE {
                *(lparam.0 as *mut isize) = hwnd.0 as isize;
                return BOOL(0);
            }
            BOOL(1)
        }
    }

    let mut found: isize = 0;
    unsafe {
        let _ = EnumWindows(
            Some(enum_find_visible_settings),
            LPARAM(&mut found as *mut isize as isize),
        );
    }
    if found != 0 {
        Some(HWND(found as *mut std::ffi::c_void))
    } else {
        None
    }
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
/// `input-tip-settings.exe` is spawned as a direct child of the live daemon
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

pub fn close_settings_window() {
    unsafe extern "system" fn enum_close_settings(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        let mut buf = [0u16; 128];
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            if title == SETTINGS_WINDOW_TITLE {
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(enum_close_settings), LPARAM(0));
    }
}

pub fn spawn_daemon_subprocess() {
    if let Some(exe) = daemon_exe_path() {
        let _ = Command::new(exe).spawn();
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
                if let Some(exe) = daemon_exe_path() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_materials_parse_cleanly() {
        let sys: AppConfig = toml::from_str("backdrop = \"system\"").expect("parse system");
        assert_eq!(sys.backdrop, BackdropMaterial::System);

        let solid: AppConfig = toml::from_str("backdrop = \"solid\"").expect("parse solid");
        assert_eq!(solid.backdrop, BackdropMaterial::Solid);
    }

    #[test]
    fn daemon_window_title_roundtrips_runtime_states() {
        let t_run = format_daemon_window_title(true, None);
        assert_eq!(parse_daemon_window_title(&t_run), DaemonRuntimeState::Running);

        let t_pause = format_daemon_window_title(false, None);
        assert_eq!(parse_daemon_window_title(&t_pause), DaemonRuntimeState::Paused);

        let t_ac = format_daemon_window_title(true, Some("demo_ac.sys"));
        assert_eq!(
            parse_daemon_window_title(&t_ac),
            DaemonRuntimeState::AutoPaused("demo_ac.sys".to_string())
        );

        // Manual pause takes precedence over AC marker when disabled
        let t_paused_ac = format_daemon_window_title(false, Some("demo_ac.sys"));
        assert_eq!(
            parse_daemon_window_title(&t_paused_ac),
            DaemonRuntimeState::Paused
        );
    }

    #[test]
    fn presets_share_uniform_size_and_expected_materials() {
        let def = AppConfig::default();
        assert_eq!(def.badge_height, 26.0);
        assert_eq!(def.font_size, 12.0);
        assert_eq!(def.backdrop, BackdropMaterial::System);

        for theme in [
            BadgeTheme::FluentCapsule,
            BadgeTheme::MacOsPill,
            BadgeTheme::Win8Classic,
        ] {
            let mut cfg = AppConfig::default();
            cfg.apply_theme_preset(theme);
            assert_eq!(cfg.badge_height, 26.0);
            assert_eq!(cfg.font_size, 12.0);
        }

        let mut mac = AppConfig::default();
        mac.apply_theme_preset(BadgeTheme::MacOsPill);
        assert_eq!(mac.theme, BadgeTheme::MacOsPill);
        assert_eq!(mac.backdrop, BackdropMaterial::Solid);
        assert_eq!(mac.color_cn, [0, 122, 255]);
        assert!((mac.aspect_ratio - 1.3).abs() < 0.001);
        assert!((mac.corner_radius - 1.0).abs() < 0.001);
        assert!(!mac.inner_border);

        let mut win8 = AppConfig::default();
        win8.apply_theme_preset(BadgeTheme::Win8Classic);
        assert_eq!(win8.backdrop, BackdropMaterial::System);
        assert_eq!(win8.corner_radius, 0.0);
        assert!(win8.auto_text_color);
        assert!(win8.inner_border);

        mac.aspect_ratio = 9.0;
        mac.corner_radius = -2.0;
        mac.badge_height = 200.0;
        mac.sanitize();
        assert_eq!(mac.aspect_ratio, 2.20);
        assert_eq!(mac.corner_radius, 0.0);
        assert_eq!(mac.badge_height, 64.0);
    }

    #[test]
    fn badge_card_size_keeps_en_square_at_defaults_and_expands_for_large_fonts() {
        let def = AppConfig::default();
        // Default 1:1 Fluent/Win8 (26px height, 12px font) keeps "EN" at 26x26
        let (w_cn, h_cn, _) =
            compute_badge_card_size("中", false, def.badge_height, def.font_size, def.aspect_ratio, 1.0);
        let (w_en, h_en, _) =
            compute_badge_card_size("EN", false, def.badge_height, def.font_size, def.aspect_ratio, 1.0);
        assert_eq!((w_cn, h_cn), (26, 26));
        assert_eq!((w_en, h_en), (26, 26));

        // Large font inside compact box widens automatically to prevent clipping
        let (w_big, h_big, _) = compute_badge_card_size("EN", false, 26.0, 24.0, 1.0, 1.0);
        assert_eq!(h_big, 26);
        assert!(w_big > 26, "expected EN to widen at 24px font, got {w_big}");
    }

    #[test]
    fn ime_detection_config_and_custom_rules_roundtrip_toml() {
        let mut cfg = AppConfig::default();
        assert!(!cfg.fallback_to_mouse);
        assert_eq!(cfg.ime_detection_mode, ImeDetectionMode::Auto);
        assert_eq!(cfg.ime_custom_base_state, ImeRuleTarget::En);
        assert!(cfg.ime_custom_rules.is_empty());

        cfg.fallback_to_mouse = true;
        cfg.ime_detection_mode = ImeDetectionMode::Custom;
        cfg.ime_custom_base_state = ImeRuleTarget::Cn;
        cfg.ime_custom_rules.push(ImeCustomRule {
            enabled: true,
            ime_filter: "  小狼毫  ".into(),
            open_rule: " 1/3 ".into(),
            conv_rule: " odd ".into(),
            target: ImeRuleTarget::En,
        });
        cfg.sanitize();
        assert_eq!(cfg.ime_custom_rules[0].ime_filter, "小狼毫");
        assert_eq!(cfg.ime_custom_rules[0].open_rule, "1/3");
        assert_eq!(cfg.ime_custom_rules[0].conv_rule, "odd");

        let serialized = toml::to_string_pretty(&cfg).expect("serialize config");
        let parsed: AppConfig = toml::from_str(&serialized).expect("deserialize config");
        assert!(parsed.fallback_to_mouse);
        assert_eq!(parsed.ime_detection_mode, ImeDetectionMode::Custom);
        assert_eq!(parsed.ime_custom_base_state, ImeRuleTarget::Cn);
        assert_eq!(parsed.ime_custom_rules, cfg.ime_custom_rules);
    }

    #[test]
    fn single_instance_mutex_prevents_duplicates_and_releases_on_drop() {
        let name = w!("Local\\InputTipRsUnitTestSingleInstanceMutex_v1");
        let first = acquire_single_instance_mutex(name);
        let guard = match first {
            SingleInstanceLock::Acquired(g) => g,
            SingleInstanceLock::AlreadyRunning => panic!("unexpected AlreadyRunning on first lock"),
            SingleInstanceLock::Unavailable => panic!("unexpected Unavailable on first lock"),
        };

        assert!(is_single_instance_running(name));
        assert!(matches!(
            acquire_single_instance_mutex(name),
            SingleInstanceLock::AlreadyRunning
        ));

        drop(guard);
        assert!(!is_single_instance_running(name));

        assert!(matches!(
            acquire_single_instance_mutex(name),
            SingleInstanceLock::Acquired(_)
        ));
    }

    #[test]
    fn atomic_save_and_corrupt_toml_backup_preserve_user_file() {
        let base = std::env::temp_dir().join(format!(
            "input_tip_cfg_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let cfg_path = base.join("config.toml");

        // 1. Missing file creates default atomically
        let loaded = AppConfig::load_from_path(&cfg_path);
        assert_eq!(loaded, AppConfig::default());
        assert!(cfg_path.exists());

        // 2. Atomic save updates cleanly and leaves no lingering temp file
        let custom = AppConfig {
            duration_ms: 1850,
            fallback_to_mouse: true,
            ..Default::default()
        };
        custom.save_to_path(&cfg_path).expect("atomic save");
        let reloaded = AppConfig::load_from_path(&cfg_path);
        assert_eq!(reloaded.duration_ms, 1850);
        assert!(reloaded.fallback_to_mouse);

        // 3. Corrupt TOML backs up to `.bak` and does NOT wipe original file
        let broken = "enabled = true\n[[[not valid toml";
        fs::write(&cfg_path, broken).expect("write broken");
        let fallback = AppConfig::load_from_path(&cfg_path);
        assert_eq!(fallback, AppConfig::default());
        assert_eq!(fs::read_to_string(&cfg_path).unwrap(), broken);
        let bak_path = base.join("config.toml.bak");
        assert_eq!(fs::read_to_string(&bak_path).unwrap(), broken);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn builtin_blacklist_always_silences_settings_process_even_when_user_list_is_empty() {
        let cfg = AppConfig {
            blacklist_processes: Vec::new(),
            ..Default::default()
        };
        assert!(is_builtin_blacklisted_process("input-tip-settings.exe"));
        assert!(is_builtin_blacklisted_process("INPUT-TIP-SETTINGS.EXE"));
        assert!(cfg.is_process_blacklisted("input-tip-settings.exe"));
        assert!(!cfg.is_process_blacklisted("notepad.exe"));
    }
}
