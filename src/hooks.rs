use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_FOCUS, EVENT_SYSTEM_FOREGROUND, GetCursorPos, PostMessageW, RI_KEY_BREAK,
    RI_KEY_E0, RI_MOUSE_LEFT_BUTTON_UP, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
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
            let _ = PostMessageW(
                Some(dst),
                WM_APP_WIN_FOCUS_EVENT,
                WPARAM(event as usize),
                LPARAM(0),
            );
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedRawInput {
    pub action: RawInputAction,
    pub is_keyboard: bool,
    pub is_input: bool,
}

const MOD_SHIFT: u8 = 1 << 0;
const MOD_CTRL: u8 = 1 << 1;
const MOD_ALT: u8 = 1 << 2;
const MOD_WIN: u8 = 1 << 3;

/// Stateful Raw Input keyboard decoder that filters NumLock synthetic fake-Shift (`E0 2A`)
/// packets and prevents non-solo modifier combos (`Shift+Home`, `Shift+End`, `Shift+A`,
/// `Ctrl+C`, etc.) from triggering spurious IME mode-probe storms.
#[derive(Debug, Default)]
pub struct RawInputTracker {
    held_mods: u8,
    dirty_combo: bool,
    caps_held: bool,
}

impl RawInputTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.held_mods = 0;
        self.dirty_combo = false;
        self.caps_held = false;
    }

    /// Reads fixed-size keyboard/mouse `RAWINPUT` in a single syscall (cutting 50% of kernel
    /// transitions on 1000Hz–8000Hz mice) and lazily queries modifier state only when needed.
    pub fn decode_raw_input(&mut self, lparam: LPARAM, caps_dirty: &AtomicBool) -> DecodedRawInput {
        unsafe {
            let hraw = HRAWINPUT(lparam.0 as *mut c_void);
            let mut raw = RAWINPUT::default();
            let mut read_size = size_of::<RAWINPUT>() as u32;
            let copied = GetRawInputData(
                hraw,
                RID_INPUT,
                Some(&mut raw as *mut _ as *mut c_void),
                &mut read_size,
                size_of::<RAWINPUTHEADER>() as u32,
            );
            if copied == u32::MAX || copied < size_of::<RAWINPUTHEADER>() as u32 {
                return DecodedRawInput {
                    action: RawInputAction::None,
                    is_keyboard: false,
                    is_input: false,
                };
            }

            if raw.header.dwType == RIM_TYPEMOUSE.0 {
                let btn_flags = raw.data.mouse.Anonymous.Anonymous.usButtonFlags;
                let action = if (btn_flags & (RI_MOUSE_LEFT_BUTTON_UP as u16)) != 0 {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    RawInputAction::MouseLeftUp(pt.x, pt.y)
                } else {
                    RawInputAction::None
                };
                return DecodedRawInput {
                    action,
                    is_keyboard: false,
                    is_input: true,
                };
            }

            if raw.header.dwType == RIM_TYPEKEYBOARD.0 {
                let kb = raw.data.keyboard;
                let is_key_down = (kb.Flags & (RI_KEY_BREAK as u16)) == 0;
                if is_key_down && (kb.VKey == 0x14 || kb.MakeCode == 0x3A) {
                    caps_dirty.store(true, Ordering::Release);
                }
                let action = self.process_key_event_lazy(
                    kb.VKey,
                    kb.MakeCode,
                    kb.Flags,
                    query_async_modifier_mask,
                );
                return DecodedRawInput {
                    action,
                    is_keyboard: true,
                    is_input: true,
                };
            }

            DecodedRawInput {
                action: RawInputAction::None,
                is_keyboard: false,
                is_input: false,
            }
        }
    }

    #[cfg(test)]
    pub fn process_key_event(
        &mut self,
        vk: u16,
        make_code: u16,
        flags: u16,
        async_mods: u8,
    ) -> RawInputAction {
        self.process_key_event_lazy(vk, make_code, flags, || async_mods)
    }

    fn process_key_event_lazy(
        &mut self,
        vk: u16,
        make_code: u16,
        flags: u16,
        get_async_mods: impl FnOnce() -> u8,
    ) -> RawInputAction {
        let is_up = (flags & (RI_KEY_BREAK as u16)) != 0;
        let is_e0 = (flags & (RI_KEY_E0 as u16)) != 0;

        // 0. Drop Windows synthetic fake-Shift (`E0 2A`, VKey=0xFF or extended VK_SHIFT) emitted
        // around Home / End / Insert / Delete / PageUp / PageDown / Arrow keys when NumLock is ON.
        if vk == 0xFF || vk == 0x00 || (vk == 0x10 && is_e0) {
            return RawInputAction::None;
        }

        // 1. CapsLock (VK 0x14 or hardware scan code 0x3A) & dedicated East Asian IME mode keys.
        // Fire on both KeyDown (hardware CapsLock) and KeyUp (IMEs like WeChat/Sogou/Rime that
        // toggle CN/EN on short-press CapsLock release).
        if vk == 0x14 || make_code == 0x3A {
            if is_up {
                if self.caps_held {
                    self.caps_held = false;
                    return RawInputAction::ModeSwitchTrigger;
                }
                return RawInputAction::None;
            }
            if self.caps_held {
                return RawInputAction::None;
            }
            self.caps_held = true;
            if self.held_mods != 0 {
                self.dirty_combo = true;
            }
            return RawInputAction::ModeSwitchTrigger;
        }
        if matches!(vk, 0x15..=0x1F | 0xF0..=0xFB) {
            if !is_up && self.held_mods != 0 {
                self.dirty_combo = true;
            }
            return if !is_up {
                RawInputAction::ModeSwitchTrigger
            } else {
                RawInputAction::None
            };
        }

        // 2. Modifier keys (Shift / Ctrl / Alt / Win): fire ModeSwitchTrigger ONLY on clean
        // solo tap (e.g. Shift) or pure modifier combo (Ctrl+Shift, Alt+Shift), NEVER after
        // Shift+Home, Shift+End, Shift+A, Ctrl+C, etc.
        if let Some(mod_bit) = modifier_bit(vk) {
            if !is_up {
                self.held_mods |= mod_bit;
                return RawInputAction::None;
            }
            let was_clean = !self.dirty_combo;
            self.held_mods &= !mod_bit;
            // Self-heal only if another modifier still appears stuck (avoids syscalls on solo Shift up)
            if self.held_mods != 0 && get_async_mods() == 0 {
                self.held_mods = 0;
            }
            if self.held_mods == 0 {
                self.dirty_combo = false;
            }
            return if was_clean {
                RawInputAction::ModeSwitchTrigger
            } else {
                RawInputAction::None
            };
        }

        // Short-circuit regular non-Tab key-up before querying GetAsyncKeyState!
        if is_up && vk != 0x09 {
            return RawInputAction::None;
        }

        let effective_mods = self.held_mods | get_async_mods();

        // 3. Space key: Ctrl+Space / Win+Space / Shift+Space toggles IME; plain Space is typing
        if vk == 0x20 {
            if (effective_mods & (MOD_CTRL | MOD_WIN | MOD_SHIFT)) != 0 {
                self.dirty_combo = true;
                return RawInputAction::ModeSwitchTrigger;
            }
            return RawInputAction::TypingKey;
        }

        // Any other non-modifier key pressed while a modifier is held marks the combo as dirty
        if !is_up && effective_mods != 0 {
            self.dirty_combo = true;
        }

        // 4. Tab / Shift+Tab navigates between form fields (ignore Alt+Tab / Ctrl+Tab window switches)
        if vk == 0x09 {
            if is_up && (effective_mods & (MOD_CTRL | MOD_ALT | MOD_WIN)) == 0 {
                return RawInputAction::FocusFollowUp;
            }
            return RawInputAction::None;
        }

        // 5. Printable & text-editing keys -> dismiss floating indicator immediately on key-down
        if !is_up
            && is_typing_vkey(vk)
            && (effective_mods & (MOD_CTRL | MOD_ALT | MOD_WIN)) == 0
        {
            return RawInputAction::TypingKey;
        }

        RawInputAction::None
    }
}

