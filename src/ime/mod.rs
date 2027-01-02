pub mod profiles;
pub mod rules;
pub mod tsf;

pub use profiles::{
    BUILTIN_IME_PROFILES, BuiltinImeProfile, BuiltinStrategy, find_builtin_profile_by_id,
};
pub use rules::{
    describe_code_rule, format_conv_flags, lang_id_short_tag, match_code_rule, match_ime_filter,
    validate_code_rule,
};
pub use tsf::{
    ImeIdentityKey, ResolvedImeIdentity, format_hkl_u32, query_ime_open_and_conv,
    query_keyboard_layout_hkl,
};

use crate::config::{
    AppConfig, ImeCustomRule, ImeDetectionMode, ImeRuleTarget, query_pid_exe_basename,
};
use crate::state_machine::InputStatus;
use profiles::match_builtin_profile;
use std::collections::HashMap;
use std::mem::size_of;
use std::sync::Arc;
use tsf::{
    default_lang_display_name, format_guid, is_caps_lock_active_live, parse_guid,
    read_clsid_default_name, read_clsid_inproc_dll_basename, read_hkcu_default_tsf_assembly,
    read_hkl_keyboard_layout_info, read_tsf_profile_description,
};
use windows::Win32::Foundation::{CO_E_NOTINITIALIZED, HWND};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CAPITAL};
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD, ITfInputProcessorProfileMgr,
    ITfInputProcessorProfiles, TF_INPUTPROCESSORPROFILE, TF_IPP_FLAG_ACTIVE,
    TF_PROFILETYPE_INPUTPROCESSOR,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GUITHREADINFO, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowThreadProcessId,
};
use windows::core::{GUID, Interface, w};

pub const IMC_GETCONVERSIONMODE: usize = 0x0001;
pub const IMC_GETOPENSTATUS: usize = 0x0005;

pub const IME_CMODE_NATIVE: usize = 0x0001;
pub const IME_CMODE_KATAKANA: usize = 0x0002;
pub const IME_CMODE_FULLSHAPE: usize = 0x0008;
pub const IME_CMODE_ROMAN: usize = 0x0010;
pub const IME_CMODE_NOCONVERSION: usize = 0x0100;
pub const IME_CMODE_SYMBOL: usize = 0x0400;

/// Bitmask flags shared between Raw Input keyboard hooks and the probe worker for CapsLock cache invalidation.
pub const CAPS_DIRTY_CAPS: u8 = 1 << 0;
pub const CAPS_DIRTY_SHIFT: u8 = 1 << 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsRefreshMode {
    /// Trust cached CapsLock state unless uninitialized or physically held down.
    Cached,
    /// Shift was pressed: only re-probe OS when CapsLock is not already known to be off
    /// (Shift can turn CapsLock off, never on).
    IfMaybeActive,
    /// Force a live OS probe (CapsLock pressed/released, system resume, or live monitor).
    Force,
}

#[derive(Debug, Clone)]
pub struct FocusTarget {
    pub fg_hwnd: HWND,
    pub focus_hwnd: HWND,
    pub fg_class: String,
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
    let fg_hwnd = unsafe { GetForegroundWindow() };
    if fg_hwnd.is_invalid() || fg_hwnd.0.is_null() {
        return None;
    }

    // Handle UWP ApplicationFrameWindow -> inner Windows.UI.Core.CoreWindow
    let class_name = get_window_class(fg_hwnd);
    let effective_top = if class_name == "ApplicationFrameWindow" {
        unsafe {
            FindWindowExW(
                Some(fg_hwnd),
                None,
                w!("Windows.UI.Core.CoreWindow"),
                None,
            )
        }
        .ok()
        .filter(|h| !h.is_invalid() && !h.0.is_null())
        .unwrap_or(fg_hwnd)
    } else {
        fg_hwnd
    };

    let mut pid: u32 = 0;
    let tid = unsafe { GetWindowThreadProcessId(effective_top, Some(&mut pid)) };
    let mut gti = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if tid != 0 {
        let _ = unsafe { GetGUIThreadInfo(tid, &mut gti) };
    }

