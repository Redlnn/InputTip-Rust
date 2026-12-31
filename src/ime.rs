use crate::state_machine::InputStatus;
use std::collections::HashMap;
use std::mem::size_of;
use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, GetKeyboardLayout, VK_CAPITAL};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GUITHREADINFO, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, WM_IME_CONTROL,
};
use windows::core::{PWSTR, w};

const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_GETOPENSTATUS: usize = 0x0005;

const IME_CMODE_NATIVE: usize = 0x0001;
const IME_CMODE_KATAKANA: usize = 0x0002;
const IME_CMODE_FULLSHAPE: usize = 0x0008;

#[derive(Debug, Clone)]
pub struct FocusTarget {
    pub fg_hwnd: HWND,
    pub focus_hwnd: HWND,
    pub gti: GUITHREADINFO,
    pub process_name: String,
    pub pid: u32,
}

pub fn resolve_focus_target() -> Option<FocusTarget> {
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
        let process_name = query_process_basename(real_pid);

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

#[derive(Debug, Default, Clone)]
struct LayoutAdaptation {
    seen_nonzero_conv: bool,
    non_binary_cn_open: Option<usize>,
    last_open: Option<usize>,
    last_conv: Option<usize>,
}

/// Cross-process CJK + CapsLock IME state detector with adaptive Chinese IME support.
#[derive(Default)]
pub struct ImeDetector {
    chinese_layouts: HashMap<usize, LayoutAdaptation>,
}

impl ImeDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn detect(&mut self, focus_hwnd: HWND, daemon_tid: u32) -> InputStatus {
        unsafe {
            // 1. Query real-time CapsLock toggle state via pure intra-process tagQ refresh (zero cross-process AttachThreadInput!)
            if is_caps_lock_active_intraprocess(daemon_tid) {
                if crate::logger::is_enabled() {
                    crate::logger::log_event(
                        "ime",
                        &format!(
                            "hwnd=0x{:X} caps=true -> CapsLock",
                            focus_hwnd.0 as usize
                        ),
                    );
                }
                return InputStatus::CapsLock;
            }

            let tid = GetWindowThreadProcessId(focus_hwnd, None);
            let hkl = GetKeyboardLayout(tid);
            let hkl_val = hkl.0 as usize;
            let lang_id = hkl_val & 0xFFFF;
            let primary_lang = lang_id & 0x03FF;

            // LANG_CHINESE = 0x04, LANG_JAPANESE = 0x11, LANG_KOREAN = 0x12
            if primary_lang != 0x04 && primary_lang != 0x11 && primary_lang != 0x12 {
                return InputStatus::EnglishLayout;
            }

            let (open_opt, conv_opt) = query_ime_open_and_conv(focus_hwnd);
            let open = open_opt.unwrap_or(0);
            let conv = conv_opt.unwrap_or(0);

            let res = match primary_lang {
                // Japanese IME (Microsoft IME, Google Japanese Input, ATOK)
                0x11 => Self::decode_japanese(open, conv),
                // Korean IME (Microsoft Korean IME, Hancom, etc.)
                0x12 => Self::decode_korean(open, conv),
                // Chinese Simplified & Traditional (Microsoft Pinyin, Bopomofo, Cangjie, Sogou, WeChat, Rime)
                0x04 => self.decode_chinese(hkl_val, open, conv),
                _ => InputStatus::EnglishLayout,
            };

            if crate::logger::is_enabled() {
                crate::logger::log_event(
                    "ime",
                    &format!(
                        "hwnd=0x{:X} hkl=0x{:X} open={:?} conv={:?} -> {:?}",
                        focus_hwnd.0 as usize, hkl_val, open_opt, conv_opt, res
                    ),
                );
            }
            res
        }
    }

    pub fn decode_japanese(open: usize, conv: usize) -> InputStatus {
        if open == 0 {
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
        if open != 0 && (conv & IME_CMODE_NATIVE) != 0 {
            InputStatus::KoreanHangul
        } else {
            InputStatus::KoreanAlpha
        }
    }

    fn decode_chinese(&mut self, hkl_val: usize, open: usize, conv: usize) -> InputStatus {
        let entry = self.chinese_layouts.entry(hkl_val).or_default();

        if conv != 0 {
            entry.seen_nonzero_conv = true;
        }
        if open > 1 {
            entry.non_binary_cn_open = Some(open);
        }
        entry.last_open = Some(open);
        entry.last_conv = Some(conv);

        // Case 1: Non-binary open-status IMEs (e.g. certain third-party IMEs using open=3 vs open=1)
        if let Some(cn_val) = entry.non_binary_cn_open
            && !entry.seen_nonzero_conv
        {
            return if open == cn_val {
                InputStatus::ChineseNative
            } else {
                InputStatus::ChineseAscii
            };
        }

        // Case 2: Standard & modern TSF IMEs (Microsoft Pinyin, Sogou, WeChat, Rime)
        if open == 0 {
            InputStatus::ChineseAscii
        } else if conv == 0 && !entry.seen_nonzero_conv {
            // Pure open/close IMEs where conversionMode is always 0
            InputStatus::ChineseNative
        } else if (conv & IME_CMODE_NATIVE) != 0 {
            InputStatus::ChineseNative
        } else {
            InputStatus::ChineseAscii
        }
    }
}

/// Pure intra-process CapsLock state check: attaches & detaches ONLY against our own `daemon_tid`
/// inside `input-tip.exe` (NEVER touches any external process or game thread!).
/// In Windows `win32k`, detaching via `AttachThreadInput(..., false)` allocates a fresh `tagQ`
/// initialized directly from kernel `gafRawKeyState` hardware toggle bits.
fn is_caps_lock_active_intraprocess(daemon_tid: u32) -> bool {
    unsafe {
        let my_tid = GetCurrentThreadId();
        if daemon_tid != 0
            && daemon_tid != my_tid
            && AttachThreadInput(my_tid, daemon_tid, true).as_bool()
        {
            let _ = AttachThreadInput(my_tid, daemon_tid, false);
        }
        (GetKeyState(VK_CAPITAL.0 as i32) & 1) != 0
    }
}

fn query_ime_open_and_conv(hwnd: HWND) -> (Option<usize>, Option<usize>) {
    unsafe {
        let ime_wnd = ImmGetDefaultIMEWnd(hwnd);
        if ime_wnd.is_invalid() || ime_wnd.0.is_null() {
            return (None, None);
        }

        let mut open: usize = 0;
        let ok_open = SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(IMC_GETOPENSTATUS),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            45,
            Some(&mut open),
        )
        .0 != 0;

        let mut conv: usize = 0;
        let ok_conv = SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(IMC_GETCONVERSIONMODE),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            45,
            Some(&mut conv),
        )
        .0 != 0;

        (ok_open.then_some(open), ok_conv.then_some(conv))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_japanese_and_korean_modes_accurately() {
        assert_eq!(ImeDetector::decode_japanese(0, 9), InputStatus::JapaneseAlphaHalf);
        assert_eq!(ImeDetector::decode_japanese(1, 9), InputStatus::JapaneseHiragana);
        assert_eq!(ImeDetector::decode_japanese(1, 11), InputStatus::JapaneseKatakanaFull);
        assert_eq!(ImeDetector::decode_japanese(1, 3), InputStatus::JapaneseKatakanaHalf);
        assert_eq!(ImeDetector::decode_japanese(1, 8), InputStatus::JapaneseAlphaFull);
        assert_eq!(ImeDetector::decode_japanese(1, 0), InputStatus::JapaneseAlphaHalf);

        assert_eq!(ImeDetector::decode_korean(1, 1), InputStatus::KoreanHangul);
        assert_eq!(ImeDetector::decode_korean(1, 0), InputStatus::KoreanAlpha);
        assert_eq!(ImeDetector::decode_korean(0, 1), InputStatus::KoreanAlpha);
    }

    #[test]
    fn decodes_chinese_standard_and_adaptive_modes() {
        let mut det = ImeDetector::new();
        // Microsoft Pinyin / Sogou typical: open=1, conv=1025 (CN) vs open=1, conv=0 or 1024 (EN)
        assert_eq!(det.decode_chinese(0x08040804, 1, 1025), InputStatus::ChineseNative);
        assert_eq!(det.decode_chinese(0x08040804, 1, 1024), InputStatus::ChineseAscii);
        assert_eq!(det.decode_chinese(0x08040804, 1, 0), InputStatus::ChineseAscii);
        assert_eq!(det.decode_chinese(0x08040804, 0, 1025), InputStatus::ChineseAscii);

        // Pure open/close IME where conv is always 0
        assert_eq!(det.decode_chinese(0x04040404, 1, 0), InputStatus::ChineseNative);
        assert_eq!(det.decode_chinese(0x04040404, 0, 0), InputStatus::ChineseAscii);
    }
}
