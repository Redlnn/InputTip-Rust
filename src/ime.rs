use crate::config::{AppConfig, ImeCustomRule, ImeDetectionMode, ImeRuleTarget};
use crate::state_machine::InputStatus;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, VK_CAPITAL,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD, ITfInputProcessorProfileMgr,
    ITfInputProcessorProfiles, TF_INPUTPROCESSORPROFILE, TF_IPP_FLAG_ACTIVE,
    TF_PROFILETYPE_INPUTPROCESSOR,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GUITHREADINFO, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW, WM_IME_CONTROL,
};
use windows::core::{GUID, Interface, PCWSTR, PWSTR, w};

pub const IMC_GETCONVERSIONMODE: usize = 0x0001;
pub const IMC_GETOPENSTATUS: usize = 0x0005;

pub const IME_CMODE_NATIVE: usize = 0x0001;
pub const IME_CMODE_KATAKANA: usize = 0x0002;
pub const IME_CMODE_FULLSHAPE: usize = 0x0008;
pub const IME_CMODE_ROMAN: usize = 0x0010;
pub const IME_CMODE_NOCONVERSION: usize = 0x0100;
pub const IME_CMODE_SYMBOL: usize = 0x0400;

#[derive(Debug, Clone)]
pub struct FocusTarget {
    pub fg_hwnd: HWND,
    pub focus_hwnd: HWND,
    pub gti: GUITHREADINFO,
    pub process_name: String,
    pub pid: u32,
}

#[derive(Debug, Default)]
pub struct ProcessNameCache {
    last_pid: u32,
    last_name: String,
}

impl ProcessNameCache {
    pub fn resolve(&mut self, pid: u32) -> String {
        if pid == 0 {
            return String::new();
        }
        if pid == self.last_pid {
            return self.last_name.clone();
        }
        let name = query_process_basename(pid);
        self.last_pid = pid;
        self.last_name = name.clone();
        name
    }

    pub fn invalidate(&mut self) {
        self.last_pid = 0;
        self.last_name.clear();
    }
}

pub fn resolve_focus_target(proc_cache: &mut ProcessNameCache) -> Option<FocusTarget> {
    unsafe {
        let fg_hwnd = GetForegroundWindow();
        if fg_hwnd.is_invalid() || fg_hwnd.0.is_null() {
            return None;
        }

        // Handle UWP ApplicationFrameWindow -> inner Windows.UI.Core.CoreWindow
        let class_name = get_window_class(fg_hwnd);
        let effective_top = if class_name == "ApplicationFrameWindow" {
            FindWindowExW(
                Some(fg_hwnd),
                None,
                w!("Windows.UI.Core.CoreWindow"),
                None,
            )
            .ok()
            .filter(|h| !h.is_invalid() && !h.0.is_null())
            .unwrap_or(fg_hwnd)
        } else {
            fg_hwnd
        };

        let mut pid: u32 = 0;
        let tid = GetWindowThreadProcessId(effective_top, Some(&mut pid));
        let mut gti = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let _ = GetGUIThreadInfo(tid, &mut gti);

        let focus_hwnd = if !gti.hwndFocus.is_invalid() && !gti.hwndFocus.0.is_null() {
            gti.hwndFocus
        } else {
            effective_top
        };

        let mut real_pid = pid;
        let _ = GetWindowThreadProcessId(focus_hwnd, Some(&mut real_pid));
        let process_name = proc_cache.resolve(real_pid);

        Some(FocusTarget {
            fg_hwnd,
            focus_hwnd,
            gti,
            process_name,
            pid: real_pid,
        })
    }
}

pub fn get_window_class(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf);
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

fn query_process_basename(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(hproc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 260];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(hproc);
        if ok && size > 0 {
            let full = String::from_utf16_lossy(&buf[..size as usize]);
            Path::new(&full)
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        } else {
            String::new()
        }
    }
}

/// Strategy used by built-in IME profiles to decode `(open, conv)` into `InputStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinStrategy {
    /// Conversion-mode NATIVE bit driven (`open != 0 && !NOCONVERSION && (conv & NATIVE) != 0`).
    ConversionNativeBit,
    /// Open-status first with seamless fallback to conversion-mode & per-profile differential learning.
    OpenStatusFirst,
    /// Per-TSF-profile adaptive differential learning (supports non-binary open values such as 1/3).
    AdaptiveDifferential,
    /// Japanese 5-state decoding (Hiragana / Katakana full & half / Alpha full & half).
    JapaneseMultiMode,
    /// Korean 2-state decoding (Hangul / Alpha).
    KoreanMultiMode,
}

impl BuiltinStrategy {
    pub fn label(self) -> &'static str {
        match self {
            Self::ConversionNativeBit => "转换码 NATIVE 位",
            Self::OpenStatusFirst => "状态码优先 + 兼容",
            Self::AdaptiveDifferential => "自适应差分学习",
            Self::JapaneseMultiMode => "日语五态转换码",
            Self::KoreanMultiMode => "韩语双态转换码",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BuiltinImeProfile {
    pub id: &'static str,
    pub name: &'static str,
    pub lang_tag: &'static str,
    pub clsid_list: &'static [&'static str],
    pub name_keywords: &'static [&'static str],
    pub dll_keywords: &'static [&'static str],
    pub strategy: BuiltinStrategy,
    pub typical_codes: &'static str,
    pub note: &'static str,
}

