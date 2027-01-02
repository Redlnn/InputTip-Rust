use super::win32::{extract_msaa_caret, rect_within_bounds};
use input_tip::config::WM_APP_WIN_FOCUS_EVENT;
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
    IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition, IUIAutomationElement,
    IUIAutomationFocusChangedEventHandler, IUIAutomationFocusChangedEventHandler_Impl,
    IUIAutomationTextPattern, IUIAutomationTextPattern2, IUIAutomationTextRange,
    IUIAutomationValuePattern, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start,
    TextUnit_Character, TextUnit_Line, TreeScope_Descendants, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_CONTROLTYPE_ID, UIA_ClassNamePropertyId,
    UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_CustomControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_FrameworkIdPropertyId,
    UIA_GroupControlTypeId, UIA_IsPasswordPropertyId, UIA_IsReadOnlyAttributeId,
    UIA_PaneControlTypeId, UIA_RuntimeIdPropertyId, UIA_TextEditPatternId, UIA_TextPattern2Id,
    UIA_TextPatternId, UIA_ValueIsReadOnlyPropertyId, UIA_ValuePatternId,
    UIA_WindowControlTypeId,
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

pub(super) fn build_cache_request(uia: &IUIAutomation) -> Option<IUIAutomationCacheRequest> {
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
pub(super) fn build_follow_cache_request(uia: &IUIAutomation) -> Option<IUIAutomationCacheRequest> {
    unsafe {
        let req = uia.CreateCacheRequest().ok()?;
        let _ = req.AddProperty(UIA_ControlTypePropertyId);
        let _ = req.AddProperty(UIA_RuntimeIdPropertyId);
        let _ = req.AddProperty(UIA_IsPasswordPropertyId);
        let _ = req.AddProperty(UIA_BoundingRectanglePropertyId);
        let _ = req.AddPattern(UIA_TextPattern2Id);
        let _ = req.AddPattern(UIA_TextPatternId);
        Some(req)
    }
}

/// Pre-built COM condition & cache request for WPF `WpfCaret` descendant lookup so we never
/// allocate 3 fresh COM objects on every 85ms `CaretFollow` tick.
pub(super) struct WpfCaretQueryCache {
    cache: IUIAutomationCacheRequest,
    cond: IUIAutomationCondition,
}

impl WpfCaretQueryCache {
    pub(super) fn new(uia: &IUIAutomation) -> Option<Self> {
        unsafe {
            let cache = uia.CreateCacheRequest().ok()?;
            let raw_cond = uia.RawViewCondition().ok()?;
            let _ = cache.SetTreeFilter(&raw_cond);
            let _ = cache.AddProperty(UIA_BoundingRectanglePropertyId);
            let val = VARIANT::from(BSTR::from("WpfCaret"));
            let cond = uia
                .CreatePropertyCondition(UIA_ClassNamePropertyId, &val)
                .ok()?;
            Some(Self { cache, cond })
        }
    }
}

#[inline]
fn should_skip_uia_caret(prefer_uia: bool, valid_gui_in_el: Option<ScreenRect>) -> bool {
    !prefer_uia && valid_gui_in_el.is_some()
}

#[inline]
fn scaled_margin(dpi_scale: f32, base_px: f32) -> i32 {
    (base_px * dpi_scale.max(1.0)).round() as i32
}

#[derive(Default)]
pub(super) struct UiaFollowOutcome {
    pub succeeded: bool,
    pub runtime_id_hash: Option<u64>,
    pub caret: Option<ScreenRect>,
    pub element_bounds: Option<ScreenRect>,
    pub is_password: bool,
}

pub(super) fn probe_uia_caret_follow(
    uia: &IUIAutomation,
    follow_cache_req: &IUIAutomationCacheRequest,
    wpf_cache: Option<&WpfCaretQueryCache>,
    win32_class: &str,
    prefer_uia: bool,
    dpi_scale: f32,
    raw_gui_caret: Option<ScreenRect>,
) -> UiaFollowOutcome {
    let mut out = UiaFollowOutcome::default();
    let Ok(el) = (unsafe { uia.GetFocusedElementBuildCache(follow_cache_req) }) else {
        return out;
    };

    out.succeeded = true;
    let ctrl_type = unsafe { el.CachedControlType() }.unwrap_or_default();
    out.runtime_id_hash = unsafe { el.GetCachedPropertyValue(UIA_RuntimeIdPropertyId) }
        .ok()
        .and_then(|v| hash_cached_runtime_id(ctrl_type.0, &v));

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
    if sr.is_valid()
        && br_raw.right.saturating_sub(br_raw.left) > 4
        && br_raw.bottom.saturating_sub(br_raw.top) > 4
    {
        out.element_bounds = Some(sr);
    }

    let margin = scaled_margin(dpi_scale, 16.0);
    let valid_gui_in_el = raw_gui_caret.filter(|gc| {
        out.element_bounds
            .map(|eb| rect_within_bounds(*gc, eb, margin))
            .unwrap_or(true)
    });
    let skip_uia_caret = should_skip_uia_caret(prefer_uia, valid_gui_in_el);

    if !skip_uia_caret
        && let Ok(tp2) =
            unsafe { el.GetCachedPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id) }
    {
        let mut is_active = BOOL(0);
        if let Ok(range) = unsafe { tp2.GetCaretRange(&mut is_active) }
            && is_active.as_bool()
        {
            out.caret = extract_range_rect(&range, out.element_bounds, dpi_scale);
        }
    }

    if !skip_uia_caret
        && out.caret.is_none()
        && let Ok(tp) =
            unsafe { el.GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
        && let Ok(sel) = unsafe { tp.GetSelection() }
        && let Ok(len) = unsafe { sel.Length() }
        && len > 0
        && let Ok(range) = unsafe { sel.GetElement(len - 1) }
    {
        let _ = unsafe {
            range.MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            )
        };
        out.caret = extract_range_rect(&range, out.element_bounds, dpi_scale);
    }

    if !skip_uia_caret
        && out.caret.is_none()
        && win32_class.starts_with("HwndWrapper[")
        && let Some(wc) = wpf_cache
    {
        out.caret = find_wpf_caret(wc, &el);
    }

    out
}

