use crate::config::AppConfig;
use crate::hooks::WM_APP_WIN_FOCUS_EVENT;
use crate::ime::{FocusTarget, ImeDetector, get_window_class, resolve_focus_target};
use crate::state_machine::{InputStatus, ProbeSnapshot, ScreenRect, TriggerKind};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_METRICS, DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromWindow, CUIAutomation, IAccessible, IUIAutomation,
    IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationFocusChangedEventHandler,
    IUIAutomationFocusChangedEventHandler_Impl, IUIAutomationTextPattern,
    IUIAutomationTextPattern2, IUIAutomationTextRange, IUIAutomationValuePattern,
    TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, TextUnit_Character,
    TextUnit_Document, TextUnit_Line, TreeScope_Children, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId,
    UIA_ClassNamePropertyId, UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId,
    UIA_CustomControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_ImageControlTypeId, UIA_IsPasswordPropertyId, UIA_PaneControlTypeId, UIA_TextPattern2Id,
    UIA_TextPatternId, UIA_ValueIsReadOnlyPropertyId, UIA_ValuePatternId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, ES_PASSWORD, ES_READONLY, GWL_STYLE, GetCursorInfo,
    GetWindowLongW, IDC_IBEAM, LoadCursorW, OBJID_CARET, PostMessageW,
};
use windows::core::{BOOL, BSTR, Interface, Ref, implement, w};

pub const WM_APP_SNAPSHOT_READY: u32 = 0x8000 + 0x41;

#[derive(Debug, Clone)]
pub struct WorkerGuardConfig {
    pub blacklist_processes: Vec<String>,
    pub pause_on_fullscreen: bool,
    pub pause_on_mouse_lock: bool,
}

