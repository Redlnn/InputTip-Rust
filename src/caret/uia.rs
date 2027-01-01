use super::win32::{extract_msaa_caret, rect_within_bounds};
use crate::hooks::WM_APP_WIN_FOCUS_EVENT;
use input_tip::state_machine::ScreenRect;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{self, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{VARIANT, VT_ARRAY, VT_I4};
use windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationFocusChangedEventHandler, IUIAutomationFocusChangedEventHandler_Impl,
    IUIAutomationTextPattern, IUIAutomationTextPattern2, IUIAutomationTextRange,
    IUIAutomationValuePattern, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start,
    TextUnit_Character, TextUnit_Line, TreeScope_Descendants, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_CONTROLTYPE_ID, UIA_ClassNamePropertyId,
    UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_CustomControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_FrameworkIdPropertyId,
    UIA_GroupControlTypeId, UIA_IsPasswordPropertyId, UIA_PaneControlTypeId,
    UIA_RuntimeIdPropertyId, UIA_TextEditPatternId, UIA_TextPattern2Id, UIA_TextPatternId,
    UIA_ValueIsReadOnlyPropertyId, UIA_ValuePatternId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{BOOL, BSTR, Ref, implement};

#[implement(IUIAutomationFocusChangedEventHandler)]
struct UiaFocusHandler {
    daemon_hwnd_shared: Arc<AtomicIsize>,
}

impl IUIAutomationFocusChangedEventHandler_Impl for UiaFocusHandler_Impl {
    fn HandleFocusChangedEvent(
        &self,
        _sender: Ref<IUIAutomationElement>,
    ) -> windows::core::Result<()> {
        let raw = self.daemon_hwnd_shared.load(Ordering::Acquire);
        if raw != 0 {
            let dst = HWND(raw as *mut c_void);
            unsafe {
                let _ = PostMessageW(Some(dst), WM_APP_WIN_FOCUS_EVENT, WPARAM(1), LPARAM(0));
            }
        }
        Ok(())
    }
}

pub(super) fn create_focus_handler(
    daemon_hwnd_shared: Arc<AtomicIsize>,
) -> IUIAutomationFocusChangedEventHandler {
    UiaFocusHandler { daemon_hwnd_shared }.into()
}

pub(super) unsafe fn build_cache_request(uia: &IUIAutomation) -> Option<IUIAutomationCacheRequest> {
    unsafe {
        let req = uia.CreateCacheRequest().ok()?;
        let _ = req.AddProperty(UIA_ControlTypePropertyId);
        let _ = req.AddProperty(UIA_IsPasswordPropertyId);
        let _ = req.AddProperty(UIA_BoundingRectanglePropertyId);
        let _ = req.AddProperty(UIA_ValueIsReadOnlyPropertyId);
        let _ = req.AddProperty(UIA_ClassNamePropertyId);
        let _ = req.AddProperty(UIA_AutomationIdPropertyId);
        let _ = req.AddProperty(UIA_RuntimeIdPropertyId);
        let _ = req.AddProperty(UIA_FrameworkIdPropertyId);
        let _ = req.AddPattern(UIA_TextPattern2Id);
        let _ = req.AddPattern(UIA_TextPatternId);
        let _ = req.AddPattern(UIA_TextEditPatternId);
        let _ = req.AddPattern(UIA_ValuePatternId);
        Some(req)
    }
}

/// Minimal cache request used strictly during `CaretFollow` on UIA-only controls: omits
/// `ValuePattern`, `TextEditPattern`, and string properties to avoid redundant cross-process
/// `GetPatternProvider` RPCs while tracking caret geometry.
pub(super) unsafe fn build_follow_cache_request(
    uia: &IUIAutomation,
) -> Option<IUIAutomationCacheRequest> {
    unsafe {
        let req = uia.CreateCacheRequest().ok()?;
        let _ = req.AddProperty(UIA_IsPasswordPropertyId);
        let _ = req.AddProperty(UIA_BoundingRectanglePropertyId);
        let _ = req.AddPattern(UIA_TextPattern2Id);
        let _ = req.AddPattern(UIA_TextPatternId);
        Some(req)
    }
}

#[derive(Default)]
pub(super) struct UiaFollowOutcome {
    pub caret: Option<ScreenRect>,
    pub element_bounds: Option<ScreenRect>,
    pub is_password: bool,
}

pub(super) unsafe fn probe_uia_caret_follow(
    uia: &IUIAutomation,
    follow_cache_req: &IUIAutomationCacheRequest,
    win32_class: &str,
    raw_gui_caret: Option<ScreenRect>,
) -> UiaFollowOutcome {
    let mut out = UiaFollowOutcome::default();
    let Ok(el) = (unsafe { uia.GetFocusedElementBuildCache(follow_cache_req) }) else {
        return out;
    };

    out.is_password = unsafe { el.CachedIsPassword() }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    if out.is_password {
        return out;
    }

    let br_raw = unsafe { el.CachedBoundingRectangle() }.unwrap_or_default();
    let sr = ScreenRect {
        left: br_raw.left,
        top: br_raw.top,
        right: br_raw.right,
        bottom: br_raw.bottom,
    };
    if sr.is_valid() && (br_raw.right - br_raw.left) > 4 && (br_raw.bottom - br_raw.top) > 4 {
        out.element_bounds = Some(sr);
    }

    let valid_gui_in_el = raw_gui_caret.filter(|gc| {
        out.element_bounds
            .map(|eb| rect_within_bounds(*gc, eb, 16))
            .unwrap_or(true)
    });

    if valid_gui_in_el.is_none()
        && let Ok(tp2) =
            unsafe { el.GetCachedPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id) }
    {
        let mut is_active = BOOL(0);
        if let Ok(range) = unsafe { tp2.GetCaretRange(&mut is_active) }
            && is_active.as_bool()
        {
            out.caret = unsafe { extract_range_rect(&range, out.element_bounds) };
        }
    }

    if valid_gui_in_el.is_none()
        && out.caret.is_none()
        && let Ok(tp) =
            unsafe { el.GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
        && let Ok(sel) = unsafe { tp.GetSelection() }
        && let Ok(len) = unsafe { sel.Length() }
        && len > 0
        && let Ok(range) = unsafe { sel.GetElement(len - 1) }
    {
        unsafe {
            let _ = range.MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            );
            out.caret = extract_range_rect(&range, out.element_bounds);
        }
    }

    if valid_gui_in_el.is_none()
        && out.caret.is_none()
        && win32_class.starts_with("HwndWrapper[")
    {
        out.caret = unsafe { find_wpf_caret(uia, &el) };
    }

    out
}