pub(super) struct UiaProbeInput<'a> {
    pub focus_hwnd: HWND,
    pub win32_class: &'a str,
    pub win32_password: bool,
    pub win32_readonly: bool,
    pub ignore_password: bool,
    pub prefer_uia: bool,
    pub dpi_scale: f32,
    pub is_shell_search: bool,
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
    pub runtime_id_hash: Option<u64>,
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

fn is_native_chromium_framework(framework_id: &str) -> bool {
    framework_id.eq_ignore_ascii_case("Chrome")
        || framework_id.eq_ignore_ascii_case("MicrosoftEdge")
}

/// On native Chromium UIA (`Chrome` / `MicrosoftEdge`), every real web editor (`<input>`,
/// `<textarea>`, `contenteditable`, `designMode`) gets UIA focus on its own element rather than
/// `RootWebArea`, while Chromium unconditionally attaches `TextEditPattern` to read-only
/// `RootWebArea` documents and marks their `Value.IsReadOnly == true`. Only exempt `RootWebArea`
/// URL `Value.IsReadOnly` on legacy non-native MSAA-bridge hosts (e.g. Electron/NTQQ) where inner
/// editors do not expose individual UIA focus nodes.
fn should_check_value_readonly(
    has_value_pattern: bool,
    is_root_web_area: bool,
    is_native_chromium_uia: bool,
) -> bool {
    has_value_pattern && (!is_root_web_area || is_native_chromium_uia)
}

