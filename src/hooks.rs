use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LMENU, VK_LWIN, VK_MENU, VK_RMENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_FOCUS, EVENT_SYSTEM_FOREGROUND, GetCursorPos, PostMessageW, RI_KEY_BREAK,
    RI_MOUSE_LEFT_BUTTON_UP, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

pub const WM_APP_WIN_FOCUS_EVENT: u32 = 0x8000 + 0x42;

static DAEMON_HWND_RAW: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND && event != EVENT_OBJECT_FOCUS {
        return;
    }
    let raw = DAEMON_HWND_RAW.load(Ordering::Relaxed);
    if raw != 0 {
        let dst = HWND(raw as *mut c_void);
        unsafe {
            let _ = PostMessageW(Some(dst), WM_APP_WIN_FOCUS_EVENT, WPARAM(event as usize), LPARAM(0));
        }
    }
}

pub struct WinEventHookGuard {
    hook_fg: HWINEVENTHOOK,
    hook_focus: HWINEVENTHOOK,
}

impl WinEventHookGuard {
    pub fn install(daemon_hwnd: HWND) -> Self {
        DAEMON_HWND_RAW.store(daemon_hwnd.0 as isize, Ordering::SeqCst);
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        unsafe {
            let hook_fg = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(win_event_proc),
                0,
                0,
                flags,
            );
            let hook_focus = SetWinEventHook(
                EVENT_OBJECT_FOCUS,
                EVENT_OBJECT_FOCUS,
                None,
                Some(win_event_proc),
                0,
                0,
                flags,
            );
            Self {
                hook_fg,
                hook_focus,
            }
        }
    }
}

impl Drop for WinEventHookGuard {
    fn drop(&mut self) {
        DAEMON_HWND_RAW.store(0, Ordering::SeqCst);
        unsafe {
            if !self.hook_fg.is_invalid() {
                let _ = UnhookWinEvent(self.hook_fg);
            }
            if !self.hook_focus.is_invalid() {
                let _ = UnhookWinEvent(self.hook_focus);
            }
        }
    }
}

pub fn register_raw_input(daemon_hwnd: HWND) -> Result<(), String> {
    let devices = [
        // Generic Desktop Keyboard
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x06,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: daemon_hwnd,
        },
        // Generic Desktop Mouse
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: daemon_hwnd,
        },
    ];
    unsafe {
        RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32)
            .map_err(|e| e.to_string())
    }
}

pub fn unregister_raw_input() -> Result<(), String> {
    let devices = [
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x06,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: HWND::default(),
        },
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: HWND::default(),
        },
    ];
    unsafe {
        RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32)
            .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawInputAction {
    None,
    TypingKey,
    ModeSwitchTrigger,
    FocusFollowUp,
    MouseLeftUp(i32, i32),
}

pub fn decode_raw_input(lparam: LPARAM) -> RawInputAction {
    unsafe {
        let hraw = HRAWINPUT(lparam.0 as *mut c_void);
        let mut size: u32 = 0;
        let header_size = size_of::<RAWINPUTHEADER>() as u32;
        if GetRawInputData(hraw, RID_INPUT, None, &mut size, header_size) == u32::MAX || size == 0 {
            return RawInputAction::None;
        }
        if size as usize > size_of::<RAWINPUT>() + 64 {
            return RawInputAction::None;
        }

        let mut raw = RAWINPUT::default();
        let mut read_size = size_of::<RAWINPUT>() as u32;
        let copied = GetRawInputData(
            hraw,
            RID_INPUT,
            Some(&mut raw as *mut _ as *mut c_void),
            &mut read_size,
            header_size,
        );
        if copied == u32::MAX {
            return RawInputAction::None;
        }

        if raw.header.dwType == RIM_TYPEMOUSE.0 {
            let btn_flags = raw.data.mouse.Anonymous.Anonymous.usButtonFlags;
            if (btn_flags & (RI_MOUSE_LEFT_BUTTON_UP as u16)) != 0 {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                return RawInputAction::MouseLeftUp(pt.x, pt.y);
            }
            return RawInputAction::None;
        }

        if raw.header.dwType == RIM_TYPEKEYBOARD.0 {
            let kb = raw.data.keyboard;
            let vk = kb.VKey;
            let is_up = (kb.Flags & (RI_KEY_BREAK as u16)) != 0;

            // 1. CapsLock (VK 0x14 or hardware scan code 0x3A) & dedicated East Asian IME mode keys
            if matches!(vk, 0x14 | 0x15..=0x1F | 0xF0..=0xFB) || kb.MakeCode == 0x3A {
                return RawInputAction::ModeSwitchTrigger;
            }

            // 2. Modifiers (Shift / Ctrl / Alt / Win): check mode on key release
            if matches!(
                vk,
                0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0 | 0xA1 | 0xA2 | 0xA3 | 0xA4 | 0xA5
            ) {
                return if is_up {
                    RawInputAction::ModeSwitchTrigger
                } else {
                    RawInputAction::None
                };
            }

            // 3. Space key: Ctrl+Space / Win+Space / Shift+Space toggles IME; plain Space is typing
            if vk == 0x20 {
                if is_ctrl_or_win_or_shift_down() {
                    return RawInputAction::ModeSwitchTrigger;
                }
                return if !is_up {
                    RawInputAction::TypingKey
                } else {
                    RawInputAction::None
                };
            }

            // 4. Tab key navigates between form fields
            if vk == 0x09 {
                return if is_up {
                    RawInputAction::FocusFollowUp
                } else {
                    RawInputAction::None
                };
            }

            // 5. Printable & text-editing keys -> dismiss floating indicator immediately on key-down
            if !is_up && is_typing_vkey(vk) && !is_ctrl_or_alt_or_win_down() {
                return RawInputAction::TypingKey;
            }
        }

        RawInputAction::None
    }
}

fn is_typing_vkey(vk: u16) -> bool {
    matches!(
        vk,
        0x08 // Backspace
        | 0x0D // Enter
        | 0x2E // Delete
        | 0x30..=0x39 // 0-9
        | 0x41..=0x5A // A-Z
        | 0x60..=0x6F // Numpad
        | 0xBA..=0xDF // OEM punctuation
        | 0xE2 // OEM_102
    )
}

fn is_ctrl_or_alt_or_win_down() -> bool {
    unsafe {
        let down = |k: i32| (GetAsyncKeyState(k) as u16 & 0x8000) != 0;
        down(VK_CONTROL.0 as i32)
            || down(VK_MENU.0 as i32)
            || down(VK_LMENU.0 as i32)
            || down(VK_RMENU.0 as i32)
            || down(VK_LWIN.0 as i32)
            || down(VK_RWIN.0 as i32)
    }
}

fn is_ctrl_or_win_or_shift_down() -> bool {
    unsafe {
        let down = |k: i32| (GetAsyncKeyState(k) as u16 & 0x8000) != 0;
        down(VK_CONTROL.0 as i32)
            || down(VK_SHIFT.0 as i32)
            || down(VK_LWIN.0 as i32)
            || down(VK_RWIN.0 as i32)
    }
}