impl WorkerGuardConfig {
    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self {
            blacklist_processes: cfg.blacklist_processes.clone(),
            pause_on_fullscreen: cfg.pause_on_fullscreen,
            pause_on_mouse_lock: cfg.pause_on_mouse_lock,
        }
    }

    pub fn is_blacklisted(&self, process_name: &str) -> bool {
        if process_name.is_empty() {
            return false;
        }
        let lower = process_name.to_ascii_lowercase();
        self.blacklist_processes.iter().any(|p| p == &lower)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ProbeRequest {
    FocusChanged,
    ModeProbe,
    CaretFollow,
    LightweightModeSync,
    Preview(Option<InputStatus>),
    SetSuspended(bool),
    Shutdown,
}

#[implement(IUIAutomationFocusChangedEventHandler)]
struct UiaFocusHandler {
    daemon_hwnd_raw: isize,
}

impl IUIAutomationFocusChangedEventHandler_Impl for UiaFocusHandler_Impl {
    fn HandleFocusChangedEvent(
        &self,
        _sender: Ref<IUIAutomationElement>,
    ) -> windows::core::Result<()> {
        if self.daemon_hwnd_raw != 0 {
            let dst = HWND(self.daemon_hwnd_raw as *mut c_void);
            unsafe {
                let _ = PostMessageW(Some(dst), WM_APP_WIN_FOCUS_EVENT, WPARAM(1), LPARAM(0));
            }
        }
        Ok(())
    }
}

pub struct CaretWorkerHandle {
    pub req_tx: Sender<ProbeRequest>,
    pub snap_rx: Receiver<ProbeSnapshot>,
}

pub fn spawn_caret_worker(
    daemon_hwnd: HWND,
    guard_cfg: Arc<RwLock<WorkerGuardConfig>>,
    start_suspended: bool,
) -> CaretWorkerHandle {
    let (req_tx, req_rx) = mpsc::channel::<ProbeRequest>();
    let (snap_tx, snap_rx) = mpsc::channel::<ProbeSnapshot>();
    let notify_hwnd_val = daemon_hwnd.0 as isize;
    let daemon_tid = unsafe { GetCurrentThreadId() };

    thread::Builder::new()
        .name("input-tip-mta-uia".into())
        .spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            let uia_opt: Option<IUIAutomation> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
            let dwrite_opt: Option<IDWriteFactory> =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok();

            let cache_req_opt = uia_opt.as_ref().and_then(|uia| build_cache_request(uia));

            // Route UIA FocusChanged through daemon's 16ms debounce timer so WinEvent + UIA coalesce into 1 probe
            let focus_handler = if uia_opt.is_some() {
                let handler: IUIAutomationFocusChangedEventHandler = UiaFocusHandler {
                    daemon_hwnd_raw: notify_hwnd_val,
                }
                .into();
                Some(handler)
            } else {
                None
            };

            let mut is_suspended = start_suspended;
            if !is_suspended
                && let (Some(uia), Some(handler)) = (uia_opt.as_ref(), focus_handler.as_ref())
            {
                let _ = uia.AddFocusChangedEventHandler(None, handler);
            }

            let apply_suspend_change =
                |new_suspended: bool, cur_suspended: &mut bool| {
                    if new_suspended && !*cur_suspended {
                        *cur_suspended = true;
                        if let Some(ref uia) = uia_opt {
                            let _ = uia.RemoveAllEventHandlers();
                        }
                    } else if !new_suspended && *cur_suspended {
                        *cur_suspended = false;
                        if let (Some(uia), Some(handler)) =
                            (uia_opt.as_ref(), focus_handler.as_ref())
                        {
                            let _ = uia.AddFocusChangedEventHandler(None, handler);
                        }
                    }
                };

            let self_pid = GetCurrentProcessId();
            let mut ime_detector = ImeDetector::new();
            let mut last_observed_mode: Option<(isize, InputStatus)> = None;

            while let Ok(first_req) = req_rx.recv() {
                let mut active_probe: Option<ProbeRequest> = None;
                match first_req {
                    ProbeRequest::Shutdown => break,
                    ProbeRequest::SetSuspended(s) => {
                        apply_suspend_change(s, &mut is_suspended);
                        if s {
                            last_observed_mode = None;
                        }
                    }
                    other => active_probe = Some(other),
                }

                // Coalesce burst of duplicate queued requests without losing SetSuspended transitions
                while let Ok(next) = req_rx.try_recv() {
                    match next {
                        ProbeRequest::Shutdown => {
                            if let Some(ref uia) = uia_opt {
                                let _ = uia.RemoveAllEventHandlers();
                            }
                            return;
                        }
                        ProbeRequest::SetSuspended(s) => {
                            apply_suspend_change(s, &mut is_suspended);
                            if s {
                                active_probe = None;
                                last_observed_mode = None;
                            }
                        }
                        ProbeRequest::Preview(st) => {
                            active_probe = Some(ProbeRequest::Preview(st));
                        }
                        ProbeRequest::FocusChanged => {
                            if !matches!(active_probe, Some(ProbeRequest::Preview(_))) {
                                active_probe = Some(ProbeRequest::FocusChanged);
                            }
                        }
                        ProbeRequest::ModeProbe => {
                            if matches!(
                                active_probe,
                                None
                                    | Some(ProbeRequest::LightweightModeSync)
                                    | Some(ProbeRequest::CaretFollow)
                            ) {
                                active_probe = Some(ProbeRequest::ModeProbe);
                            }
                        }
                        ProbeRequest::CaretFollow => {
                            if matches!(
                                active_probe,
                                None | Some(ProbeRequest::LightweightModeSync)
                            ) {
                                active_probe = Some(ProbeRequest::CaretFollow);
                            }
                        }
                        ProbeRequest::LightweightModeSync => {
                            if active_probe.is_none() {
                                active_probe = Some(ProbeRequest::LightweightModeSync);
                            }
                        }
                    }
                }

                let Some(mut req) = active_probe else {
                    continue;
                };
                if is_suspended && !matches!(req, ProbeRequest::Preview(_)) {
                    continue;
                }

                // Zero-hook software-KVM (Deskflow/Synergy/OSK) & taskbar IME click detector:
                // checks ONLY CapsLock + IME status (~5µs, zero UIA COM calls) and promotes to full
                // ModeProbe ONLY when the focused HWND's InputStatus actually changed!
                if matches!(req, ProbeRequest::LightweightModeSync) {
                    if check_lightweight_mode_changed(
                        self_pid,
                        daemon_tid,
                        &guard_cfg,
                        &mut ime_detector,
                        last_observed_mode,
                    ) {
                        req = ProbeRequest::ModeProbe;
                    } else {
                        continue;
                    }
                }

                let (trigger, forced_status) = match req {
                    ProbeRequest::FocusChanged => (TriggerKind::FocusChanged, None),
                    ProbeRequest::ModeProbe => (TriggerKind::ModeProbe, None),
                    ProbeRequest::CaretFollow => (TriggerKind::CaretFollow, None),
                    ProbeRequest::Preview(st) => (TriggerKind::Preview, st),
                    ProbeRequest::LightweightModeSync
                    | ProbeRequest::SetSuspended(_)
                    | ProbeRequest::Shutdown => continue,
                };

                if let Some(mut snap) = execute_probe(
                    trigger,
                    self_pid,
                    daemon_tid,
                    &guard_cfg,
                    uia_opt.as_ref(),
                    cache_req_opt.as_ref(),
                    dwrite_opt.as_ref(),
                    &mut ime_detector,
                ) {
                    if snap.is_editable && snap.focus_hwnd != 0 {
                        last_observed_mode = Some((snap.focus_hwnd, snap.status));
                    } else {
                        last_observed_mode = None;
                    }
                    if let Some(st) = forced_status {
                        snap.status = st;
                    }
                    if snap_tx.send(snap).is_ok() {
                        let dst = HWND(notify_hwnd_val as *mut c_void);
                        let _ = PostMessageW(Some(dst), WM_APP_SNAPSHOT_READY, WPARAM(0), LPARAM(0));
                    }
                }
            }

            if let Some(ref uia) = uia_opt {
                let _ = uia.RemoveAllEventHandlers();
            }
        })
        .expect("spawn MTA caret worker");

    CaretWorkerHandle { req_tx, snap_rx }
}