fn is_document_range_writable(el: &IUIAutomationElement) -> bool {
    unsafe { el.GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
        .ok()
        .and_then(|tp| unsafe { tp.DocumentRange() }.ok())
        .and_then(|r| unsafe { r.GetAttributeValue(UIA_IsReadOnlyAttributeId) }.ok())
        .and_then(|v| variant_to_bool(&v))
        == Some(false)
}

#[allow(clippy::too_many_arguments)]
fn classify_uia_editable_and_terminal(
    ctrl_type: UIA_CONTROLTYPE_ID,
    uia_cls: &str,
    auto_id: &str,
    win32_class: &str,
    is_native_chromium_uia: bool,
    has_value_pattern: bool,
    has_text_edit_pattern: bool,
    tp2_active: bool,
    msaa_render_caret: bool,
    doc_range_writable: bool,
    readonly: bool,
) -> (bool, bool) {
    let is_edit_ctrl = ctrl_type == UIA_EditControlTypeId;
    let is_root_web_area = auto_id == "RootWebArea";
    let is_native_chromium_doc =
        is_native_chromium_uia && (is_root_web_area || ctrl_type == UIA_DocumentControlTypeId);
    let is_writable_combo_or_doc = if is_root_web_area {
        if is_native_chromium_uia {
            // Native Chromium unconditionally exposes TextEditPattern on read-only RootWebArea
            // documents (and may leave a stale render-HWND MSAA caret or TextPattern selection
            // after clicking from the address bar or a previous input). Only treat a native
            // Chromium RootWebArea as editable when the whole DocumentRange is explicitly writable.
            !readonly && doc_range_writable
        } else {
            has_text_edit_pattern || tp2_active || msaa_render_caret
        }
    } else if ctrl_type == UIA_DocumentControlTypeId {
        if is_native_chromium_uia {
            !readonly && doc_range_writable
        } else {
            has_text_edit_pattern || tp2_active
        }
    } else if ctrl_type == UIA_ComboBoxControlTypeId {
        // Non-editable HTML `<select>` / dropdowns lack TextPattern2 / TextEditPattern;
        // editable combo boxes expose an inner Edit child or TextPattern2 / TextEditPattern.
        !readonly && (tp2_active || has_text_edit_pattern)
    } else {
        (ctrl_type == UIA_GroupControlTypeId || ctrl_type == UIA_CustomControlTypeId)
            && !readonly
            && (has_value_pattern || tp2_active || has_text_edit_pattern)
    };

    // Only treat Windows Terminal (`CASCADIA_HOSTING_WINDOW_CLASS`) as a terminal prompt when
    // focus is inside the terminal pane itself (not on top tab bar buttons/TabItems).
    let is_terminal_cls = matches!(
        uia_cls,
        "TermControl" | "WpTermControl" | "ConsoleWindowClass"
    ) || matches!(win32_class, "ConsoleWindowClass" | "mintty")
        || (win32_class == "CASCADIA_HOSTING_WINDOW_CLASS"
            && (uia_cls.is_empty() || ctrl_type == UIA_DocumentControlTypeId));

    let allow_tp2_alone = !is_root_web_area && !is_native_chromium_doc;
    let allow_text_edit_alone = !is_native_chromium_doc;
    let editable = is_edit_ctrl
        || (allow_tp2_alone && tp2_active)
        || (allow_text_edit_alone && has_text_edit_pattern)
        || is_writable_combo_or_doc
        || is_terminal_cls;
    (editable, is_terminal_cls)
}

pub(super) fn probe_uia_focused_element(
    uia: &IUIAutomation,
    cache_req: &IUIAutomationCacheRequest,
    wpf_cache: Option<&WpfCaretQueryCache>,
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
    out.runtime_id_hash = unsafe { el.GetCachedPropertyValue(UIA_RuntimeIdPropertyId) }
        .ok()
        .and_then(|v| hash_cached_runtime_id(ctrl_type.0, &v));
    out.element_hash = out.runtime_id_hash.unwrap_or_else(|| {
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
    if sr.is_valid()
        && br_raw.right.saturating_sub(br_raw.left) > 4
        && br_raw.bottom.saturating_sub(br_raw.top) > 4
    {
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
    let is_root_web_area = auto_id == "RootWebArea";
    let is_native_chromium_uia = is_native_chromium_framework(&framework_id);
    if should_check_value_readonly(has_value_pattern, is_root_web_area, is_native_chromium_uia) {
        out.readonly = unsafe { el.GetCachedPropertyValue(UIA_ValueIsReadOnlyPropertyId) }
            .ok()
            .and_then(|v| variant_to_bool(&v))
            .unwrap_or(false);
    }

    let any_password = out.password || input.win32_password;
    let any_readonly = out.readonly || input.win32_readonly;
    // Short-circuit expensive pattern / tree queries on read-only fields, and on password fields
    // ONLY when `ignore_password` is enabled (respecting user's `ignore_password = false` choice).
    if any_readonly || (any_password && input.ignore_password) {
        out.editable = !any_readonly;
        return out;
    }

    let margin = scaled_margin(input.dpi_scale, 16.0);
    // Check if raw_gui_caret is already valid within this focused UIA element's bounds
    let valid_gui_in_el = input.raw_gui_caret.filter(|gc| {
        out.element_bounds
            .map(|eb| rect_within_bounds(*gc, eb, margin))
            .unwrap_or(true)
    });
    let skip_uia_caret = should_skip_uia_caret(input.prefer_uia, valid_gui_in_el);

    // Check TextPattern2 first: GetCaretRange tells us BOTH active editability AND caret range
    let mut tp2_active = false;
    let mut active_caret_range: Option<IUIAutomationTextRange> = None;
    if let Ok(tp2) = unsafe { el.GetCachedPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id) }
    {
        let mut is_active = BOOL(0);
        if let Ok(range) = unsafe { tp2.GetCaretRange(&mut is_active) } {
            tp2_active = is_active.as_bool();
            if tp2_active {
                if !skip_uia_caret {
                    out.caret = extract_range_rect(&range, out.element_bounds, input.dpi_scale);
                }
                active_caret_range = Some(range);
            }
        }
    }

    // Fast MSAA caret check (including Chrome_RenderWidgetHostHWND for Electron/NTQQ)
    // BEFORE multi-RPC TextPattern1 GetSelection
    let mut msaa_render_caret: Option<ScreenRect> = None;
    if !skip_uia_caret && out.caret.is_none() {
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
                .map(|eb| rect_within_bounds(*mc, eb, margin))
                .unwrap_or(true)
        }) {
            out.msaa_caret = Some(mc);
        }
    }

    // Fallback to TextPattern::GetSelection when GUI (unless prefer_uia), TextPattern2, and MSAA missed
    if !skip_uia_caret
        && out.caret.is_none()
        && out.msaa_caret.is_none()
        && let Ok(tp) =
            unsafe { el.GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }
        && let Ok(sel) = unsafe { tp.GetSelection() }
        && let Ok(len) = unsafe { sel.Length() }
        && len > 0
        && let Ok(range) = unsafe { sel.GetElement(len - 1) }
    {
        let _ = unsafe {
            range.MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            )
        };
        out.caret = extract_range_rect(&range, out.element_bounds, input.dpi_scale);
        if active_caret_range.is_none() {
            active_caret_range = Some(range);
        }
    }

    let doc_range_writable = is_native_chromium_uia
        && (is_root_web_area || ctrl_type == UIA_DocumentControlTypeId)
        && is_document_range_writable(&el);

    let (base_editable, is_terminal_cls) = classify_uia_editable_and_terminal(
        ctrl_type,
        &uia_cls,
        &auto_id,
        input.win32_class,
        is_native_chromium_uia,
        has_value_pattern,
        has_text_edit_pattern,
        tp2_active,
        msaa_render_caret.is_some(),
        doc_range_writable,
        any_readonly,
    );

    // Detect cold-starting terminal where shell prompt hasn't printed on the cursor's line yet!
    if is_terminal_cls {
        let resolved_term_caret = if input.prefer_uia {
            out.caret.or(valid_gui_in_el).or(out.msaa_caret)
        } else {
            valid_gui_in_el.or(out.caret).or(out.msaa_caret)
        };
        let col0_thresh = scaled_margin(input.dpi_scale, 26.0);
        let at_col_zero_geometrically = match (resolved_term_caret, out.element_bounds) {
            (Some(cr), Some(eb)) => cr.left.saturating_sub(eb.left) <= col0_thresh,
            _ => false,
        };
        let line_before_empty = active_caret_range
            .as_ref()
            .and_then(is_line_before_caret_empty)
            .unwrap_or(at_col_zero_geometrically);
        if at_col_zero_geometrically && line_before_empty {
            out.terminal_awaiting_prompt = true;
        }
    }

    // Stage 3: WPF hidden WpfCaret visual element (only if all faster methods missed)
    let mut wpf_caret = None;
    if !skip_uia_caret
        && out.caret.is_none()
        && out.msaa_caret.is_none()
        && input.win32_class.starts_with("HwndWrapper[")
        && (ctrl_type == UIA_EditControlTypeId || ctrl_type == UIA_DocumentControlTypeId)
        && let Some(wc) = wpf_cache
    {
        wpf_caret = find_wpf_caret(wc, &el);
    }
    if wpf_caret.is_some() {
        out.caret = wpf_caret;
    }

    // Fallback for empty UIA Edit controls (single-line WinUI/XAML SearchBox, Qt QLineEdit,
    // and multi-line empty Qt QTextEdit / rich-text Edit boxes) where `GetGUIThreadInfo`, MSAA,
    // and degenerate UIA TextRange all return 0 rects.
    let is_edit_ctrl = ctrl_type == UIA_EditControlTypeId;
    if !skip_uia_caret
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
                .and_then(is_text_range_empty)
                .and_then(|empty| empty.then(String::new))
        });
        out.synthesized_edit_caret = synthesize_edit_box_caret(
            eb,
            value_text.as_deref(),
            input.is_shell_search,
            input.dpi_scale,
        );
    }

    out.editable = base_editable || wpf_caret.is_some();
    out
}

