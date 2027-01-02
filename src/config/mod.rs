mod font;
mod ipc;
mod platform;
mod visual;

pub use font::*;
pub use ipc::*;
pub use platform::*;
pub use visual::*;

use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// Processes always excluded by the daemon regardless of the user's editable blacklist.
pub const BUILTIN_BLACKLIST_PROCESSES: &[&str] = &[SETTINGS_EXE_NAME];

/// Filenames placed beside the executables to force portable mode (storing `config.toml` and UI
/// window state in the application directory instead of `%APPDATA%\ImeCue`).
pub const PORTABLE_MARKER_FILES: &[&str] = &[".portable", "portable", "portable.txt"];

pub fn is_builtin_blacklisted_process(process_name: &str) -> bool {
    !process_name.is_empty()
        && BUILTIN_BLACKLIST_PROCESSES
            .iter()
            .any(|p| p.eq_ignore_ascii_case(process_name))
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

    pub fn effective_for(self, support: SystemBackdropSupport) -> Self {
        if self.is_system_material() && !support.is_supported() {
            Self::Solid
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AnchorTarget {
    /// 仅跟随文本光标（拿不到光标时不显示）
    #[default]
    CaretOnly,
    /// 优先跟随文本光标；获取不到光标或全屏未静默时回退到鼠标旁
    CaretOrMouse,
    /// 始终锚定在鼠标指针旁并实时跟随鼠标移动
    AlwaysMouse,
}

impl AnchorTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::CaretOnly => "仅跟随光标",
            Self::CaretOrMouse => "优先光标",
            Self::AlwaysMouse => "仅跟随鼠标",
        }
    }

    pub fn allows_mouse_fallback(self) -> bool {
        matches!(self, Self::CaretOrMouse | Self::AlwaysMouse)
    }

    pub fn always_mouse(self) -> bool {
        matches!(self, Self::AlwaysMouse)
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnticheatAction {
    Disabled,
    Pause,
    Exit,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub enabled: bool,
    pub theme: BadgeTheme,
    pub backdrop: BackdropMaterial,
    pub badge_height: f32,
    pub font_family: String,
    pub font_size: f32,
    pub aspect_ratio: f32,
    pub corner_radius: f32,
    pub inner_border: bool,
    pub opacity: f32,
    pub auto_text_color: bool,
    pub duration_ms: u32,

    pub show_on_focus: bool,
    pub show_on_mode_change: bool,
    pub hide_on_typing: bool,
    pub ignore_password: bool,
    pub ignore_repeat_same_input: bool,
    pub anchor_target: AnchorTarget,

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
            font_family: String::new(),
            font_size: 12.0,
            aspect_ratio: 1.0,
            corner_radius: 0.58,
            inner_border: false,
            opacity: 1.0,
            auto_text_color: true,
            duration_ms: 1200,

            show_on_focus: true,
            show_on_mode_change: true,
            hide_on_typing: true,
            ignore_password: true,
            ignore_repeat_same_input: true,
            anchor_target: AnchorTarget::CaretOnly,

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

fn sanitize_f32(val: f32, default: f32, min: f32, max: f32) -> f32 {
    if val.is_finite() {
        val.clamp(min, max)
    } else {
        default
    }
}

/// Returns `true` for transient Windows file contention errors (sharing/lock violations and
/// antivirus/concurrent-rename `ACCESS_DENIED`).
fn has_portable_marker(dir: &Path) -> bool {
    PORTABLE_MARKER_FILES
        .iter()
        .any(|name| dir.join(name).exists())
}

fn has_inno_uninstaller(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        name.starts_with("unins") && name.ends_with(".exe")
    })
}

fn is_installed_app_dir(dir: &Path) -> bool {
    let norm = dir
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    norm.contains("\\program files")
        || norm.contains("\\appdata\\local\\programs")
        || norm.contains("\\windowsapps")
        || has_inno_uninstaller(dir)
}

fn resolve_config_location(exe_dir: Option<&Path>, appdata: Option<&Path>) -> (PathBuf, bool) {
    if let Some(dir) = exe_dir {
        let portable_cfg = dir.join("config.toml");
        if has_portable_marker(dir) || portable_cfg.exists() || !is_installed_app_dir(dir) {
            return (portable_cfg, true);
        }
    }
    if let Some(ad) = appdata {
        return (ad.join("ImeCue").join("config.toml"), false);
    }
    (PathBuf::from("config.toml"), true)
}

fn is_transient_win_io_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

#[derive(Deserialize, Default)]
struct LegacyAnchorFields {
    anchor_target: Option<toml::Value>,
    fallback_to_mouse: Option<bool>,
}

fn legacy_fallback_to_mouse_applies(text: &str) -> bool {
    if !text.contains("fallback_to_mouse") {
        return false;
    }
    toml::from_str::<LegacyAnchorFields>(text)
        .map(|f| f.anchor_target.is_none() && f.fallback_to_mouse == Some(true))
        .unwrap_or(false)
}

impl AppConfig {
    pub fn effective_backdrop(&self) -> BackdropMaterial {
        self.backdrop.effective_for(system_backdrop_support())
    }

    pub fn anticheat_action(&self) -> AnticheatAction {
        if self.exit_on_anticheat {
            AnticheatAction::Exit
        } else if self.stop_on_anticheat {
            AnticheatAction::Pause
        } else {
            AnticheatAction::Disabled
        }
    }

    pub fn set_anticheat_action(&mut self, action: AnticheatAction) {
        match action {
            AnticheatAction::Disabled => {
                self.stop_on_anticheat = false;
                self.exit_on_anticheat = false;
            }
            AnticheatAction::Pause => {
                self.stop_on_anticheat = true;
                self.exit_on_anticheat = false;
            }
            AnticheatAction::Exit => {
                self.stop_on_anticheat = true;
                self.exit_on_anticheat = true;
            }
        }
    }

    pub fn is_anticheat_guard_enabled(&self) -> bool {
        self.stop_on_anticheat || self.exit_on_anticheat
    }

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
                self.opacity = 1.0;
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
                self.opacity = 1.0;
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
                self.opacity = 1.0;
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

    /// Zero-allocation scalar bounds clamp for live UI drag previews.
    pub fn sanitize_scalars(&mut self) {
        self.badge_height = sanitize_f32(self.badge_height, 26.0, 18.0, 64.0);
        self.font_size = sanitize_f32(self.font_size, 12.0, 8.0, 32.0);
        self.aspect_ratio = sanitize_f32(self.aspect_ratio, 1.0, 0.75, 2.20);
        self.corner_radius = sanitize_f32(self.corner_radius, 0.58, 0.0, 1.0);
        self.opacity = sanitize_f32(self.opacity, 1.0, 0.35, 1.00);
        self.duration_ms = self.duration_ms.clamp(350, 4000);
        self.offset_x = self.offset_x.clamp(-120, 120);
        self.offset_y = self.offset_y.clamp(-120, 120);
    }

    pub fn sanitize(&mut self) {
        self.sanitize_scalars();
        self.font_family = sanitize_font_family(&self.font_family);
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

    fn resolved_config_location() -> &'static (PathBuf, bool) {
        static CACHE: OnceLock<(PathBuf, bool)> = OnceLock::new();
        CACHE.get_or_init(|| {
            let exe_dir = env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()));
            let appdata = env::var_os("APPDATA")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
            let (path, portable) =
                resolve_config_location(exe_dir.as_deref(), appdata.as_deref());
            if !portable && let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            (path, portable)
        })
    }

    pub fn config_path() -> &'static PathBuf {
        &Self::resolved_config_location().0
    }

    /// Returns `true` when configuration and settings state are stored beside the executable
    /// (portable mode), or `false` when stored under `%APPDATA%\ImeCue` (installed mode).
    pub fn is_portable_mode() -> bool {
        Self::resolved_config_location().1
    }

    pub fn config_mtime() -> Option<std::time::SystemTime> {
        fs::metadata(Self::config_path())
            .ok()
            .and_then(|m| m.modified().ok())
    }

    pub fn load() -> Self {
        Self::load_from_path(Self::config_path())
    }

    /// Reads and parses `config.toml` for live reload without ever overwriting the file or
    /// silently reverting to defaults on transient Windows sharing/rename contention.
    pub fn try_load() -> Option<Self> {
        Self::try_load_from_path(Self::config_path())
    }

    /// Single non-blocking read attempt without `thread::sleep` retries (safe on UI threads;
    /// callers retry naturally on the next poll tick if transient contention occurs).
    pub fn try_load_no_retry() -> Option<Self> {
        fs::read_to_string(Self::config_path())
            .ok()
            .and_then(|text| Self::parse_toml(&text).ok())
    }

    pub fn parse_toml(text: &str) -> Result<Self, toml::de::Error> {
        let mut cfg: Self = toml::from_str(text)?;
        if cfg.anchor_target == AnchorTarget::CaretOnly && legacy_fallback_to_mouse_applies(text) {
            cfg.anchor_target = AnchorTarget::CaretOrMouse;
        }
        cfg.sanitize();
        Ok(cfg)
    }

    pub fn try_load_from_path(path: &Path) -> Option<Self> {
        for attempt in 0..4u64 {
            match fs::read_to_string(path) {
                Ok(text) => return Self::parse_toml(&text).ok(),
                Err(err) if is_transient_win_io_error(&err) && attempt < 3 => {
                    std::thread::sleep(Duration::from_millis(12 * (attempt + 1)));
                }
                Err(_) => return None,
            }
        }
        None
    }

    /// Loads config from `path` safely:
    /// - Missing file: creates and persists default config.
    /// - Transient I/O error: retries briefly, then falls back to in-memory defaults without overwriting.
    /// - Corrupt/invalid TOML: backs up the broken file to `<file>.bak` and returns in-memory
    ///   defaults without silently wiping the user's configuration.
    pub fn load_from_path(path: &Path) -> Self {
        for attempt in 0..4u64 {
            match fs::read_to_string(path) {
                Ok(text) => match Self::parse_toml(&text) {
                    Ok(cfg) => return cfg,
                    Err(_) => {
                        let mut bak_os = path.as_os_str().to_os_string();
                        bak_os.push(".bak");
                        let bak_path = PathBuf::from(bak_os);
                        let _ = fs::copy(path, &bak_path);
                        return Self::default();
                    }
                },
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    let cfg = Self::default();
                    let _ = cfg.save_to_path(path);
                    return cfg;
                }
                Err(err) if is_transient_win_io_error(&err) && attempt < 3 => {
                    std::thread::sleep(Duration::from_millis(12 * (attempt + 1)));
                }
                Err(_) => return Self::default(),
            }
        }
        Self::default()
    }

    pub fn save_config_only(&self) -> Result<(), String> {
        self.save_to_path(Self::config_path())
    }

    /// Atomically persists TOML config via a sibling temp file + `sync_all` + retryable rename so
    /// concurrent daemon/settings reads or antivirus scans never observe a truncated file.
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
        let mut last_err = None;
        for attempt in 0..5u64 {
            match fs::rename(&tmp_path, path) {
                Ok(()) => return Ok(()),
                Err(err) if is_transient_win_io_error(&err) && attempt < 4 => {
                    last_err = Some(err);
                    std::thread::sleep(Duration::from_millis(15 * (attempt + 1)));
                }
                Err(err) => {
                    last_err = Some(err);
                    break;
                }
            }
        }
        let _ = fs::remove_file(&tmp_path);
        Err(last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "failed to atomically replace config".into()))
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_config_only()?;
        sync_autostart(self.launch_at_startup);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;

    #[test]
    fn backdrop_materials_parse_cleanly() {
        let sys: AppConfig =
            toml::from_str("backdrop = \"system\"\nmaterial_tint = 0.25").expect("parse system");
        assert_eq!(sys.backdrop, BackdropMaterial::System);
        assert_eq!(
            sys.backdrop.effective_for(SystemBackdropSupport::MicaAlt),
            BackdropMaterial::System
        );
        assert_eq!(
            sys.backdrop.effective_for(SystemBackdropSupport::MicaOnly),
            BackdropMaterial::System
        );
        assert_eq!(
            sys.backdrop.effective_for(SystemBackdropSupport::Unsupported),
            BackdropMaterial::Solid
        );

        let solid: AppConfig = toml::from_str("backdrop = \"solid\"").expect("parse solid");
        assert_eq!(solid.backdrop, BackdropMaterial::Solid);
        assert_eq!(
            solid.backdrop.effective_for(SystemBackdropSupport::MicaAlt),
            BackdropMaterial::Solid
        );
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
    fn presets_share_uniform_size_and_sanitize_handles_nan_and_inf() {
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

        mac.aspect_ratio = f32::NAN;
        mac.corner_radius = f32::INFINITY;
        mac.badge_height = f32::NEG_INFINITY;
        mac.opacity = f32::NAN;
        mac.font_size = f32::NAN;
        mac.font_family = "  Consolas\r\n ".to_string();
        mac.sanitize();
        assert!(mac.aspect_ratio.is_finite() && (mac.aspect_ratio - 1.0).abs() < 0.001);
        assert!(mac.corner_radius.is_finite() && (mac.corner_radius - 0.58).abs() < 0.001);
        assert!(mac.badge_height.is_finite() && (mac.badge_height - 26.0).abs() < 0.001);
        assert!(mac.opacity.is_finite() && (mac.opacity - 1.0).abs() < 0.001);
        assert!(mac.font_size.is_finite() && (mac.font_size - 12.0).abs() < 0.001);
        assert_eq!(mac.font_family, "Consolas");
        assert!(AppConfig::default().font_family.is_empty());

        let legacy: AppConfig = toml::from_str("enabled = true\n").expect("legacy toml");
        assert!(legacy.font_family.is_empty());
    }

    #[test]
    fn anticheat_action_three_state_eliminates_dead_exit_zone() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.anticheat_action(), AnticheatAction::Pause);
        assert!(cfg.is_anticheat_guard_enabled());

        cfg.set_anticheat_action(AnticheatAction::Exit);
        assert_eq!(cfg.anticheat_action(), AnticheatAction::Exit);
        assert!(cfg.stop_on_anticheat && cfg.exit_on_anticheat);

        // Legacy config with stop_on_anticheat = false, exit_on_anticheat = true still exits cleanly
        cfg.stop_on_anticheat = false;
        cfg.exit_on_anticheat = true;
        assert_eq!(cfg.anticheat_action(), AnticheatAction::Exit);
        assert!(cfg.is_anticheat_guard_enabled());

        cfg.set_anticheat_action(AnticheatAction::Disabled);
        assert_eq!(cfg.anticheat_action(), AnticheatAction::Disabled);
        assert!(!cfg.is_anticheat_guard_enabled());
    }

    #[test]
    fn badge_card_size_and_visual_style_match_expectations() {
        let def = AppConfig::default();
        let (w_cn, h_cn, _) = compute_badge_card_size(
            "中",
            false,
            def.badge_height,
            def.font_size,
            def.aspect_ratio,
            1.0,
        );
        let (w_en, h_en, _) = compute_badge_card_size(
            "EN",
            false,
            def.badge_height,
            def.font_size,
            def.aspect_ratio,
            1.0,
        );
        assert_eq!((w_cn, h_cn), (26, 26));
        assert_eq!((w_en, h_en), (26, 26));

        let (w_big, h_big, _) = compute_badge_card_size("EN", false, 26.0, 24.0, 1.0, 1.0);
        assert_eq!(h_big, 26);
        assert!(w_big > 26, "expected EN to widen at 24px font, got {w_big}");

        let light_style = BadgeVisualStyle::compute("中", false, def.color_cn, &def, true, false, 1.0);
        assert_eq!(light_style.effective_fg, [24, 28, 36]);
        let dark_style = BadgeVisualStyle::compute("中", false, def.color_cn, &def, true, true, 1.0);
        assert_eq!(dark_style.effective_fg, [246, 248, 252]);
    }

    #[test]
    fn ime_detection_config_and_custom_rules_roundtrip_toml() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.anchor_target, AnchorTarget::CaretOnly);
        assert_eq!(cfg.ime_detection_mode, ImeDetectionMode::Auto);
        assert_eq!(cfg.ime_custom_base_state, ImeRuleTarget::En);
        assert!(cfg.ime_custom_rules.is_empty());

        // Legacy `fallback_to_mouse = true` migrates seamlessly to `CaretOrMouse` on load.
        let legacy =
            AppConfig::parse_toml("fallback_to_mouse = true").expect("parse legacy fallback");
        assert_eq!(legacy.anchor_target, AnchorTarget::CaretOrMouse);
        assert!(!toml::to_string_pretty(&legacy).unwrap().contains("fallback_to_mouse"));

        let explicit = AppConfig::parse_toml(
            "anchor_target = \"caret_only\"\nfallback_to_mouse = true",
        )
        .expect("explicit anchor_target takes precedence");
        assert_eq!(explicit.anchor_target, AnchorTarget::CaretOnly);

        cfg.anchor_target = AnchorTarget::AlwaysMouse;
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
        assert_eq!(parsed.anchor_target, AnchorTarget::AlwaysMouse);
        assert_eq!(parsed.ime_detection_mode, ImeDetectionMode::Custom);
        assert_eq!(parsed.ime_custom_base_state, ImeRuleTarget::Cn);
        assert_eq!(parsed.ime_custom_rules, cfg.ime_custom_rules);
    }

    #[test]
    fn single_instance_mutex_prevents_duplicates_and_releases_on_drop() {
        let name = w!("Local\\ImeCueUnitTestSingleInstanceMutex_v1");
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
            "ime_cue_cfg_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let cfg_path = base.join("config.toml");

        // 1. Missing file creates default atomically
        let loaded = AppConfig::load_from_path(&cfg_path);
        assert_eq!(loaded, AppConfig::default());
        assert!(cfg_path.exists());

        // 2. Atomic save updates cleanly and `try_load_from_path` reads it back
        let custom = AppConfig {
            duration_ms: 1850,
            anchor_target: AnchorTarget::CaretOrMouse,
            ..Default::default()
        };
        custom.save_to_path(&cfg_path).expect("atomic save");
        let reloaded = AppConfig::try_load_from_path(&cfg_path).expect("try_load");
        assert_eq!(reloaded.duration_ms, 1850);
        assert_eq!(reloaded.anchor_target, AnchorTarget::CaretOrMouse);

        // 3. Corrupt TOML backs up to `.bak` and does NOT wipe original file
        let broken = "enabled = true\n[[[not valid toml";
        fs::write(&cfg_path, broken).expect("write broken");
        assert!(AppConfig::try_load_from_path(&cfg_path).is_none());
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
        assert!(is_builtin_blacklisted_process("ime-cue-settings.exe"));
        assert!(is_builtin_blacklisted_process("IME-CUE-SETTINGS.EXE"));
        assert!(cfg.is_process_blacklisted("ime-cue-settings.exe"));
        assert!(!cfg.is_process_blacklisted("notepad.exe"));
    }

    #[test]
    fn portable_and_installed_config_path_detection() {
        let root = std::env::temp_dir().join(format!(
            "ime_cue_portable_detect_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let appdata = root.join("RoamingAppData");

        // 1. Standard Program Files & per-user AppData\Local\Programs -> Installed mode
        let pf_dir = root.join("Program Files").join("ImeCue");
        fs::create_dir_all(&pf_dir).unwrap();
        let (path, portable) = resolve_config_location(Some(&pf_dir), Some(&appdata));
        assert!(!portable);
        assert_eq!(path, appdata.join("ImeCue").join("config.toml"));

        let per_user_dir = root
            .join("AppData")
            .join("Local")
            .join("Programs")
            .join("ImeCue");
        fs::create_dir_all(&per_user_dir).unwrap();
        let (path, portable) = resolve_config_location(Some(&per_user_dir), Some(&appdata));
        assert!(!portable);
        assert_eq!(path, appdata.join("ImeCue").join("config.toml"));

        // 2. Custom install path containing Inno Setup uninstaller -> Installed mode
        let custom_installed = root.join("CustomApps").join("ImeCue");
        fs::create_dir_all(&custom_installed).unwrap();
        fs::write(custom_installed.join("unins000.exe"), b"").unwrap();
        let (path, portable) = resolve_config_location(Some(&custom_installed), Some(&appdata));
        assert!(!portable);
        assert_eq!(path, appdata.join("ImeCue").join("config.toml"));

        // 3. Explicit `.portable` marker overrides installed dir detection -> Portable mode
        fs::write(custom_installed.join(".portable"), b"").unwrap();
        let (path, portable) = resolve_config_location(Some(&custom_installed), Some(&appdata));
        assert!(portable);
        assert_eq!(path, custom_installed.join("config.toml"));

        // 4. Existing sibling `config.toml` preserves portable mode even in Program Files
        fs::write(pf_dir.join("config.toml"), b"").unwrap();
        let (path, portable) = resolve_config_location(Some(&pf_dir), Some(&appdata));
        assert!(portable);
        assert_eq!(path, pf_dir.join("config.toml"));

        // 5. Ordinary user folder without uninstaller -> Portable mode
        let plain_dir = root.join("Tools").join("ImeCue");
        fs::create_dir_all(&plain_dir).unwrap();
        let (path, portable) = resolve_config_location(Some(&plain_dir), Some(&appdata));
        assert!(portable);
        assert_eq!(path, plain_dir.join("config.toml"));

        let _ = fs::remove_dir_all(&root);
    }
}