unsafe fn build_cache_request(uia: &IUIAutomation) -> Option<IUIAutomationCacheRequest> {
    unsafe {
        let req = uia.CreateCacheRequest().ok()?;
        let _ = req.AddProperty(UIA_ControlTypePropertyId);
        let _ = req.AddProperty(UIA_IsPasswordPropertyId);
        let _ = req.AddProperty(UIA_BoundingRectanglePropertyId);
        let _ = req.AddProperty(UIA_ValueIsReadOnlyPropertyId);
        let _ = req.AddProperty(UIA_ClassNamePropertyId);
        let _ = req.AddProperty(UIA_AutomationIdPropertyId);
        let _ = req.AddPattern(UIA_TextPattern2Id);
        let _ = req.AddPattern(UIA_TextPatternId);
        let _ = req.AddPattern(UIA_ValuePatternId);
        Some(req)
    }
}

fn check_lightweight_mode_changed(
    self_pid: u32,
    daemon_tid: u32,
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    ime_detector: &mut ImeDetector,
    last_observed: Option<(isize, InputStatus)>,
) -> bool {
    let Some((prev_hwnd, prev_status)) = last_observed else {
        return false;
    };
    let Some(target) = resolve_focus_target() else {
        return false;
    };
    if target.pid == self_pid || (target.focus_hwnd.0 as isize) != prev_hwnd {
        return false;
    }
    let fg_class = get_window_class(target.fg_hwnd);
    if let Ok(g) = guard_cfg.read() {
        if g.is_blacklisted(&target.process_name) {
            return false;
        }
        if g.pause_on_fullscreen && crate::guard::is_window_fullscreen(target.fg_hwnd, &fg_class) {
            return false;
        }
        if g.pause_on_mouse_lock
            && crate::guard::is_mouse_captured_or_locked(target.fg_hwnd, &fg_class, &target.gti)
        {
            return false;
        }
    }
    let now_status = ime_detector.detect(target.focus_hwnd, daemon_tid);
    now_status != prev_status
}