fn extract_range_rect(
    range: &IUIAutomationTextRange,
    el_bounds: Option<ScreenRect>,
    dpi_scale: f32,
) -> Option<ScreenRect> {
    let bounds_margin = scaled_margin(dpi_scale, 24.0);
    let finalize = |r: ScreenRect| -> Option<ScreenRect> {
        let normalized = match el_bounds {
            Some(eb) => normalize_single_line_edit_caret(r, eb, dpi_scale),
            None => r,
        };
        if let Some(eb) = el_bounds
            && !rect_within_bounds(normalized, eb, bounds_margin)
        {
            return None;
        }
        Some(normalized)
    };

    // 1. Direct collapsed caret range query (supported natively by Chromium & WinUI)
    if let Ok(psa) = unsafe { range.GetBoundingRectangles() }
        && let Some(r) = safearray_rect(psa, false, Some(2.0), None)
        && let Some(ok) = finalize(r)
    {
        return Some(ok);
    }

    // 2. Expand by 1 Character: when caret sits before a character, Start stays at the
    // caret and we take the character's left edge; when caret sits at end-of-text and the
    // provider (e.g. Qt) expands Start backward onto the preceding character, take its right edge.
    if let Ok(cloned) = unsafe { range.Clone() } {
        let _ = unsafe { cloned.ExpandToEnclosingUnit(TextUnit_Character) };
        let expanded_backward = unsafe {
            cloned.CompareEndpoints(
                TextPatternRangeEndpoint_Start,
                range,
                TextPatternRangeEndpoint_Start,
            )
        }
        .map(|cmp| cmp < 0)
        .unwrap_or(false);
        let backward_is_newline = expanded_backward
            && unsafe { cloned.GetText(4) }
                .ok()
                .map(|b| {
                    let s = String::from_utf16_lossy(&b);
                    s.ends_with('\n') || s.ends_with('\r')
                })
                .unwrap_or(false);
        if !backward_is_newline
            && let Ok(psa) = unsafe { cloned.GetBoundingRectangles() }
            && let Some(r) = safearray_rect(psa, expanded_backward, Some(3.2), None)
            && let Some(ok) = finalize(r)
        {
            return Some(ok);
        }
    }

    // 3. Step Start BACKWARD by 1 Character and take its RIGHT edge!
    // Fixes AccessKit / GPUI / Egui where `ExpandToEnclosingUnit` is a no-op at `is_document_end()`!
    if let Ok(cloned) = unsafe { range.Clone() }
        && let Ok(moved) = unsafe {
            cloned.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1)
        }
        && moved < 0
    {
        let prev_is_newline = unsafe { cloned.GetText(4) }
            .ok()
            .map(|b| {
                let s = String::from_utf16_lossy(&b);
                s.ends_with('\n') || s.ends_with('\r')
            })
            .unwrap_or(false);
        if !prev_is_newline
            && let Ok(psa) = unsafe { cloned.GetBoundingRectangles() }
            && let Some(r) = safearray_rect(psa, true, Some(3.5), None)
            && let Some(ok) = finalize(r)
        {
            return Some(ok);
        }
    }

    // 4. Fallback: expand by Line, clamp End back to the caret position so we only measure
    // text BEFORE the caret, and take the last span's right edge (rejecting full-box rects).
    let max_line_w = el_bounds
        .map(|eb| (eb.right.saturating_sub(eb.left) - scaled_margin(dpi_scale, 8.0)).max(16) as f64)
        .filter(|&w| w > 24.0);
    if let Ok(cloned) = unsafe { range.Clone() } {
        let _ = unsafe { cloned.ExpandToEnclosingUnit(TextUnit_Line) };
        let _ = unsafe {
            cloned.MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                range,
                TextPatternRangeEndpoint_Start,
            )
        };
        if let Ok(psa) = unsafe { cloned.GetBoundingRectangles() }
            && let Some(r) = safearray_rect(psa, true, None, max_line_w)
            && let Some(ok) = finalize(r)
        {
            return Some(ok);
        }
    }
    None
}

