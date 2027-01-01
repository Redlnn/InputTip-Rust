use crate::hooks::WM_APP_WIN_FOCUS_EVENT;
use input_tip::config::AppConfig;
use input_tip::guard;
use input_tip::ime::{
    FocusTarget, ImeDetector, ImeRuleConfig, ProcessNameCache, get_window_class,
    query_keyboard_layout_hkl, resolve_focus_target,
};
use input_tip::logger;
use input_tip::state_machine::{InputStatus, ProbeSnapshot, ScreenRect, TriggerKind};
use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayUnaccessData,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    AccessibleObjectFromWindow, CUIAutomation, IAccessible, IUIAutomation,
    IUIAutomationCacheRequest, IUIAutomationElement, IUIAutomationFocusChangedEventHandler,
    IUIAutomationFocusChangedEventHandler_Impl, IUIAutomationTextPattern,
    IUIAutomationTextPattern2, IUIAutomationTextRange, TextPatternRangeEndpoint_End,
    TextPatternRangeEndpoint_Start, TextUnit_Character, TextUnit_Line, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
    UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_CustomControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_GroupControlTypeId,
    UIA_IsPasswordPropertyId, UIA_TextEditPatternId, UIA_TextPattern2Id, UIA_TextPatternId,
    UIA_ValueIsReadOnlyPropertyId, UIA_ValuePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    ES_PASSWORD, ES_READONLY, EnumChildWindows, FindWindowExW, GWL_STYLE, GetWindowLongW,
    IsWindow, OBJID_CARET, OBJID_CLIENT, PostMessageW, SMTO_ABORTIFHUNG, SMTO_NORMAL,
    SendMessageTimeoutW, WM_GETOBJECT,
};
use windows::core::{BOOL, BSTR, Interface, Ref, implement, w};

pub const WM_APP_SNAPSHOT_READY: u32 = 0x8000 + 0x41;

#[derive(Debug, Clone)]
pub struct WorkerGuardConfig {
    pub blacklist_processes: Vec<String>,
    pub pause_on_fullscreen: bool,
    pub pause_on_mouse_lock: bool,
    pub fallback_to_mouse: bool,
    pub ime_rules: ImeRuleConfig,
}