unsafe fn execute_probe(
    trigger: TriggerKind,
    self_pid: u32,
    daemon_tid: u32,
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    uia_opt: Option<&IUIAutomation>,
    cache_req_opt: Option<&IUIAutomationCacheRequest>,
    dwrite_opt: Option<&IDWriteFactory>,
    ime_detector: &mut ImeDetector,
) -> Option<ProbeSnapshot> {
    let Some(target) = resolve_focus_target() else {
        return Some(ProbeSnapshot {
            trigger,
            fg_hwnd: 0,
            focus_hwnd: 0,
            element_hash: 0,
            element_bounds: None,
            process_name: String::new(),
            is_editable: false,
            is_password: false,
            terminal_awaiting_prompt: false,
            caret_rect: None,
            status: crate::state_machine::InputStatus::EnglishLayout,
        });
    };

    if target.pid == self_pid && trigger != TriggerKind::Preview {
        return None;
    }

    // Early game/fullscreen/mouse-lock guard BEFORE sending any IME / UIA / MSAA cross-process queries!
    if trigger != TriggerKind::Preview {
        let fg_class = get_window_class(target.fg_hwnd);
        let bypass_reason = if let Ok(g) = guard_cfg.read() {
            if g.is_blacklisted(&target.process_name) {
                Some("blacklist")
            } else if g.pause_on_fullscreen
                && crate::guard::is_window_fullscreen(target.fg_hwnd, &fg_class)
            {
                Some("fullscreen")
            } else if g.pause_on_mouse_lock
                && crate::guard::is_mouse_captured_or_locked(
                    target.fg_hwnd,
                    &fg_class,
                    &target.gti,
                )
            {
                Some("mouse_lock")
            } else {
                None
            }
        } else {
            None
        };

        if let Some(reason) = bypass_reason {
            if crate::logger::is_enabled() {
                crate::logger::log_event(
                    "guard",
                    &format!(
                        "silenced={reason} proc='{}' fg_cls='{}' hwnd=0x{:X}",
                        target.process_name,
                        fg_class,
                        target.fg_hwnd.0 as usize
                    ),
                );
            }
            return Some(ProbeSnapshot {
                trigger,
                fg_hwnd: 0,
                focus_hwnd: 0,
                element_hash: 0,
                element_bounds: None,
                process_name: target.process_name,
                is_editable: false,
                is_password: false,
                terminal_awaiting_prompt: false,
                caret_rect: None,
                status: InputStatus::EnglishLayout,
            });
        }
    }

    let status = ime_detector.detect(target.focus_hwnd, daemon_tid);

    // Stage 1: Fast Win32 GetGUIThreadInfo system caret
    let raw_gui_caret = extract_gui_caret(&target);
    let win32_class = get_window_class(target.focus_hwnd);
    let win32_class_lower = win32_class.to_ascii_lowercase();
    let is_edit_like_hwnd = win32_class_lower.contains("edit");
    let wnd_style = unsafe { GetWindowLongW(target.focus_hwnd, GWL_STYLE) as u32 };
    let win32_password = is_edit_like_hwnd && (wnd_style & (ES_PASSWORD as u32)) != 0;
    let win32_readonly = is_edit_like_hwnd && (wnd_style & (ES_READONLY as u32)) != 0;

    // Stage 2 & 3: UI Automation FocusedElement + TextPattern2 / TextPattern / WpfCaret
    let mut uia_succeeded = false;
    let mut uia_editable = false;
    let mut uia_password = false;
    let mut uia_readonly = false;
    let mut element_hash: u64 = 0;
    let mut uia_caret: Option<ScreenRect> = None;
    let mut el_bounds_opt: Option<ScreenRect> = None;
    let mut compact_edit_box: Option<ScreenRect> = None;
    let mut terminal_awaiting_prompt = false;
    let mut gpui_canvas_editable = false;

    if let (Some(uia), Some(cache_req)) = (uia_opt, cache_req_opt) {
        unsafe {
            if let Ok(el) = uia.GetFocusedElementBuildCache(cache_req) {
                uia_succeeded = true;
                uia_password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false);

                let ctrl_type = el.CachedControlType().unwrap_or_default();
                let uia_cls = el
                    .CachedClassName()
                    .map(|b| String::from_utf16_lossy(&b))
                    .unwrap_or_default();
                let auto_id = el
                    .CachedAutomationId()
                    .map(|b| String::from_utf16_lossy(&b))
                    .unwrap_or_default();

                let br_raw = el.CachedBoundingRectangle().unwrap_or_default();
                element_hash = hash_cached_element_identity(
                    ctrl_type.0,
                    &uia_cls,
                    &auto_id,
                    br_raw.left,
                    br_raw.top,
                    br_raw.right,
                    br_raw.bottom,
                );

                let sr = ScreenRect {
                    left: br_raw.left,
                    top: br_raw.top,
                    right: br_raw.right,
                    bottom: br_raw.bottom,
                };
                if sr.is_valid()
                    && (br_raw.right - br_raw.left) > 4
                    && (br_raw.bottom - br_raw.top) > 4
                {
                    el_bounds_opt = Some(sr);
                }

                let has_value_pattern = el
                    .GetCachedPatternAs::<windows::core::IUnknown>(UIA_ValuePatternId)
                    .is_ok();
                if has_value_pattern {
                    uia_readonly = el
                        .GetCachedPropertyValue(UIA_ValueIsReadOnlyPropertyId)
                        .ok()
                        .and_then(|v| variant_to_bool(&v))
                        .unwrap_or(false);
                }

                // Short-circuit expensive pattern / tree queries on password or read-only fields!
                if uia_password || win32_password || uia_readonly || win32_readonly {
                    uia_editable = !uia_readonly && !win32_readonly;
                } else {
                    // Check if raw_gui_caret is already valid within this focused UIA element's bounds
                    let valid_gui_in_el = raw_gui_caret.filter(|gc| {
                        el_bounds_opt
                            .map(|eb| rect_within_bounds(*gc, eb, 16))
                            .unwrap_or(true)
                    });

                    // Check TextPattern2 first: GetCaretRange tells us BOTH active editability AND caret range
                    let mut tp2_active = false;
                    let mut active_caret_range: Option<IUIAutomationTextRange> = None;
                    if let Ok(tp2) =
                        el.GetCachedPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id)
                    {
                        let mut is_active = BOOL(0);
                        if let Ok(range) = tp2.GetCaretRange(&mut is_active) {
                            tp2_active = is_active.as_bool();
                            if tp2_active {
                                if valid_gui_in_el.is_none() {
                                    uia_caret = extract_range_rect(&range, el_bounds_opt);
                                }
                                active_caret_range = Some(range);
                            }
                        }
                    }

                    // Fast MSAA caret check (within element bounds) BEFORE multi-RPC TextPattern1 GetSelection
                    if valid_gui_in_el.is_none()
                        && uia_caret.is_none()
                        && let Some(mc) = extract_msaa_caret(target.focus_hwnd).filter(|mc| {
                            el_bounds_opt
                                .map(|eb| rect_within_bounds(*mc, eb, 16))
                                .unwrap_or(true)
                        })
                    {
                        uia_caret = Some(mc);
                    }

                    // Fallback to TextPattern::GetSelection when GUI, TextPattern2, and MSAA all missed
                    let has_text_pattern = if valid_gui_in_el.is_none() && uia_caret.is_none() {
                        if let Ok(tp) =
                            el.GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                        {
                            if let Ok(sel) = tp.GetSelection()
                                && let Ok(len) = sel.Length()
                                && len > 0
                                && let Ok(range) = sel.GetElement(len - 1)
                            {
                                let _ = range.MoveEndpointByRange(
                                    TextPatternRangeEndpoint_Start,
                                    &range,
                                    TextPatternRangeEndpoint_End,
                                );
                                uia_caret = extract_range_rect(&range, el_bounds_opt);
                                if active_caret_range.is_none() {
                                    active_caret_range = Some(range);
                                }
                            }
                            true
                        } else {
                            false
                        }
                    } else {
                        el.GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                            .is_ok()
                    };

                    let is_edit_ctrl = ctrl_type == UIA_EditControlTypeId;
                    let is_writable_combo_or_doc = (ctrl_type == UIA_ComboBoxControlTypeId
                        || ctrl_type == UIA_DocumentControlTypeId)
                        && (has_value_pattern || tp2_active);
                    let is_terminal_cls = matches!(
                        uia_cls.as_str(),
                        "TermControl" | "WpTermControl" | "ConsoleWindowClass"
                    ) || matches!(
                        win32_class.as_str(),
                        "ConsoleWindowClass" | "CASCADIA_HOSTING_WINDOW_CLASS" | "mintty"
                    );

                    // Detect cold-starting terminal where shell prompt hasn't printed on the cursor's line yet!
                    if is_terminal_cls {
                        let resolved_term_caret = valid_gui_in_el.or(uia_caret);
                        let at_col_zero_geometrically = match (resolved_term_caret, el_bounds_opt) {
                            (Some(cr), Some(eb)) => (cr.left - eb.left) <= 26,
                            _ => false,
                        };
                        let line_before_empty = active_caret_range
                            .as_ref()
                            .and_then(|rng| is_line_before_caret_empty(rng))
                            .unwrap_or(at_col_zero_geometrically);
                        if at_col_zero_geometrically && line_before_empty {
                            terminal_awaiting_prompt = true;
                        }
                    }

                    // Stage 3: WPF hidden WpfCaret visual element (only if all faster methods missed)
                    let mut wpf_caret = None;
                    if valid_gui_in_el.is_none()
                        && uia_caret.is_none()
                        && win32_class.starts_with("HwndWrapper[")
                        && (ctrl_type == UIA_EditControlTypeId
                            || ctrl_type == UIA_DocumentControlTypeId)
                    {
                        wpf_caret = find_wpf_caret(uia, &el);
                    }
                    if wpf_caret.is_some() {
                        uia_caret = wpf_caret;
                    }

                    // GPUI ("Zed::Window") pure GPU canvas editors/terminals that don't expose AccessKit Edit nodes:
                    // treat as editable when cursor is I-beam or root/pane/custom canvas is focused (excluding titlebar buttons).
                    if win32_class == "Zed::Window"
                        && ctrl_type != UIA_ButtonControlTypeId
                        && (ctrl_type == UIA_WindowControlTypeId
                            || ctrl_type == UIA_PaneControlTypeId
                            || ctrl_type == UIA_CustomControlTypeId
                            || ctrl_type == UIA_DocumentControlTypeId)
                        && is_cursor_ibeam_or_hidden()
                    {
                        gpui_canvas_editable = true;
                    }

                    uia_editable = is_edit_ctrl
                        || tp2_active
                        || is_writable_combo_or_doc
                        || is_terminal_cls
                        || wpf_caret.is_some()
                        || gpui_canvas_editable
                        || (ctrl_type == UIA_EditControlTypeId && has_text_pattern);

                    // Custom GPU single-line inputs (e.g. GPUI AccessKit Role::TextInput without character_positions):
                    // estimate caret X from the prefix text before the caret measured via DirectWrite!
                    if is_edit_ctrl
                        && valid_gui_in_el.is_none()
                        && uia_caret.is_none()
                        && let Some(br) = el_bounds_opt
                    {
                        compact_edit_box = estimate_custom_edit_caret(
                            uia,
                            &el,
                            br,
                            &win32_class,
                            active_caret_range.as_ref(),
                            has_value_pattern,
                            dwrite_opt,
                        );
                    }
                }
            }
        }
    }

    // Validate shared-HWND GUI caret against UIA FocusedElement bounds (rejects stale Win32 carets in WPF/Chromium/Qt!)
    let gui_caret = raw_gui_caret.filter(|gc| {
        if let Some(eb) = el_bounds_opt {
            rect_within_bounds(*gc, eb, 16)
        } else {
            true
        }
    });

    // Stage 4: MSAA AccessibleObjectFromWindow(OBJID_CARET), also validated against FocusedElement bounds
    let msaa_caret = if gui_caret.is_none() && uia_caret.is_none() {
        extract_msaa_caret(target.focus_hwnd)
            .or_else(|| {
                if target.focus_hwnd != target.fg_hwnd {
                    extract_msaa_caret(target.fg_hwnd)
                } else {
                    None
                }
            })
            .filter(|mc| {
                if let Some(eb) = el_bounds_opt {
                    rect_within_bounds(*mc, eb, 16)
                } else {
                    true
                }
            })
    } else {
        None
    };

    // Prefer UIA caret on modern UWP/WinUI/WPF windows, otherwise GUI -> UIA -> MSAA -> compact input box
    let prefer_uia = win32_class.starts_with("Windows.UI.")
        || win32_class.starts_with("Microsoft.UI.")
        || win32_class.starts_with("HwndWrapper[");
    let caret_rect = if prefer_uia {
        uia_caret.or(gui_caret).or(msaa_caret).or(compact_edit_box)
    } else {
        gui_caret.or(uia_caret).or(msaa_caret).or(compact_edit_box)
    };

    let is_win32_edit = win32_class.eq_ignore_ascii_case("Edit")
        || win32_class.starts_with("RichEdit")
        || win32_class.eq_ignore_ascii_case("Scintilla")
        || is_edit_like_hwnd;

    let is_shared_wpf_hwnd = win32_class.starts_with("HwndWrapper[");
    let any_readonly = win32_readonly || uia_readonly;
    let is_editable = !any_readonly
        && if is_shared_wpf_hwnd {
            uia_succeeded && uia_editable
        } else {
            gui_caret.is_some() || uia_editable || msaa_caret.is_some() || is_win32_edit
        };
    let is_password = win32_password || uia_password;

    if crate::logger::is_enabled() {
        let src = if prefer_uia && uia_caret.is_some() {
            "UIA"
        } else if gui_caret.is_some() {
            "GUI"
        } else if uia_caret.is_some() {
            "UIA"
        } else if msaa_caret.is_some() {
            "MSAA"
        } else if compact_edit_box.is_some() {
            "BOX"
        } else {
            "NONE"
        };
        crate::logger::log_event(
            "probe",
            &format!(
                "trig={:?} proc='{}' cls='{}' hwnd=0x{:X} hash=0x{:X} edit={} pwd={} src={} rect={:?} status={:?}",
                trigger,
                target.process_name,
                win32_class,
                target.focus_hwnd.0 as usize,
                element_hash,
                is_editable,
                is_password,
                src,
                caret_rect,
                status
            ),
        );
    }

    Some(ProbeSnapshot {
        trigger,
        fg_hwnd: target.fg_hwnd.0 as isize,
        focus_hwnd: target.focus_hwnd.0 as isize,
        element_hash,
        element_bounds: el_bounds_opt,
        process_name: target.process_name,
        is_editable,
        is_password,
        terminal_awaiting_prompt,
        caret_rect,
        status,
    })
}

