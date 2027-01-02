use input_tip::ime::FocusTarget;
use input_tip::state_machine::ScreenRect;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromWindow, IAccessible, ObjectFromLresult,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_PER_MONITOR_AWARE, GetAwarenessFromDpiAwarenessContext, GetDpiForMonitor,
    GetDpiForWindow, GetWindowDpiAwarenessContext, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, FindWindowExW, GetClassNameW, IsWindowVisible, OBJID_CARET, OBJID_CLIENT,
    SMTO_ABORTIFHUNG, SMTO_NORMAL, SendMessageTimeoutW, WM_GETOBJECT,
};
use windows::core::{BOOL, Interface, w};

pub(super) fn rect_within_bounds(caret: ScreenRect, bounds: ScreenRect, margin: i32) -> bool {
    let cx = (i64::from(caret.left) + i64::from(caret.right)) / 2;
    let cy = (i64::from(caret.top) + i64::from(caret.bottom)) / 2;
    let m = i64::from(margin);
    cx >= i64::from(bounds.left) - m
        && cx <= i64::from(bounds.right) + m
        && cy >= i64::from(bounds.top) - m
        && cy <= i64::from(bounds.bottom) + m
}

/// Converts a client-space caret rectangle into physical screen coordinates, scaling logical
/// coordinates for DPI-Unaware / System-DPI-Aware windows when running inside a PMv2 daemon.
fn scale_caret_rect(
    origin_phys: (i32, i32),
    rc: RECT,
    win_dpi: u32,
    mon_dpi: u32,
    per_monitor_aware: bool,
) -> Option<ScreenRect> {
    let raw_h = i64::from(rc.bottom) - i64::from(rc.top);
    let raw_w = (i64::from(rc.right) - i64::from(rc.left)).max(1);
    if raw_h <= 1 {
        return None;
    }

    let scale = if !per_monitor_aware && win_dpi > 0 && mon_dpi > 0 && win_dpi != mon_dpi {
        mon_dpi as f64 / win_dpi as f64
    } else {
        1.0
    };

    let dx = (f64::from(rc.left) * scale).round() as i64;
    let dy = (f64::from(rc.top) * scale).round() as i64;
    let sw = ((raw_w as f64) * scale).round().max(1.0) as i64;
    let sh = ((raw_h as f64) * scale).round().max(2.0) as i64;

    let left = i32::try_from(i64::from(origin_phys.0).saturating_add(dx)).ok()?;
    let top = i32::try_from(i64::from(origin_phys.1).saturating_add(dy)).ok()?;
    let right = i32::try_from(i64::from(left).saturating_add(sw)).ok()?;
    let bottom = i32::try_from(i64::from(top).saturating_add(sh)).ok()?;

    let rect = ScreenRect {
        left,
        top,
        right,
        bottom,
    };
    rect.is_valid().then_some(rect)
}

