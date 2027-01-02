mod uia;
mod win32;

pub use input_tip::config::WM_APP_SNAPSHOT_READY;

use input_tip::config::{AppConfig, is_builtin_blacklisted_process};
use input_tip::guard;
use input_tip::ime::{
    FocusTarget, ImeDetector, ImeRuleConfig, ProcessNameCache, get_window_class,
    query_keyboard_layout_hkl, resolve_focus_target,
};
use input_tip::logger;
use input_tip::state_machine::{InputStatus, ProbeSnapshot, ScreenRect, TriggerKind};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use uia::{
    ChromiumA11yState, UiaProbeInput, UiaProbeOutcome, WpfCaretQueryCache, build_cache_request,
    build_follow_cache_request, create_focus_handler, probe_uia_caret_follow,
    probe_uia_focused_element,
};
use win32::{
    extract_gui_caret, extract_msaa_caret, find_chromium_render_hwnd, query_window_dpi_scale,
    rect_within_bounds, wake_chromium_accessibility,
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

#[derive(Debug, Clone)]
pub struct WorkerGuardConfig {
    pub blacklist_processes: Vec<String>,
    pub pause_on_fullscreen: bool,
    pub pause_on_mouse_lock: bool,
    pub fallback_to_mouse: bool,
    pub ignore_password: bool,
    pub ime_rules: Arc<ImeRuleConfig>,
}

impl WorkerGuardConfig {
    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self {
            blacklist_processes: cfg.blacklist_processes.clone(),
            pause_on_fullscreen: cfg.pause_on_fullscreen,
            pause_on_mouse_lock: cfg.pause_on_mouse_lock,
            fallback_to_mouse: cfg.fallback_to_mouse,
            ignore_password: cfg.ignore_password,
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

/// Shared pure read-only pre-check for HKL changes and synthetic KVM input settling.
/// Used by both the daemon timer and the MTA worker to eliminate duplicate logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvmPrecheckOutcome {
    Idle,
    HklInvalidated,
    HklChanged(usize),
    KvmInputSettled(u32),
}

pub fn query_last_input_tick() -> Option<u32> {
    let mut lii = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    unsafe { GetLastInputInfo(&mut lii) }
        .as_bool()
        .then_some(lii.dwTime)
}

pub fn evaluate_kvm_or_hkl_precheck(
    prev_hkl: Option<(isize, usize)>,
    last_raw_input_tick: &AtomicU32,
    last_key_activity_tick: &AtomicU32,
    last_checked_kvm_tick: u32,
) -> KvmPrecheckOutcome {
    if let Some((prev_hwnd_raw, prev_hkl_val)) = prev_hkl {
        let cur_hkl = query_keyboard_layout_hkl(HWND(prev_hwnd_raw as *mut c_void));
        if cur_hkl == 0 {
            return KvmPrecheckOutcome::HklInvalidated;
        }
        if cur_hkl != prev_hkl_val {
            return KvmPrecheckOutcome::HklChanged(cur_hkl);
        }
    }

    let now_tick = unsafe { GetTickCount() };
    let key_tick = last_key_activity_tick.load(Ordering::Relaxed);
    if key_tick != 0 && now_tick.wrapping_sub(key_tick) < 1000 {
        return KvmPrecheckOutcome::Idle;
    }

    let Some(lii_tick) = query_last_input_tick() else {
        return KvmPrecheckOutcome::Idle;
    };
    let raw_tick = last_raw_input_tick.load(Ordering::Relaxed);
    let synth_ahead_ms = lii_tick.wrapping_sub(raw_tick) as i32;
    let idle_ms = now_tick.wrapping_sub(lii_tick);
    if synth_ahead_ms > 80 && lii_tick != last_checked_kvm_tick && idle_ms >= 200 {
        KvmPrecheckOutcome::KvmInputSettled(lii_tick)
    } else {
        KvmPrecheckOutcome::Idle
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChromiumWakeStage {
    PassiveRetried,
    MsaaWoken,
}

#[derive(Debug, Clone, Copy)]
struct LastEditableFocus {
    focus_hwnd: isize,
    is_password: bool,
    element_bounds: Option<ScreenRect>,
    runtime_id_hash: Option<u64>,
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
    chromium_wake_stages: HashMap<isize, ChromiumWakeStage>,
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
            chromium_wake_stages: HashMap::new(),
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

struct UiaWorkerResources {
    uia: Option<IUIAutomation>,
    cache_req: Option<IUIAutomationCacheRequest>,
    follow_cache_req: Option<IUIAutomationCacheRequest>,
    wpf_cache: Option<WpfCaretQueryCache>,
}

impl UiaWorkerResources {
    fn init() -> Self {
        let uia: Option<IUIAutomation> =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() };
        let cache_req = uia.as_ref().and_then(build_cache_request);
        let follow_cache_req = uia.as_ref().and_then(build_follow_cache_request);
        let wpf_cache = uia.as_ref().and_then(WpfCaretQueryCache::new);
        Self {
            uia,
            cache_req,
            follow_cache_req,
            wpf_cache,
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

    // Use the OS default 1 MB lazily-committed stack so deep COM/UIA/RPC and DllMain chains never overflow.
    let join_handle = thread::Builder::new()
        .name("input-tip-mta-uia".into())
        .spawn(move || {
            let _exit_flag = WorkerExitFlag(exited_for_worker);
            let _com_guard = ComUninitGuard(
                unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok(),
            );

            let res = UiaWorkerResources::init();
            // Route UIA FocusChanged through daemon's 16ms debounce timer so WinEvent + UIA coalesce into 1 probe
            let focus_handler = res
                .uia
                .as_ref()
                .map(|_| create_focus_handler(hwnd_for_worker.clone()));

            let mut is_suspended = start_suspended;
            if !is_suspended
                && let (Some(uia), Some(handler)) = (res.uia.as_ref(), focus_handler.as_ref())
            {
                let _ = unsafe { uia.AddFocusChangedEventHandler(None, handler) };
            }

            let apply_suspend_change = |new_suspended: bool, cur_suspended: &mut bool| {
                if new_suspended && !*cur_suspended {
                    *cur_suspended = true;
                    if let Some(ref uia) = res.uia {
                        let _ = unsafe { uia.RemoveAllEventHandlers() };
                    }
                } else if !new_suspended && *cur_suspended {
                    *cur_suspended = false;
                    if let (Some(uia), Some(handler)) = (res.uia.as_ref(), focus_handler.as_ref()) {
                        let _ = unsafe { uia.AddFocusChangedEventHandler(None, handler) };
                    }
                }
            };

            let mut state = ProbeWorkerState::new(unsafe { GetCurrentProcessId() });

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
                                && let Some(ref uia) = res.uia
                            {
                                let _ = unsafe { uia.RemoveAllEventHandlers() };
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

                if let Some(mut snap) =
                    execute_probe(trigger, &guard_cfg, &res, &mut state, &caps_dirty)
                {
                    if (snap.is_editable || snap.is_fullscreen) && snap.focus_hwnd != 0 {
                        if trigger != TriggerKind::CaretFollow {
                            state.last_observed_mode = Some((snap.focus_hwnd, snap.status));
                            let hkl =
                                query_keyboard_layout_hkl(HWND(snap.focus_hwnd as *mut c_void));
                            state.last_observed_hkl = (hkl != 0).then_some((snap.focus_hwnd, hkl));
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
                        let _ = unsafe {
                            PostMessageW(Some(dst), WM_APP_SNAPSHOT_READY, WPARAM(0), LPARAM(0))
                        };
                    }
                }
            }

            if !is_suspended
                && let Some(ref uia) = res.uia
            {
                let _ = unsafe { uia.RemoveAllEventHandlers() };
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
    let hkl_pair = state
        .last_observed_hkl
        .filter(|(h, _)| *h == prev_hwnd_raw);

    let (hkl_changed, kvm_tick_to_record) = match evaluate_kvm_or_hkl_precheck(
        hkl_pair,
        last_raw_input_tick,
        last_key_activity_tick,
        state.last_kvm_checked_tick,
    ) {
        KvmPrecheckOutcome::Idle => return false,
        KvmPrecheckOutcome::HklInvalidated => {
            state.last_observed_hkl = None;
            return false;
        }
        KvmPrecheckOutcome::HklChanged(new_hkl) => {
            state.last_observed_hkl = Some((prev_hwnd_raw, new_hkl));
            (true, None)
        }
        KvmPrecheckOutcome::KvmInputSettled(tick) => (false, Some(tick)),
    };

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

struct GuardBypassEvaluation {
    bypass_reason: Option<&'static str>,
    ime_rules: Arc<ImeRuleConfig>,
    fallback_to_mouse: bool,
    ignore_password: bool,
}

fn evaluate_guard_bypass(
    trigger: TriggerKind,
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    target: &FocusTarget,
    fg_class: &str,
    is_fullscreen: bool,
) -> GuardBypassEvaluation {
    let Ok(g) = guard_cfg.read() else {
        return GuardBypassEvaluation {
            bypass_reason: None,
            ime_rules: Arc::new(ImeRuleConfig::default()),
            fallback_to_mouse: false,
            ignore_password: true,
        };
    };
    let bypass_reason = if trigger == TriggerKind::Preview {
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
    GuardBypassEvaluation {
        bypass_reason,
        ime_rules: Arc::clone(&g.ime_rules),
        fallback_to_mouse: g.fallback_to_mouse,
        ignore_password: g.ignore_password,
    }
}

enum ImeResolution {
    Status(InputStatus),
    DropSilently,
    EmitInactive { retry_shell: bool },
}

fn resolve_probe_ime_status(
    trigger: TriggerKind,
    target: &FocusTarget,
    is_shell_search: bool,
    ime_rules: &ImeRuleConfig,
    caps_dirty: &AtomicBool,
    state: &mut ProbeWorkerState,
) -> ImeResolution {
    let cached_status = state.last_observed_mode.map(|(_, s)| s);

    // CaretFollow only needs caret geometry; never send cross-process WM_IME_CONTROL or
    // consume `caps_dirty` during CaretFollow!
    if trigger == TriggerKind::CaretFollow {
        return ImeResolution::Status(cached_status.unwrap_or(InputStatus::EnglishLayout));
    }

    let force_caps_refresh = caps_dirty.swap(false, Ordering::AcqRel);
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
        None => match trigger {
            TriggerKind::ModeProbe => ImeResolution::DropSilently,
            TriggerKind::FocusChanged => {
                let retry_shell = is_shell_search
                    && should_retry_shell_probe(
                        &mut state.shell_retry_state,
                        target.fg_hwnd.0 as isize,
                    );
                ImeResolution::EmitInactive { retry_shell }
            }
            _ => ImeResolution::Status(cached_status.unwrap_or(InputStatus::EnglishLayout)),
        },
    }
}

fn probe_msaa_fallback(
    target: &FocusTarget,
    chromium_render_hwnd: Option<HWND>,
    el_bounds_opt: Option<ScreenRect>,
    msaa_tried_focus_and_render: bool,
    margin: i32,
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
                .map(|eb| rect_within_bounds(*mc, eb, margin))
                .unwrap_or(true)
        })
}

fn should_advance_chromium_wake(
    stages: &mut HashMap<isize, ChromiumWakeStage>,
    hwnd_raw: isize,
    a11y_state: ChromiumA11yState,
) -> Option<bool> {
    match a11y_state {
        ChromiumA11yState::Active => None,
        ChromiumA11yState::NativeUiaWarmingUp => {
            if let std::collections::hash_map::Entry::Vacant(e) = stages.entry(hwnd_raw) {
                e.insert(ChromiumWakeStage::PassiveRetried);
                Some(false) // passive retry only, NO OBJID_CLIENT
            } else {
                None
            }
        }
        ChromiumA11yState::ColdNeedsMsaaWake => {
            if stages.get(&hwnd_raw) == Some(&ChromiumWakeStage::MsaaWoken) {
                None
            } else {
                // Allow upgrading from `None` OR `PassiveRetried` -> `MsaaWoken`!
                stages.insert(hwnd_raw, ChromiumWakeStage::MsaaWoken);
                Some(true) // send OBJID_CLIENT wake + retry
            }
        }
    }
}

fn maybe_schedule_a11y_retry(
    target: &FocusTarget,
    is_shell_search: bool,
    chromium_render_hwnd: Option<HWND>,
    chromium_a11y_state: ChromiumA11yState,
    state: &mut ProbeWorkerState,
) -> bool {
    if chromium_a11y_state != ChromiumA11yState::Active
        && let Some(render_hwnd) = chromium_render_hwnd
    {
        if state.chromium_wake_stages.len() > 64 {
            state
                .chromium_wake_stages
                .retain(|&raw, _| unsafe { IsWindow(Some(HWND(raw as *mut c_void))).as_bool() });
        }
        if let Some(send_msaa_wake) = should_advance_chromium_wake(
            &mut state.chromium_wake_stages,
            render_hwnd.0 as isize,
            chromium_a11y_state,
        ) {
            if send_msaa_wake {
                wake_chromium_accessibility(render_hwnd);
            }
            if logger::is_enabled() {
                logger::log_event(
                    "chromium_a11y",
                    &format!(
                        "retry state={chromium_a11y_state:?} wake={send_msaa_wake} proc='{}' render_hwnd=0x{:X}",
                        target.process_name, render_hwnd.0 as usize
                    ),
                );
            }
            return true;
        }
    }

    // Windows Shell Search / Start Menu flyouts (`SearchHost.exe` / `StartMenuExperienceHost.exe`)
    // animate focus into `SearchTextBox` ~80–150ms after foreground switch; schedule one retry.
    is_shell_search
        && should_retry_shell_probe(&mut state.shell_retry_state, target.fg_hwnd.0 as isize)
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

#[allow(clippy::too_many_arguments)]
fn resolve_is_editable(
    win32_class: &str,
    has_chromium_render_hwnd: bool,
    any_readonly: bool,
    uia_succeeded: bool,
    uia_editable: bool,
    chromium_a11y_state: ChromiumA11yState,
    has_gui_caret: bool,
    has_msaa_caret: bool,
    is_win32_edit: bool,
) -> bool {
    if any_readonly {
        return false;
    }
    let is_shared_wpf_hwnd = win32_class.starts_with("HwndWrapper[");
    // On shared-HWND Chromium/Electron windows where UIA already returned an active semantic DOM
    // node (not a cold bare Win32 container), trust UIA's editability verdict instead of letting
    // a stale tab-wide `OBJID_CARET` on `Chrome_RenderWidgetHostHWND` mark non-input web areas editable.
    let is_active_chromium_uia = (has_chromium_render_hwnd
        || win32_class.starts_with("Chrome_WidgetWin"))
        && uia_succeeded
        && chromium_a11y_state == ChromiumA11yState::Active;
    if is_shared_wpf_hwnd || is_active_chromium_uia {
        uia_succeeded && uia_editable
    } else {
        has_gui_caret || uia_editable || has_msaa_caret || is_win32_edit
    }
}

fn is_prefer_uia_class(win32_class: &str) -> bool {
    win32_class.starts_with("Windows.UI.")
        || win32_class.starts_with("Microsoft.UI.")
        || win32_class.starts_with("HwndWrapper[")
}

/// Exact matching for native single-control Win32 edit classes (case-insensitive, catches
/// `Edit`, `RichEditD2DPT`, `RichEdit20W`, `RICHEDIT50W`, `RICHEDIT60W`, `Scintilla`).
fn is_native_single_control_edit_class(win32_class: &str) -> bool {
    let lower = win32_class.to_ascii_lowercase();
    lower == "edit" || lower.starts_with("richedit") || lower == "scintilla"
}

/// Matches true Win32 edit-control classes without false positives on app frame classes
/// like `RegEdit_RegEdit`, `EmEditor`, or `UltraEdit`.
fn is_win32_edit_class(win32_class: &str) -> bool {
    if is_native_single_control_edit_class(win32_class) {
        return true;
    }
    let lower = win32_class.to_ascii_lowercase();
    lower == "tedit"
        || lower == "tmemo"
        || lower == "trichedit"
        || lower == "atl:edit"
        || lower.starts_with("windowsforms10.edit.")
        || lower.starts_with("windowsforms10.richedit")
        || lower.starts_with("thundertextbox")
        || lower.starts_with("thunderrt6textbox")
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
    margin: i32,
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
            .map(|eb| rect_within_bounds(gc, eb, margin))
            .unwrap_or(true)
}

fn try_fullscreen_mouse_fast_path(
    trigger: TriggerKind,
    target: &FocusTarget,
    fg_class: &str,
    is_fullscreen: bool,
    fallback_to_mouse: bool,
    status: InputStatus,
) -> Option<ProbeSnapshot> {
    if trigger == TriggerKind::Preview
        || !is_fullscreen
        || !fallback_to_mouse
        || guard::is_cursor_suppressed_by_touch()
    {
        return None;
    }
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
    Some(ProbeSnapshot {
        trigger,
        fg_hwnd: target.fg_hwnd.0 as isize,
        focus_hwnd: target.focus_hwnd.0 as isize,
        element_hash: 0,
        element_bounds: None,
        process_name: target.process_name.clone(),
        is_editable: false,
        is_password: false,
        is_fullscreen: true,
        terminal_awaiting_prompt: false,
        retry_a11y_probe: false,
        caret_rect: None,
        status,
    })
}

#[allow(clippy::too_many_arguments)]
fn try_native_win32_edit_fast_path(
    trigger: TriggerKind,
    target: &FocusTarget,
    win32_class: &str,
    raw_gui_caret: Option<ScreenRect>,
    win32_password: bool,
    win32_readonly: bool,
    is_fullscreen: bool,
    status: InputStatus,
    state: &mut ProbeWorkerState,
) -> Option<ProbeSnapshot> {
    if !is_native_single_control_edit_class(win32_class) || raw_gui_caret.is_none() {
        return None;
    }
    let is_editable = !win32_readonly;
    if trigger != TriggerKind::CaretFollow {
        state.last_editable_focus = is_editable.then_some(LastEditableFocus {
            focus_hwnd: target.focus_hwnd.0 as isize,
            is_password: win32_password,
            element_bounds: None,
            runtime_id_hash: None,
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
    Some(ProbeSnapshot {
        trigger,
        fg_hwnd: target.fg_hwnd.0 as isize,
        focus_hwnd: target.focus_hwnd.0 as isize,
        element_hash: 0,
        element_bounds: None,
        process_name: target.process_name.clone(),
        is_editable,
        is_password: win32_password,
        is_fullscreen,
        terminal_awaiting_prompt: false,
        retry_a11y_probe: false,
        caret_rect: raw_gui_caret,
        status,
    })
}

#[allow(clippy::too_many_arguments)]
fn try_caret_follow_fast_path(
    target: &FocusTarget,
    win32_class: &str,
    prefer_uia: bool,
    dpi_scale: f32,
    raw_gui_caret: Option<ScreenRect>,
    win32_password: bool,
    win32_readonly: bool,
    is_fullscreen: bool,
    chromium_render_hwnd: Option<HWND>,
    status: InputStatus,
    res: &UiaWorkerResources,
    prev_focus: Option<LastEditableFocus>,
) -> Option<ProbeSnapshot> {
    let focus_hwnd_raw = target.focus_hwnd.0 as isize;
    let margin = (16.0 * dpi_scale.max(1.0)).round() as i32;

    if should_fast_path_gui_caret_follow(
        win32_class,
        win32_password,
        win32_readonly,
        raw_gui_caret,
        focus_hwnd_raw,
        prev_focus,
        margin,
    ) {
        return Some(ProbeSnapshot {
            trigger: TriggerKind::CaretFollow,
            fg_hwnd: target.fg_hwnd.0 as isize,
            focus_hwnd: focus_hwnd_raw,
            element_hash: 0,
            element_bounds: prev_focus.and_then(|f| f.element_bounds),
            process_name: target.process_name.clone(),
            is_editable: true,
            is_password: false,
            is_fullscreen,
            terminal_awaiting_prompt: false,
            retry_a11y_probe: false,
            caret_rect: raw_gui_caret,
            status,
        });
    }

    if win32_password || win32_readonly {
        return None;
    }
    let prev = prev_focus.filter(|p| p.focus_hwnd == focus_hwnd_raw && !p.is_password)?;

    if prev.caret_source == CaretSource::Msaa {
        let mc = probe_msaa_fallback(
            target,
            chromium_render_hwnd,
            prev.element_bounds,
            false,
            margin,
        )?;
        return Some(ProbeSnapshot {
            trigger: TriggerKind::CaretFollow,
            fg_hwnd: target.fg_hwnd.0 as isize,
            focus_hwnd: focus_hwnd_raw,
            element_hash: 0,
            element_bounds: prev.element_bounds,
            process_name: target.process_name.clone(),
            is_editable: true,
            is_password: false,
            is_fullscreen,
            terminal_awaiting_prompt: false,
            retry_a11y_probe: false,
            caret_rect: Some(mc),
            status,
        });
    }

    if let (Some(uia), Some(follow_req)) = (res.uia.as_ref(), res.follow_cache_req.as_ref()) {
        let follow = probe_uia_caret_follow(
            uia,
            follow_req,
            res.wpf_cache.as_ref(),
            win32_class,
            prefer_uia,
            dpi_scale,
            raw_gui_caret,
        );
        // If UIA focus failed or shifted off the tracked control (e.g. SPA modal closed / page
        // navigated back to RootWebArea), fall through to full probe so disappearance hides fast.
        if !follow.succeeded {
            return None;
        }
        if let (Some(prev_rid), Some(cur_rid)) = (prev.runtime_id_hash, follow.runtime_id_hash)
            && prev_rid != cur_rid
        {
            return None;
        }
        let bounds = follow.element_bounds.or(prev.element_bounds);
        let gui_caret = raw_gui_caret.filter(|gc| {
            bounds
                .map(|eb| rect_within_bounds(*gc, eb, margin))
                .unwrap_or(true)
        });
        let caret_rect = if prefer_uia {
            follow.caret.or(gui_caret)
        } else {
            gui_caret.or(follow.caret)
        };
        if caret_rect.is_none() && !follow.is_password {
            return None;
        }
        return Some(ProbeSnapshot {
            trigger: TriggerKind::CaretFollow,
            fg_hwnd: target.fg_hwnd.0 as isize,
            focus_hwnd: focus_hwnd_raw,
            element_hash: 0,
            element_bounds: bounds,
            process_name: target.process_name.clone(),
            is_editable: true,
            is_password: follow.is_password,
            is_fullscreen,
            terminal_awaiting_prompt: false,
            retry_a11y_probe: false,
            caret_rect,
            status,
        });
    }

    None
}

fn execute_probe(
    trigger: TriggerKind,
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    res: &UiaWorkerResources,
    state: &mut ProbeWorkerState,
    caps_dirty: &AtomicBool,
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
    let is_shell_search = guard::is_shell_search_host_process(&target.process_name);
    let is_fullscreen = guard::is_window_fullscreen(target.fg_hwnd, &fg_class, &target.process_name);
    let guard_eval = evaluate_guard_bypass(trigger, guard_cfg, &target, &fg_class, is_fullscreen);

    // Early game/fullscreen/mouse-lock guard BEFORE sending any IME / UIA / MSAA cross-process queries!
    if let Some(reason) = guard_eval.bypass_reason {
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
        is_shell_search,
        &guard_eval.ime_rules,
        caps_dirty,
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

    if let Some(snap) = try_fullscreen_mouse_fast_path(
        trigger,
        &target,
        &fg_class,
        is_fullscreen,
        guard_eval.fallback_to_mouse,
        status,
    ) {
        return Some(snap);
    }

    // Stage 1: Fast Win32 GetGUIThreadInfo system caret
    let raw_gui_caret = extract_gui_caret(&target);
    let win32_class = get_window_class(target.focus_hwnd);
    let is_win32_edit = is_win32_edit_class(&win32_class);
    let wnd_style = unsafe { GetWindowLongW(target.focus_hwnd, GWL_STYLE) as u32 };
    let win32_password = is_win32_edit && (wnd_style & (ES_PASSWORD as u32)) != 0;
    let win32_readonly = is_win32_edit && (wnd_style & (ES_READONLY as u32)) != 0;

    if let Some(snap) = try_native_win32_edit_fast_path(
        trigger,
        &target,
        &win32_class,
        raw_gui_caret,
        win32_password,
        win32_readonly,
        is_fullscreen,
        status,
        state,
    ) {
        return Some(snap);
    }

    let prefer_uia = is_prefer_uia_class(&win32_class);
    let dpi_scale = query_window_dpi_scale(target.focus_hwnd);
    let is_chromium_host = win32_class.starts_with("Chrome_WidgetWin")
        || fg_class.starts_with("Chrome_WidgetWin")
        || win32_class == "Chrome_RenderWidgetHostHWND"
        || win32_class == "CefBrowserWindow"
        || fg_class == "CefBrowserWindow"
        || is_shell_search;
    let chromium_render_hwnd = if is_chromium_host {
        find_chromium_render_hwnd(target.fg_hwnd)
    } else {
        None
    };

    if trigger == TriggerKind::CaretFollow
        && let Some(snap) = try_caret_follow_fast_path(
            &target,
            &win32_class,
            prefer_uia,
            dpi_scale,
            raw_gui_caret,
            win32_password,
            win32_readonly,
            is_fullscreen,
            chromium_render_hwnd,
            status,
            res,
            state.last_editable_focus,
        )
    {
        return Some(snap);
    }

    run_full_caret_probe(
        trigger,
        target,
        &win32_class,
        is_win32_edit,
        win32_password,
        win32_readonly,
        guard_eval.ignore_password,
        prefer_uia,
        dpi_scale,
        is_shell_search,
        is_fullscreen,
        raw_gui_caret,
        chromium_render_hwnd,
        status,
        res,
        state,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_full_caret_probe(
    trigger: TriggerKind,
    target: FocusTarget,
    win32_class: &str,
    is_win32_edit: bool,
    win32_password: bool,
    win32_readonly: bool,
    ignore_password: bool,
    prefer_uia: bool,
    dpi_scale: f32,
    is_shell_search: bool,
    is_fullscreen: bool,
    raw_gui_caret: Option<ScreenRect>,
    chromium_render_hwnd: Option<HWND>,
    status: InputStatus,
    res: &UiaWorkerResources,
    state: &mut ProbeWorkerState,
) -> Option<ProbeSnapshot> {
    let focus_hwnd_raw = target.focus_hwnd.0 as isize;
    let margin = (16.0 * dpi_scale.max(1.0)).round() as i32;

    // Stage 2 & 3: UI Automation FocusedElement + TextPattern2 / TextPattern / WpfCaret
    let uia_out = if let (Some(uia), Some(cache_req)) = (res.uia.as_ref(), res.cache_req.as_ref()) {
        let input = UiaProbeInput {
            focus_hwnd: target.focus_hwnd,
            win32_class,
            win32_password,
            win32_readonly,
            ignore_password,
            prefer_uia,
            dpi_scale,
            is_shell_search,
            raw_gui_caret,
            chromium_render_hwnd,
        };
        probe_uia_focused_element(uia, cache_req, res.wpf_cache.as_ref(), &input)
    } else {
        UiaProbeOutcome::default()
    };

    let any_readonly = win32_readonly || uia_out.readonly;
    let is_password = win32_password || uia_out.password;
    let suppress_msaa = any_readonly || (is_password && ignore_password);

    // Validate shared-HWND GUI caret against UIA FocusedElement bounds (rejects stale Win32 carets!)
    let gui_caret = raw_gui_caret.filter(|gc| {
        uia_out
            .element_bounds
            .map(|eb| rect_within_bounds(*gc, eb, margin))
            .unwrap_or(true)
    });

    // Stage 4: MSAA AccessibleObjectFromWindow(OBJID_CARET)
    let msaa_caret = if suppress_msaa {
        None
    } else {
        uia_out.msaa_caret.or_else(|| {
            if gui_caret.is_none() && uia_out.caret.is_none() {
                probe_msaa_fallback(
                    &target,
                    chromium_render_hwnd,
                    uia_out.element_bounds,
                    uia_out.msaa_tried_focus_and_render,
                    margin,
                )
            } else {
                None
            }
        })
    };

    let (caret_rect, caret_source) = resolve_caret_and_source(
        prefer_uia,
        gui_caret,
        uia_out.caret,
        msaa_caret,
        uia_out.synthesized_edit_caret,
    );

    let is_editable = resolve_is_editable(
        win32_class,
        chromium_render_hwnd.is_some(),
        any_readonly,
        uia_out.succeeded,
        uia_out.editable,
        uia_out.chromium_a11y_state,
        gui_caret.is_some(),
        msaa_caret.is_some(),
        is_win32_edit,
    );

    if trigger != TriggerKind::CaretFollow {
        state.last_editable_focus = (is_editable && focus_hwnd_raw != 0).then_some(LastEditableFocus {
            focus_hwnd: focus_hwnd_raw,
            is_password,
            element_bounds: uia_out.element_bounds,
            runtime_id_hash: uia_out.runtime_id_hash,
            caret_source,
        });
    }

    let retry_a11y_probe = (!is_editable || caret_rect.is_none())
        && !any_readonly
        && !(is_password && ignore_password)
        && trigger != TriggerKind::CaretFollow
        && maybe_schedule_a11y_retry(
            &target,
            is_shell_search,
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
        focus_hwnd: focus_hwnd_raw,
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
    fn win32_edit_class_matching_catches_richedit_variants_without_false_positives() {
        assert!(is_native_single_control_edit_class("Edit"));
        assert!(is_native_single_control_edit_class("EDIT"));
        assert!(is_native_single_control_edit_class("RICHEDIT50W"));
        assert!(is_native_single_control_edit_class("RICHEDIT60W"));
        assert!(is_native_single_control_edit_class("RichEditD2DPT"));
        assert!(is_native_single_control_edit_class("Scintilla"));

        assert!(is_win32_edit_class("WindowsForms10.EDIT.app.0.141b42a"));
        assert!(is_win32_edit_class("TEdit"));
        assert!(!is_win32_edit_class("RegEdit_RegEdit"));
        assert!(!is_win32_edit_class("EmEditorMainFrame3"));
        assert!(!is_win32_edit_class("UltraEdit"));
    }

    #[test]
    fn chromium_wake_stage_allows_escalation_from_passive_retry_to_msaa_wake() {
        let mut stages = HashMap::new();
        // 1. Native UIA warming up -> passive retry (false), does NOT block later escalation
        assert_eq!(
            should_advance_chromium_wake(&mut stages, 0x100, ChromiumA11yState::NativeUiaWarmingUp),
            Some(false)
        );
        assert_eq!(
            should_advance_chromium_wake(&mut stages, 0x100, ChromiumA11yState::NativeUiaWarmingUp),
            None
        );
        // 2. Subsequent probe drops to ColdNeedsMsaaWake -> escalates to MSAA wake (true) once
        assert_eq!(
            should_advance_chromium_wake(&mut stages, 0x100, ChromiumA11yState::ColdNeedsMsaaWake),
            Some(true)
        );
        assert_eq!(
            should_advance_chromium_wake(&mut stages, 0x100, ChromiumA11yState::ColdNeedsMsaaWake),
            None
        );
    }

    #[test]
    fn active_chromium_uia_non_editable_node_is_not_overridden_by_stale_msaa_caret() {
        // Clicking a non-input Chrome webpage element (Document / Group / Button) with a stale
        // tab-wide MSAA OBJID_CARET must stay non-editable.
        assert!(!resolve_is_editable(
            "Chrome_WidgetWin_1",
            true,
            false,
            true,
            false,
            ChromiumA11yState::Active,
            false,
            true,
            false,
        ));

        // Genuine editable Chrome / VS Code / NTQQ input stays editable.
        assert!(resolve_is_editable(
            "Chrome_WidgetWin_1",
            true,
            false,
            true,
            true,
            ChromiumA11yState::Active,
            false,
            true,
            false,
        ));

        // Cold bare Chromium container (before UIA tree wakes) can still use live MSAA caret.
        assert!(resolve_is_editable(
            "Chrome_WidgetWin_1",
            true,
            false,
            true,
            false,
            ChromiumA11yState::ColdNeedsMsaaWake,
            false,
            true,
            false,
        ));
    }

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

        assert_eq!(
            resolve_caret_and_source(false, None, None, Some(msaa_rect), None),
            (Some(msaa_rect), CaretSource::Msaa)
        );
        assert_eq!(
            resolve_caret_and_source(true, None, None, Some(msaa_rect), None),
            (Some(msaa_rect), CaretSource::Msaa)
        );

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
            runtime_id_hash: None,
            caret_source: CaretSource::Gui,
        });

        assert!(should_fast_path_gui_caret_follow(
            "Zed::Window",
            false,
            false,
            Some(caret),
            0x1234,
            gui_focus,
            16
        ));
        assert!(should_fast_path_gui_caret_follow(
            "WindowsForms10.Window.8.app.0",
            false,
            false,
            Some(caret),
            0x1234,
            gui_focus,
            16
        ));

        assert!(!should_fast_path_gui_caret_follow(
            "HwndWrapper[App;;123]",
            false,
            false,
            Some(caret),
            0x1234,
            gui_focus,
            16
        ));
        assert!(!should_fast_path_gui_caret_follow(
            "Windows.UI.Core.CoreWindow",
            false,
            false,
            Some(caret),
            0x1234,
            gui_focus,
            16
        ));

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
            runtime_id_hash: Some(0xABCD),
            caret_source: CaretSource::Uia,
        });
        assert!(!should_fast_path_gui_caret_follow(
            "Chrome_WidgetWin_1",
            false,
            false,
            Some(stale_caret),
            0x1234,
            uia_focus,
            16
        ));

        assert!(!should_fast_path_gui_caret_follow(
            "Zed::Window",
            true,
            false,
            Some(caret),
            0x1234,
            gui_focus,
            16
        ));
        assert!(!should_fast_path_gui_caret_follow(
            "Zed::Window",
            false,
            false,
            Some(caret),
            0x9999,
            gui_focus,
            16
        ));
    }
}
