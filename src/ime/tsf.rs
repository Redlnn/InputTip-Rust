use super::profiles::{BuiltinImeProfile, find_builtin_profile_by_id};
use super::{IMC_GETCONVERSIONMODE, IMC_GETOPENSTATUS};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, GetKeyboardLayout, VK_CAPITAL};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW, WM_IME_CONTROL,
};
use windows::core::{GUID, PCWSTR};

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

/// Formats an `HKL` masked to its canonical 32-bit Windows layout identifier so 64-bit
/// sign-extended HKLs (e.g. `0xFFFFFFFFE0200804`) display and match cleanly as `0xE0200804`.
pub fn format_hkl_u32(hkl: usize) -> String {
    format!("0x{:08X}", hkl as u32)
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
            format_hkl_u32(self.hkl)
        }
    }
}

/// Pure read-only kernel query of the target window thread's HKL (sends zero messages).
/// Returns `0` when `focus_hwnd` is invalid or already destroyed (never queries `GetKeyboardLayout(0)`,
/// which would mistakenly return the calling daemon thread's own HKL).
pub fn query_keyboard_layout_hkl(focus_hwnd: HWND) -> usize {
    if focus_hwnd.is_invalid() || focus_hwnd.0.is_null() {
        return 0;
    }
    unsafe {
        let tid = GetWindowThreadProcessId(focus_hwnd, None);
        if tid == 0 {
            return 0;
        }
        GetKeyboardLayout(tid).0 as usize
    }
}

pub(crate) fn default_lang_display_name(lang_id: u16) -> &'static str {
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

pub(crate) fn format_guid(g: &GUID) -> String {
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

pub(crate) fn parse_guid(s: &str) -> Option<GUID> {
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

    let mut buf = [0u16; 512];
    let mut byte_len = (buf.len() * size_of::<u16>()) as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            val_ptr,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut byte_len),
        )
    };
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

pub(crate) fn read_hkcu_default_tsf_assembly(lang_id: u16) -> Option<(String, String)> {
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

pub(crate) fn read_tsf_profile_description(
    clsid: &str,
    lang_id: u16,
    profile_guid: &str,
) -> Option<String> {
    if clsid.is_empty() || profile_guid.is_empty() {
        return None;
    }
    let subkey = format!(
        "SOFTWARE\\Microsoft\\CTF\\TIP\\{clsid}\\LanguageProfile\\0x0000{lang_id:04X}\\{profile_guid}"
    );
    reg_read_string(HKEY_LOCAL_MACHINE, &subkey, Some("Description"))
}

pub(crate) fn read_clsid_default_name(clsid: &str) -> Option<String> {
    if clsid.is_empty() {
        return None;
    }
    let subkey = format!("CLSID\\{clsid}");
    reg_read_string(HKEY_CLASSES_ROOT, &subkey, None)
}

/// Extracts the lowercase executable/DLL basename from a registry `InprocServer32` or
/// `LocalServer32` command line (handles quotes and trailing arguments like `/Embedding`).
pub(crate) fn extract_module_basename_from_cmdline(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let exe_part = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else if trimmed.to_ascii_lowercase().ends_with(".dll")
        || trimmed.to_ascii_lowercase().ends_with(".exe")
    {
        trimmed
    } else {
        // Unquoted LocalServer32 with switches, e.g. `C:\Program Files\IME\server.exe /Embedding`
        let lower = trimmed.to_ascii_lowercase();
        if let Some(pos) = lower.find(".exe").or_else(|| lower.find(".dll")) {
            &trimmed[..pos + 4]
        } else {
            trimmed.split_whitespace().next().unwrap_or("")
        }
    };
    Path::new(exe_part.trim())
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

pub(crate) fn read_clsid_inproc_dll_basename(clsid: &str) -> Option<String> {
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
    extract_module_basename_from_cmdline(&raw)
}

/// Reads legacy IMM32 keyboard layout metadata (`Layout Text`, `Ime File`) from HKLM.
pub(crate) fn read_hkl_keyboard_layout_info(hkl: usize) -> (Option<String>, Option<String>) {
    let hkl32 = hkl as u32;
    if hkl32 == 0 {
        return (None, None);
    }
    let subkey = format!("SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\{hkl32:08X}");
    let layout_text = reg_read_string(HKEY_LOCAL_MACHINE, &subkey, Some("Layout Text"));
    let ime_file = reg_read_string(HKEY_LOCAL_MACHINE, &subkey, Some("Ime File"))
        .and_then(|s| extract_module_basename_from_cmdline(&s));
    (layout_text, ime_file)
}

/// Queries live OS/hardware CapsLock toggle state without calling `AttachThreadInput`.
/// Uses the default OS lazily-committed stack so third-party `DllMain(DLL_THREAD_ATTACH)` hooks
/// can never cause `STATUS_STACK_OVERFLOW`.
pub(crate) fn is_caps_lock_active_live() -> bool {
    std::thread::Builder::new()
        .name("caps-probe".into())
        .spawn(|| unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 })
        .ok()
        .and_then(|h| h.join().ok())
        .unwrap_or_else(|| unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0 })
}