fn modifier_bit(vk: u16) -> Option<u8> {
    match vk {
        0x10 | 0xA0 | 0xA1 => Some(MOD_SHIFT),
        0x11 | 0xA2 | 0xA3 => Some(MOD_CTRL),
        0x12 | 0xA4 | 0xA5 => Some(MOD_ALT),
        0x5B | 0x5C => Some(MOD_WIN),
        _ => None,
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

fn query_async_modifier_mask() -> u8 {
    unsafe {
        let down = |k: i32| (GetAsyncKeyState(k) as u16 & 0x8000) != 0;
        let mut mask = 0u8;
        if down(VK_SHIFT.0 as i32) {
            mask |= MOD_SHIFT;
        }
        if down(VK_CONTROL.0 as i32) {
            mask |= MOD_CTRL;
        }
        if down(VK_MENU.0 as i32) {
            mask |= MOD_ALT;
        }
        if down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32) {
            mask |= MOD_WIN;
        }
        mask
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_fake_shift_around_home_end_and_suppresses_contaminated_modifier_combos() {
        let mut t = RawInputTracker::new();
        let e0 = RI_KEY_E0 as u16;
        let up = RI_KEY_BREAK as u16;

        // Plain Home with NumLock ON (emits fake E0 2A with VKey=0xFF or extended VK_SHIFT)
        assert_eq!(t.process_key_event(0xFF, 0x2A, e0, 0), RawInputAction::None);
        assert_eq!(t.process_key_event(0x10, 0x2A, e0, 0), RawInputAction::None);
        assert_eq!(t.process_key_event(0x24, 0x47, e0, 0), RawInputAction::None);
        assert_eq!(
            t.process_key_event(0x24, 0x47, e0 | up, 0),
            RawInputAction::None
        );
        assert_eq!(
            t.process_key_event(0x10, 0x2A, e0 | up, 0),
            RawInputAction::None
        );
        assert_eq!(
            t.process_key_event(0xFF, 0x2A, e0 | up, 0),
            RawInputAction::None
        );

        // Shift + End selection must NOT trigger ModeSwitchTrigger when Shift is released!
        assert_eq!(
            t.process_key_event(0x10, 0x2A, 0, MOD_SHIFT),
            RawInputAction::None
        );
        assert_eq!(
            t.process_key_event(0x23, 0x4F, e0, MOD_SHIFT),
            RawInputAction::None
        );
        assert_eq!(
            t.process_key_event(0x23, 0x4F, e0 | up, MOD_SHIFT),
            RawInputAction::None
        );
        assert_eq!(t.process_key_event(0x10, 0x2A, up, 0), RawInputAction::None);

        // Shift + A typing uppercase letter -> TypingKey on A, None on Shift up!
        assert_eq!(
            t.process_key_event(0x10, 0x2A, 0, MOD_SHIFT),
            RawInputAction::None
        );
        assert_eq!(
            t.process_key_event(0x41, 0x1E, 0, MOD_SHIFT),
            RawInputAction::TypingKey
        );
        assert_eq!(
            t.process_key_event(0x41, 0x1E, up, MOD_SHIFT),
            RawInputAction::None
        );
        assert_eq!(t.process_key_event(0x10, 0x2A, up, 0), RawInputAction::None);

        // Clean solo Shift tap DOES trigger ModeSwitchTrigger!
        assert_eq!(
            t.process_key_event(0x10, 0x2A, 0, MOD_SHIFT),
            RawInputAction::None
        );
        assert_eq!(
            t.process_key_event(0x10, 0x2A, up, 0),
            RawInputAction::ModeSwitchTrigger
        );

        // Ctrl + Space triggers once on Space down and NOT again on Ctrl release
        assert_eq!(
            t.process_key_event(0x11, 0x1D, 0, MOD_CTRL),
            RawInputAction::None
        );
        assert_eq!(
            t.process_key_event(0x20, 0x39, 0, MOD_CTRL),
            RawInputAction::ModeSwitchTrigger
        );
        assert_eq!(
            t.process_key_event(0x20, 0x39, up, MOD_CTRL),
            RawInputAction::None
        );
        assert_eq!(t.process_key_event(0x11, 0x1D, up, 0), RawInputAction::None);

        // CapsLock fires on KeyDown (hardware toggle) AND KeyUp (IME short-press toggle), ignores auto-repeat
        assert_eq!(
            t.process_key_event(0x14, 0x3A, 0, 0),
            RawInputAction::ModeSwitchTrigger
        );
        assert_eq!(t.process_key_event(0x14, 0x3A, 0, 0), RawInputAction::None);
        assert_eq!(
            t.process_key_event(0x14, 0x3A, up, 0),
            RawInputAction::ModeSwitchTrigger
        );
        assert_eq!(t.process_key_event(0x14, 0x3A, up, 0), RawInputAction::None);
    }
}