/// Corrects UIA providers (such as Qt's `QAccessibleLineEdit::characterRect`) that pin a
/// single-line input's character rectangle flush to `eb.top` without vertical centering,
/// causing bottom-anchored badges to overlap the lower half of the input box.
/// Requires `eb_h < caret_h * 2` so compact multi-line editors are never falsely centered.
fn normalize_single_line_edit_caret(
    caret: ScreenRect,
    eb: ScreenRect,
    dpi_scale: f32,
) -> ScreenRect {
    let s = dpi_scale.max(1.0);
    let eb_h = eb.bottom.saturating_sub(eb.top);
    let caret_h = caret.bottom.saturating_sub(caret.top);
    let min_eb_h = (24.0 * s).round() as i32;
    let max_eb_h = (64.0 * s).round() as i32;
    let min_caret_h = (10.0 * s).round() as i32;
    let min_pad = (10.0 * s).round() as i32;
    let top_tol = (1.0 * s).round().max(1.0) as i32;

    if (min_eb_h..=max_eb_h).contains(&eb_h)
        && caret_h >= min_caret_h
        && eb_h < caret_h.saturating_mul(2)
        && caret_h <= eb_h.saturating_sub(min_pad)
        && (caret.top - eb.top).abs() <= top_tol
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

fn decode_f64_rect(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    take_right_edge: bool,
    max_aspect_ratio: Option<f64>,
    max_abs_width: Option<f64>,
) -> Option<ScreenRect> {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
        return None;
    }
    if x.abs() > 65536.0 || y.abs() > 65536.0 || w < 0.0 || w > 32768.0 || h <= 1.0 || h > 4096.0 {
        return None;
    }
    if x == 0.0 && y == 0.0 {
        return None;
    }
    if max_aspect_ratio.is_some_and(|m| w > h * m) {
        return None;
    }
    if max_abs_width.is_some_and(|mw| w >= mw) {
        return None;
    }
    let left = if take_right_edge {
        (x + w).round() as i32
    } else {
        x.round() as i32
    };
    let top = y.round() as i32;
    let rect = ScreenRect {
        left,
        top,
        right: left.saturating_add(2),
        bottom: top.saturating_add((h.round() as i32).max(12)),
    };
    rect.is_valid().then_some(rect)
}

fn safearray_rect(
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
        let rect_count = (count / 4) as usize;
        if valid_layout && rect_count >= 1 {
            let mut data_ptr: *mut c_void = null_mut();
            if SafeArrayAccessData(psa, &mut data_ptr).is_ok() {
                if !data_ptr.is_null() {
                    let ptr_f64 = data_ptr as *const f64;
                    // When taking the right edge across multi-span/wrapped line boxes, inspect from
                    // the last rectangle backward; otherwise take the first rectangle.
                    let idx_base = if take_right_edge {
                        (rect_count - 1) * 4
                    } else {
                        0
                    };
                    let x = ptr::read_unaligned(ptr_f64.add(idx_base));
                    let y = ptr::read_unaligned(ptr_f64.add(idx_base + 1));
                    let w = ptr::read_unaligned(ptr_f64.add(idx_base + 2));
                    let h = ptr::read_unaligned(ptr_f64.add(idx_base + 3));
                    out = decode_f64_rect(x, y, w, h, take_right_edge, max_aspect_ratio, max_abs_width);
                }
                // Always pair SafeArrayAccessData success with SafeArrayUnaccessData, even if null.
                let _ = SafeArrayUnaccessData(psa);
            }
        }
        let _ = SafeArrayDestroy(psa);
        out
    }
}