/// Queries BOTH `IMC_GETOPENSTATUS` and `IMC_GETCONVERSIONMODE` from `hwnd`'s default IME window.
/// Returns `(Some(open), Some(conv))` ONLY when both messages succeed; if either times out or is
/// blocked by UIPI, returns `(None, None)` immediately (also cutting hung-window waits in half).
pub fn query_ime_open_and_conv(hwnd: HWND) -> (Option<usize>, Option<usize>) {
    let ime_wnd = unsafe { ImmGetDefaultIMEWnd(hwnd) };
    if ime_wnd.is_invalid() || ime_wnd.0.is_null() {
        return (None, None);
    }

    // Use SMTO_NORMAL (never SMTO_BLOCK) with a tight timeout so we never stall or force
    // aggressive re-entrant blocking against WinUI RichEditD2DPT's UI thread.
    let mut open: usize = 0;
    let ok_open = unsafe {
        SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(IMC_GETOPENSTATUS),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            40,
            Some(&mut open),
        )
        .0 != 0
    };
    if !ok_open {
        return (None, None);
    }

    let mut conv: usize = 0;
    let ok_conv = unsafe {
        SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(IMC_GETCONVERSIONMODE),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            40,
            Some(&mut conv),
        )
        .0 != 0
    };
    if !ok_conv {
        return (None, None);
    }

    (Some(open), Some(conv))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_parse_and_format_roundtrip() {
        let raw = "{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}";
        let parsed = parse_guid(raw).expect("valid GUID");
        assert_eq!(format_guid(&parsed), raw);
        assert!(parse_guid("not-a-guid").is_none());
    }

    #[test]
    fn query_keyboard_layout_hkl_returns_zero_for_invalid_hwnd() {
        assert_eq!(query_keyboard_layout_hkl(HWND::default()), 0);
        // Synthetic destroyed/invalid HWND handle must return 0 rather than caller thread HKL.
        assert_eq!(
            query_keyboard_layout_hkl(HWND(0xDEAD_BEEFusize as *mut c_void)),
            0
        );
    }

    #[test]
    fn format_hkl_u32_strips_64bit_sign_extension() {
        let sign_extended = 0xFFFF_FFFF_E020_0804u64 as usize;
        assert_eq!(format_hkl_u32(sign_extended), "0xE0200804");
        assert_eq!(format_hkl_u32(0x0804_0804), "0x08040804");
    }

    #[test]
    fn extract_module_basename_handles_quoted_and_argumented_local_server() {
        assert_eq!(
            extract_module_basename_from_cmdline(r#""C:\Program Files\My IME\ime_srv.exe" /Embedding"#),
            Some("ime_srv.exe".to_string())
        );
        assert_eq!(
            extract_module_basename_from_cmdline(r#"C:\Program Files\My IME\ime_srv.exe -regserver"#),
            Some("ime_srv.exe".to_string())
        );
        assert_eq!(
            extract_module_basename_from_cmdline(r#"C:\Windows\System32\InputMethod\CHS\ChsIME.exe"#),
            Some("chsime.exe".to_string())
        );
        assert_eq!(extract_module_basename_from_cmdline("   "), None);
    }
}