pub(super) struct UiaProbeInput<'a> {
    pub focus_hwnd: HWND,
    pub win32_class: &'a str,
    pub win32_password: bool,
    pub win32_readonly: bool,
    pub is_shell_ui: bool,
    pub raw_gui_caret: Option<ScreenRect>,
    pub chromium_render_hwnd: Option<HWND>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ChromiumA11yState {
    /// UIA already returned a real semantic node (not a bare Win32/Views container).
    Active,
    /// Native Chromium UIA provider already responded (`Chrome` / `MicrosoftEdge`), but only
    /// exposes a bare container right now (e.g. web AX tree still warming up asynchronously):
    /// allow one passive retry without forcing MSAA `OBJID_CLIENT`.
    NativeUiaWarmingUp,
    /// UIA failed or only reached the bare Win32/MSAA host proxy (`Chrome_WidgetWin*` /
    /// `Chrome_RenderWidgetHostHWND`), indicating the Chromium render HWND is still cold in
    /// `AXMode::kNone` (e.g. older Electron) and needs one MSAA `OBJID_CLIENT` wake + retry.
    #[default]
    ColdNeedsMsaaWake,
}

#[derive(Default)]
pub(super) struct UiaProbeOutcome {
    pub succeeded: bool,
    pub editable: bool,
    pub password: bool,
    pub readonly: bool,
    pub element_hash: u64,
    pub caret: Option<ScreenRect>,
    pub msaa_caret: Option<ScreenRect>,
    pub synthesized_edit_caret: Option<ScreenRect>,
    pub element_bounds: Option<ScreenRect>,
    pub terminal_awaiting_prompt: bool,
    pub msaa_tried_focus_and_render: bool,
    pub chromium_a11y_state: ChromiumA11yState,
    pub ctrl_type: i32,
    pub uia_class: String,
}