pub(super) fn query_window_dpi_scale(hwnd: HWND) -> f32 {
    if hwnd.is_invalid() || hwnd.0.is_null() {
        return 1.0;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    (dpi.max(96) as f32) / 96.0
}

pub(super) fn extract_gui_caret(target: &FocusTarget) -> Option<ScreenRect> {
    let caret_hwnd = target.gti.hwndCaret;
    if caret_hwnd.is_invalid() || caret_hwnd.0.is_null() {
        return None;
    }
    if !unsafe { IsWindowVisible(caret_hwnd).as_bool() } {
        return None;
    }

    let rc = target.gti.rcCaret;
    let mut origin = POINT { x: 0, y: 0 };
    if !unsafe { ClientToScreen(caret_hwnd, &mut origin).as_bool() } {
        return None;
    }

    let awareness = unsafe {
        let ctx = GetWindowDpiAwarenessContext(caret_hwnd);
        GetAwarenessFromDpiAwarenessContext(ctx)
    };
    let per_monitor_aware = awareness == DPI_AWARENESS_PER_MONITOR_AWARE;
    // PMv2 windows already report physical coordinates (scale == 1.0); skip 3 DPI syscalls.
    let (win_dpi, mon_dpi) = if per_monitor_aware {
        (96, 96)
    } else {
        let win_dpi = unsafe { GetDpiForWindow(caret_hwnd) };
        let mon_dpi = unsafe {
            let hmon = MonitorFromPoint(origin, MONITOR_DEFAULTTONEAREST);
            let mut dx = 96u32;
            let mut dy = 96u32;
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            dx.max(96)
        };
        (win_dpi, mon_dpi)
    };

    scale_caret_rect((origin.x, origin.y), rc, win_dpi, mon_dpi, per_monitor_aware)
}

fn read_accessible_caret_rect(acc: &IAccessible) -> Option<ScreenRect> {
    let child_self = VARIANT::from(0i32);
    let (mut x, mut y, mut w, mut h) = (0i32, 0i32, 0i32, 0i32);
    let ok = unsafe {
        acc.accLocation(&mut x, &mut y, &mut w, &mut h, &child_self)
            .is_ok()
    };
    if ok && h > 1 && (x != 0 || y != 0) {
        let rect = ScreenRect {
            left: x,
            top: y,
            right: x.saturating_add(w.max(1)),
            bottom: y.saturating_add(h),
        };
        if rect.is_valid() {
            return Some(rect);
        }
    }
    None
}

pub(super) fn extract_msaa_caret(hwnd: HWND) -> Option<ScreenRect> {
    if hwnd.is_invalid() || hwnd.0.is_null() {
        return None;
    }
    // Probe with a bounded timeout first so hung/unresponsive windows never stall the MTA worker.
    let mut res: usize = 0;
    let responded = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETOBJECT,
            WPARAM(0),
            LPARAM(OBJID_CARET.0 as isize),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            45,
            Some(&mut res),
        )
        .0 != 0
    };
    if !responded {
        return None;
    }

    if res != 0 {
        let mut raw: *mut c_void = null_mut();
        let ok = unsafe {
            ObjectFromLresult(
                LRESULT(res as isize),
                &IAccessible::IID,
                WPARAM(0),
                &mut raw,
            )
            .is_ok()
        };
        if ok && !raw.is_null() {
            let acc = unsafe { IAccessible::from_raw(raw) };
            return read_accessible_caret_rect(&acc);
        }
        return None;
    }

    // Window replied promptly with 0 (default Win32 caret proxy): safe to ask oleacc for OBJID_CARET.
    let mut raw: *mut c_void = null_mut();
    let ok = unsafe {
        AccessibleObjectFromWindow(hwnd, OBJID_CARET.0 as u32, &IAccessible::IID, &mut raw).is_ok()
    };
    if ok && !raw.is_null() {
        let acc = unsafe { IAccessible::from_raw(raw) };
        return read_accessible_caret_rect(&acc);
    }
    None
}

pub(super) struct LazyChromiumRenderHwnd {
    fg_hwnd: HWND,
    eligible: bool,
    resolved: Option<Option<HWND>>,
}

impl LazyChromiumRenderHwnd {
    pub(super) fn new(fg_hwnd: HWND, eligible: bool) -> Self {
        Self {
            fg_hwnd,
            eligible,
            resolved: None,
        }
    }

    pub(super) fn get(&mut self) -> Option<HWND> {
        if !self.eligible {
            return None;
        }
        *self
            .resolved
            .get_or_insert_with(|| find_chromium_render_hwnd(self.fg_hwnd))
    }
}