impl WorkerGuardConfig {
    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self {
            blacklist_processes: cfg.blacklist_processes.clone(),
            pause_on_fullscreen: cfg.pause_on_fullscreen,
            pause_on_mouse_lock: cfg.pause_on_mouse_lock,
            fallback_to_mouse: cfg.fallback_to_mouse,
            ime_rules: ImeRuleConfig::from_app_config(cfg),
        }
    }

    pub fn is_blacklisted(&self, process_name: &str) -> bool {
        if process_name.is_empty() {
            return false;
        }
        self.blacklist_processes
            .iter()
            .any(|p| p.eq_ignore_ascii_case(process_name))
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

pub struct CaretWorkerHandle {
    pub req_tx: Sender<ProbeRequest>,
    pub snap_rx: Receiver<ProbeSnapshot>,
    daemon_hwnd_shared: Arc<AtomicIsize>,
    worker_exited: Arc<AtomicBool>,
    join_handle: Option<thread::JoinHandle<()>>,
}

impl CaretWorkerHandle {
    pub fn detach_hwnd(&self) {
        self.daemon_hwnd_shared.store(0, Ordering::SeqCst);
    }

    pub fn shutdown_and_join(mut self) {
        self.daemon_hwnd_shared.store(0, Ordering::SeqCst);
        let _ = self.req_tx.send(ProbeRequest::Shutdown);
        drop(self.req_tx);
        if let Some(handle) = self.join_handle.take() {
            // Bounded wait (up to 300ms) so a hung third-party COM RPC can never freeze daemon exit
            let deadline = Instant::now() + Duration::from_millis(300);
            while !self.worker_exited.load(Ordering::Acquire) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if self.worker_exited.load(Ordering::Acquire) {
                let _ = handle.join();
            }
        }
    }
}

struct WorkerExitFlag(Arc<AtomicBool>);
impl Drop for WorkerExitFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Ensures `CoUninitialize()` runs AFTER all local COM interfaces (`IUIAutomation`,
/// `ITfInputProcessorProfileMgr`, etc.) have been released in LIFO drop order.
struct ComUninitGuard(bool);
impl Drop for ComUninitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

pub fn spawn_caret_worker(
    daemon_hwnd: HWND,
    guard_cfg: Arc<RwLock<WorkerGuardConfig>>,
    last_raw_input_tick: Arc<AtomicU32>,
    last_key_activity_tick: Arc<AtomicU32>,
    caps_dirty: Arc<AtomicBool>,
    start_suspended: bool,
) -> CaretWorkerHandle {
    let (req_tx, req_rx) = mpsc::channel::<ProbeRequest>();
    let (snap_tx, snap_rx) = mpsc::channel::<ProbeSnapshot>();
    let daemon_hwnd_shared = Arc::new(AtomicIsize::new(daemon_hwnd.0 as isize));
    let worker_exited = Arc::new(AtomicBool::new(false));
    let hwnd_for_worker = daemon_hwnd_shared.clone();
    let exited_for_worker = worker_exited.clone();

    let join_handle = thread::Builder::new()
        .name("input-tip-mta-uia".into())
        .spawn(move || unsafe {
            let _exit_flag = WorkerExitFlag(exited_for_worker);
            let _com_guard = ComUninitGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());

            let uia_opt: Option<IUIAutomation> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();

            let cache_req_opt = uia_opt.as_ref().and_then(|uia| build_cache_request(uia));

            // Route UIA FocusChanged through daemon's 16ms debounce timer so WinEvent + UIA coalesce into 1 probe
            let focus_handler = if uia_opt.is_some() {
                let handler: IUIAutomationFocusChangedEventHandler = UiaFocusHandler {
                    daemon_hwnd_shared: hwnd_for_worker.clone(),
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

            let apply_suspend_change = |new_suspended: bool, cur_suspended: &mut bool| {
                if new_suspended && !*cur_suspended {
                    *cur_suspended = true;
                    if let Some(ref uia) = uia_opt {
                        let _ = uia.RemoveAllEventHandlers();
                    }
                } else if !new_suspended && *cur_suspended {
                    *cur_suspended = false;
                    if let (Some(uia), Some(handler)) = (uia_opt.as_ref(), focus_handler.as_ref()) {
                        let _ = uia.AddFocusChangedEventHandler(None, handler);
                    }
                }
            };

            let self_pid = GetCurrentProcessId();
            let mut ime_detector = ImeDetector::new();
            let mut proc_cache = ProcessNameCache::default();
            let mut last_observed_mode: Option<(isize, InputStatus)> = None;
            let mut last_observed_hkl: Option<(isize, usize)> = None;
            let mut last_kvm_checked_tick: u32 = 0;
            let mut woken_chromium_hwnds: HashSet<isize> = HashSet::new();

            while let Ok(first_req) = req_rx.recv() {
                let mut active_probe: Option<ProbeRequest> = None;
                match first_req {
                    ProbeRequest::Shutdown => break,
                    ProbeRequest::SetSuspended(s) => {
                        apply_suspend_change(s, &mut is_suspended);
                        if s {
                            last_observed_mode = None;
                            last_observed_hkl = None;
                            proc_cache.invalidate();
                            ime_detector.invalidate_caps_cache();
                        }
                    }
                    other => active_probe = Some(other),
                }

                // Coalesce burst of duplicate queued requests without losing SetSuspended transitions
                while let Ok(next) = req_rx.try_recv() {
                    match next {
                        ProbeRequest::Shutdown => {
                            if !is_suspended
                                && let Some(ref uia) = uia_opt
                            {
                                let _ = uia.RemoveAllEventHandlers();
                            }
                            return;
                        }
                        ProbeRequest::SetSuspended(s) => {
                            apply_suspend_change(s, &mut is_suspended);
                            if s {
                                active_probe = None;
                                last_observed_mode = None;
                                last_observed_hkl = None;
                                proc_cache.invalidate();
                                ime_detector.invalidate_caps_cache();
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
                                None | Some(
                                    ProbeRequest::LightweightModeSync | ProbeRequest::CaretFollow
                                )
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

                if matches!(req, ProbeRequest::LightweightModeSync) {
                    if check_lightweight_mode_changed(
                        self_pid,
                        &guard_cfg,
                        &last_raw_input_tick,
                        &last_key_activity_tick,
                        &mut ime_detector,
                        &mut proc_cache,
                        last_observed_mode,
                        last_observed_hkl,
                        &mut last_kvm_checked_tick,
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

                let cached_status = last_observed_mode.map(|(_, s)| s);
                let force_caps = caps_dirty.swap(false, Ordering::AcqRel);
                if let Some(mut snap) = execute_probe(
                    trigger,
                    self_pid,
                    &guard_cfg,
                    uia_opt.as_ref(),
                    cache_req_opt.as_ref(),
                    &mut ime_detector,
                    &mut proc_cache,
                    cached_status,
                    force_caps,
                    &mut woken_chromium_hwnds,
                ) {
                    if (snap.is_editable || snap.is_fullscreen) && snap.focus_hwnd != 0 {
                        if trigger != TriggerKind::CaretFollow {
                            last_observed_mode = Some((snap.focus_hwnd, snap.status));
                            let hkl =
                                query_keyboard_layout_hkl(HWND(snap.focus_hwnd as *mut c_void));
                            last_observed_hkl = Some((snap.focus_hwnd, hkl));
                        }
                    } else if trigger != TriggerKind::CaretFollow {
                        last_observed_mode = None;
                        last_observed_hkl = None;
                    }
                    if let Some(st) = forced_status {
                        snap.status = st;
                    }
                    let notify_raw = hwnd_for_worker.load(Ordering::Acquire);
                    if notify_raw != 0 && snap_tx.send(snap).is_ok() {
                        let dst = HWND(notify_raw as *mut c_void);
                        let _ = PostMessageW(Some(dst), WM_APP_SNAPSHOT_READY, WPARAM(0), LPARAM(0));
                    }
                }
            }

            if !is_suspended
                && let Some(ref uia) = uia_opt
            {
                let _ = uia.RemoveAllEventHandlers();
            }
        })
        .expect("spawn MTA caret worker");

    CaretWorkerHandle {
        req_tx,
        snap_rx,
        daemon_hwnd_shared,
        worker_exited,
        join_handle: Some(join_handle),
    }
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
        let _ = req.AddPattern(UIA_TextEditPatternId);
        let _ = req.AddPattern(UIA_ValuePatternId);
        Some(req)
    }
}

#[allow(clippy::too_many_arguments)]
fn check_lightweight_mode_changed(
    self_pid: u32,
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    last_raw_input_tick: &AtomicU32,
    last_key_activity_tick: &AtomicU32,
    ime_detector: &mut ImeDetector,
    proc_cache: &mut ProcessNameCache,
    last_observed: Option<(isize, InputStatus)>,
    last_observed_hkl: Option<(isize, usize)>,
    last_kvm_checked_tick: &mut u32,
) -> bool {
    let Some((prev_hwnd_raw, prev_status)) = last_observed else {
        return false;
    };
    let prev_hwnd = HWND(prev_hwnd_raw as *mut c_void);

    // 1. Short-circuit with pure read-only kernel checks BEFORE calling resolve_focus_target()
    // (avoids OpenProcess, RwLock, fullscreen, and mouse-lock syscalls on 99.9% of 500ms ticks!).
    let hkl_changed = if let Some((hkl_hwnd, prev_hkl)) = last_observed_hkl
        && hkl_hwnd == prev_hwnd_raw
    {
        let cur_hkl = query_keyboard_layout_hkl(prev_hwnd);
        cur_hkl != 0 && cur_hkl != prev_hkl
    } else {
        false
    };

    let mut kvm_tick_to_record: Option<u32> = None;
    if !hkl_changed {
        let now_tick = unsafe { GetTickCount() };
        let key_tick = last_key_activity_tick.load(Ordering::Relaxed);
        if key_tick != 0 && now_tick.wrapping_sub(key_tick) < 1000 {
            return false;
        }

        let mut lii = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if !unsafe { GetLastInputInfo(&mut lii) }.as_bool() {
            return false;
        }

        let raw_tick = last_raw_input_tick.load(Ordering::Relaxed);
        let synth_ahead_ms = lii.dwTime.wrapping_sub(raw_tick) as i32;
        let idle_since_input = now_tick.wrapping_sub(lii.dwTime);
        if synth_ahead_ms <= 80 || lii.dwTime == *last_kvm_checked_tick || idle_since_input < 200 {
            return false;
        }
        kvm_tick_to_record = Some(lii.dwTime);
    }

    // Only verify foreground target & game guards when HKL changed or synthetic KVM input settled
    let Some(target) = resolve_focus_target(proc_cache) else {
        return false;
    };
    if target.pid == self_pid || (target.focus_hwnd.0 as isize) != prev_hwnd_raw {
        return false;
    }
    let fg_class = get_window_class(target.fg_hwnd);
    let ime_rules = if let Ok(g) = guard_cfg.read() {
        if g.is_blacklisted(&target.process_name) {
            return false;
        }
        if g.pause_on_fullscreen && guard::is_window_fullscreen(target.fg_hwnd, &fg_class) {
            return false;
        }
        if g.pause_on_mouse_lock
            && guard::is_mouse_captured_or_locked(target.fg_hwnd, &fg_class, &target.gti)
        {
            return false;
        }
        g.ime_rules.clone()
    } else {
        ImeRuleConfig::default()
    };

    if hkl_changed {
        return true;
    }

    if let Some(tick) = kvm_tick_to_record {
        *last_kvm_checked_tick = tick;
    }
    let probe = ime_detector.detect_detailed(target.focus_hwnd, true, &ime_rules);
    probe
        .status
        .is_some_and(|now_status| now_status != prev_status)
}

#[allow(clippy::too_many_arguments)]
unsafe fn execute_probe(
    trigger: TriggerKind,
    self_pid: u32,
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    uia_opt: Option<&IUIAutomation>,
    cache_req_opt: Option<&IUIAutomationCacheRequest>,
    ime_detector: &mut ImeDetector,
    proc_cache: &mut ProcessNameCache,
    cached_status: Option<InputStatus>,
    force_caps_refresh: bool,
    woken_chromium_hwnds: &mut HashSet<isize>,
) -> Option<ProbeSnapshot> {
    let Some(target) = resolve_focus_target(proc_cache) else {
        return Some(ProbeSnapshot {
            trigger,
            fg_hwnd: 0,
            focus_hwnd: 0,
            element_hash: 0,
            element_bounds: None,
            process_name: String::new(),
            is_editable: false,
            is_password: false,
            is_fullscreen: false,
            terminal_awaiting_prompt: false,
            retry_a11y_probe: false,
            caret_rect: None,
            status: InputStatus::EnglishLayout,
        });
    };

    if target.pid == self_pid && trigger != TriggerKind::Preview {
        return None;
    }

    let fg_class = get_window_class(target.fg_hwnd);
    let is_fullscreen = guard::is_window_fullscreen(target.fg_hwnd, &fg_class);

    let (bypass_reason, ime_rules, fallback_to_mouse) = if let Ok(g) = guard_cfg.read() {
        let reason = if trigger == TriggerKind::Preview {
            None
        } else if g.is_blacklisted(&target.process_name) {
            Some("blacklist")
        } else if g.pause_on_fullscreen && is_fullscreen {
            Some("fullscreen")
        } else if g.pause_on_mouse_lock
            && guard::is_mouse_captured_or_locked(target.fg_hwnd, &fg_class, &target.gti)
        {
            Some("mouse_lock")
        } else {
            None
        };
        (reason, g.ime_rules.clone(), g.fallback_to_mouse)
    } else {
        (None, ImeRuleConfig::default(), false)
    };

    // Early game/fullscreen/mouse-lock guard BEFORE sending any IME / UIA / MSAA cross-process queries!
    if let Some(reason) = bypass_reason {
        if logger::is_enabled() {
            logger::log_event(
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
            is_fullscreen: false,
            terminal_awaiting_prompt: false,
            retry_a11y_probe: false,
            caret_rect: None,
            status: InputStatus::EnglishLayout,
        });
    }

    // CaretFollow only needs the caret geometry; never send cross-process WM_IME_CONTROL during CaretFollow!
    let status = if trigger == TriggerKind::CaretFollow {
        cached_status.unwrap_or(InputStatus::EnglishLayout)
    } else {
        let probe = ime_detector.detect_detailed(target.focus_hwnd, force_caps_refresh, &ime_rules);
        match probe.status {
            Some(st) => st,
            None => {
                // IME query timed out or blocked by UIPI (elevated window):
                // - On ModeProbe, drop silently so we never flash a bogus English indicator.
                // - On FocusChanged, emit non-editable so previous window's badge fades out cleanly.
                // - On Preview, fall back so preview still works.
                match trigger {
                    TriggerKind::ModeProbe => return None,
                    TriggerKind::FocusChanged => {
                        return Some(ProbeSnapshot {
                            trigger,
                            fg_hwnd: 0,
                            focus_hwnd: 0,
                            element_hash: 0,
                            element_bounds: None,
                            process_name: target.process_name,
                            is_editable: false,
                            is_password: false,
                            is_fullscreen: false,
                            terminal_awaiting_prompt: false,
                            retry_a11y_probe: false,
                            caret_rect: None,
                            status: cached_status.unwrap_or(InputStatus::EnglishLayout),
                        });
                    }
                    _ => cached_status.unwrap_or(InputStatus::EnglishLayout),
                }
            }
        }
    };

    // Fullscreen app with auto-pause disabled + mouse fallback enabled: skip heavy cross-process
    // UIA/MSAA caret probing and anchor/track directly at the live mouse pointer.
    if trigger != TriggerKind::Preview && is_fullscreen && fallback_to_mouse {
        if logger::is_enabled() {
            logger::log_event(
                "probe",
                &format!(
                    "trig={:?} proc='{}' fg_cls='{}' hwnd=0x{:X} fullscreen_mouse status={:?}",
                    trigger,
                    target.process_name,
                    fg_class,
                    target.fg_hwnd.0 as usize,
                    status
                ),
            );
        }
        return Some(ProbeSnapshot {
            trigger,
            fg_hwnd: target.fg_hwnd.0 as isize,
            focus_hwnd: target.focus_hwnd.0 as isize,
            element_hash: 0,
            element_bounds: None,
            process_name: target.process_name,
            is_editable: false,
            is_password: false,
            is_fullscreen: true,
            terminal_awaiting_prompt: false,
            retry_a11y_probe: false,
            caret_rect: None,
            status,
        });
    }

    // Stage 1: Fast Win32 GetGUIThreadInfo system caret
    let raw_gui_caret = extract_gui_caret(&target);
    let win32_class = get_window_class(target.focus_hwnd);
    let win32_class_lower = win32_class.to_ascii_lowercase();
    let is_edit_like_hwnd = win32_class_lower.contains("edit");
    let wnd_style = unsafe { GetWindowLongW(target.focus_hwnd, GWL_STYLE) as u32 };
    let win32_password = is_edit_like_hwnd && (wnd_style & (ES_PASSWORD as u32)) != 0;
    let win32_readonly = is_edit_like_hwnd && (wnd_style & (ES_READONLY as u32)) != 0;

    // Fast-path for dedicated Win32 single-control editors (WinUI Notepad `RichEditD2DPT`,
    // classic `Edit`, `RichEdit20W`/`RICHEDIT50W`, `Scintilla`): when GetGUIThreadInfo already
    // gives the exact caret, skip cross-process UIA COM RPCs completely so we never contend with
    // `RichEditD2DPT`'s Direct2D UI thread or caret blink state!
    let is_native_single_control_edit = win32_class.eq_ignore_ascii_case("Edit")
        || win32_class.starts_with("RichEdit")
        || win32_class.eq_ignore_ascii_case("Scintilla");
    if is_native_single_control_edit && raw_gui_caret.is_some() {
        let is_editable = !win32_readonly;
        if logger::is_enabled() {
            logger::log_event(
                "probe",
                &format!(
                    "trig={:?} proc='{}' cls='{}' hwnd=0x{:X} fast_gui edit={} pwd={} rect={:?} status={:?}",
                    trigger,
                    target.process_name,
                    win32_class,
                    target.focus_hwnd.0 as usize,
                    is_editable,
                    win32_password,
                    raw_gui_caret,
                    status
                ),
            );
        }
        return Some(ProbeSnapshot {
            trigger,
            fg_hwnd: target.fg_hwnd.0 as isize,
            focus_hwnd: target.focus_hwnd.0 as isize,
            element_hash: 0,
            element_bounds: None,
            process_name: target.process_name,
            is_editable,
            is_password: win32_password,
            is_fullscreen,
            terminal_awaiting_prompt: false,
            retry_a11y_probe: false,
            caret_rect: raw_gui_caret,
            status,
        });
    }

    let is_chromium_host =
        win32_class == "Chrome_WidgetWin_1" || fg_class == "Chrome_WidgetWin_1";
    let chromium_render_hwnd = if is_chromium_host {
        find_chromium_render_hwnd(target.fg_hwnd)
    } else {
        None
    };

    // Stage 2 & 3: UI Automation FocusedElement + TextPattern2 / TextPattern / WpfCaret
    let mut uia_succeeded = false;
    let mut uia_editable = false;
    let mut uia_password = false;
    let mut uia_readonly = false;
    let mut element_hash: u64 = 0;
    let mut uia_caret: Option<ScreenRect> = None;
    let mut el_bounds_opt: Option<ScreenRect> = None;
    let mut terminal_awaiting_prompt = false;
    let mut msaa_tried_focus_and_render = false;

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
                let has_text_edit_pattern = el
                    .GetCachedPatternAs::<windows::core::IUnknown>(UIA_TextEditPatternId)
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

                    // Fast MSAA caret check (including Chrome_RenderWidgetHostHWND for Electron/NTQQ)
                    // BEFORE multi-RPC TextPattern1 GetSelection
                    let mut msaa_render_caret: Option<ScreenRect> = None;
                    if valid_gui_in_el.is_none() && uia_caret.is_none() {
                        msaa_tried_focus_and_render = true;
                        let candidate = extract_msaa_caret(target.focus_hwnd).or_else(|| {
                            chromium_render_hwnd.and_then(|rh| {
                                let mc = extract_msaa_caret(rh);
                                if mc.is_some() {
                                    msaa_render_caret = mc;
                                }
                                mc
                            })
                        });
                        if let Some(mc) = candidate.filter(|mc| {
                            el_bounds_opt
                                .map(|eb| rect_within_bounds(*mc, eb, 16))
                                .unwrap_or(true)
                        }) {
                            uia_caret = Some(mc);
                        }
                    }

                    // Fallback to TextPattern::GetSelection when GUI, TextPattern2, and MSAA all missed
                    if valid_gui_in_el.is_none()
                        && uia_caret.is_none()
                        && let Ok(tp) =
                            el.GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                        && let Ok(sel) = tp.GetSelection()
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

                    uia_editable = is_edit_ctrl
                        || tp2_active
                        || has_text_edit_pattern
                        || is_writable_combo_or_doc
                        || is_terminal_cls
                        || wpf_caret.is_some();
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

    // Stage 4: MSAA AccessibleObjectFromWindow(OBJID_CARET), skipping focus/render HWNDs
    // already queried inside Stage 2 to avoid duplicate cross-process COM RPCs.
    let msaa_caret = if gui_caret.is_none() && uia_caret.is_none() {
        let initial = if msaa_tried_focus_and_render {
            None
        } else {
            extract_msaa_caret(target.focus_hwnd)
                .or_else(|| chromium_render_hwnd.and_then(extract_msaa_caret))
        };
        initial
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

    // Prefer UIA caret on modern UWP/WinUI/WPF windows, otherwise GUI -> UIA -> MSAA
    let prefer_uia = win32_class.starts_with("Windows.UI.")
        || win32_class.starts_with("Microsoft.UI.")
        || win32_class.starts_with("HwndWrapper[");
    let caret_rect = if prefer_uia {
        uia_caret.or(gui_caret).or(msaa_caret)
    } else {
        gui_caret.or(uia_caret).or(msaa_caret)
    };

    let is_win32_edit = is_native_single_control_edit || is_edit_like_hwnd;

    let is_shared_wpf_hwnd = win32_class.starts_with("HwndWrapper[");
    let any_readonly = win32_readonly || uia_readonly;
    let is_editable = !any_readonly
        && if is_shared_wpf_hwnd {
            uia_succeeded && uia_editable
        } else {
            gui_caret.is_some() || uia_editable || msaa_caret.is_some() || is_win32_edit
        };
    let is_password = win32_password || uia_password;

    // Electron / Chromium (e.g. NTQQ `QQ.exe`) keeps AXMode::kNone until `Chrome_RenderWidgetHostHWND`
    // receives WM_GETOBJECT(OBJID_CLIENT) / AccessibleObjectFromWindow(OBJID_CLIENT).
    // Wake it once per render HWND and request a single 180ms follow-up probe!
    let mut retry_a11y_probe = false;
    if is_chromium_host
        && (!is_editable || caret_rect.is_none())
        && trigger != TriggerKind::CaretFollow
        && let Some(render_hwnd) = chromium_render_hwnd
    {
        if woken_chromium_hwnds.len() > 64 {
            woken_chromium_hwnds.retain(|&raw| unsafe {
                IsWindow(Some(HWND(raw as *mut c_void))).as_bool()
            });
        }
        if woken_chromium_hwnds.insert(render_hwnd.0 as isize) {
            wake_chromium_accessibility(render_hwnd);
            retry_a11y_probe = true;
            if logger::is_enabled() {
                logger::log_event(
                    "chromium_a11y",
                    &format!(
                        "woke proc='{}' render_hwnd=0x{:X}",
                        target.process_name, render_hwnd.0 as usize
                    ),
                );
            }
        }
    }

    if logger::is_enabled() {
        let src = if prefer_uia && uia_caret.is_some() {
            "UIA"
        } else if gui_caret.is_some() {
            "GUI"
        } else if uia_caret.is_some() {
            "UIA"
        } else if msaa_caret.is_some() {
            "MSAA"
        } else {
            "NONE"
        };
        logger::log_event(
            "probe",
            &format!(
                "trig={:?} proc='{}' cls='{}' hwnd=0x{:X} hash=0x{:X} edit={} pwd={} retry={} src={} rect={:?} status={:?}",
                trigger,
                target.process_name,
                win32_class,
                target.focus_hwnd.0 as usize,
                element_hash,
                is_editable,
                is_password,
                retry_a11y_probe,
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
        is_fullscreen,
        terminal_awaiting_prompt,
        retry_a11y_probe,
        caret_rect,
        status,
    })
}

fn find_chromium_render_hwnd(top_hwnd: HWND) -> Option<HWND> {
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

fn wake_chromium_accessibility(render_hwnd: HWND) {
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