pub(super) unsafe fn probe_uia_focused_element(
    uia: &IUIAutomation,
    cache_req: &IUIAutomationCacheRequest,
    input: &UiaProbeInput<'_>,
) -> UiaProbeOutcome {
    let mut out = UiaProbeOutcome::default();
    let Ok(el) = (unsafe { uia.GetFocusedElementBuildCache(cache_req) }) else {
        return out;
    };

    out.succeeded = true;
    out.password = unsafe { el.CachedIsPassword() }
        .map(|b| b.as_bool())
        .unwrap_or(false);

    let ctrl_type = unsafe { el.CachedControlType() }.unwrap_or_default();
    let uia_cls = unsafe { el.CachedClassName() }
        .map(|b| String::from_utf16_lossy(&b))
        .unwrap_or_default();
    let auto_id = unsafe { el.CachedAutomationId() }
        .map(|b| String::from_utf16_lossy(&b))
        .unwrap_or_default();
    let framework_id = unsafe { el.CachedFrameworkId() }
        .map(|b| String::from_utf16_lossy(&b))
        .unwrap_or_default();

    out.chromium_a11y_state = classify_chromium_a11y_state(ctrl_type, &uia_cls, &framework_id);
    out.ctrl_type = ctrl_type.0;
    if crate::logger::is_enabled() {
        out.uia_class = uia_cls.clone();
    }

    let br_raw = unsafe { el.CachedBoundingRectangle() }.unwrap_or_default();
    out.element_hash = unsafe { el.GetCachedPropertyValue(UIA_RuntimeIdPropertyId) }
        .ok()
        .and_then(|v| unsafe { hash_cached_runtime_id(ctrl_type.0, &v) })
        .unwrap_or_else(|| {
            hash_cached_element_identity(
                ctrl_type.0,
                &uia_cls,
                &auto_id,
                br_raw.left,
                br_raw.top,
                br_raw.right,
                br_raw.bottom,
            )
        });

    let sr = ScreenRect {
        left: br_raw.left,
        top: br_raw.top,
        right: br_raw.right,
        bottom: br_raw.bottom,
    };
    if sr.is_valid() && (br_raw.right - br_raw.left) > 4 && (br_raw.bottom - br_raw.top) > 4 {
        out.element_bounds = Some(sr);
    }

    let has_value_pattern = unsafe {
        el.GetCachedPatternAs::<windows::core::IUnknown>(UIA_ValuePatternId)
            .is_ok()
    };
    let has_text_edit_pattern = unsafe {
        el.GetCachedPatternAs::<windows::core::IUnknown>(UIA_TextEditPatternId)
            .is_ok()
    };
    if has_value_pattern {
        out.readonly = unsafe { el.GetCachedPropertyValue(UIA_ValueIsReadOnlyPropertyId) }
            .ok()
            .and_then(|v| unsafe { variant_to_bool(&v) })
            .unwrap_or(false);
    }

    // Short-circuit expensive pattern / tree queries on password or read-only fields!
    if out.password || input.win32_password || out.readonly || input.win32_readonly {
        out.editable = !out.readonly && !input.win32_readonly;
        return out;
    }

    // Check if raw_gui_caret is already valid within this focused UIA element's bounds
    let valid_gui_in_el = input.raw_gui_caret.filter(|gc| {
        out.element_bounds
            .map(|eb| rect_within_bounds(*gc, eb, 16))
            .unwrap_or(true)
    });

    // Check TextPattern2 first: GetCaretRange tells us BOTH active editability AND caret range
    let mut tp2_active = false;
    let mut active_caret_range: Option<IUIAutomationTextRange> = None;
    if let Ok(tp2) = unsafe { el.GetCachedPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id) }
    {
        let mut is_active = BOOL(0);
        if let Ok(range) = unsafe { tp2.GetCaretRange(&mut is_active) } {
            tp2_active = is_active.as_bool();
            if tp2_active {
                if valid_gui_in_el.is_none() {
                    out.caret = unsafe { extract_range_rect(&range, out.element_bounds) };
                }
                active_caret_range = Some(range);
            }
        }
    }

    // Fast MSAA caret check (including Chrome_RenderWidgetHostHWND for Electron/NTQQ)
    // BEFORE multi-RPC TextPattern1 GetSelection
    let mut msaa_render_caret: Option<ScreenRect> = None;
    if valid_gui_in_el.is_none() && out.caret.is_none() {
        out.msaa_tried_focus_and_render = true;
        let candidate = extract_msaa_caret(input.focus_hwnd).or_else(|| {
            input.chromium_render_hwnd.and_then(|rh| {
                let mc = extract_msaa_caret(rh);
                if mc.is_some() {
                    msaa_render_caret = mc;
                }
                mc
            })
        });
        if let Some(mc) = candidate.filter(|mc| {
            out.element_bounds
                .map(|eb| rect_within_bounds(*mc, eb, 16))
                .unwrap_or(true)
        }) {
            out.msaa_caret = Some(mc);
        }
    }

    // Fallback to TextPattern::GetSelection when GUI, TextPattern2, and MSAA all missed
    if valid_gui_in_el.is_none()
        && out.caret.is_none()
        && out.msaa_caret.is_none()
        && let Ok(tp) =
            unsafe { el.GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
        && let Ok(sel) = unsafe { tp.GetSelection() }
        && let Ok(len) = unsafe { sel.Length() }
        && len > 0
        && let Ok(range) = unsafe { sel.GetElement(len - 1) }
    {
        unsafe {
            let _ = range.MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            );
            out.caret = extract_range_rect(&range, out.element_bounds);
        }
        if active_caret_range.is_none() {
            active_caret_range = Some(range);
        }
    }

    let is_edit_ctrl = ctrl_type == UIA_EditControlTypeId;
    let is_root_web_area = auto_id == "RootWebArea";
    let is_writable_combo_or_doc = if is_root_web_area {
        // A read-only browser page RootWebArea exposes a URL ValuePattern;
        // only treat RootWebArea as editable when an active caret/TextEdit pattern exists.
        tp2_active || has_text_edit_pattern || msaa_render_caret.is_some()
    } else {
        (ctrl_type == UIA_ComboBoxControlTypeId
            || ctrl_type == UIA_DocumentControlTypeId
            || ctrl_type == UIA_GroupControlTypeId
            || ctrl_type == UIA_CustomControlTypeId)
            && (has_value_pattern || tp2_active || has_text_edit_pattern)
    };
    let is_terminal_cls = matches!(
        uia_cls.as_str(),
        "TermControl" | "WpTermControl" | "ConsoleWindowClass"
    ) || matches!(
        input.win32_class,
        "ConsoleWindowClass" | "CASCADIA_HOSTING_WINDOW_CLASS" | "mintty"
    );

    // Detect cold-starting terminal where shell prompt hasn't printed on the cursor's line yet!
    if is_terminal_cls {
        let resolved_term_caret = valid_gui_in_el.or(out.caret).or(out.msaa_caret);
        let at_col_zero_geometrically = match (resolved_term_caret, out.element_bounds) {
            (Some(cr), Some(eb)) => (cr.left - eb.left) <= 26,
            _ => false,
        };
        let line_before_empty = active_caret_range
            .as_ref()
            .and_then(|rng| unsafe { is_line_before_caret_empty(rng) })
            .unwrap_or(at_col_zero_geometrically);
        if at_col_zero_geometrically && line_before_empty {
            out.terminal_awaiting_prompt = true;
        }
    }

    // Stage 3: WPF hidden WpfCaret visual element (only if all faster methods missed)
    let mut wpf_caret = None;
    if valid_gui_in_el.is_none()
        && out.caret.is_none()
        && out.msaa_caret.is_none()
        && input.win32_class.starts_with("HwndWrapper[")
        && (ctrl_type == UIA_EditControlTypeId || ctrl_type == UIA_DocumentControlTypeId)
    {
        wpf_caret = unsafe { find_wpf_caret(uia, &el) };
    }
    if wpf_caret.is_some() {
        out.caret = wpf_caret;
    }

    // Fallback for empty UIA Edit controls (single-line WinUI/XAML SearchBox, Qt QLineEdit,
    // and multi-line empty Qt QTextEdit / rich-text Edit boxes) where `GetGUIThreadInfo`, MSAA,
    // and degenerate UIA TextRange all return 0 rects.
    if valid_gui_in_el.is_none()
        && out.caret.is_none()
        && out.msaa_caret.is_none()
        && is_edit_ctrl
        && let Some(eb) = out.element_bounds
    {
        let value_text = if has_value_pattern {
            unsafe { el.GetCachedPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
                .ok()
                .and_then(|vp| unsafe { vp.CurrentValue() }.ok())
                .map(|b| String::from_utf16_lossy(&b))
        } else {
            None
        }
        .or_else(|| {
            active_caret_range
                .as_ref()
                .and_then(|rng| unsafe { is_text_range_empty(rng) })
                .and_then(|empty| empty.then(String::new))
        });
        out.synthesized_edit_caret =
            synthesize_edit_box_caret(eb, value_text.as_deref(), input.is_shell_ui);
    }

    out.editable = is_edit_ctrl
        || tp2_active
        || has_text_edit_pattern
        || is_writable_combo_or_doc
        || is_terminal_cls
        || wpf_caret.is_some();

    out
}