pub(super) fn find_chromium_render_hwnd(top_hwnd: HWND) -> Option<HWND> {
    // Check direct child first, ensuring it is visible (multi-tab hosts keep inactive tabs hidden).
    let mut prev: Option<HWND> = None;
    for _ in 0..16 {
        let next = unsafe {
            FindWindowExW(
                Some(top_hwnd),
                prev,
                w!("Chrome_RenderWidgetHostHWND"),
                None,
            )
        }
        .ok()
        .filter(|h| !h.is_invalid() && !h.0.is_null());
        let Some(child) = next else {
            break;
        };
        if unsafe { IsWindowVisible(child).as_bool() } {
            return Some(child);
        }
        prev = Some(child);
    }

    // Fallback: walk descendant child windows for nested Electron / WebView2 / CEF hosts.
    let mut found: isize = 0;
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        const TARGET: &[u16] = &[
            b'C' as u16, b'h' as u16, b'r' as u16, b'o' as u16, b'm' as u16, b'e' as u16,
            b'_' as u16, b'R' as u16, b'e' as u16, b'n' as u16, b'd' as u16, b'e' as u16,
            b'r' as u16, b'W' as u16, b'i' as u16, b'd' as u16, b'g' as u16, b'e' as u16,
            b't' as u16, b'H' as u16, b'o' as u16, b's' as u16, b't' as u16, b'H' as u16,
            b'W' as u16, b'N' as u16, b'D' as u16,
        ];
        if unsafe { !IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }
        let mut buf = [0u16; 40];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len as usize == TARGET.len() && buf[..TARGET.len()] == *TARGET {
            unsafe {
                *(lparam.0 as *mut isize) = hwnd.0 as isize;
            }
            return BOOL(0); // stop enumeration
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumChildWindows(
            Some(top_hwnd),
            Some(enum_cb),
            LPARAM(&mut found as *mut isize as isize),
        );
    }
    if found != 0 {
        Some(HWND(found as *mut c_void))
    } else {
        None
    }
}

/// Wakes cold Chromium / Electron renderers stuck in `AXMode::kNone` with a bounded timeout,
/// properly releasing the marshaled `IAccessible` COM stub returned by `LresultFromObject`.
pub(super) fn wake_chromium_accessibility(render_hwnd: HWND) {
    let mut res: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            render_hwnd,
            WM_GETOBJECT,
            WPARAM(0),
            LPARAM(OBJID_CLIENT.0 as isize),
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            60,
            Some(&mut res),
        )
        .0 != 0
    };
    if ok && res != 0 {
        let mut raw: *mut c_void = null_mut();
        if unsafe {
            ObjectFromLresult(
                LRESULT(res as isize),
                &IAccessible::IID,
                WPARAM(0),
                &mut raw,
            )
            .is_ok()
        } && !raw.is_null()
        {
            let _acc = unsafe { IAccessible::from_raw(raw) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_within_bounds_handles_margins_and_extreme_coords_without_overflow() {
        let bounds = ScreenRect {
            left: 100,
            top: 200,
            right: 500,
            bottom: 240,
        };
        let inside = ScreenRect {
            left: 120,
            top: 210,
            right: 122,
            bottom: 230,
        };
        assert!(rect_within_bounds(inside, bounds, 16));

        let slightly_outside = ScreenRect {
            left: 510,
            top: 210,
            right: 512,
            bottom: 230,
        };
        assert!(rect_within_bounds(slightly_outside, bounds, 16));
        assert!(!rect_within_bounds(slightly_outside, bounds, 4));

        // Extreme coordinates must not panic/overflow on signed i32 math.
        let extreme = ScreenRect {
            left: i32::MAX - 10,
            top: i32::MIN + 10,
            right: i32::MAX,
            bottom: i32::MIN + 30,
        };
        assert!(!rect_within_bounds(extreme, bounds, 16));
    }

    #[test]
    fn scale_caret_rect_scales_dpi_unaware_windows_and_preserves_pmv2() {
        let rc = RECT {
            left: 20,
            top: 10,
            right: 22,
            bottom: 30,
        };
        // PMv2 window: direct 1:1 offset & size
        let pmv2 = scale_caret_rect((100, 200), rc, 144, 144, true).unwrap();
        assert_eq!(
            pmv2,
            ScreenRect {
                left: 120,
                top: 210,
                right: 122,
                bottom: 230
            }
        );

        // DPI-Unaware (96 DPI) window on 150% (144 DPI) monitor: scales logical client coords by 1.5x
        let unaware = scale_caret_rect((100, 200), rc, 96, 144, false).unwrap();
        assert_eq!(
            unaware,
            ScreenRect {
                left: 130,
                top: 215,
                right: 133,
                bottom: 245
            }
        );

        // Zero-height caret is rejected
        let empty = RECT {
            left: 20,
            top: 10,
            right: 22,
            bottom: 10,
        };
        assert!(scale_caret_rect((100, 200), empty, 96, 96, true).is_none());
    }
}