    let mut focus_hwnd = if !gti.hwndFocus.is_invalid() && !gti.hwndFocus.0.is_null() {
        gti.hwndFocus
    } else {
        effective_top
    };

    let mut real_pid = pid;
    let focus_tid = unsafe { GetWindowThreadProcessId(focus_hwnd, Some(&mut real_pid)) };
    // Cross-thread child focus (WinUI 3 / XAML Islands / WebView2): re-query GetGUIThreadInfo
    // on the child focus thread so nested hwndFocus, hwndCaret, and rcCaret are not lost.
    if focus_tid != 0 && focus_tid != tid {
        let mut child_gti = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetGUIThreadInfo(focus_tid, &mut child_gti) }.is_ok() {
            if !child_gti.hwndFocus.is_invalid() && !child_gti.hwndFocus.0.is_null() {
                focus_hwnd = child_gti.hwndFocus;
                let _ = unsafe { GetWindowThreadProcessId(focus_hwnd, Some(&mut real_pid)) };
            }
            if (!child_gti.hwndCaret.is_invalid() && !child_gti.hwndCaret.0.is_null())
                || (gti.hwndCaret.is_invalid() || gti.hwndCaret.0.is_null())
            {
                gti = child_gti;
            }
        }
    }

    let process_name = proc_cache.resolve(real_pid);

    Some(FocusTarget {
        fg_hwnd,
        focus_hwnd,
        fg_class: class_name,
        gti,
        process_name,
        pid: real_pid,
    })
}

pub fn get_window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len > 0 {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        String::new()
    }
}