unsafe fn extract_range_rect(
    range: &IUIAutomationTextRange,
    el_bounds: Option<ScreenRect>,
) -> Option<ScreenRect> {
    let normalize = |r: ScreenRect| match el_bounds {
        Some(eb) => normalize_single_line_edit_caret(r, eb),
        None => r,
    };
    unsafe {
        // 1. Direct collapsed caret range query (supported natively by Chromium & WinUI)
        if let Ok(psa) = range.GetBoundingRectangles()
            && let Some(r) = safearray_first_rect(psa, false, Some(2.0), None)
        {
            return Some(normalize(r));
        }

        // 2. Expand by 1 Character: when caret sits before a character, Start stays at the
        // caret and we take the character's left edge; when caret sits at end-of-text and the
        // provider (e.g. Qt) expands Start backward onto the preceding character, take its right edge.
        if let Ok(cloned) = range.Clone() {
            let _ = cloned.ExpandToEnclosingUnit(TextUnit_Character);
            let expanded_backward = cloned
                .CompareEndpoints(
                    TextPatternRangeEndpoint_Start,
                    range,
                    TextPatternRangeEndpoint_Start,
                )
                .map(|cmp| cmp < 0)
                .unwrap_or(false);
            let backward_is_newline = expanded_backward
                && cloned
                    .GetText(4)
                    .ok()
                    .map(|b| {
                        let s = String::from_utf16_lossy(&b);
                        s.ends_with('\n') || s.ends_with('\r')
                    })
                    .unwrap_or(false);
            if !backward_is_newline
                && let Ok(psa) = cloned.GetBoundingRectangles()
                && let Some(r) = safearray_first_rect(psa, expanded_backward, Some(3.2), None)
            {
                return Some(normalize(r));
            }
        }

        // 3. Step Start BACKWARD by 1 Character and take its RIGHT edge!
        // Fixes AccessKit / GPUI / Egui where `ExpandToEnclosingUnit` is a no-op at `is_document_end()`!
        if let Ok(cloned) = range.Clone()
            && let Ok(moved) =
                cloned.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1)
            && moved < 0
        {
            let prev_is_newline = cloned
                .GetText(4)
                .ok()
                .map(|b| {
                    let s = String::from_utf16_lossy(&b);
                    s.ends_with('\n') || s.ends_with('\r')
                })
                .unwrap_or(false);
            if !prev_is_newline
                && let Ok(psa) = cloned.GetBoundingRectangles()
                && let Some(r) = safearray_first_rect(psa, true, Some(3.5), None)
            {
                return Some(normalize(r));
            }
        }

        // 4. Fallback: expand by Line and take the right edge (rejecting full-box-width bogus rects)
        let max_line_w = el_bounds
            .map(|eb| ((eb.right - eb.left) - 8).max(16) as f64)
            .filter(|&w| w > 24.0);
        if let Ok(cloned) = range.Clone() {
            let _ = cloned.ExpandToEnclosingUnit(TextUnit_Line);
            if let Ok(psa) = cloned.GetBoundingRectangles()
                && let Some(r) = safearray_first_rect(psa, true, None, max_line_w)
            {
                return Some(normalize(r));
            }
        }
        None
    }
}

