mod uia;
mod win32;

use input_tip::config::{AppConfig, is_builtin_blacklisted_process};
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
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use uia::{
    ChromiumA11yState, UiaProbeInput, UiaProbeOutcome, build_cache_request,
    build_follow_cache_request, create_focus_handler, probe_uia_caret_follow,
    probe_uia_focused_element,
};
use win32::{
    extract_gui_caret, extract_msaa_caret, find_chromium_render_hwnd, rect_within_bounds,
    wake_chromium_accessibility,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    ES_PASSWORD, ES_READONLY, GWL_STYLE, GetWindowLongW, IsWindow, PostMessageW,
};

pub const WM_APP_SNAPSHOT_READY: u32 = 0x8000 + 0x41;

#[derive(Debug, Clone)]
pub struct WorkerGuardConfig {
    pub blacklist_processes: Vec<String>,
    pub pause_on_fullscreen: bool,
    pub pause_on_mouse_lock: bool,
    pub fallback_to_mouse: bool,
    pub ime_rules: Arc<ImeRuleConfig>,
}

impl WorkerGuardConfig {
    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self {
            blacklist_processes: cfg.blacklist_processes.clone(),
            pause_on_fullscreen: cfg.pause_on_fullscreen,
            pause_on_mouse_lock: cfg.pause_on_mouse_lock,
            fallback_to_mouse: cfg.fallback_to_mouse,
            ime_rules: Arc::new(ImeRuleConfig::from_app_config(cfg)),
        }
    }

    pub fn is_blacklisted(&self, process_name: &str) -> bool {
        if process_name.is_empty() {
            return false;
        }
        is_builtin_blacklisted_process(process_name)
            || self
                .blacklist_processes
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaretSource {
    Gui,
    Uia,
    Msaa,
    Synthesized,
    None,
}

#[derive(Debug, Clone, Copy)]
struct LastEditableFocus {
    focus_hwnd: isize,
    is_password: bool,
    element_bounds: Option<ScreenRect>,
    caret_source: CaretSource,
}

struct ProbeWorkerState {
    self_pid: u32,
    ime_detector: ImeDetector,
    proc_cache: ProcessNameCache,
    last_observed_mode: Option<(isize, InputStatus)>,
    last_observed_hkl: Option<(isize, usize)>,
    last_editable_focus: Option<LastEditableFocus>,
    last_kvm_checked_tick: u32,
    woken_chromium_hwnds: HashSet<isize>,
    shell_retry_state: Option<(isize, Instant)>,
}

impl ProbeWorkerState {
    fn new(self_pid: u32) -> Self {
        Self {
            self_pid,
            ime_detector: ImeDetector::new(),
            proc_cache: ProcessNameCache::default(),
            last_observed_mode: None,
            last_observed_hkl: None,
            last_editable_focus: None,
            last_kvm_checked_tick: 0,
            woken_chromium_hwnds: HashSet::new(),
            shell_retry_state: None,
        }
    }

    fn reset_on_suspend(&mut self) {
        self.last_observed_mode = None;
        self.last_observed_hkl = None;
        self.last_editable_focus = None;
        self.proc_cache.invalidate();
        self.ime_detector.invalidate_caps_cache();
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
        .stack_size(256 * 1024)
        .spawn(move || unsafe {
            let _exit_flag = WorkerExitFlag(exited_for_worker);
            let _com_guard = ComUninitGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());

            let uia_opt: Option<IUIAutomation> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
            let cache_req_opt = uia_opt.as_ref().and_then(|uia| build_cache_request(uia));
            let follow_cache_req_opt = uia_opt
                .as_ref()
                .and_then(|uia| build_follow_cache_request(uia));

            // Route UIA FocusChanged through daemon's 16ms debounce timer so WinEvent + UIA coalesce into 1 probe
            let focus_handler = uia_opt
                .as_ref()
                .map(|_| create_focus_handler(hwnd_for_worker.clone()));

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

            let mut state = ProbeWorkerState::new(GetCurrentProcessId());

            while let Ok(first_req) = req_rx.recv() {
                let mut active_probe: Option<ProbeRequest> = None;
                match first_req {
                    ProbeRequest::Shutdown => break,
                    ProbeRequest::SetSuspended(s) => {
                        apply_suspend_change(s, &mut is_suspended);
                        if s {
                            state.reset_on_suspend();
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
                                state.reset_on_suspend();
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
                        &guard_cfg,
                        &last_raw_input_tick,
                        &last_key_activity_tick,
                        &mut state,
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

                let force_caps = caps_dirty.swap(false, Ordering::AcqRel);
                if let Some(mut snap) = execute_probe(
                    trigger,
                    &guard_cfg,
                    uia_opt.as_ref(),
                    cache_req_opt.as_ref(),
                    follow_cache_req_opt.as_ref(),
                    &mut state,
                    force_caps,
                ) {
                    if (snap.is_editable || snap.is_fullscreen) && snap.focus_hwnd != 0 {
                        if trigger != TriggerKind::CaretFollow {
                            state.last_observed_mode = Some((snap.focus_hwnd, snap.status));
                            let hkl =
                                query_keyboard_layout_hkl(HWND(snap.focus_hwnd as *mut c_void));
                            state.last_observed_hkl = Some((snap.focus_hwnd, hkl));
                        }
                    } else if trigger != TriggerKind::CaretFollow {
                        state.last_observed_mode = None;
                        state.last_observed_hkl = None;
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

fn check_lightweight_mode_changed(
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    last_raw_input_tick: &AtomicU32,
    last_key_activity_tick: &AtomicU32,
    state: &mut ProbeWorkerState,
) -> bool {
    let Some((prev_hwnd_raw, prev_status)) = state.last_observed_mode else {
        return false;
    };
    let prev_hwnd = HWND(prev_hwnd_raw as *mut c_void);

    // 1. Short-circuit with pure read-only kernel checks BEFORE calling resolve_focus_target()
    // (avoids OpenProcess, RwLock, fullscreen, and mouse-lock syscalls on 99.9% of 500ms ticks!).
    let hkl_changed = if let Some((hkl_hwnd, prev_hkl)) = state.last_observed_hkl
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
        if synth_ahead_ms <= 80
            || lii.dwTime == state.last_kvm_checked_tick
            || idle_since_input < 200
        {
            return false;
        }
        kvm_tick_to_record = Some(lii.dwTime);
    }

    // Only verify foreground target & game guards when HKL changed or synthetic KVM input settled
    let Some(target) = resolve_focus_target(&mut state.proc_cache) else {
        return false;
    };
    if target.pid == state.self_pid || (target.focus_hwnd.0 as isize) != prev_hwnd_raw {
        return false;
    }
    let fg_class = get_window_class(target.fg_hwnd);
    if !guard::has_process_ui_access()
        && guard::is_elevated_shell_search_surface(&target.process_name, &fg_class)
    {
        return false;
    }
    let ime_rules = if let Ok(g) = guard_cfg.read() {
        if g.is_blacklisted(&target.process_name) {
            return false;
        }
        if g.pause_on_fullscreen
            && guard::is_window_fullscreen(target.fg_hwnd, &fg_class, &target.process_name)
        {
            return false;
        }
        if g.pause_on_mouse_lock
            && guard::is_mouse_captured_or_locked(target.fg_hwnd, &fg_class, &target.gti)
        {
            return false;
        }
        Arc::clone(&g.ime_rules)
    } else {
        Arc::new(ImeRuleConfig::default())
    };

    if hkl_changed {
        return true;
    }

    if let Some(tick) = kvm_tick_to_record {
        state.last_kvm_checked_tick = tick;
    }
    let probe = state
        .ime_detector
        .detect_detailed(target.focus_hwnd, true, &ime_rules);
    probe
        .status
        .is_some_and(|now_status| now_status != prev_status)
}

fn empty_snapshot(
    trigger: TriggerKind,
    process_name: String,
    retry_a11y_probe: bool,
    status: InputStatus,
) -> ProbeSnapshot {
    ProbeSnapshot {
        trigger,
        fg_hwnd: 0,
        focus_hwnd: 0,
        element_hash: 0,
        element_bounds: None,
        process_name,
        is_editable: false,
        is_password: false,
        is_fullscreen: false,
        terminal_awaiting_prompt: false,
        retry_a11y_probe,
        caret_rect: None,
        status,
    }
}

fn evaluate_guard_bypass(
    trigger: TriggerKind,
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    target: &FocusTarget,
    fg_class: &str,
    is_fullscreen: bool,
) -> (Option<&'static str>, Arc<ImeRuleConfig>, bool) {
    let Ok(g) = guard_cfg.read() else {
        return (None, Arc::new(ImeRuleConfig::default()), false);
    };
    let reason = if trigger == TriggerKind::Preview {
        None
    } else if g.is_blacklisted(&target.process_name) {
        Some("blacklist")
    } else if !guard::has_process_ui_access()
        && guard::is_elevated_shell_search_surface(&target.process_name, fg_class)
    {
        Some("shell_no_uiaccess")
    } else if g.pause_on_fullscreen && is_fullscreen {
        Some("fullscreen")
    } else if g.pause_on_mouse_lock
        && guard::is_mouse_captured_or_locked(target.fg_hwnd, fg_class, &target.gti)
    {
        Some("mouse_lock")
    } else {
        None
    };
    (reason, Arc::clone(&g.ime_rules), g.fallback_to_mouse)
}

enum ImeResolution {
    Status(InputStatus),
    DropSilently,
    EmitInactive { retry_shell: bool },
}

fn resolve_probe_ime_status(
    trigger: TriggerKind,
    target: &FocusTarget,
    is_shell_ui: bool,
    ime_rules: &ImeRuleConfig,
    force_caps_refresh: bool,
    state: &mut ProbeWorkerState,
) -> ImeResolution {
    let cached_status = state.last_observed_mode.map(|(_, s)| s);

    // CaretFollow only needs caret geometry; never send cross-process WM_IME_CONTROL during CaretFollow!
    if trigger == TriggerKind::CaretFollow {
        return ImeResolution::Status(cached_status.unwrap_or(InputStatus::EnglishLayout));
    }

    let mut probe =
        state
            .ime_detector
            .detect_detailed(target.focus_hwnd, force_caps_refresh, ime_rules);
    if probe.status.is_none() && target.focus_hwnd != target.fg_hwnd {
        let fg_probe =
            state
                .ime_detector
                .detect_detailed(target.fg_hwnd, force_caps_refresh, ime_rules);
        if fg_probe.status.is_some() {
            probe = fg_probe;
        }
    }

    match probe.status {
        Some(st) => ImeResolution::Status(st),
        None => {
            // IME query timed out or blocked by UIPI (elevated window / waking UWP Shell):
            // - On ModeProbe, drop silently so we never flash a bogus English indicator.
            // - On FocusChanged, emit non-editable so previous window's badge fades out cleanly
            //   (and schedule a one-shot retry for UWP Shell hosts waking from suspension).
            // - On Preview, fall back so preview still works.
            match trigger {
                TriggerKind::ModeProbe => ImeResolution::DropSilently,
                TriggerKind::FocusChanged => {
                    let retry_shell = is_shell_ui
                        && should_retry_shell_probe(
                            &mut state.shell_retry_state,
                            target.fg_hwnd.0 as isize,
                        );
                    ImeResolution::EmitInactive { retry_shell }
                }
                _ => ImeResolution::Status(cached_status.unwrap_or(InputStatus::EnglishLayout)),
            }
        }
    }
}

fn probe_msaa_fallback(
    target: &FocusTarget,
    chromium_render_hwnd: Option<HWND>,
    el_bounds_opt: Option<ScreenRect>,
    msaa_tried_focus_and_render: bool,
) -> Option<ScreenRect> {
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
            el_bounds_opt
                .map(|eb| rect_within_bounds(*mc, eb, 16))
                .unwrap_or(true)
        })
}

fn maybe_schedule_a11y_retry(
    target: &FocusTarget,
    is_shell_ui: bool,
    chromium_render_hwnd: Option<HWND>,
    chromium_a11y_state: ChromiumA11yState,
    state: &mut ProbeWorkerState,
) -> bool {
    // Older Electron / Chromium (e.g. NTQQ) keeps AXMode::kNone on `Chrome_RenderWidgetHostHWND`
    // until it receives `OBJID_CLIENT`. Only send `OBJID_CLIENT` when UIA failed or returned a
    // bare Win32/Views container (`ColdNeedsMsaaWake`); when Chromium's native UIA provider
    // already answered (`Active` / `NativeUiaWarmingUp`), avoid forcing legacy MSAA `OBJID_CLIENT`,
    // which escalates Chromium/Electron into full screen-reader mode (`kAXModeComplete`).
    if chromium_a11y_state != ChromiumA11yState::Active
        && let Some(render_hwnd) = chromium_render_hwnd
    {
        if state.woken_chromium_hwnds.len() > 64 {
            state
                .woken_chromium_hwnds
                .retain(|&raw| unsafe { IsWindow(Some(HWND(raw as *mut c_void))).as_bool() });
        }
        if state.woken_chromium_hwnds.insert(render_hwnd.0 as isize) {
            if chromium_a11y_state == ChromiumA11yState::ColdNeedsMsaaWake {
                wake_chromium_accessibility(render_hwnd);
            }
            if logger::is_enabled() {
                logger::log_event(
                    "chromium_a11y",
                    &format!(
                        "retry state={chromium_a11y_state:?} proc='{}' render_hwnd=0x{:X}",
                        target.process_name, render_hwnd.0 as usize
                    ),
                );
            }
            return true;
        }
    }

    // Windows Shell Search / Start Menu flyouts (`SearchHost.exe` / `StartMenuExperienceHost.exe`)
    // animate focus into `SearchTextBox` ~80–150ms after foreground switch; schedule one retry
    // when the initial probe hasn't found the search Edit yet.
    is_shell_ui && should_retry_shell_probe(&mut state.shell_retry_state, target.fg_hwnd.0 as isize)
}

fn resolve_caret_and_source(
    prefer_uia: bool,
    gui_caret: Option<ScreenRect>,
    uia_caret: Option<ScreenRect>,
    msaa_caret: Option<ScreenRect>,
    synthesized_caret: Option<ScreenRect>,
) -> (Option<ScreenRect>, CaretSource) {
    if prefer_uia {
        if uia_caret.is_some() {
            (uia_caret, CaretSource::Uia)
        } else if gui_caret.is_some() {
            (gui_caret, CaretSource::Gui)
        } else if msaa_caret.is_some() {
            (msaa_caret, CaretSource::Msaa)
        } else if synthesized_caret.is_some() {
            (synthesized_caret, CaretSource::Synthesized)
        } else {
            (None, CaretSource::None)
        }
    } else if gui_caret.is_some() {
        (gui_caret, CaretSource::Gui)
    } else if uia_caret.is_some() {
        (uia_caret, CaretSource::Uia)
    } else if msaa_caret.is_some() {
        (msaa_caret, CaretSource::Msaa)
    } else if synthesized_caret.is_some() {
        (synthesized_caret, CaretSource::Synthesized)
    } else {
        (None, CaretSource::None)
    }
}

fn is_prefer_uia_class(win32_class: &str) -> bool {
    win32_class.starts_with("Windows.UI.")
        || win32_class.starts_with("Microsoft.UI.")
        || win32_class.starts_with("HwndWrapper[")
}

/// Determines whether `TriggerKind::CaretFollow` can safely short-circuit with the pure-local
/// Win32 `GetGUIThreadInfo` caret and skip cross-process UIA COM RPCs (e.g. GPUI, WinForms,
/// custom Win32 editors) while still rejecting UWP/WPF and stale shared-HWND carets.
fn should_fast_path_gui_caret_follow(
    win32_class: &str,
    win32_password: bool,
    win32_readonly: bool,
    raw_gui_caret: Option<ScreenRect>,
    focus_hwnd: isize,
    prev_focus: Option<LastEditableFocus>,
) -> bool {
    if win32_password || win32_readonly || is_prefer_uia_class(win32_class) {
        return false;
    }
    let Some(gc) = raw_gui_caret else {
        return false;
    };
    let Some(prev) = prev_focus else {
        return false;
    };
    if prev.focus_hwnd != focus_hwnd || prev.is_password {
        return false;
    }
    prev.caret_source == CaretSource::Gui
        || prev
            .element_bounds
            .map(|eb| rect_within_bounds(gc, eb, 16))
            .unwrap_or(true)
}

unsafe fn execute_probe(
    trigger: TriggerKind,
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    uia_opt: Option<&IUIAutomation>,
    cache_req_opt: Option<&IUIAutomationCacheRequest>,
    follow_cache_req_opt: Option<&IUIAutomationCacheRequest>,
    state: &mut ProbeWorkerState,
    force_caps_refresh: bool,
) -> Option<ProbeSnapshot> {
    let Some(target) = resolve_focus_target(&mut state.proc_cache) else {
        if trigger != TriggerKind::CaretFollow {
            state.last_editable_focus = None;
        }
        return Some(empty_snapshot(
            trigger,
            String::new(),
            false,
            InputStatus::EnglishLayout,
        ));
    };

    if target.pid == state.self_pid && trigger != TriggerKind::Preview {
        return None;
    }

    let fg_class = get_window_class(target.fg_hwnd);
    let is_shell_ui = guard::is_windows_shell_ui_process(&target.process_name);
    let is_fullscreen = guard::is_window_fullscreen(target.fg_hwnd, &fg_class, &target.process_name);
    let (bypass_reason, ime_rules, fallback_to_mouse) =
        evaluate_guard_bypass(trigger, guard_cfg, &target, &fg_class, is_fullscreen);

    // Early game/fullscreen/mouse-lock guard BEFORE sending any IME / UIA / MSAA cross-process queries!
    if let Some(reason) = bypass_reason {
        if trigger != TriggerKind::CaretFollow {
            state.last_editable_focus = None;
        }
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
        return Some(empty_snapshot(
            trigger,
            target.process_name,
            false,
            InputStatus::EnglishLayout,
        ));
    }

    let status = match resolve_probe_ime_status(
        trigger,
        &target,
        is_shell_ui,
        &ime_rules,
        force_caps_refresh,
        state,
    ) {
        ImeResolution::Status(st) => st,
        ImeResolution::DropSilently => return None,
        ImeResolution::EmitInactive { retry_shell } => {
            state.last_editable_focus = None;
            let fallback = state
                .last_observed_mode
                .map(|(_, s)| s)
                .unwrap_or(InputStatus::EnglishLayout);
            return Some(empty_snapshot(
                trigger,
                target.process_name,
                retry_shell,
                fallback,
            ));
        }
    };

    // Fullscreen app with auto-pause disabled + mouse fallback enabled: skip heavy cross-process
    // UIA/MSAA caret probing and anchor/track directly at the live mouse pointer (unless Windows
    // suppressed the mouse cursor for touch/pen input, in which case fall through to real caret probing).
    if trigger != TriggerKind::Preview
        && is_fullscreen
        && fallback_to_mouse
        && !guard::is_cursor_suppressed_by_touch()
    {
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
    // classic `Edit`, `RichEdit20W`/`RICHEDIT50W`, `Scintilla`): skip cross-process UIA COM RPCs.
    let is_native_single_control_edit = win32_class.eq_ignore_ascii_case("Edit")
        || win32_class.starts_with("RichEdit")
        || win32_class.eq_ignore_ascii_case("Scintilla");
    if is_native_single_control_edit && raw_gui_caret.is_some() {
        let is_editable = !win32_readonly;
        if trigger != TriggerKind::CaretFollow {
            state.last_editable_focus = is_editable.then_some(LastEditableFocus {
                focus_hwnd: target.focus_hwnd.0 as isize,
                is_password: win32_password,
                element_bounds: None,
                caret_source: CaretSource::Gui,
            });
        }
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

    let prefer_uia = is_prefer_uia_class(&win32_class);
    let focus_hwnd_raw = target.focus_hwnd.0 as isize;

    // Fast-path during `CaretFollow` for custom/non-UWP/non-WPF windows (e.g. GPUI, WinForms)
    // that already exposed a valid local Win32 caret: avoids cross-process UIA COM RPCs every 85ms.
    if trigger == TriggerKind::CaretFollow
        && should_fast_path_gui_caret_follow(
            &win32_class,
            win32_password,
            win32_readonly,
            raw_gui_caret,
            focus_hwnd_raw,
            state.last_editable_focus,
        )
    {
        return Some(ProbeSnapshot {
            trigger,
            fg_hwnd: target.fg_hwnd.0 as isize,
            focus_hwnd: focus_hwnd_raw,
            element_hash: 0,
            element_bounds: state.last_editable_focus.and_then(|f| f.element_bounds),
            process_name: target.process_name,
            is_editable: true,
            is_password: false,
            is_fullscreen,
            terminal_awaiting_prompt: false,
            retry_a11y_probe: false,
            caret_rect: raw_gui_caret,
            status,
        });
    }

    let is_chromium_host = win32_class.starts_with("Chrome_WidgetWin")
        || fg_class.starts_with("Chrome_WidgetWin")
        || is_shell_ui;
    let chromium_render_hwnd = if is_chromium_host {
        find_chromium_render_hwnd(target.fg_hwnd)
    } else {
        None
    };

    // Fast-path during `CaretFollow` for confirmed MSAA / UIA controls on the same focus HWND:
    // - MSAA-backed editors query OBJID_CARET directly with zero UIA calls.
    // - UIA-backed editors use `follow_cache_req` (only TextPattern2/TextPattern, no Value/TextEdit).
    if trigger == TriggerKind::CaretFollow
        && !win32_password
        && !win32_readonly
        && let Some(prev) = state.last_editable_focus
        && prev.focus_hwnd == focus_hwnd_raw
        && !prev.is_password
    {
        if prev.caret_source == CaretSource::Msaa {
            // Stay strictly on MSAA `OBJID_CARET` for confirmed MSAA-backed editors (e.g.
            // Chromium/Electron `AXSystemCaretWin`): never fall through to `TextPattern::GetSelection`,
            // which on virtualized editors can return the start-of-line rect and cause horizontal jumps.
            // Omit stale `prev.element_bounds` so cursor movement across lines is not clipped.
            let mc = probe_msaa_fallback(&target, chromium_render_hwnd, None, false);
            return Some(ProbeSnapshot {
                trigger,
                fg_hwnd: target.fg_hwnd.0 as isize,
                focus_hwnd: focus_hwnd_raw,
                element_hash: 0,
                element_bounds: prev.element_bounds,
                process_name: target.process_name,
                is_editable: true,
                is_password: false,
                is_fullscreen,
                terminal_awaiting_prompt: false,
                retry_a11y_probe: false,
                caret_rect: mc,
                status,
            });
        }

        if let (Some(uia), Some(follow_req)) = (uia_opt, follow_cache_req_opt) {
            let follow =
                unsafe { probe_uia_caret_follow(uia, follow_req, &win32_class, raw_gui_caret) };
            let bounds = follow.element_bounds.or(prev.element_bounds);
            let gui_caret = raw_gui_caret.filter(|gc| {
                bounds
                    .map(|eb| rect_within_bounds(*gc, eb, 16))
                    .unwrap_or(true)
            });
            let caret_rect = if prefer_uia {
                follow.caret.or(gui_caret)
            } else {
                gui_caret.or(follow.caret)
            };
            return Some(ProbeSnapshot {
                trigger,
                fg_hwnd: target.fg_hwnd.0 as isize,
                focus_hwnd: focus_hwnd_raw,
                element_hash: 0,
                element_bounds: bounds,
                process_name: target.process_name,
                is_editable: true,
                is_password: follow.is_password,
                is_fullscreen,
                terminal_awaiting_prompt: false,
                retry_a11y_probe: false,
                caret_rect,
                status,
            });
        }
    }

    // Stage 2 & 3: UI Automation FocusedElement + TextPattern2 / TextPattern / WpfCaret
    let uia_out = if let (Some(uia), Some(cache_req)) = (uia_opt, cache_req_opt) {
        let input = UiaProbeInput {
            focus_hwnd: target.focus_hwnd,
            win32_class: &win32_class,
            win32_password,
            win32_readonly,
            is_shell_ui,
            raw_gui_caret,
            chromium_render_hwnd,
        };
        unsafe { probe_uia_focused_element(uia, cache_req, &input) }
    } else {
        UiaProbeOutcome::default()
    };

    // Validate shared-HWND GUI caret against UIA FocusedElement bounds (rejects stale Win32 carets!)
    let gui_caret = raw_gui_caret.filter(|gc| {
        uia_out
            .element_bounds
            .map(|eb| rect_within_bounds(*gc, eb, 16))
            .unwrap_or(true)
    });

    // Stage 4: MSAA AccessibleObjectFromWindow(OBJID_CARET)
    let msaa_caret = uia_out.msaa_caret.or_else(|| {
        if gui_caret.is_none() && uia_out.caret.is_none() {
            probe_msaa_fallback(
                &target,
                chromium_render_hwnd,
                uia_out.element_bounds,
                uia_out.msaa_tried_focus_and_render,
            )
        } else {
            None
        }
    });

    // Prefer UIA caret on modern UWP/WinUI/WPF windows, otherwise GUI -> UIA -> MSAA,
    // and finally synthesized single-line Edit box caret (empty XAML SearchBox / WinUI TextBox).
    let (caret_rect, caret_source) = resolve_caret_and_source(
        prefer_uia,
        gui_caret,
        uia_out.caret,
        msaa_caret,
        uia_out.synthesized_edit_caret,
    );

    let is_win32_edit = is_native_single_control_edit || is_edit_like_hwnd;
    let is_shared_wpf_hwnd = win32_class.starts_with("HwndWrapper[");
    let any_readonly = win32_readonly || uia_out.readonly;
    let is_editable = !any_readonly
        && if is_shared_wpf_hwnd {
            uia_out.succeeded && uia_out.editable
        } else {
            gui_caret.is_some() || uia_out.editable || msaa_caret.is_some() || is_win32_edit
        };
    let is_password = win32_password || uia_out.password;

    if trigger != TriggerKind::CaretFollow {
        state.last_editable_focus = (is_editable && focus_hwnd_raw != 0).then_some(LastEditableFocus {
            focus_hwnd: focus_hwnd_raw,
            is_password,
            element_bounds: uia_out.element_bounds,
            caret_source,
        });
    }

    let retry_a11y_probe = (!is_editable || caret_rect.is_none())
        && trigger != TriggerKind::CaretFollow
        && maybe_schedule_a11y_retry(
            &target,
            is_shell_ui,
            chromium_render_hwnd,
            uia_out.chromium_a11y_state,
            state,
        );

    if logger::is_enabled() {
        let src = match caret_source {
            CaretSource::Gui => "GUI",
            CaretSource::Uia => "UIA",
            CaretSource::Msaa => "MSAA",
            CaretSource::Synthesized => "SYNTH",
            CaretSource::None => "NONE",
        };
        logger::log_event(
            "probe",
            &format!(
                "trig={:?} proc='{}' cls='{}' hwnd=0x{:X} uia_ok={} ct={} uia_cls='{}' hash=0x{:X} edit={} pwd={} retry={} src={} rect={:?} bounds={:?} status={:?}",
                trigger,
                target.process_name,
                win32_class,
                target.focus_hwnd.0 as usize,
                uia_out.succeeded,
                uia_out.ctrl_type,
                uia_out.uia_class,
                uia_out.element_hash,
                is_editable,
                is_password,
                retry_a11y_probe,
                src,
                caret_rect,
                uia_out.element_bounds,
                status
            ),
        );
    }

    Some(ProbeSnapshot {
        trigger,
        fg_hwnd: target.fg_hwnd.0 as isize,
        focus_hwnd: target.focus_hwnd.0 as isize,
        element_hash: uia_out.element_hash,
        element_bounds: uia_out.element_bounds,
        process_name: target.process_name,
        is_editable,
        is_password,
        is_fullscreen,
        terminal_awaiting_prompt: uia_out.terminal_awaiting_prompt,
        retry_a11y_probe,
        caret_rect,
        status,
    })
}

fn should_retry_shell_probe(state: &mut Option<(isize, Instant)>, fg_hwnd_raw: isize) -> bool {
    if fg_hwnd_raw == 0 {
        return false;
    }
    let now = Instant::now();
    if let Some((prev_hwnd, prev_ts)) = *state
        && prev_hwnd == fg_hwnd_raw
        && now.saturating_duration_since(prev_ts) < Duration::from_millis(600)
    {
        return false;
    }
    *state = Some((fg_hwnd_raw, now));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_caret_and_source_preserves_msaa_classification_separately_from_uia() {
        let msaa_rect = ScreenRect {
            left: 1095,
            top: 200,
            right: 1096,
            bottom: 241,
        };
        let uia_rect = ScreenRect {
            left: 864,
            top: 201,
            right: 866,
            bottom: 240,
        };
        let gui_rect = ScreenRect {
            left: 300,
            top: 100,
            right: 302,
            bottom: 120,
        };

        // When UIA TextPattern2 misses and MSAA succeeds, source MUST be CaretSource::Msaa
        // so CaretFollow stays on OBJID_CARET instead of falling back to TextPattern1.
        assert_eq!(
            resolve_caret_and_source(false, None, None, Some(msaa_rect), None),
            (Some(msaa_rect), CaretSource::Msaa)
        );
        assert_eq!(
            resolve_caret_and_source(true, None, None, Some(msaa_rect), None),
            (Some(msaa_rect), CaretSource::Msaa)
        );

        // Native UIA / GUI preference ordering stays intact.
        assert_eq!(
            resolve_caret_and_source(false, Some(gui_rect), Some(uia_rect), Some(msaa_rect), None),
            (Some(gui_rect), CaretSource::Gui)
        );
        assert_eq!(
            resolve_caret_and_source(true, Some(gui_rect), Some(uia_rect), Some(msaa_rect), None),
            (Some(uia_rect), CaretSource::Uia)
        );
    }

    #[test]
    fn caret_follow_gui_fast_path_accepts_custom_windows_and_rejects_wpf_uwp_and_stale_carets() {
        let caret = ScreenRect {
            left: 200,
            top: 300,
            right: 202,
            bottom: 320,
        };
        let bounds = ScreenRect {
            left: 180,
            top: 280,
            right: 600,
            bottom: 340,
        };
        let gui_focus = Some(LastEditableFocus {
            focus_hwnd: 0x1234,
            is_password: false,
            element_bounds: Some(bounds),
            caret_source: CaretSource::Gui,
        });

        // GPUI / WinForms / custom Win32 window with confirmed GUI caret skips UIA completely
        assert!(should_fast_path_gui_caret_follow(
            "Zed::Window",
            false,
            false,
            Some(caret),
            0x1234,
            gui_focus
        ));
        assert!(should_fast_path_gui_caret_follow(
            "WindowsForms10.Window.8.app.0",
            false,
            false,
            Some(caret),
            0x1234,
            gui_focus
        ));

        // UWP / WinUI / WPF always prefer UIA
        assert!(!should_fast_path_gui_caret_follow(
            "HwndWrapper[App;;123]",
            false,
            false,
            Some(caret),
            0x1234,
            gui_focus
        ));
        assert!(!should_fast_path_gui_caret_follow(
            "Windows.UI.Core.CoreWindow",
            false,
            false,
            Some(caret),
            0x1234,
            gui_focus
        ));

        // Stale shared-HWND GUI caret outside previous UIA element bounds is rejected
        let stale_caret = ScreenRect {
            left: 20,
            top: 20,
            right: 22,
            bottom: 40,
        };
        let uia_focus = Some(LastEditableFocus {
            focus_hwnd: 0x1234,
            is_password: false,
            element_bounds: Some(bounds),
            caret_source: CaretSource::Uia,
        });
        assert!(!should_fast_path_gui_caret_follow(
            "Chrome_WidgetWin_1",
            false,
            false,
            Some(stale_caret),
            0x1234,
            uia_focus
        ));

        // Password or different HWND never fast-paths
        assert!(!should_fast_path_gui_caret_follow(
            "Zed::Window",
            true,
            false,
            Some(caret),
            0x1234,
            gui_focus
        ));
        assert!(!should_fast_path_gui_caret_follow(
            "Zed::Window",
            false,
            false,
            Some(caret),
            0x9999,
            gui_focus
        ));
    }
}