fn query_process_basename(pid: u32) -> String {
    query_pid_exe_basename(pid).unwrap_or_default()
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
        // Only treat NATIVE / NOCONVERSION bit flips as language-mode conversion changes so
        // toggling Chinese/English punctuation (`IME_CMODE_SYMBOL`) or full-width (`IME_CMODE_FULLSHAPE`)
        // never pollutes `OpenStatusFirst` IMEs into `ConversionNative`.
        const MODE_CONV_MASK: usize = IME_CMODE_NATIVE | IME_CMODE_NOCONVERSION;
        let conv_changed = ((conv ^ prev_conv) & MODE_CONV_MASK) != 0;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RawIdentityKey {
    Tsf {
        clsid: u128,
        profile_guid: u128,
        lang_id: u16,
    },
    Hkl(usize),
}

#[inline]
fn guid_to_u128(g: &GUID) -> u128 {
    let hi = ((g.data1 as u64) << 32) | ((g.data2 as u64) << 16) | (g.data3 as u64);
    let lo = u64::from_be_bytes(g.data4);
    ((hi as u128) << 64) | (lo as u128)
}

#[inline]
fn u128_to_guid(v: u128) -> GUID {
    let hi = (v >> 64) as u64;
    let lo = v as u64;
    GUID::from_values(
        (hi >> 32) as u32,
        ((hi >> 16) & 0xFFFF) as u16,
        (hi & 0xFFFF) as u16,
        lo.to_be_bytes(),
    )
}

fn fnv1a_str_128(s: &str) -> u128 {
    let mut h: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in s.as_bytes() {
        h ^= b.to_ascii_uppercase() as u128;
        h = h.wrapping_mul(0x0000000001000000000000000000013B);
    }
    h
}

impl RawIdentityKey {
    fn from_identity_key(key: &ImeIdentityKey) -> Self {
        match key {
            ImeIdentityKey::Tsf {
                clsid,
                profile_guid,
                lang_id,
            } => Self::Tsf {
                clsid: parse_guid(clsid)
                    .map(|g| guid_to_u128(&g))
                    .unwrap_or_else(|| fnv1a_str_128(clsid)),
                profile_guid: parse_guid(profile_guid)
                    .map(|g| guid_to_u128(&g))
                    .unwrap_or_else(|| fnv1a_str_128(profile_guid)),
                lang_id: *lang_id,
            },
            ImeIdentityKey::Hkl(h) => Self::Hkl(*h),
        }
    }
}

/// Cross-process TSF + Built-in IME Feature Table + Custom Rule Override detector
/// with zero-thread-churn CapsLock caching and per-profile adaptive differential learning.
#[derive(Default)]
pub struct ImeDetector {
    tsf_init_attempted: bool,
    tsf_mgr: Option<ITfInputProcessorProfileMgr>,
    tsf_profiles: Option<ITfInputProcessorProfiles>,
    identity_cache: HashMap<RawIdentityKey, Arc<ResolvedImeIdentity>>,
    profile_adaptations: HashMap<RawIdentityKey, ProfileAdaptation>,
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
        match unsafe {
            CoCreateInstance::<_, ITfInputProcessorProfileMgr>(
                &CLSID_TF_InputProcessorProfiles,
                None,
                CLSCTX_INPROC_SERVER,
            )
        } {
            Ok(mgr) => {
                self.tsf_init_attempted = true;
                self.tsf_profiles = mgr.cast::<ITfInputProcessorProfiles>().ok();
                self.tsf_mgr = Some(mgr);
            }
            Err(err) if err.code() == CO_E_NOTINITIALIZED => {
                // Allow retry if COM is initialized later on this thread.
            }
            Err(_) => {
                self.tsf_init_attempted = true;
            }
        }
    }

    fn is_caps_lock_active(&mut self, refresh: CapsRefreshMode) -> bool {
        // Only inspect bit 15 (physically pressed right now), NEVER bit 0 ("pressed since last call")
        // which mutates global state and races between daemon and settings processes.
        let currently_held = unsafe { (GetAsyncKeyState(VK_CAPITAL.0 as i32) as u16 & 0x8000) != 0 };
        let needs_live = match refresh {
            CapsRefreshMode::Force => true,
            CapsRefreshMode::IfMaybeActive => self.cached_caps != Some(false),
            CapsRefreshMode::Cached => self.cached_caps.is_none(),
        };
        if needs_live || currently_held {
            let live = is_caps_lock_active_live();
            self.cached_caps = Some(live);
            live
        } else {
            self.cached_caps.unwrap_or(false)
        }
    }

    fn resolve_identity_cached(&mut self, hkl_val: usize) -> (RawIdentityKey, Arc<ResolvedImeIdentity>) {
        let lang_id = (hkl_val & 0xFFFF) as u16;
        let raw_key = self.query_active_raw_key(hkl_val, lang_id);

        if let Some(cached) = self.identity_cache.get(&raw_key) {
            if cached.hkl == hkl_val {
                return (raw_key, Arc::clone(cached));
            }
            let mut updated = (**cached).clone();
            updated.hkl = hkl_val;
            let arc = Arc::new(updated);
            self.identity_cache.insert(raw_key, Arc::clone(&arc));
            return (raw_key, arc);
        }

        let resolved = Arc::new(self.build_resolved_identity(raw_key, hkl_val, lang_id));
        if self.identity_cache.len() > 64 {
            self.identity_cache.clear();
        }
        self.identity_cache.insert(raw_key, Arc::clone(&resolved));
        (raw_key, resolved)
    }

    /// Resolves the active TSF profile (or HKL fallback) for `focus_hwnd`, cached by `(CLSID, Profile, LangID)`.
    pub fn resolve_identity(&mut self, _focus_hwnd: HWND, hkl_val: usize) -> ResolvedImeIdentity {
        let (_, arc) = self.resolve_identity_cached(hkl_val);
        (*arc).clone()
    }

    fn query_active_raw_key(&mut self, hkl_val: usize, lang_id: u16) -> RawIdentityKey {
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
                        return RawIdentityKey::Tsf {
                            clsid: guid_to_u128(&prof.clsid),
                            profile_guid: guid_to_u128(&prof.guidProfile),
                            lang_id,
                        };
                    }
                    return RawIdentityKey::Hkl(hkl_val);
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
                                    return RawIdentityKey::Tsf {
                                        clsid: guid_to_u128(&p.clsid),
                                        profile_guid: guid_to_u128(&p.guidProfile),
                                        lang_id,
                                    };
                                }
                                return RawIdentityKey::Hkl(hkl_val);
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
        if let Some((clsid_str, profile_str)) = read_hkcu_default_tsf_assembly(lang_id)
            && let Some(clsid_g) = parse_guid(&clsid_str)
        {
            let prof_g = parse_guid(&profile_str).unwrap_or_else(GUID::zeroed);
            return RawIdentityKey::Tsf {
                clsid: guid_to_u128(&clsid_g),
                profile_guid: guid_to_u128(&prof_g),
                lang_id,
            };
        }

        RawIdentityKey::Hkl(hkl_val)
    }

    fn build_resolved_identity(
        &self,
        raw_key: RawIdentityKey,
        hkl_val: usize,
        lang_id: u16,
    ) -> ResolvedImeIdentity {
        let primary_lang = lang_id & 0x03FF;
        match raw_key {
            RawIdentityKey::Tsf {
                clsid: clsid_raw,
                profile_guid: profile_raw,
                lang_id,
            } => {
                let clsid_g = u128_to_guid(clsid_raw);
                let prof_g = u128_to_guid(profile_raw);
                let clsid = format_guid(&clsid_g);
                let profile_guid = if profile_raw != 0 {
                    format_guid(&prof_g)
                } else {
                    String::new()
                };
                let mut display_name = String::new();
                if profile_raw != 0
                    && let Some(profiles) = self.tsf_profiles.as_ref()
                {
                    unsafe {
                        if let Ok(bstr) =
                            profiles.GetLanguageProfileDescription(&clsid_g, lang_id, &prof_g)
                        {
                            let s = String::from_utf16_lossy(&bstr);
                            if !s.trim().is_empty() {
                                display_name = s.trim().to_string();
                            }
                        }
                    }
                }
                if display_name.is_empty() {
                    display_name = read_tsf_profile_description(&clsid, lang_id, &profile_guid)
                        .or_else(|| read_clsid_default_name(&clsid))
                        .unwrap_or_else(|| default_lang_display_name(lang_id).to_string());
                }
                let dll_name = read_clsid_inproc_dll_basename(&clsid).unwrap_or_default();
                let builtin_id =
                    match_builtin_profile(&clsid, &display_name, &dll_name, primary_lang)
                        .map(|p| p.id);

                ResolvedImeIdentity {
                    key: ImeIdentityKey::Tsf {
                        clsid: clsid.clone(),
                        profile_guid: profile_guid.clone(),
                        lang_id,
                    },
                    is_tsf: true,
                    lang_id,
                    hkl: hkl_val,
                    clsid,
                    profile_guid,
                    display_name,
                    dll_name,
                    builtin_id,
                }
            }
            RawIdentityKey::Hkl(h) => {
                let (layout_text, ime_file) = read_hkl_keyboard_layout_info(hkl_val);
                let display_name =
                    layout_text.unwrap_or_else(|| default_lang_display_name(lang_id).to_string());
                let dll_name = ime_file.unwrap_or_default();
                let builtin_id =
                    match_builtin_profile("", &display_name, &dll_name, primary_lang).map(|p| p.id);

                ResolvedImeIdentity {
                    key: ImeIdentityKey::Hkl(h),
                    is_tsf: false,
                    lang_id,
                    hkl: hkl_val,
                    clsid: String::new(),
                    profile_guid: String::new(),
                    display_name,
                    dll_name,
                    builtin_id,
                }
            }
        }
    }

    /// Lightweight daemon hot-path detection: short-circuits CapsLock and non-CJK layouts
    /// before touching TSF COM / `WM_IME_CONTROL`, and reuses cached `Arc<ResolvedImeIdentity>`
    /// with zero per-probe heap allocations on steady-state cache hits.
    pub fn detect_status(
        &mut self,
        focus_hwnd: HWND,
        caps_refresh: CapsRefreshMode,
        rule_cfg: &ImeRuleConfig,
    ) -> Option<InputStatus> {
        let hkl_val = query_keyboard_layout_hkl(focus_hwnd);
        let lang_id = (hkl_val & 0xFFFF) as u16;
        let primary_lang = lang_id & 0x03FF;
        let is_cjk = matches!(primary_lang, 0x04 | 0x11 | 0x12);

        if self.is_caps_lock_active(caps_refresh) {
            let st = Some(Self::resolve_caps_status(primary_lang as usize));
            if crate::logger::is_enabled() {
                crate::logger::log_fmt(
                    "ime",
                    format_args!(
                        "hwnd=0x{:X} hkl=0x{:X} caps -> {:?}",
                        focus_hwnd.0 as usize, hkl_val, st
                    ),
                );
            }
            return st;
        }
        if !is_cjk {
            return Some(InputStatus::EnglishLayout);
        }

        let (open_opt, conv_opt) = query_ime_open_and_conv(focus_hwnd);
        let (Some(open), Some(conv)) = (open_opt, conv_opt) else {
            return None;
        };

        if primary_lang == 0x11 {
            return Some(Self::decode_japanese(open, conv));
        }
        if primary_lang == 0x12 {
            return Some(Self::decode_korean(open, conv));
        }

        let (raw_key, identity) = self.resolve_identity_cached(hkl_val);
        let (status, match_source) = self.decode_chinese_with_rules_keyed(
            focus_hwnd.0 as isize,
            raw_key,
            &identity,
            open,
            conv,
            rule_cfg,
        );
        if crate::logger::is_enabled() {
            crate::logger::log_fmt(
                "ime",
                format_args!(
                    "hwnd=0x{:X} hkl=0x{:X} ime='{}' open={open} conv={conv} src='{}' -> {:?}",
                    focus_hwnd.0 as usize,
                    hkl_val,
                    identity.display_name,
                    match_source.label(),
                    status
                ),
            );
        }
        status
    }

    /// Full diagnostic + state detection entry point used by the live monitor UI.
    pub fn detect_detailed(
        &mut self,
        focus_hwnd: HWND,
        force_caps_refresh: bool,
        rule_cfg: &ImeRuleConfig,
    ) -> ImeProbeResult {
        let hkl_val = query_keyboard_layout_hkl(focus_hwnd);
        let lang_id = (hkl_val & 0xFFFF) as u16;
        let primary_lang = lang_id & 0x03FF;
        let (raw_key, identity_arc) = self.resolve_identity_cached(hkl_val);
        let caps_mode = if force_caps_refresh {
            CapsRefreshMode::Force
        } else {
            CapsRefreshMode::Cached
        };
        let caps_lock = self.is_caps_lock_active(caps_mode);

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
            self.evaluate_cjk_keyed(
                focus_hwnd.0 as isize,
                primary_lang,
                raw_key,
                &identity_arc,
                open_opt,
                conv_opt,
                rule_cfg,
            )
        };

        if crate::logger::is_enabled() {
            crate::logger::log_fmt(
                "ime",
                format_args!(
                    "hwnd=0x{:X} hkl=0x{:X} ime='{}' clsid='{}' open={:?} conv={:?} src='{}' -> {:?}",
                    focus_hwnd.0 as usize,
                    hkl_val,
                    identity_arc.display_name,
                    identity_arc.clsid,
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
            identity: (*identity_arc).clone(),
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
        let raw_key = RawIdentityKey::from_identity_key(&identity.key);
        self.evaluate_cjk_keyed(
            hwnd_raw,
            primary_lang,
            raw_key,
            identity,
            open_opt,
            conv_opt,
            rule_cfg,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_cjk_keyed(
        &mut self,
        hwnd_raw: isize,
        primary_lang: u16,
        raw_key: RawIdentityKey,
        identity: &ResolvedImeIdentity,
        open_opt: Option<usize>,
        conv_opt: Option<usize>,
        rule_cfg: &ImeRuleConfig,
    ) -> (Option<InputStatus>, ImeMatchSource) {
        // Require BOTH open status and conversion mode so a partial 40ms timeout never coerces
        // `None` to `0` (which would falsely flash English and poison adaptive learning).
        let (Some(open), Some(conv)) = (open_opt, conv_opt) else {
            return (None, ImeMatchSource::QueryFailed);
        };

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
            0x04 => self.decode_chinese_with_rules_keyed(
                hwnd_raw, raw_key, identity, open, conv, rule_cfg,
            ),
            _ => (
                Some(InputStatus::EnglishLayout),
                ImeMatchSource::NonCjkLayout,
            ),
        }
    }

    fn decode_chinese_with_rules_keyed(
        &mut self,
        hwnd_raw: isize,
        raw_key: RawIdentityKey,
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
        if self.profile_adaptations.len() >= 64
            && !self.profile_adaptations.contains_key(&raw_key)
        {
            self.profile_adaptations.clear();
        }
        let entry = self.profile_adaptations.entry(raw_key).or_default();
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
        let builtin_id =
            match_builtin_profile(clsid, display_name, dll_name, lang_id & 0x03FF).map(|p| p.id);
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

        // Cross-process timeout / UIPI failure (including partial timeouts) must NOT fake ChineseAscii
        // or poison profile adaptations!
        let (st_fail, src_fail) = det.evaluate_cjk(200, 0x04, &shouxin, None, None, &cfg);
        assert_eq!(st_fail, None);
        assert_eq!(src_fail, ImeMatchSource::QueryFailed);

        let (st_partial_a, src_partial_a) =
            det.evaluate_cjk(200, 0x04, &shouxin, Some(1), None, &cfg);
        assert_eq!(st_partial_a, None);
        assert_eq!(src_partial_a, ImeMatchSource::QueryFailed);

        let (st_partial_b, src_partial_b) =
            det.evaluate_cjk(200, 0x04, &shouxin, None, Some(1025), &cfg);
        assert_eq!(st_partial_b, None);
        assert_eq!(src_partial_b, ImeMatchSource::QueryFailed);
    }

    #[test]
    fn punctuation_and_fullshape_toggles_do_not_pollute_open_status_first_profiles() {
        let mut det = ImeDetector::new();
        let cfg = ImeRuleConfig::default();
        let wetype = fake_identity(
            "{11111111-2222-3333-4444-555555555555}",
            "微信输入法",
            "wetypetsf.dll",
            0x0804,
        );

        // WeType in CN mode: open=1, conv=0
        let (st0, _) = det.evaluate_cjk(500, 0x04, &wetype, Some(1), Some(0), &cfg);
        assert_eq!(st0, Some(InputStatus::ChineseNative));

        // User toggles Chinese punctuation (Ctrl+., sets IME_CMODE_SYMBOL) or full-width (Shift+Space)
        let (st1, _) = det.evaluate_cjk(500, 0x04, &wetype, Some(1), Some(IME_CMODE_SYMBOL), &cfg);
        assert_eq!(st1, Some(InputStatus::ChineseAscii)); // conv!=0 & !NATIVE falls back if undecided, wait -> check no poisoning:

        // Returning to open=1, conv=0 MUST STILL decode as ChineseNative (not poisoned to ConversionNative!)
        let (st2, _) = det.evaluate_cjk(500, 0x04, &wetype, Some(1), Some(0), &cfg);
        assert_eq!(st2, Some(InputStatus::ChineseNative));

        let (st3, _) = det.evaluate_cjk(500, 0x04, &wetype, Some(1), Some(IME_CMODE_FULLSHAPE), &cfg);
        let _ = st3;
        let (st4, _) = det.evaluate_cjk(500, 0x04, &wetype, Some(1), Some(0), &cfg);
        assert_eq!(st4, Some(InputStatus::ChineseNative));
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
                    assert!(
                        !cn.display_name.contains("触控") && !cn.display_name.contains("Tablet")
                    );

                    let en = det.resolve_identity(HWND::default(), 0x04090409);
                    eprintln!("[{label} en-US] resolved: {en:?}");
                    assert_eq!(en.lang_id, 0x0409);
                    assert!(
                        !en.display_name.contains("触控") && !en.display_name.contains("Tablet")
                    );
                }
                CoUninitialize();
            });
            handle.join().expect("TSF probe thread succeeded");
        }
    }
}