/// Corrects UIA providers (such as Qt's `QAccessibleLineEdit::characterRect`) that pin a
/// single-line input's character rectangle flush to `eb.top` without vertical centering,
/// causing bottom-anchored badges to overlap the lower half of the input box.
/// Requires `eb_h < caret_h * 2` so compact multi-line editors are never falsely centered.
fn normalize_single_line_edit_caret(caret: ScreenRect, eb: ScreenRect) -> ScreenRect {
    let eb_h = eb.bottom - eb.top;
    let caret_h = caret.bottom - caret.top;
    if (24..=64).contains(&eb_h)
        && caret_h >= 10
        && eb_h < caret_h * 2
        && caret_h <= eb_h - 10
        && (caret.top - eb.top).abs() <= 1
    {
        let top = eb.top + (eb_h - caret_h) / 2;
        return ScreenRect {
            left: caret.left,
            top,
            right: caret.right,
            bottom: top + caret_h,
        };
    }
    caret
}

unsafe fn safearray_first_rect(
    psa: *mut SAFEARRAY,
    take_right_edge: bool,
    max_aspect_ratio: Option<f64>,
    max_abs_width: Option<f64>,
) -> Option<ScreenRect> {
    if psa.is_null() {
        return None;
    }
    unsafe {
        let mut out = None;
        let valid_layout = (*psa).cDims == 1 && (*psa).cbElements as usize == size_of::<f64>();
        let lbound = SafeArrayGetLBound(psa, 1).unwrap_or(0);
        let ubound = SafeArrayGetUBound(psa, 1).unwrap_or(-1);
        let count = ubound
            .checked_sub(lbound)
            .and_then(|d| d.checked_add(1))
            .unwrap_or(0);
        if valid_layout && count >= 4 {
            let mut data_ptr: *mut c_void = null_mut();
            if SafeArrayAccessData(psa, &mut data_ptr).is_ok() && !data_ptr.is_null() {
                let ptr_f64 = data_ptr as *const f64;
                let x = ptr::read_unaligned(ptr_f64);
                let y = ptr::read_unaligned(ptr_f64.add(1));
                let w = ptr::read_unaligned(ptr_f64.add(2));
                let h = ptr::read_unaligned(ptr_f64.add(3));
                let aspect_ok = max_aspect_ratio.map(|m| w <= h * m).unwrap_or(true);
                let width_ok = max_abs_width.map(|mw| w < mw).unwrap_or(true);
                if x.is_finite()
                    && y.is_finite()
                    && w.is_finite()
                    && h.is_finite()
                    && w >= 0.0
                    && h > 1.0
                    && aspect_ok
                    && width_ok
                {
                    let left = if take_right_edge {
                        (x + w).round() as i32
                    } else {
                        x.round() as i32
                    };
                    let top = y.round() as i32;
                    let rect = ScreenRect {
                        left,
                        top,
                        right: left + 2,
                        bottom: top + (h.round() as i32).max(12),
                    };
                    if rect.is_valid() {
                        out = Some(rect);
                    }
                }
                let _ = SafeArrayUnaccessData(psa);
            }
        }
        let _ = SafeArrayDestroy(psa);
        out
    }
}

unsafe fn is_line_before_caret_empty(caret_range: &IUIAutomationTextRange) -> Option<bool> {
    unsafe {
        let cloned = caret_range.Clone().ok()?;
        let moved = cloned
            .MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1)
            .ok()?;
        if moved == 0 {
            return Some(true);
        }
        let bstr = cloned.GetText(4).ok()?;
        let s = String::from_utf16_lossy(&bstr);
        Some(s.is_empty() || s.ends_with('\n') || s.ends_with('\r'))
    }
}