fn rect_within_bounds(caret: ScreenRect, bounds: ScreenRect, margin: i32) -> bool {
    let cx = (caret.left + caret.right) / 2;
    let cy = (caret.top + caret.bottom) / 2;
    cx >= (bounds.left - margin)
        && cx <= (bounds.right + margin)
        && cy >= (bounds.top - margin)
        && cy <= (bounds.bottom + margin)
}

fn extract_gui_caret(target: &FocusTarget) -> Option<ScreenRect> {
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

unsafe fn extract_range_rect(
    range: &IUIAutomationTextRange,
    el_bounds: Option<ScreenRect>,
) -> Option<ScreenRect> {
    unsafe {
        // 1. Direct collapsed caret range query (supported natively by Chromium & WinUI)
        if let Ok(psa) = range.GetBoundingRectangles()
            && let Some(r) = safearray_first_rect(psa, false, Some(2.0), None)
        {
            return Some(r);
        }

        // 2. Expand forward by 1 Character (works when caret is before an existing character;
        // reject whole-box fallback rects where w > 3.2 * h!)
        if let Ok(cloned) = range.Clone() {
            let _ = cloned.ExpandToEnclosingUnit(TextUnit_Character);
            if let Ok(psa) = cloned.GetBoundingRectangles()
                && let Some(r) = safearray_first_rect(psa, false, Some(3.2), None)
            {
                return Some(r);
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
                return Some(r);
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
                return Some(r);
            }
        }
        None
    }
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
        let lbound = SafeArrayGetLBound(psa, 1).unwrap_or(0);
        let ubound = SafeArrayGetUBound(psa, 1).unwrap_or(-1);
        let count = ubound - lbound + 1;
        let mut out = None;
        if count >= 4 {
            let mut data_ptr: *mut c_void = null_mut();
            if SafeArrayAccessData(psa, &mut data_ptr).is_ok() && !data_ptr.is_null() {
                let slice = std::slice::from_raw_parts(data_ptr as *const f64, count as usize);
                let x = slice[0];
                let y = slice[1];
                let w = slice[2];
                let h = slice[3];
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

fn is_cursor_ibeam_or_hidden() -> bool {
    unsafe {
        let mut ci = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_ok() {
            if (ci.flags.0 & CURSOR_SHOWING.0) == 0 {
                return true;
            }
            if let Ok(ibeam) = LoadCursorW(None, IDC_IBEAM) {
                return ci.hCursor == ibeam;
            }
        }
        false
    }
}

unsafe fn estimate_custom_edit_caret(
    uia: &IUIAutomation,
    el: &IUIAutomationElement,
    br: ScreenRect,
    win32_class: &str,
    active_caret_range: Option<&IUIAutomationTextRange>,
    has_value_pattern: bool,
    dwrite_opt: Option<&IDWriteFactory>,
) -> Option<ScreenRect> {
    let bw = br.right - br.left;
    let bh = br.bottom - br.top;
    if !(20..=2600).contains(&bw) || !(14..=76).contains(&bh) {
        return None;
    }

    // 1. Obtain prefix text before caret (or full single-line text value)
    let prefix = unsafe {
        let from_range = active_caret_range.and_then(|rng| {
            let cloned = rng.Clone().ok()?;
            let _ = cloned.MoveEndpointByUnit(
                TextPatternRangeEndpoint_Start,
                TextUnit_Document,
                -1000,
            );
            let raw = cloned.GetText(512).ok()?;
            let s = String::from_utf16_lossy(&raw);
            let last_line = s.rsplit(['\n', '\r']).next().unwrap_or(&s);
            Some(last_line.to_string())
        });

        if let Some(p) = from_range {
            p
        } else if has_value_pattern
            && let Ok(vp) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            && let Ok(val) = vp.CurrentValue()
        {
            String::from_utf16_lossy(&val)
        } else {
            String::new()
        }
    };

    // 2. Detect leading icon child (e.g. search magnifying glass inside `[ 🔍 sadadsad 0/0 ⊗ ]`)
    let mut left_pad = if win32_class == "Zed::Window" {
        (bh as f32 * 0.72).round() as i32
    } else {
        10
    };
    unsafe {
        if let Ok(raw_cond) = uia.RawViewCondition()
            && let Ok(children) = el.FindAll(TreeScope_Children, &raw_cond)
            && let Ok(cnt) = children.Length()
        {
            for i in 0..cnt.min(6) {
                if let Ok(ch) = children.GetElement(i)
                    && let Ok(ct) = ch.CurrentControlType()
                    && (ct == UIA_ImageControlTypeId
                        || ct == UIA_ButtonControlTypeId
                        || ct == UIA_CustomControlTypeId)
                    && let Ok(cr) = ch.CurrentBoundingRectangle()
                {
                    let cw = cr.right - cr.left;
                    if cw > 6 && cw <= 44 && (cr.left - br.left) < 28 {
                        left_pad = left_pad.max((cr.right - br.left) + 6);
                    }
                }
            }
        }
    }

    // 3. Measure exact pixel advance width of `prefix` via DirectWrite
    let font_px = (bh as f32 * 0.48).clamp(12.0, 20.0);
    let text_w = if prefix.is_empty() {
        0
    } else if let Some(dw) = dwrite_opt {
        unsafe {
            let wide: Vec<u16> = prefix.encode_utf16().collect();
            dw.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_px,
                w!("zh-CN"),
            )
            .ok()
            .and_then(|fmt| dw.CreateTextLayout(&wide, &fmt, 8000.0, 100.0).ok())
            .and_then(|layout| {
                let mut m = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut m).ok().map(|_| m)
            })
            .map(|m| m.widthIncludingTrailingWhitespace.round() as i32)
            .unwrap_or_else(|| estimate_fallback_text_px(&prefix, font_px))
        }
    } else {
        estimate_fallback_text_px(&prefix, font_px)
    };

    let max_x = (br.right - 14).max(br.left + 8);
    let caret_x = (br.left + left_pad + text_w).clamp(br.left + 8, max_x);
    let pad_y = ((bh - 18).max(4)) / 2;

    Some(ScreenRect {
        left: caret_x,
        top: br.top + pad_y,
        right: caret_x + 2,
        bottom: br.bottom - pad_y,
    })
}

fn estimate_fallback_text_px(text: &str, font_px: f32) -> i32 {
    let width_f: f32 = text
        .chars()
        .map(|c| if c.is_ascii() { font_px * 0.53 } else { font_px * 1.0 })
        .sum();
    width_f.round() as i32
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

fn extract_msaa_caret(hwnd: HWND) -> Option<ScreenRect> {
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

    #[test]
    fn directwrite_prefix_width_advances_accurately_for_custom_gpu_inputs() {
        unsafe {
            let dw: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).expect("DWriteCreateFactory");
            let wide: Vec<u16> = "sadadsad".encode_utf16().collect();
            let fmt = dw
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    14.0,
                    w!("zh-CN"),
                )
                .expect("CreateTextFormat");
            let layout = dw
                .CreateTextLayout(&wide, &fmt, 1000.0, 40.0)
                .expect("CreateTextLayout");
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).expect("GetMetrics");
            let w_px = m.widthIncludingTrailingWhitespace.round() as i32;
            // In user's 96-DPI GPUI screenshot, "sadadsad" measured 57px; DirectWrite 14px Segoe UI is ~55-60px
            assert!(
                (46..=68).contains(&w_px),
                "unexpected DirectWrite width for 'sadadsad': {w_px}px"
            );
        }
    }
}
