use input_tip::ime::{FocusTarget, get_window_class};
use input_tip::state_machine::ScreenRect;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{AccessibleObjectFromWindow, IAccessible};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, FindWindowExW, OBJID_CARET, OBJID_CLIENT, SMTO_ABORTIFHUNG, SMTO_NORMAL,
    SendMessageTimeoutW, WM_GETOBJECT,
};
use windows::core::{BOOL, Interface, w};

pub(super) fn rect_within_bounds(caret: ScreenRect, bounds: ScreenRect, margin: i32) -> bool {
    let cx = (caret.left + caret.right) / 2;
    let cy = (caret.top + caret.bottom) / 2;
    cx >= (bounds.left - margin)
        && cx <= (bounds.right + margin)
        && cy >= (bounds.top - margin)
        && cy <= (bounds.bottom + margin)
}

pub(super) fn extract_gui_caret(target: &FocusTarget) -> Option<ScreenRect> {
    unsafe {
        let caret_hwnd = target.gti.hwndCaret;
        if caret_hwnd.is_invalid() || caret_hwnd.0.is_null() {
            return None;
        }
        let rc = target.gti.rcCaret;
        let h = rc.bottom - rc.top;
        let w = (rc.right - rc.left).max(1);
        if h <= 1 {
            return None;
        }
        let mut pt = POINT {
            x: rc.left,
            y: rc.top,
        };
        if !ClientToScreen(caret_hwnd, &mut pt).as_bool() {
            return None;
        }
        let rect = ScreenRect {
            left: pt.x,
            top: pt.y,
            right: pt.x + w,
            bottom: pt.y + h,
        };
        rect.is_valid().then_some(rect)
    }
}

pub(super) fn extract_msaa_caret(hwnd: HWND) -> Option<ScreenRect> {
    unsafe {
        let mut raw: *mut c_void = null_mut();
        if AccessibleObjectFromWindow(
            hwnd,
            OBJID_CARET.0 as u32,
            &IAccessible::IID,
            &mut raw,
        )
        .is_ok()
            && !raw.is_null()
        {
            let acc = IAccessible::from_raw(raw);
            let child_self = VARIANT::from(0i32);
            let (mut x, mut y, mut w, mut h) = (0i32, 0i32, 0i32, 0i32);
            if acc
                .accLocation(&mut x, &mut y, &mut w, &mut h, &child_self)
                .is_ok()
                && h > 1
                && (x != 0 || y != 0)
            {
                let rect = ScreenRect {
                    left: x,
                    top: y,
                    right: x + w.max(1),
                    bottom: y + h,
                };
                if rect.is_valid() {
                    return Some(rect);
                }
            }
        }
        None
    }
}

pub(super) fn find_chromium_render_hwnd(top_hwnd: HWND) -> Option<HWND> {
    unsafe {
        if let Ok(child) = FindWindowExW(
            Some(top_hwnd),
            None,
            w!("Chrome_RenderWidgetHostHWND"),
            None,
        ) && !child.is_invalid()
            && !child.0.is_null()
        {
            return Some(child);
        }

        // Fallback: walk descendant child windows in case Electron nests Chrome_RenderWidgetHostHWND
        let mut found: isize = 0;
        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            if get_window_class(hwnd) == "Chrome_RenderWidgetHostHWND" {
                unsafe {
                    *(lparam.0 as *mut isize) = hwnd.0 as isize;
                }
                return BOOL(0); // stop enumeration
            }
            BOOL(1)
        }
        let _ = EnumChildWindows(
            Some(top_hwnd),
            Some(enum_cb),
            LPARAM(&mut found as *mut isize as isize),
        );
        if found != 0 {
            Some(HWND(found as *mut c_void))
        } else {
            None
        }
    }
}

pub(super) fn wake_chromium_accessibility(render_hwnd: HWND) {
    unsafe {
        let mut res: usize = 0;
        let _ = SendMessageTimeoutW(
            render_hwnd,
            WM_GETOBJECT,
            WPARAM(0),
            LPARAM(OBJID_CLIENT.0 as isize),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            60,
            Some(&mut res),
        );
        let mut raw: *mut c_void = null_mut();
        if AccessibleObjectFromWindow(
            render_hwnd,
            OBJID_CLIENT.0 as u32,
            &IAccessible::IID,
            &mut raw,
        )
        .is_ok()
            && !raw.is_null()
        {
            let _acc = IAccessible::from_raw(raw);
        }
    }
}