unsafe fn is_text_range_empty(caret_range: &IUIAutomationTextRange) -> Option<bool> {
    unsafe {
        let cloned = caret_range.Clone().ok()?;
        let back = cloned
            .MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1)
            .ok()?;
        if back != 0 {
            return Some(false);
        }
        let _ = cloned.ExpandToEnclosingUnit(TextUnit_Character);
        let bstr = cloned.GetText(2).ok()?;
        Some(String::from_utf16_lossy(&bstr).is_empty())
    }
}

/// Synthesizes a caret anchor inside a focused UIA `Edit` box when all real caret APIs
/// (GUI, TextPattern2, MSAA, TextPattern) return `None`:
/// - Single-line (`16..=96px`): empty inputs (WinUI SearchBox, Qt `QLineEdit`) anchor vertically
///   centered on the left; Shell search boxes also estimate advance when non-empty.
/// - Multi-line (`97..=1200px`): ONLY when confirmed empty (`Some("")`), anchors at line 1
///   top-left (e.g. empty Qt `QTextEdit` / rich-text chat inputs whose `GetBoundingRectangles`
///   returns empty on 0-char documents).
fn synthesize_edit_box_caret(
    eb: ScreenRect,
    value_text: Option<&str>,
    allow_non_empty_estimate: bool,
) -> Option<ScreenRect> {
    let eb_w = eb.right - eb.left;
    let eb_h = eb.bottom - eb.top;
    if !(16..=1200).contains(&eb_h) || eb_w < 40 {
        return None;
    }

    if eb_h > 96 {
        if value_text != Some("") {
            return None;
        }
        let max_left = (eb.right - 16).max(eb.left + 2);
        let left = (eb.left + 8).clamp(eb.left + 2, max_left);
        let top = eb.top + 6;
        let caret_h = 24.min(eb_h - 10).max(16);
        let rect = ScreenRect {
            left,
            top,
            right: left + 2,
            bottom: top + caret_h,
        };
        return rect.is_valid().then_some(rect);
    }

    let left_pad = 14;
    let x_offset = match value_text {
        Some("") => left_pad,
        Some(text) if allow_non_empty_estimate => {
            let est: i32 = text
                .chars()
                .take(128)
                .map(|c| if c.is_ascii() { 8 } else { 15 })
                .sum();
            left_pad + est
        }
        None if allow_non_empty_estimate => left_pad,
        _ => return None,
    };

    let caret_h = (eb_h * 6 / 10).clamp(16, 22);
    let top = eb.top + (eb_h - caret_h) / 2;
    let max_left = (eb.right - 16).max(eb.left + 2);
    let left = (eb.left + x_offset).clamp(eb.left + 2, max_left);
    let rect = ScreenRect {
        left,
        top,
        right: left + 2,
        bottom: top + caret_h,
    };
    rect.is_valid().then_some(rect)
}

unsafe fn find_wpf_caret(
    uia: &IUIAutomation,
    focused_el: &IUIAutomationElement,
) -> Option<ScreenRect> {
    unsafe {
        let cache = uia.CreateCacheRequest().ok()?;
        let raw_cond = uia.RawViewCondition().ok()?;
        let _ = cache.SetTreeFilter(&raw_cond);
        let _ = cache.AddProperty(UIA_BoundingRectanglePropertyId);

        let val = VARIANT::from(BSTR::from("WpfCaret"));
        let cond = uia
            .CreatePropertyCondition(UIA_ClassNamePropertyId, &val)
            .ok()?;
        let caret_el = focused_el
            .FindFirstBuildCache(TreeScope_Descendants, &cond, &cache)
            .ok()?;
        let rc = caret_el.CachedBoundingRectangle().ok()?;
        let h = rc.bottom - rc.top;
        if h > 1 {
            let sr = ScreenRect {
                left: rc.left,
                top: rc.top,
                right: rc.right.max(rc.left + 1),
                bottom: rc.bottom,
            };
            sr.is_valid().then_some(sr)
        } else {
            None
        }
    }
}

fn classify_chromium_a11y_state(
    ctrl_type: UIA_CONTROLTYPE_ID,
    uia_cls: &str,
    framework_id: &str,
) -> ChromiumA11yState {
    let is_bare_container = (ctrl_type == UIA_PaneControlTypeId
        || ctrl_type == UIA_WindowControlTypeId)
        && (uia_cls.is_empty()
            || uia_cls.starts_with("Chrome_WidgetWin")
            || uia_cls == "Chrome_RenderWidgetHostHWND"
            || uia_cls == "RootView"
            || uia_cls == "WebView");
    if !is_bare_container {
        return ChromiumA11yState::Active;
    }
    if framework_id.eq_ignore_ascii_case("Chrome")
        || framework_id.eq_ignore_ascii_case("MicrosoftEdge")
    {
        ChromiumA11yState::NativeUiaWarmingUp
    } else {
        ChromiumA11yState::ColdNeedsMsaaWake
    }
}