fn is_line_before_caret_empty(caret_range: &IUIAutomationTextRange) -> Option<bool> {
    let cloned = unsafe { caret_range.Clone() }.ok()?;
    let moved = unsafe {
        cloned.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1)
    }
    .ok()?;
    if moved == 0 {
        return Some(true);
    }
    let bstr = unsafe { cloned.GetText(4) }.ok()?;
    let s = String::from_utf16_lossy(&bstr);
    Some(s.is_empty() || s.ends_with('\n') || s.ends_with('\r'))
}

fn is_text_range_empty(caret_range: &IUIAutomationTextRange) -> Option<bool> {
    let cloned = unsafe { caret_range.Clone() }.ok()?;
    let back = unsafe {
        cloned.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -1)
    }
    .ok()?;
    if back != 0 {
        return Some(false);
    }
    if unsafe { cloned.ExpandToEnclosingUnit(TextUnit_Character) }.is_err() {
        return None;
    }
    let bstr = unsafe { cloned.GetText(2) }.ok()?;
    Some(String::from_utf16_lossy(&bstr).is_empty())
}

/// Synthesizes a caret anchor inside a focused UIA `Edit` box when all real caret APIs
/// (GUI, TextPattern2, MSAA, TextPattern) return `None`:
/// - Single-line (`16..=96px` logical): empty inputs (WinUI SearchBox, Qt `QLineEdit`) anchor
///   vertically centered on the left; Shell search boxes also estimate advance when non-empty.
/// - Multi-line (`97..=1200px` logical): ONLY when confirmed empty (`Some("")`), anchors at line 1
///   top-left (e.g. empty Qt `QTextEdit` / rich-text chat inputs whose `GetBoundingRectangles`
///   returns empty on 0-char documents).
fn synthesize_edit_box_caret(
    eb: ScreenRect,
    value_text: Option<&str>,
    allow_non_empty_estimate: bool,
    dpi_scale: f32,
) -> Option<ScreenRect> {
    let s = dpi_scale.max(1.0);
    let eb_w = eb.right.saturating_sub(eb.left);
    let eb_h = eb.bottom.saturating_sub(eb.top);
    let min_h = (16.0 * s).round() as i32;
    let max_single_h = (96.0 * s).round() as i32;
    let max_multi_h = (1200.0 * s).round() as i32;
    let min_w = (40.0 * s).round() as i32;
    if !(min_h..=max_multi_h).contains(&eb_h) || eb_w < min_w {
        return None;
    }

    if eb_h > max_single_h {
        if value_text != Some("") {
            return None;
        }
        let pad_x = (8.0 * s).round() as i32;
        let pad_r = (16.0 * s).round() as i32;
        let pad_y = (6.0 * s).round() as i32;
        let max_left = (eb.right - pad_r).max(eb.left + 2);
        let left = (eb.left + pad_x).clamp(eb.left + 2, max_left);
        let top = eb.top + pad_y;
        let caret_h = ((24.0 * s).round() as i32)
            .min(eb_h - (10.0 * s).round() as i32)
            .max((16.0 * s).round() as i32);
        let rect = ScreenRect {
            left,
            top,
            right: left + 2,
            bottom: top + caret_h,
        };
        return rect.is_valid().then_some(rect);
    }

    let left_pad = (14.0 * s).round() as i32;
    let x_offset = match value_text {
        Some("") => left_pad,
        Some(text) if allow_non_empty_estimate => {
            let ascii_w = (8.0 * s).round() as i32;
            let cjk_w = (15.0 * s).round() as i32;
            let est: i32 = text
                .chars()
                .take(128)
                .map(|c| if c.is_ascii() { ascii_w } else { cjk_w })
                .sum();
            left_pad.saturating_add(est)
        }
        None if allow_non_empty_estimate => left_pad,
        _ => return None,
    };

    let caret_h = (eb_h * 6 / 10).clamp((16.0 * s).round() as i32, (22.0 * s).round() as i32);
    let top = eb.top + (eb_h - caret_h) / 2;
    let max_left = (eb.right - (16.0 * s).round() as i32).max(eb.left + 2);
    let left = (eb.left + x_offset).clamp(eb.left + 2, max_left);
    let rect = ScreenRect {
        left,
        top,
        right: left + 2,
        bottom: top + caret_h,
    };
    rect.is_valid().then_some(rect)
}