/// Built-in feature table of mainstream CJK IMEs identified via Windows TSF CLSID / profile metadata.
pub const BUILTIN_IME_PROFILES: &[BuiltinImeProfile] = &[
    BuiltinImeProfile {
        id: "ms_pinyin",
        name: "微软拼音",
        lang_tag: "zh-CN",
        clsid_list: &["{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}"],
        name_keywords: &["microsoft pinyin", "微软拼音", "微軟拼音"],
        dll_keywords: &["chsime", "imsc"],
        strategy: BuiltinStrategy::ConversionNativeBit,
        typical_codes: "中: open=1, conv=1025/1 · 英: open=1, conv=1024/0",
        note: "系统原生 TSF 拼音，按转换码 NATIVE 位直判，零冷启动误判",
    },
    BuiltinImeProfile {
        id: "ms_wubi",
        name: "微软五笔",
        lang_tag: "zh-CN",
        clsid_list: &["{6A498709-E00B-4C45-A018-8F9E4081AE40}"],
        name_keywords: &["microsoft wubi", "微软五笔", "微軟五筆"],
        dll_keywords: &["chswb"],
        strategy: BuiltinStrategy::ConversionNativeBit,
        typical_codes: "中: open=1, conv=1025/1 · 英: open=1, conv=1024/0",
        note: "系统原生 TSF 五笔，与微软拼音共用转换码规范",
    },
    BuiltinImeProfile {
        id: "ms_trad",
        name: "微软繁体 (注音/仓颉/速成)",
        lang_tag: "zh-TW",
        clsid_list: &[
            "{B115690A-EA02-48D5-A231-E3578D2FDF80}",
            "{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}",
            "{E429B25A-E5D3-4D1F-9BE3-0C608477E3A1}",
        ],
        name_keywords: &[
            "bopomofo",
            "注音",
            "changjie",
            "仓颉",
            "倉頡",
            "microsoft quick",
            "速成",
            "dayi",
            "大易",
            "traditional array",
            "行列",
        ],
        dll_keywords: &["chtime", "imtc"],
        strategy: BuiltinStrategy::ConversionNativeBit,
        typical_codes: "中: open=1, conv=1025/1 · 英: open=1, conv=0",
        note: "Windows 繁体中文 TSF 输入法族，遵循转换码 NATIVE 位",
    },
    BuiltinImeProfile {
        id: "rime_weasel",
        name: "小狼毫 (Rime / Weasel)",
        lang_tag: "zh-CN",
        clsid_list: &["{A3F4CDED-B1E9-41EE-9CA6-7B4D0DE6CB0A}"],
        name_keywords: &["小狼毫", "weasel", "rime"],
        dll_keywords: &["weasel"],
        strategy: BuiltinStrategy::ConversionNativeBit,
        typical_codes: "中: open=1, conv=1/1025 · 英: open=1, conv=0/1024",
        note: "开源 Rime Windows 前端，TSF 转换码同步汉字/西文模式",
    },
    BuiltinImeProfile {
        id: "wetype",
        name: "微信输入法 (WeType)",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["微信输入法", "微信键盘", "微信", "wetype", "wechat"],
        dll_keywords: &["wetype"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1025 · 英: open=0",
        note: "状态码开关驱动为主，同时兼容新版转换码模式",
    },
    BuiltinImeProfile {
        id: "sogou",
        name: "搜狗输入法 (拼音/五笔)",
        lang_tag: "zh-CN",
        clsid_list: &[
            "{E7EA138E-69F8-11D7-A6EA-00065B844310}",
            "{E7EA138F-69F8-11D7-A6EA-00065B844310}",
            "{E459B4A8-1D5A-4A2E-A92A-3FC3F9F1F5C1}",
        ],
        name_keywords: &["搜狗", "sogou"],
        dll_keywords: &["sogou"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1025 · 英: open=0 或 conv=1024",
        note: "兼容传统状态码与 TSF 转换码两种版本实现",
    },
    BuiltinImeProfile {
        id: "baidu",
        name: "百度输入法",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["百度", "baidu"],
        dll_keywords: &["baidu"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1025 · 英: open=0",
        note: "状态码优先识别，兼容标准转换码",
    },
    BuiltinImeProfile {
        id: "qq_ime",
        name: "QQ 输入法 (拼音/五笔)",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["qq拼音", "qq五笔", "qq输入法", "qqpy", "qqwb"],
        dll_keywords: &["qqpy", "qqwb", "qqwubi"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1025 · 英: open=0",
        note: "状态码优先识别，兼容标准转换码",
    },
    BuiltinImeProfile {
        id: "shouxin",
        name: "手心输入法 (PalmInput)",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["手心", "palminput"],
        dll_keywords: &["palminput", "palmime"],
        strategy: BuiltinStrategy::AdaptiveDifferential,
        typical_codes: "状态码 0/1 或 1/3 跳变",
        note: "按独立 TSF Profile 学习实际跳变轴，原生兼容 1/3 等非二值状态码",
    },
    BuiltinImeProfile {
        id: "iflytek",
        name: "讯飞输入法 (iFlyIME)",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["讯飞", "訊飛", "ifly"],
        dll_keywords: &["ifly"],
        strategy: BuiltinStrategy::AdaptiveDifferential,
        typical_codes: "状态码 0/1 或 1/3 跳变",
        note: "按独立 TSF Profile 学习状态码/转换码跳变特征",
    },
    BuiltinImeProfile {
        id: "classic_cn",
        name: "冰凌 / 极点 / 谷歌拼音",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["冰凌", "bingling", "极点", "freewb", "谷歌拼音", "google pinyin"],
        dll_keywords: &["bingling", "freewb", "googlepinyin"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1 · 英: open=0",
        note: "经典码表与轻量中文输入法，按状态码优先识别",
    },
    BuiltinImeProfile {
        id: "jp_ime",
        name: "日文 IME (微软 / Google / ATOK)",
        lang_tag: "ja-JP",
        clsid_list: &["{03B5835F-F03C-411B-9CE2-AA23E1171E36}"],
        name_keywords: &["japanese", "hiragana", "atok", "日本語"],
        dll_keywords: &["imjp", "googleimeja"],
        strategy: BuiltinStrategy::JapaneseMultiMode,
        typical_codes: "あ(9) / カ(11) / ｶ(3) / Ａ(8) / a(0)",
        note: "完整区分平假名、全/半角片假名、全/半角字母五种状态",
    },
    BuiltinImeProfile {
        id: "kr_ime",
        name: "韩文 IME (微软 / Hancom)",
        lang_tag: "ko-KR",
        clsid_list: &[
            "{A028AE76-01B1-46C2-99C4-ACD9858AE02F}",
            "{A1E2B86B-924A-4D43-80F6-8A820DF7190F}",
        ],
        name_keywords: &["korean", "hangul", "hancom", "한국어"],
        dll_keywords: &["imkr"],
        strategy: BuiltinStrategy::KoreanMultiMode,
        typical_codes: "가: open=1, conv&1!=0 · a: open=0 或 conv&1==0",
        note: "原生区分韩文谚文与拉丁字母状态",
    },
];

pub fn find_builtin_profile_by_id(id: &str) -> Option<&'static BuiltinImeProfile> {
    BUILTIN_IME_PROFILES.iter().find(|p| p.id == id)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ImeIdentityKey {
    Tsf {
        clsid: String,
        profile_guid: String,
        lang_id: u16,
    },
    Hkl(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImeIdentity {
    pub key: ImeIdentityKey,
    pub is_tsf: bool,
    pub lang_id: u16,
    pub hkl: usize,
    pub clsid: String,
    pub profile_guid: String,
    pub display_name: String,
    pub dll_name: String,
    pub builtin_id: Option<&'static str>,
}

impl ResolvedImeIdentity {
    pub fn builtin_profile(&self) -> Option<&'static BuiltinImeProfile> {
        self.builtin_id.and_then(find_builtin_profile_by_id)
    }

    /// Suggested compact filter string when user clicks "填入当前输入法".
    pub fn preferred_rule_filter(&self) -> String {
        if !self.display_name.is_empty() {
            self.display_name.clone()
        } else if !self.clsid.is_empty() {
            self.clsid.clone()
        } else {
            format!("0x{:08X}", self.hkl)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeMatchSource {
    CapsLock,
    NonCjkLayout,
    CustomRule { index: usize },
    CustomBaseState,
    BuiltinProfile { id: &'static str, name: &'static str },
    AdaptiveFallback,
    QueryFailed,
}

impl ImeMatchSource {
    pub fn label(&self) -> String {
        match self {
            Self::CapsLock => "大写锁定 (CapsLock)".to_string(),
            Self::NonCjkLayout => "非 CJK 键盘布局".to_string(),
            Self::CustomRule { index } => format!("自定义规则 #{}", index + 1),
            Self::CustomBaseState => "自定义默认状态".to_string(),
            Self::BuiltinProfile { name, .. } => format!("内置特征 · {name}"),
            Self::AdaptiveFallback => "自适应差分学习".to_string(),
            Self::QueryFailed => "IME 通信超时/受限".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImeProbeResult {
    pub status: Option<InputStatus>,
    pub caps_lock: bool,
    pub hkl: usize,
    pub lang_id: u16,
    pub identity: ResolvedImeIdentity,
    pub open: Option<usize>,
    pub conv: Option<usize>,
    pub match_source: ImeMatchSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImeRuleConfig {
    pub mode: ImeDetectionMode,
    pub base_state: ImeRuleTarget,
    pub rules: Vec<ImeCustomRule>,
}

impl Default for ImeRuleConfig {
    fn default() -> Self {
        Self {
            mode: ImeDetectionMode::Auto,
            base_state: ImeRuleTarget::En,
            rules: Vec::new(),
        }
    }
}

impl ImeRuleConfig {
    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self {
            mode: cfg.ime_detection_mode,
            base_state: cfg.ime_custom_base_state,
            rules: cfg.ime_custom_rules.clone(),
        }
    }
}

/// Validates a custom code rule expression (`""`, `"odd"`, `"even"`, `"1/1025"`, `"&1"`, `"!&0x100"`).
pub fn validate_code_rule(expr: &str) -> Result<(), &'static str> {
    let s = expr.trim();
    if s.is_empty() {
        return Ok(());
    }
    let lower = s.to_ascii_lowercase();
    if matches!(lower.as_str(), "odd" | "even") || s == "奇数" || s == "偶数" {
        return Ok(());
    }
    if let Some(rest) = lower.strip_prefix("!&").or_else(|| lower.strip_prefix('&')) {
        return parse_usize_literal(rest.trim())
            .map(|_| ())
            .ok_or("位掩码格式无效，示例: &1 或 &0x400");
    }
    let mut saw_any = false;
    for part in s.split(['/', ',']) {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        saw_any = true;
        if parse_usize_literal(p).is_none() {
            return Err("仅支持数字、/ 分隔多值、odd/even 或 &掩码");
        }
    }
    if saw_any {
        Ok(())
    } else {
        Err("规则格式无效")
    }
}

/// Evaluates whether a numeric IME status/conversion code matches a user rule expression.
pub fn match_code_rule(value: usize, expr: &str) -> bool {
    let s = expr.trim();
    if s.is_empty() {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    if lower == "odd" || s == "奇数" {
        return (value & 1) == 1;
    }
    if lower == "even" || s == "偶数" {
        return (value & 1) == 0;
    }
    if let Some(rest) = lower.strip_prefix("!&") {
        return parse_usize_literal(rest.trim())
            .map(|mask| (value & mask) == 0)
            .unwrap_or(false);
    }
    if let Some(rest) = lower.strip_prefix('&') {
        return parse_usize_literal(rest.trim())
            .map(|mask| (value & mask) != 0)
            .unwrap_or(false);
    }
    s.split(['/', ','])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .any(|p| parse_usize_literal(p).map(|n| n == value).unwrap_or(false))
}

/// Formats a rule expression into concise human-readable Chinese text for display in UI lists.
pub fn describe_code_rule(expr: &str) -> String {
    let s = expr.trim();
    if s.is_empty() {
        return "不限制".to_string();
    }
    let lower = s.to_ascii_lowercase();
    if lower == "odd" || s == "奇数" {
        return "奇数".to_string();
    }
    if lower == "even" || s == "偶数" {
        return "偶数".to_string();
    }
    s.to_string()
}

/// Checks whether a rule's optional `ime_filter` matches a resolved TSF/HKL identity.
pub fn match_ime_filter(identity: &ResolvedImeIdentity, filter: &str) -> bool {
    let needle = filter.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    if identity.display_name.to_ascii_lowercase().contains(&needle)
        || identity.clsid.to_ascii_lowercase().contains(&needle)
        || identity.profile_guid.to_ascii_lowercase().contains(&needle)
        || identity.dll_name.to_ascii_lowercase().contains(&needle)
        || format!("0x{:08x}", identity.hkl).contains(&needle)
    {
        return true;
    }
    if let Some(bp) = identity.builtin_profile()
        && (bp.id.to_ascii_lowercase().contains(&needle)
            || bp.name.to_ascii_lowercase().contains(&needle))
    {
        return true;
    }
    false
}

/// Formats bit flags of an `IMC_GETCONVERSIONMODE` value for the live diagnostics UI.
pub fn format_conv_flags(conv: usize) -> String {
    if conv == 0 {
        return "ALPHANUMERIC".to_string();
    }
    let mut parts = Vec::new();
    if (conv & IME_CMODE_NATIVE) != 0 {
        parts.push("NATIVE");
    }
    if (conv & IME_CMODE_KATAKANA) != 0 {
        parts.push("KATAKANA");
    }
    if (conv & IME_CMODE_FULLSHAPE) != 0 {
        parts.push("FULLSHAPE");
    }
    if (conv & IME_CMODE_ROMAN) != 0 {
        parts.push("ROMAN");
    }
    if (conv & IME_CMODE_NOCONVERSION) != 0 {
        parts.push("NOCONV");
    }
    if (conv & IME_CMODE_SYMBOL) != 0 {
        parts.push("SYMBOL");
    }
    if parts.is_empty() {
        format!("0x{conv:X}")
    } else {
        parts.join(" | ")
    }
}

pub fn lang_id_short_tag(lang_id: u16) -> &'static str {
    match lang_id {
        0x0804 => "zh-CN",
        0x0404 => "zh-TW",
        0x0C04 => "zh-HK",
        0x1004 => "zh-SG",
        0x0411 => "ja-JP",
        0x0412 => "ko-KR",
        0x0409 => "en-US",
        0x0809 => "en-GB",
        _ => match lang_id & 0x03FF {
            0x04 => "zh",
            0x11 => "ja",
            0x12 => "ko",
            0x09 => "en",
            _ => "other",
        },
    }
}

fn parse_usize_literal(s: &str) -> Option<usize> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<usize>().ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum LearnedAxis {
    #[default]
    Undecided,
    OpenBinary,
    OpenNonBinary {
        cn_open: usize,
    },
    ConversionNative,
}

#[derive(Debug, Default, Clone)]
struct ProfileAdaptation {
    last_hwnd: isize,
    last_open: Option<usize>,
    last_conv: Option<usize>,
    axis: LearnedAxis,
}

impl ProfileAdaptation {
    fn observe(&mut self, hwnd_raw: isize, open: usize, conv: usize) {
        if self.last_hwnd != hwnd_raw {
            self.last_hwnd = hwnd_raw;
            self.last_open = Some(open);
            self.last_conv = Some(conv);
            return;
        }
        let (Some(prev_open), Some(prev_conv)) = (self.last_open, self.last_conv) else {
            self.last_open = Some(open);
            self.last_conv = Some(conv);
            return;
        };

        let open_changed = open != prev_open;
        let conv_changed = conv != prev_conv;

        if conv_changed && !open_changed {
            self.axis = LearnedAxis::ConversionNative;
        } else if open_changed && !conv_changed {
            if open > 1 || prev_open > 1 {
                self.axis = LearnedAxis::OpenNonBinary {
                    cn_open: open.max(prev_open),
                };
            } else {
                self.axis = LearnedAxis::OpenBinary;
            }
        } else if open_changed && conv_changed {
            self.axis = LearnedAxis::ConversionNative;
        }

        self.last_open = Some(open);
        self.last_conv = Some(conv);
    }
}

/// Cross-process TSF + Built-in IME Feature Table + Custom Rule Override detector
/// with zero-thread-churn CapsLock caching and per-profile adaptive differential learning.
#[derive(Default)]
pub struct ImeDetector {
    tsf_init_attempted: bool,
    tsf_mgr: Option<ITfInputProcessorProfileMgr>,
    tsf_profiles: Option<ITfInputProcessorProfiles>,
    identity_cache: HashMap<ImeIdentityKey, ResolvedImeIdentity>,
    profile_adaptations: HashMap<ImeIdentityKey, ProfileAdaptation>,
    cached_caps: Option<bool>,
}

impl ImeDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invalidate_caps_cache(&mut self) {
        self.cached_caps = None;
    }

    pub fn reset_adaptations(&mut self) {
        self.profile_adaptations.clear();
    }

    fn ensure_tsf(&mut self) {
        if self.tsf_init_attempted {
            return;
        }
        self.tsf_init_attempted = true;
        unsafe {
            if let Ok(mgr) = CoCreateInstance::<_, ITfInputProcessorProfileMgr>(
                &CLSID_TF_InputProcessorProfiles,
                None,
                CLSCTX_INPROC_SERVER,
            ) {
                self.tsf_profiles = mgr.cast::<ITfInputProcessorProfiles>().ok();
                self.tsf_mgr = Some(mgr);
            }
        }
    }

    fn is_caps_lock_active(&mut self, force_refresh: bool) -> bool {
        let async_touched =
            unsafe { (GetAsyncKeyState(VK_CAPITAL.0 as i32) as u16 & 0x8001) != 0 };
        if self.cached_caps.is_none() || force_refresh || async_touched {
            let live = is_caps_lock_active_live();
            self.cached_caps = Some(live);
            live
        } else {
            self.cached_caps.unwrap_or(false)
        }
    }

    /// Resolves the active TSF profile (or HKL fallback) for `focus_hwnd`, cached by `(CLSID, Profile, LangID)`.
    pub fn resolve_identity(&mut self, _focus_hwnd: HWND, hkl_val: usize) -> ResolvedImeIdentity {
        let lang_id = (hkl_val & 0xFFFF) as u16;
        let key = self.query_active_identity_key(hkl_val, lang_id);

        if let Some(cached) = self.identity_cache.get(&key) {
            let mut out = cached.clone();
            out.hkl = hkl_val;
            return out;
        }

        let resolved = self.build_resolved_identity(key.clone(), hkl_val, lang_id);
        if self.identity_cache.len() > 64 {
            self.identity_cache.clear();
        }
        self.identity_cache.insert(key, resolved.clone());
        resolved
    }

    fn query_active_identity_key(&mut self, hkl_val: usize, lang_id: u16) -> ImeIdentityKey {
        self.ensure_tsf();

        if let Some(ref mgr) = self.tsf_mgr {
            unsafe {
                let mut prof = TF_INPUTPROCESSORPROFILE::default();
                if mgr
                    .GetActiveProfile(&GUID_TFCAT_TIP_KEYBOARD, &mut prof)
                    .is_ok()
                    && prof.langid == lang_id
                {
                    if prof.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR
                        && prof.clsid != GUID::zeroed()
                    {
                        return ImeIdentityKey::Tsf {
                            clsid: format_guid(&prof.clsid),
                            profile_guid: format_guid(&prof.guidProfile),
                            lang_id,
                        };
                    }
                    return ImeIdentityKey::Hkl(hkl_val);
                }

                // Per-window input method mode or language mismatch: scan active KEYBOARD profile for `lang_id`
                // (Strictly filter `catid == GUID_TFCAT_TIP_KEYBOARD` and `p.langid == lang_id` so system
                // non-keyboard TIPs like 0xFFFF "Tablet PC Correction / 触控输入更正" or Speech are never matched!)
                if let Ok(enumerator) = mgr.EnumProfiles(lang_id) {
                    let mut batch = [TF_INPUTPROCESSORPROFILE::default(); 8];
                    loop {
                        let mut fetched: u32 = 0;
                        let hr = enumerator.Next(&mut batch, &mut fetched);
                        for p in &batch[..(fetched as usize).min(batch.len())] {
                            if (p.dwFlags & TF_IPP_FLAG_ACTIVE) != 0
                                && p.langid == lang_id
                                && p.langid != 0xFFFF
                                && p.catid == GUID_TFCAT_TIP_KEYBOARD
                            {
                                if p.dwProfileType == TF_PROFILETYPE_INPUTPROCESSOR
                                    && p.clsid != GUID::zeroed()
                                {
                                    return ImeIdentityKey::Tsf {
                                        clsid: format_guid(&p.clsid),
                                        profile_guid: format_guid(&p.guidProfile),
                                        lang_id,
                                    };
                                }
                                return ImeIdentityKey::Hkl(hkl_val);
                            }
                        }
                        if hr.is_err() || fetched == 0 {
                            break;
                        }
                    }
                }
            }
        }

        // Read-only registry fallback (works even if COM isn't initialized on the calling thread)
        if let Some((clsid, profile_guid)) = read_hkcu_default_tsf_assembly(lang_id) {
            return ImeIdentityKey::Tsf {
                clsid,
                profile_guid,
                lang_id,
            };
        }

        ImeIdentityKey::Hkl(hkl_val)
    }

    fn build_resolved_identity(
        &self,
        key: ImeIdentityKey,
        hkl_val: usize,
        lang_id: u16,
    ) -> ResolvedImeIdentity {
        let primary_lang = lang_id & 0x03FF;
        match &key {
            ImeIdentityKey::Tsf {
                clsid,
                profile_guid,
                lang_id,
            } => {
                let mut display_name = String::new();
                if let (Some(profiles), Some(clsid_g), Some(prof_g)) = (
                    self.tsf_profiles.as_ref(),
                    parse_guid(clsid),
                    parse_guid(profile_guid),
                ) {
                    unsafe {
                        if let Ok(bstr) =
                            profiles.GetLanguageProfileDescription(&clsid_g, *lang_id, &prof_g)
                        {
                            let s = String::from_utf16_lossy(&bstr);
                            if !s.trim().is_empty() {
                                display_name = s.trim().to_string();
                            }
                        }
                    }
                }
                if display_name.is_empty() {
                    display_name = read_tsf_profile_description(clsid, *lang_id, profile_guid)
                        .or_else(|| read_clsid_default_name(clsid))
                        .unwrap_or_else(|| default_lang_display_name(*lang_id).to_string());
                }
                let dll_name = read_clsid_inproc_dll_basename(clsid).unwrap_or_default();
                let builtin_id = match_builtin_profile(
                    clsid,
                    &display_name,
                    &dll_name,
                    primary_lang,
                )
                .map(|p| p.id);

                let clsid_owned = clsid.clone();
                let profile_owned = profile_guid.clone();
                let lang_val = *lang_id;
                ResolvedImeIdentity {
                    key,
                    is_tsf: true,
                    lang_id: lang_val,
                    hkl: hkl_val,
                    clsid: clsid_owned,
                    profile_guid: profile_owned,
                    display_name,
                    dll_name,
                    builtin_id,
                }
            }
            ImeIdentityKey::Hkl(_) => {
                let display_name = default_lang_display_name(lang_id).to_string();
                let builtin_id =
                    match_builtin_profile("", &display_name, "", primary_lang).map(|p| p.id);

                ResolvedImeIdentity {
                    key,
                    is_tsf: false,
                    lang_id,
                    hkl: hkl_val,
                    clsid: String::new(),
                    profile_guid: String::new(),
                    display_name,
                    dll_name: String::new(),
                    builtin_id,
                }
            }
        }
    }

    /// Full diagnostic + state detection entry point used by both daemon and live monitor UI.
    pub fn detect_detailed(
        &mut self,
        focus_hwnd: HWND,
        force_caps_refresh: bool,
        rule_cfg: &ImeRuleConfig,
    ) -> ImeProbeResult {
        let hkl_val = query_keyboard_layout_hkl(focus_hwnd);
        let lang_id = (hkl_val & 0xFFFF) as u16;
        let primary_lang = lang_id & 0x03FF;
        let identity = self.resolve_identity(focus_hwnd, hkl_val);
        let caps_lock = self.is_caps_lock_active(force_caps_refresh);

        // Query IMM open/conv eagerly for CJK so live code monitor ALWAYS shows real codes
        // (even when CapsLock is active!) without adding overhead on non-CJK layouts.
        let is_cjk = matches!(primary_lang, 0x04 | 0x11 | 0x12);
        let (open_opt, conv_opt) = if is_cjk {
            query_ime_open_and_conv(focus_hwnd)
        } else {
            (None, None)
        };

        let (status, match_source) = if caps_lock {
            (
                Some(Self::resolve_caps_status(primary_lang as usize)),
                ImeMatchSource::CapsLock,
            )
        } else if !is_cjk {
            (
                Some(InputStatus::EnglishLayout),
                ImeMatchSource::NonCjkLayout,
            )
        } else {
            self.evaluate_cjk(
                focus_hwnd.0 as isize,
                primary_lang,
                &identity,
                open_opt,
                conv_opt,
                rule_cfg,
            )
        };

        if crate::logger::is_enabled() {
            crate::logger::log_event(
                "ime",
                &format!(
                    "hwnd=0x{:X} hkl=0x{:X} ime='{}' clsid='{}' open={:?} conv={:?} src='{}' -> {:?}",
                    focus_hwnd.0 as usize,
                    hkl_val,
                    identity.display_name,
                    identity.clsid,
                    open_opt,
                    conv_opt,
                    match_source.label(),
                    status
                ),
            );
        }

        ImeProbeResult {
            status,
            caps_lock,
            hkl: hkl_val,
            lang_id,
            identity,
            open: open_opt,
            conv: conv_opt,
            match_source,
        }
    }

    pub fn evaluate_cjk(
        &mut self,
        hwnd_raw: isize,
        primary_lang: u16,
        identity: &ResolvedImeIdentity,
        open_opt: Option<usize>,
        conv_opt: Option<usize>,
        rule_cfg: &ImeRuleConfig,
    ) -> (Option<InputStatus>, ImeMatchSource) {
        // Distinguish real `(0, 0)` from cross-process timeout / UIPI failure `(None, None)`!
        if open_opt.is_none() && conv_opt.is_none() {
            return (None, ImeMatchSource::QueryFailed);
        }
        let open = open_opt.unwrap_or(0);
        let conv = conv_opt.unwrap_or(0);

        match primary_lang {
            0x11 => (
                Some(Self::decode_japanese(open, conv)),
                identity
                    .builtin_profile()
                    .map(|p| ImeMatchSource::BuiltinProfile {
                        id: p.id,
                        name: p.name,
                    })
                    .unwrap_or(ImeMatchSource::BuiltinProfile {
                        id: "jp_ime",
                        name: "日文 IME",
                    }),
            ),
            0x12 => (
                Some(Self::decode_korean(open, conv)),
                identity
                    .builtin_profile()
                    .map(|p| ImeMatchSource::BuiltinProfile {
                        id: p.id,
                        name: p.name,
                    })
                    .unwrap_or(ImeMatchSource::BuiltinProfile {
                        id: "kr_ime",
                        name: "韩文 IME",
                    }),
            ),
            0x04 => self.decode_chinese_with_rules(hwnd_raw, identity, open, conv, rule_cfg),
            _ => (
                Some(InputStatus::EnglishLayout),
                ImeMatchSource::NonCjkLayout,
            ),
        }
    }

    fn decode_chinese_with_rules(
        &mut self,
        hwnd_raw: isize,
        identity: &ResolvedImeIdentity,
        open: usize,
        conv: usize,
        rule_cfg: &ImeRuleConfig,
    ) -> (Option<InputStatus>, ImeMatchSource) {
        // 1. Evaluate enabled custom override rules in order (active in BOTH Auto and Custom modes!)
        let mut has_active_custom_rules = false;
        for (idx, rule) in rule_cfg.rules.iter().enumerate() {
            if !rule.enabled {
                continue;
            }
            has_active_custom_rules = true;
            if match_ime_filter(identity, &rule.ime_filter)
                && match_code_rule(open, &rule.open_rule)
                && match_code_rule(conv, &rule.conv_rule)
            {
                let st = match rule.target {
                    ImeRuleTarget::Cn => InputStatus::ChineseNative,
                    ImeRuleTarget::En => InputStatus::ChineseAscii,
                };
                return (Some(st), ImeMatchSource::CustomRule { index: idx });
            }
        }

        // 2. Pure Custom mode fallback (when at least one enabled rule exists; if empty, fall back to Auto)
        if rule_cfg.mode == ImeDetectionMode::Custom && has_active_custom_rules {
            let st = match rule_cfg.base_state {
                ImeRuleTarget::Cn => InputStatus::ChineseNative,
                ImeRuleTarget::En => InputStatus::ChineseAscii,
            };
            return (Some(st), ImeMatchSource::CustomBaseState);
        }

        // 3. TSF Built-in IME Feature Table -> Per-Profile Adaptive Differential Fallback
        let entry = self
            .profile_adaptations
            .entry(identity.key.clone())
            .or_default();
        entry.observe(hwnd_raw, open, conv);
        let axis = entry.axis;

        if let Some(profile) = identity.builtin_profile() {
            let st = match profile.strategy {
                BuiltinStrategy::ConversionNativeBit => decode_conversion_native_bit(open, conv),
                BuiltinStrategy::OpenStatusFirst => decode_open_status_first(open, conv, axis),
                BuiltinStrategy::AdaptiveDifferential => decode_adaptive(open, conv, axis),
                BuiltinStrategy::JapaneseMultiMode => Self::decode_japanese(open, conv),
                BuiltinStrategy::KoreanMultiMode => Self::decode_korean(open, conv),
            };
            return (
                Some(st),
                ImeMatchSource::BuiltinProfile {
                    id: profile.id,
                    name: profile.name,
                },
            );
        }

        let st = decode_adaptive(open, conv, axis);
        (Some(st), ImeMatchSource::AdaptiveFallback)
    }

    pub fn resolve_caps_status(primary_lang: usize) -> InputStatus {
        if matches!(primary_lang, 0x04 | 0x11 | 0x12) {
            InputStatus::ComboCapsLock
        } else {
            InputStatus::CapsLock
        }
    }

    pub fn decode_japanese(open: usize, conv: usize) -> InputStatus {
        if open == 0 || (conv & IME_CMODE_NOCONVERSION) != 0 {
            InputStatus::JapaneseAlphaHalf
        } else if (conv & IME_CMODE_NATIVE) != 0 {
            if (conv & IME_CMODE_KATAKANA) != 0 {
                if (conv & IME_CMODE_FULLSHAPE) != 0 {
                    InputStatus::JapaneseKatakanaFull
                } else {
                    InputStatus::JapaneseKatakanaHalf
                }
            } else {
                InputStatus::JapaneseHiragana
            }
        } else if (conv & IME_CMODE_FULLSHAPE) != 0 {
            InputStatus::JapaneseAlphaFull
        } else {
            InputStatus::JapaneseAlphaHalf
        }
    }

    pub fn decode_korean(open: usize, conv: usize) -> InputStatus {
        if open != 0 && (conv & IME_CMODE_NOCONVERSION) == 0 && (conv & IME_CMODE_NATIVE) != 0 {
            InputStatus::KoreanHangul
        } else {
            InputStatus::KoreanAlpha
        }
    }
}

fn decode_conversion_native_bit(open: usize, conv: usize) -> InputStatus {
    if open != 0 && (conv & IME_CMODE_NOCONVERSION) == 0 && (conv & IME_CMODE_NATIVE) != 0 {
        InputStatus::ChineseNative
    } else {
        InputStatus::ChineseAscii
    }
}

fn decode_open_status_first(open: usize, conv: usize, axis: LearnedAxis) -> InputStatus {
    if open == 0 {
        return InputStatus::ChineseAscii;
    }
    match axis {
        LearnedAxis::OpenNonBinary { cn_open } => {
            if open == cn_open {
                InputStatus::ChineseNative
            } else {
                InputStatus::ChineseAscii
            }
        }
        LearnedAxis::OpenBinary => InputStatus::ChineseNative,
        LearnedAxis::ConversionNative => decode_conversion_native_bit(open, conv),
        LearnedAxis::Undecided => {
            if conv == 0 {
                InputStatus::ChineseNative
            } else {
                decode_conversion_native_bit(open, conv)
            }
        }
    }
}

fn decode_adaptive(open: usize, conv: usize, axis: LearnedAxis) -> InputStatus {
    match axis {
        LearnedAxis::OpenNonBinary { cn_open } => {
            if open == cn_open {
                InputStatus::ChineseNative
            } else {
                InputStatus::ChineseAscii
            }
        }
        LearnedAxis::OpenBinary => {
            if open != 0 {
                InputStatus::ChineseNative
            } else {
                InputStatus::ChineseAscii
            }
        }
        LearnedAxis::ConversionNative => decode_conversion_native_bit(open, conv),
        LearnedAxis::Undecided => {
            if open == 0 {
                InputStatus::ChineseAscii
            } else if conv == 0 {
                InputStatus::ChineseNative
            } else {
                decode_conversion_native_bit(open, conv)
            }
        }
    }
}

fn match_builtin_profile(
    clsid: &str,
    display_name: &str,
    dll_name: &str,
    primary_lang: u16,
) -> Option<&'static BuiltinImeProfile> {
    if !clsid.is_empty() {
        for p in BUILTIN_IME_PROFILES {
            if p.clsid_list.iter().any(|c| c.eq_ignore_ascii_case(clsid)) {
                return Some(p);
            }
        }
    }

    let name_lower = display_name.to_ascii_lowercase();
    let dll_lower = dll_name.to_ascii_lowercase();

    for p in BUILTIN_IME_PROFILES {
        if !name_lower.is_empty()
            && p.name_keywords
                .iter()
                .any(|kw| name_lower.contains(&kw.to_ascii_lowercase()))
        {
            return Some(p);
        }
        if !dll_lower.is_empty()
            && p.dll_keywords
                .iter()
                .any(|kw| dll_lower.contains(&kw.to_ascii_lowercase()))
        {
            return Some(p);
        }
    }

    match primary_lang {
        0x11 => find_builtin_profile_by_id("jp_ime"),
        0x12 => find_builtin_profile_by_id("kr_ime"),
        _ => None,
    }
}

/// Pure read-only kernel query of the target window thread's HKL (sends zero messages).
pub fn query_keyboard_layout_hkl(focus_hwnd: HWND) -> usize {
    unsafe {
        let tid = GetWindowThreadProcessId(focus_hwnd, None);
        GetKeyboardLayout(tid).0 as usize
    }
}

fn default_lang_display_name(lang_id: u16) -> &'static str {
    match lang_id {
        0x0804 => "中文 (简体)",
        0x0404 => "中文 (繁体)",
        0x0C04 => "中文 (香港)",
        0x0411 => "日文输入法",
        0x0412 => "韩文输入法",
        0x0409 => "英语 (美国) 美式键盘",
        0x0809 => "英语 (英国)",
        _ => match lang_id & 0x03FF {
            0x04 => "中文输入法",
            0x11 => "日文输入法",
            0x12 => "韩文输入法",
            0x09 => "英语键盘",
            _ => "其他键盘布局",
        },
    }
}

fn format_guid(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn parse_guid(s: &str) -> Option<GUID> {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 32 {
        return None;
    }
    let d1 = u32::from_str_radix(&hex[0..8], 16).ok()?;
    let d2 = u16::from_str_radix(&hex[8..12], 16).ok()?;
    let d3 = u16::from_str_radix(&hex[12..16], 16).ok()?;
    let mut d4 = [0u8; 8];
    for (i, slot) in d4.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[16 + i * 2..18 + i * 2], 16).ok()?;
    }
    Some(GUID::from_values(d1, d2, d3, d4))
}

fn reg_read_string(root: HKEY, subkey: &str, value_name: Option<&str>) -> Option<String> {
    let subkey_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Option<Vec<u16>> =
        value_name.map(|v| v.encode_utf16().chain(std::iter::once(0)).collect());
    let val_ptr = val_w
        .as_ref()
        .map(|v| PCWSTR(v.as_ptr()))
        .unwrap_or(PCWSTR::null());

    unsafe {
        let mut buf = [0u16; 512];
        let mut byte_len = (buf.len() * size_of::<u16>()) as u32;
        let status = RegGetValueW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            val_ptr,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut byte_len),
        );
        if status.is_err() || byte_len < 2 {
            return None;
        }
        let u16_len = (byte_len as usize) / 2;
        let end = buf[..u16_len.min(buf.len())]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_len.min(buf.len()));
        let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

fn read_hkcu_default_tsf_assembly(lang_id: u16) -> Option<(String, String)> {
    let subkey = format!(
        "Software\\Microsoft\\CTF\\Assemblies\\0x0000{lang_id:04X}\\{{34745C63-B2F0-4784-8B67-5E12C8701A31}}"
    );
    let clsid = reg_read_string(HKEY_CURRENT_USER, &subkey, Some("Default"))?;
    if clsid == "{00000000-0000-0000-0000-000000000000}" {
        return None;
    }
    let profile = reg_read_string(HKEY_CURRENT_USER, &subkey, Some("Profile")).unwrap_or_default();
    Some((clsid.to_ascii_uppercase(), profile.to_ascii_uppercase()))
}

fn read_tsf_profile_description(clsid: &str, lang_id: u16, profile_guid: &str) -> Option<String> {
    if clsid.is_empty() || profile_guid.is_empty() {
        return None;
    }
    let subkey = format!(
        "SOFTWARE\\Microsoft\\CTF\\TIP\\{clsid}\\LanguageProfile\\0x0000{lang_id:04X}\\{profile_guid}"
    );
    reg_read_string(HKEY_LOCAL_MACHINE, &subkey, Some("Description"))
}

fn read_clsid_default_name(clsid: &str) -> Option<String> {
    if clsid.is_empty() {
        return None;
    }
    let subkey = format!("CLSID\\{clsid}");
    reg_read_string(HKEY_CLASSES_ROOT, &subkey, None)
}

fn read_clsid_inproc_dll_basename(clsid: &str) -> Option<String> {
    if clsid.is_empty() {
        return None;
    }
    let raw = reg_read_string(HKEY_CLASSES_ROOT, &format!("CLSID\\{clsid}\\InprocServer32"), None)
        .or_else(|| {
            reg_read_string(
                HKEY_CLASSES_ROOT,
                &format!("CLSID\\{clsid}\\LocalServer32"),
                None,
            )
        })?;
    let cleaned = raw.trim().trim_matches('"');
    Path::new(cleaned)
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
}

/// Queries live OS/hardware CapsLock toggle state without calling `AttachThreadInput`.
/// A fresh thread receives its own private `tagQ` initialized directly from kernel
/// `gafRawKeyState`, completely avoiding `win32kfull!zzzReattachThreads` side-effects.
fn is_caps_lock_active_live() -> bool {
    std::thread::Builder::new()
        .name("caps-probe".into())
        .stack_size(64 * 1024)
        .spawn(|| unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 })
        .ok()
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 })
}

pub fn query_ime_open_and_conv(hwnd: HWND) -> (Option<usize>, Option<usize>) {
    unsafe {
        let ime_wnd = ImmGetDefaultIMEWnd(hwnd);
        if ime_wnd.is_invalid() || ime_wnd.0.is_null() {
            return (None, None);
        }

        // Use SMTO_NORMAL (never SMTO_BLOCK) with a tight timeout so we never stall or force
        // aggressive re-entrant blocking against WinUI RichEditD2DPT's UI thread.
        let mut open: usize = 0;
        let ok_open = SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(IMC_GETOPENSTATUS),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            25,
            Some(&mut open),
        )
        .0 != 0;

        let mut conv: usize = 0;
        let ok_conv = SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(IMC_GETCONVERSIONMODE),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            25,
            Some(&mut conv),
        )
        .0 != 0;

        (ok_open.then_some(open), ok_conv.then_some(conv))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
    };

    fn fake_identity(
        clsid: &str,
        display_name: &str,
        dll_name: &str,
        lang_id: u16,
    ) -> ResolvedImeIdentity {
        let builtin_id = match_builtin_profile(clsid, display_name, dll_name, lang_id & 0x03FF)
            .map(|p| p.id);
        ResolvedImeIdentity {
            key: ImeIdentityKey::Tsf {
                clsid: clsid.to_string(),
                profile_guid: "{00000000-0000-0000-0000-000000000001}".to_string(),
                lang_id,
            },
            is_tsf: true,
            lang_id,
            hkl: 0x08040804,
            clsid: clsid.to_string(),
            profile_guid: "{00000000-0000-0000-0000-000000000001}".to_string(),
            display_name: display_name.to_string(),
            dll_name: dll_name.to_string(),
            builtin_id,
        }
    }

    #[test]
    fn decodes_japanese_and_korean_modes_accurately() {
        assert_eq!(ImeDetector::decode_japanese(0, 9), InputStatus::JapaneseAlphaHalf);
        assert_eq!(ImeDetector::decode_japanese(1, 9), InputStatus::JapaneseHiragana);
        assert_eq!(ImeDetector::decode_japanese(1, 11), InputStatus::JapaneseKatakanaFull);
        assert_eq!(ImeDetector::decode_japanese(1, 3), InputStatus::JapaneseKatakanaHalf);
        assert_eq!(ImeDetector::decode_japanese(1, 8), InputStatus::JapaneseAlphaFull);
        assert_eq!(ImeDetector::decode_japanese(1, 0), InputStatus::JapaneseAlphaHalf);
        assert_eq!(
            ImeDetector::decode_japanese(1, IME_CMODE_NATIVE | IME_CMODE_NOCONVERSION),
            InputStatus::JapaneseAlphaHalf
        );

        assert_eq!(ImeDetector::decode_korean(1, 1), InputStatus::KoreanHangul);
        assert_eq!(ImeDetector::decode_korean(1, 0), InputStatus::KoreanAlpha);
        assert_eq!(ImeDetector::decode_korean(0, 1), InputStatus::KoreanAlpha);
    }

    #[test]
    fn shared_hkl_tsf_profiles_never_pollute_each_other_and_ms_pinyin_has_zero_cold_start_bug() {
        let mut det = ImeDetector::new();
        let cfg = ImeRuleConfig::default();

        let ms_pinyin = fake_identity(
            "{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}",
            "Microsoft Pinyin",
            "chsime.exe",
            0x0804,
        );
        let wetype = fake_identity(
            "{11111111-2222-3333-4444-555555555555}",
            "微信输入法",
            "wetypetsf.dll",
            0x0804,
        );
        assert_eq!(ms_pinyin.builtin_id, Some("ms_pinyin"));
        assert_eq!(wetype.builtin_id, Some("wetype"));

        // 1. Cold-start Microsoft Pinyin in EN mode (open=1, conv=0) immediately decodes as EN!
        let (st, src) = det.evaluate_cjk(100, 0x04, &ms_pinyin, Some(1), Some(0), &cfg);
        assert_eq!(st, Some(InputStatus::ChineseAscii));
        assert!(matches!(src, ImeMatchSource::BuiltinProfile { id: "ms_pinyin", .. }));

        // 2. Microsoft Pinyin CN mode (open=1, conv=1025)
        let (st, _) = det.evaluate_cjk(100, 0x04, &ms_pinyin, Some(1), Some(1025), &cfg);
        assert_eq!(st, Some(InputStatus::ChineseNative));

        // 3. Switch to WeChat IME on the EXACT SAME HKL 0x08040804 with (open=1, conv=0):
        //    Must NOT be polluted by MS Pinyin's conv=1025!
        let (st, src) = det.evaluate_cjk(100, 0x04, &wetype, Some(1), Some(0), &cfg);
        assert_eq!(st, Some(InputStatus::ChineseNative));
        assert!(matches!(src, ImeMatchSource::BuiltinProfile { id: "wetype", .. }));

        let (st, _) = det.evaluate_cjk(100, 0x04, &wetype, Some(0), Some(0), &cfg);
        assert_eq!(st, Some(InputStatus::ChineseAscii));
    }

    #[test]
    fn adaptive_learner_handles_non_binary_open_and_query_failure_returns_none() {
        let mut det = ImeDetector::new();
        let cfg = ImeRuleConfig::default();

        let shouxin = fake_identity(
            "{22222222-2222-3333-4444-555555555555}",
            "手心输入法",
            "palminput.dll",
            0x0804,
        );
        assert_eq!(shouxin.builtin_id, Some("shouxin"));

        // Toggling open 1 <-> 3 with constant conv=1024 learns cn_open = 3
        let _ = det.evaluate_cjk(200, 0x04, &shouxin, Some(1), Some(1024), &cfg);
        let (st_cn, _) = det.evaluate_cjk(200, 0x04, &shouxin, Some(3), Some(1024), &cfg);
        assert_eq!(st_cn, Some(InputStatus::ChineseNative));
        let (st_en, _) = det.evaluate_cjk(200, 0x04, &shouxin, Some(1), Some(1024), &cfg);
        assert_eq!(st_en, Some(InputStatus::ChineseAscii));

        // Cross-process timeout / UIPI failure (None, None) must NOT fake ChineseAscii!
        let (st_fail, src_fail) = det.evaluate_cjk(200, 0x04, &shouxin, None, None, &cfg);
        assert_eq!(st_fail, None);
        assert_eq!(src_fail, ImeMatchSource::QueryFailed);
    }

    #[test]
    fn custom_rules_override_builtin_and_support_all_matchers() {
        assert!(match_code_rule(1025, "odd"));
        assert!(!match_code_rule(1024, "odd"));
        assert!(match_code_rule(1024, "even"));
        assert!(match_code_rule(3, "1/3"));
        assert!(match_code_rule(1025, "1/1025"));
        assert!(match_code_rule(1025, "&1"));
        assert!(match_code_rule(1024, "!&1"));
        assert!(match_code_rule(999, ""));
        assert!(validate_code_rule("1/1025").is_ok());
        assert!(validate_code_rule("odd").is_ok());
        assert!(validate_code_rule("&0x0400").is_ok());
        assert!(validate_code_rule("invalid_xyz").is_err());

        let mut det = ImeDetector::new();
        let ms_pinyin = fake_identity(
            "{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}",
            "Microsoft Pinyin",
            "chsime.exe",
            0x0804,
        );
        let rime = fake_identity(
            "{A3F4CDED-B1E9-41EE-9CA6-7B4D0DE6CB0A}",
            "小狼毫",
            "weasel.dll",
            0x0804,
        );

        let rule_cfg = ImeRuleConfig {
            mode: ImeDetectionMode::Auto,
            base_state: ImeRuleTarget::En,
            rules: vec![ImeCustomRule {
                enabled: true,
                ime_filter: "小狼毫".into(),
                open_rule: "1".into(),
                conv_rule: "1024".into(),
                target: ImeRuleTarget::Cn,
            }],
        };

        // Scoped rule overrides Rime (1, 1024) -> CN
        let (st_rime, src_rime) =
            det.evaluate_cjk(300, 0x04, &rime, Some(1), Some(1024), &rule_cfg);
        assert_eq!(st_rime, Some(InputStatus::ChineseNative));
        assert_eq!(src_rime, ImeMatchSource::CustomRule { index: 0 });

        // MS Pinyin (1, 1024) is NOT affected by Rime-scoped rule -> stays EN via builtin
        let (st_ms, src_ms) =
            det.evaluate_cjk(300, 0x04, &ms_pinyin, Some(1), Some(1024), &rule_cfg);
        assert_eq!(st_ms, Some(InputStatus::ChineseAscii));
        assert!(matches!(src_ms, ImeMatchSource::BuiltinProfile { id: "ms_pinyin", .. }));
    }

    #[test]
    fn tsf_com_and_registry_resolve_on_mta_and_sta_threads() {
        for (label, mode) in [
            ("MTA", COINIT_MULTITHREADED),
            ("STA", COINIT_APARTMENTTHREADED),
        ] {
            let handle = std::thread::spawn(move || unsafe {
                let _ = CoInitializeEx(None, mode);
                {
                    let mut det = ImeDetector::new();
                    let cn = det.resolve_identity(HWND::default(), 0x08040804);
                    eprintln!("[{label} zh-CN] resolved: {cn:?}");
                    assert_eq!(cn.lang_id, 0x0804);
                    assert!(!cn.display_name.is_empty());
                    assert!(!cn.display_name.contains("触控") && !cn.display_name.contains("Tablet"));

                    let en = det.resolve_identity(HWND::default(), 0x04090409);
                    eprintln!("[{label} en-US] resolved: {en:?}");
                    assert_eq!(en.lang_id, 0x0409);
                    assert!(!en.display_name.contains("触控") && !en.display_name.contains("Tablet"));
                }
                CoUninitialize();
            });
            handle.join().expect("TSF probe thread succeeded");
        }
    }

    #[test]
    fn resolves_caps_lock_for_combo_cjk_vs_pure_english() {
        assert_eq!(ImeDetector::resolve_caps_status(0x04), InputStatus::ComboCapsLock);
        assert_eq!(ImeDetector::resolve_caps_status(0x11), InputStatus::ComboCapsLock);
        assert_eq!(ImeDetector::resolve_caps_status(0x12), InputStatus::ComboCapsLock);
        assert_eq!(ImeDetector::resolve_caps_status(0x09), InputStatus::CapsLock);
        assert_eq!(ImeDetector::resolve_caps_status(0x07), InputStatus::CapsLock);
    }
}