fn hash_runtime_id_slice(ctrl_type: i32, runtime_id: &[i32]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    // Domain tag separates RuntimeId hashes from geometry fallback hashes.
    feed(&[0x52, 0x49, 0x44, 0x01]);
    feed(&ctrl_type.to_le_bytes());
    feed(&(runtime_id.len() as u32).to_le_bytes());
    for &id in runtime_id {
        feed(&id.to_le_bytes());
    }
    hash
}

/// Extracts and hashes a cached `UIA_RuntimeIdPropertyId` (`VT_ARRAY | VT_I4`) without taking
/// ownership of the `SAFEARRAY` — `VARIANT::drop` frees it via `VariantClear`.
unsafe fn hash_cached_runtime_id(ctrl_type: i32, v: &VARIANT) -> Option<u64> {
    unsafe {
        if v.Anonymous.Anonymous.vt.0 != (VT_ARRAY.0 | VT_I4.0) {
            return None;
        }
        let psa: *mut SAFEARRAY = v.Anonymous.Anonymous.Anonymous.parray;
        if psa.is_null()
            || (*psa).cDims != 1
            || (*psa).cbElements as usize != size_of::<i32>()
        {
            return None;
        }
        let lbound = SafeArrayGetLBound(psa, 1).ok()?;
        let ubound = SafeArrayGetUBound(psa, 1).ok()?;
        let count = ubound
            .checked_sub(lbound)
            .and_then(|d| d.checked_add(1))
            .unwrap_or(0);
        if !(1..=64).contains(&count) {
            return None;
        }
        let mut data_ptr: *mut c_void = null_mut();
        if SafeArrayAccessData(psa, &mut data_ptr).is_err() || data_ptr.is_null() {
            return None;
        }
        let n = count as usize;
        let mut buf = [0i32; 64];
        let src = data_ptr as *const i32;
        for (i, dst) in buf[..n].iter_mut().enumerate() {
            *dst = ptr::read_unaligned(src.add(i));
        }
        let _ = SafeArrayUnaccessData(psa);
        Some(hash_runtime_id_slice(ctrl_type, &buf[..n]))
    }
}

fn hash_cached_element_identity(
    ctrl_type: i32,
    cls: &str,
    auto_id: &str,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    feed(&ctrl_type.to_le_bytes());
    feed(cls.as_bytes());
    feed(&[0xFF]);
    feed(auto_id.as_bytes());
    feed(&[0xFE]);
    // Quantize geometry slightly (4px) so micro-scroll/layout jitter doesn't count as a new control
    feed(&(left / 4).to_le_bytes());
    feed(&(top / 4).to_le_bytes());
    feed(&((right - left) / 4).to_le_bytes());
    feed(&((bottom - top) / 4).to_le_bytes());
    hash
}