fn find_wpf_caret(
    wpf_cache: &WpfCaretQueryCache,
    focused_el: &IUIAutomationElement,
) -> Option<ScreenRect> {
    let caret_el = unsafe {
        focused_el.FindFirstBuildCache(TreeScope_Descendants, &wpf_cache.cond, &wpf_cache.cache)
    }
    .ok()?;
    let rc = unsafe { caret_el.CachedBoundingRectangle() }.ok()?;
    let h = rc.bottom.saturating_sub(rc.top);
    if h > 1 {
        let sr = ScreenRect {
            left: rc.left,
            top: rc.top,
            right: rc.right.max(rc.left.saturating_add(1)),
            bottom: rc.bottom,
        };
        sr.is_valid().then_some(sr)
    } else {
        None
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
    if is_native_chromium_framework(framework_id) {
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
fn hash_cached_runtime_id(ctrl_type: i32, v: &VARIANT) -> Option<u64> {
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
        if SafeArrayAccessData(psa, &mut data_ptr).is_err() {
            return None;
        }
        let result = if !data_ptr.is_null() {
            let n = count as usize;
            let mut buf = [0i32; 64];
            let src = data_ptr as *const i32;
            for (i, dst) in buf[..n].iter_mut().enumerate() {
                *dst = ptr::read_unaligned(src.add(i));
            }
            Some(hash_runtime_id_slice(ctrl_type, &buf[..n]))
        } else {
            None
        };
        let _ = SafeArrayUnaccessData(psa);
        result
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
    feed(&(right.saturating_sub(left) / 4).to_le_bytes());
    feed(&(bottom.saturating_sub(top) / 4).to_le_bytes());
    hash
}

fn variant_to_bool(v: &VARIANT) -> Option<bool> {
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
    fn prefer_uia_never_skips_uia_caret_probe_even_when_gui_caret_is_present() {
        let gui_caret = Some(ScreenRect {
            left: 100,
            top: 200,
            right: 102,
            bottom: 220,
        });
        assert!(!should_skip_uia_caret(true, gui_caret));
        assert!(should_skip_uia_caret(false, gui_caret));
        assert!(!should_skip_uia_caret(false, None));
    }

    #[test]
    fn uia_editable_classification_rejects_readonly_firefox_doc_select_and_terminal_tabs() {
        // Native Chromium RootWebArea MUST check Value.IsReadOnly (unlike legacy MSAA-bridge hosts).
        assert!(should_check_value_readonly(true, true, true));
        assert!(!should_check_value_readonly(true, true, false));
        assert!(should_check_value_readonly(true, false, false));

        // Read-only browser Document exposing ValuePattern is NOT editable
        let (doc_ed, _) = classify_uia_editable_and_terminal(
            UIA_DocumentControlTypeId,
            "",
            "",
            "MozillaWindowClass",
            false,
            true,
            false,
            false,
            false,
            false,
            false,
        );
        assert!(!doc_ed);

        // Read-only Chrome RootWebArea / iframe Document must NOT become editable even though
        // native Chromium unconditionally advertises TextEditPattern (and may expose TP2 or a
        // stale render-HWND MSAA caret from the address bar or an earlier input).
        let (chrome_root_ed, _) = classify_uia_editable_and_terminal(
            UIA_DocumentControlTypeId,
            "",
            "RootWebArea",
            "Chrome_WidgetWin_1",
            true,
            true,
            true,
            true,
            true,
            false,
            false,
        );
        assert!(!chrome_root_ed);

        let (chrome_iframe_ed, _) = classify_uia_editable_and_terminal(
            UIA_DocumentControlTypeId,
            "",
            "",
            "Chrome_WidgetWin_1",
            true,
            false,
            true,
            true,
            true,
            false,
            false,
        );
        assert!(!chrome_iframe_ed);

        // A Chrome Document whose DocumentRange explicitly reports IsReadOnly == false IS editable.
        let (chrome_editable_doc, _) = classify_uia_editable_and_terminal(
            UIA_DocumentControlTypeId,
            "",
            "RootWebArea",
            "Chrome_WidgetWin_1",
            true,
            true,
            true,
            false,
            false,
            true,
            false,
        );
        assert!(chrome_editable_doc);

        // Chrome `<div contenteditable="true">` (Group + TextEditPattern) IS editable, while
        // focusable `<div tabindex="0">` (Group without TextEditPattern) is NOT editable.
        let (chrome_ce_ed, _) = classify_uia_editable_and_terminal(
            UIA_GroupControlTypeId,
            "",
            "ce",
            "Chrome_WidgetWin_1",
            true,
            false,
            true,
            false,
            false,
            false,
            false,
        );
        assert!(chrome_ce_ed);
        let (chrome_tabdiv_ed, _) = classify_uia_editable_and_terminal(
            UIA_GroupControlTypeId,
            "",
            "tabdiv",
            "Chrome_WidgetWin_1",
            true,
            false,
            false,
            false,
            false,
            false,
            false,
        );
        assert!(!chrome_tabdiv_ed);

        // Legacy MSAA-bridge Electron RootWebArea (non-native Chromium UIA, e.g. NTQQ) with live
        // render-HWND MSAA caret remains editable.
        let (legacy_electron_ed, _) = classify_uia_editable_and_terminal(
            UIA_DocumentControlTypeId,
            "",
            "RootWebArea",
            "Chrome_WidgetWin_1",
            false,
            true,
            false,
            false,
            true,
            false,
            false,
        );
        assert!(legacy_electron_ed);

        // HTML `<select>` ComboBox with ValuePattern but no TextEdit/TP2 is NOT editable
        let (sel_ed, _) = classify_uia_editable_and_terminal(
            UIA_ComboBoxControlTypeId,
            "",
            "",
            "Chrome_WidgetWin_1",
            true,
            true,
            false,
            false,
            false,
            false,
            false,
        );
        assert!(!sel_ed);

        // Windows Terminal tab bar TabItem is NOT treated as an editable terminal prompt
        let (tab_ed, tab_term) = classify_uia_editable_and_terminal(
            UIA_TabItemControlTypeId,
            "TabViewItem",
            "",
            "CASCADIA_HOSTING_WINDOW_CLASS",
            false,
            false,
            false,
            false,
            false,
            false,
            false,
        );
        assert!(!tab_ed && !tab_term);

        // Windows Terminal TermControl IS editable and terminal
        let (wt_ed, wt_term) = classify_uia_editable_and_terminal(
            UIA_DocumentControlTypeId,
            "TermControl",
            "",
            "CASCADIA_HOSTING_WINDOW_CLASS",
            false,
            false,
            false,
            true,
            false,
            false,
            false,
        );
        assert!(wt_ed && wt_term);
    }

    #[test]
    fn decode_f64_rect_rejects_zero_origin_and_out_of_range_values() {
        assert!(decode_f64_rect(0.0, 0.0, 2.0, 20.0, false, None, None).is_none());
        assert!(decode_f64_rect(1e9, 200.0, 2.0, 20.0, false, None, None).is_none());
        assert!(decode_f64_rect(100.0, 200.0, 2.0, f64::NAN, false, None, None).is_none());
        let ok = decode_f64_rect(100.0, 200.0, 12.0, 20.0, true, None, None).unwrap();
        assert_eq!(ok.left, 112);
    }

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

        assert_eq!(
            classify_chromium_a11y_state(
                UIA_PaneControlTypeId,
                "Chrome_RenderWidgetHostHWND",
                "Chrome"
            ),
            ChromiumA11yState::NativeUiaWarmingUp
        );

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
    fn synthesizes_caret_for_empty_single_line_edit_and_shell_search_box_across_dpi() {
        let search_box = ScreenRect {
            left: 500,
            top: 80,
            right: 980,
            bottom: 120,
        };

        let empty = synthesize_edit_box_caret(search_box, Some(""), false, 1.0)
            .expect("empty single-line edit should synthesize caret");
        assert_eq!(empty.left, 514);
        assert!(empty.top >= search_box.top && empty.bottom <= search_box.bottom);

        assert!(synthesize_edit_box_caret(search_box, Some("hello"), false, 1.0).is_none());

        let shell_typed = synthesize_edit_box_caret(search_box, Some("记事本"), true, 1.0)
            .expect("shell search box should estimate caret when real APIs miss");
        assert!(shell_typed.left > empty.left);
        assert!(shell_typed.right <= search_box.right);

        // 200% DPI tall single-line search box (110px physical = 55px logical) still synthesizes
        let hidpi_box = ScreenRect {
            left: 500,
            top: 100,
            right: 1400,
            bottom: 210,
        };
        let hidpi_empty = synthesize_edit_box_caret(hidpi_box, Some(""), false, 2.0)
            .expect("200% DPI single-line edit should still synthesize centered caret");
        assert_eq!(hidpi_empty.left, 528);

        let multiline = ScreenRect {
            left: 856,
            top: 1767,
            right: 1666,
            bottom: 1945,
        };
        let empty_multi = synthesize_edit_box_caret(multiline, Some(""), false, 1.0)
            .expect("confirmed empty multi-line edit should anchor at line 1 top-left");
        assert_eq!(empty_multi.left, 864);
        assert_eq!(empty_multi.top, 1773);
        assert_eq!(empty_multi.bottom - empty_multi.top, 24);
        assert!(synthesize_edit_box_caret(multiline, Some("hello"), true, 1.0).is_none());
        assert!(synthesize_edit_box_caret(multiline, None, true, 1.0).is_none());
    }

    #[test]
    fn normalizes_top_pinned_single_line_caret_without_touching_multiline_or_centered_boxes() {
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
        let centered = normalize_single_line_edit_caret(pinned, qline, 1.0);
        assert_eq!(centered.left, 2038);
        assert_eq!(centered.top, 479);
        assert_eq!(centered.bottom, 503);

        assert_eq!(normalize_single_line_edit_caret(centered, qline, 1.0), centered);

        // At 200% DPI, an 80px tall QLineEdit with 48px caret still centers cleanly
        let qline_200 = ScreenRect {
            left: 1000,
            top: 400,
            right: 1600,
            bottom: 480,
        };
        let pinned_200 = ScreenRect {
            left: 1036,
            top: 400,
            right: 1040,
            bottom: 448,
        };
        let centered_200 = normalize_single_line_edit_caret(pinned_200, qline_200, 2.0);
        assert_eq!(centered_200.top, 416);
        assert_eq!(centered_200.bottom, 464);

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
        assert_eq!(normalize_single_line_edit_caret(line1, two_line, 1.0), line1);
    }
}