unsafe fn variant_to_bool(v: &VARIANT) -> Option<bool> {
    unsafe {
        let vt = v.Anonymous.Anonymous.vt.0;
        // VT_BOOL = 11
        if vt == 11 {
            Some(v.Anonymous.Anonymous.Anonymous.boolVal.as_bool())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Accessibility::{
        UIA_ButtonControlTypeId, UIA_TabItemControlTypeId, UIA_TreeItemControlTypeId,
    };

    #[test]
    fn runtime_id_hash_is_geometry_invariant_and_distinguishes_controls() {
        let editor_a = hash_runtime_id_slice(UIA_EditControlTypeId.0, &[42, 0x1020, 4, 7, 101]);
        let editor_a_again =
            hash_runtime_id_slice(UIA_EditControlTypeId.0, &[42, 0x1020, 4, 7, 101]);
        let find_box = hash_runtime_id_slice(UIA_EditControlTypeId.0, &[42, 0x1020, 4, 7, 202]);
        let diff_type =
            hash_runtime_id_slice(UIA_DocumentControlTypeId.0, &[42, 0x1020, 4, 7, 101]);

        assert_eq!(editor_a, editor_a_again);
        assert_ne!(editor_a, find_box);
        assert_ne!(editor_a, diff_type);
    }

    #[test]
    fn chromium_a11y_state_wakes_cold_win32_containers_without_escalating_active_uia() {
        // Cold older Electron (e.g. NTQQ in AXMode::kNone): Win32/Oleacc proxy exposes only a
        // bare Chrome host Pane/Window -> must wake via MSAA OBJID_CLIENT.
        assert_eq!(
            classify_chromium_a11y_state(UIA_PaneControlTypeId, "Chrome_WidgetWin_1", "Win32"),
            ChromiumA11yState::ColdNeedsMsaaWake
        );
        assert_eq!(
            classify_chromium_a11y_state(
                UIA_PaneControlTypeId,
                "Chrome_RenderWidgetHostHWND",
                "Win32"
            ),
            ChromiumA11yState::ColdNeedsMsaaWake
        );
        assert_eq!(
            classify_chromium_a11y_state(UIA_WindowControlTypeId, "Chrome_WidgetWin_1", ""),
            ChromiumA11yState::ColdNeedsMsaaWake
        );
        assert_eq!(
            classify_chromium_a11y_state(UIA_PaneControlTypeId, "RootView", "Win32"),
            ChromiumA11yState::ColdNeedsMsaaWake
        );

        // Native Chromium UIA warming up on a bare host container -> passive retry, NO OBJID_CLIENT.
        assert_eq!(
            classify_chromium_a11y_state(
                UIA_PaneControlTypeId,
                "Chrome_RenderWidgetHostHWND",
                "Chrome"
            ),
            ChromiumA11yState::NativeUiaWarmingUp
        );

        // Real semantic controls (tabs, tree items, buttons, editors, documents, styled panes) ->
        // already active; never blast OBJID_CLIENT or schedule spurious retries.
        assert_eq!(
            classify_chromium_a11y_state(UIA_EditControlTypeId, "inputarea", "Chrome"),
            ChromiumA11yState::Active
        );
        assert_eq!(
            classify_chromium_a11y_state(UIA_TreeItemControlTypeId, "monaco-list-row", "Chrome"),
            ChromiumA11yState::Active
        );
        assert_eq!(
            classify_chromium_a11y_state(UIA_TabItemControlTypeId, "tab", "Chrome"),
            ChromiumA11yState::Active
        );
        assert_eq!(
            classify_chromium_a11y_state(UIA_ButtonControlTypeId, "", "Win32"),
            ChromiumA11yState::Active
        );
        assert_eq!(
            classify_chromium_a11y_state(UIA_DocumentControlTypeId, "", "Chrome"),
            ChromiumA11yState::Active
        );
        assert_eq!(
            classify_chromium_a11y_state(UIA_PaneControlTypeId, "monaco-workbench", "Chrome"),
            ChromiumA11yState::Active
        );
    }

    #[test]
    fn synthesizes_caret_for_empty_single_line_edit_and_shell_search_box() {
        let search_box = ScreenRect {
            left: 500,
            top: 80,
            right: 980,
            bottom: 120,
        };

        // Empty single-line Edit box (e.g. Start Menu / Taskbar SearchTextBox) anchors at left inset
        let empty = synthesize_edit_box_caret(search_box, Some(""), false)
            .expect("empty single-line edit should synthesize caret");
        assert_eq!(empty.left, 514);
        assert!(empty.top >= search_box.top && empty.bottom <= search_box.bottom);

        // Non-empty generic Edit does NOT fabricate a caret (avoid overriding real editors)
        assert!(synthesize_edit_box_caret(search_box, Some("hello"), false).is_none());

        // Non-empty Windows Shell search box estimates horizontal advance inside bounds
        let shell_typed = synthesize_edit_box_caret(search_box, Some("记事本"), true)
            .expect("shell search box should estimate caret when real APIs miss");
        assert!(shell_typed.left > empty.left);
        assert!(shell_typed.right <= search_box.right);

        // Multi-line empty Edit (e.g. empty Qt QTextEdit / rich-text chat input) anchors at
        // line 1 top-left ONLY when confirmed empty, and never fabricates a caret when non-empty.
        let multiline = ScreenRect {
            left: 856,
            top: 1767,
            right: 1666,
            bottom: 1945,
        };
        let empty_multi = synthesize_edit_box_caret(multiline, Some(""), false)
            .expect("confirmed empty multi-line edit should anchor at line 1 top-left");
        assert_eq!(empty_multi.left, 864);
        assert_eq!(empty_multi.top, 1773);
        assert_eq!(empty_multi.bottom - empty_multi.top, 24);
        assert!(synthesize_edit_box_caret(multiline, Some("hello"), true).is_none());
        assert!(synthesize_edit_box_caret(multiline, None, true).is_none());
    }

    #[test]
    fn normalizes_top_pinned_single_line_caret_without_touching_multiline_or_centered_boxes() {
        // Qt 6 QLineEdit (40px tall) returning characterRect pinned to eb.top (471..495)
        let qline = ScreenRect {
            left: 2020,
            top: 471,
            right: 2320,
            bottom: 511,
        };
        let pinned = ScreenRect {
            left: 2038,
            top: 471,
            right: 2040,
            bottom: 495,
        };
        let centered = normalize_single_line_edit_caret(pinned, qline);
        assert_eq!(centered.left, 2038);
        assert_eq!(centered.top, 479);
        assert_eq!(centered.bottom, 503);

        // Already-centered single-line caret stays untouched
        assert_eq!(normalize_single_line_edit_caret(centered, qline), centered);

        // Compact 2-line editor (56px >= 2 * 24px) must NOT be centered
        let two_line = ScreenRect {
            left: 100,
            top: 200,
            right: 400,
            bottom: 256,
        };
        let line1 = ScreenRect {
            left: 110,
            top: 200,
            right: 112,
            bottom: 224,
        };
        assert_eq!(normalize_single_line_edit_caret(line1, two_line), line1);
    }
}
