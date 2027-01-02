mod uia;
mod win32;

pub use ime_cue::config::WM_APP_SNAPSHOT_READY;

use ime_cue::config::{AppConfig, WM_APP_ANTICHEAT_RESULT, is_builtin_blacklisted_process};
use ime_cue::guard::{self, CompiledAnticheatList};
use ime_cue::ime::{
    CAPS_DIRTY_CAPS, CAPS_DIRTY_SHIFT, CapsRefreshMode, FocusTarget, ImeDetector, ImeRuleConfig,
    ProcessNameCache, get_window_class, query_keyboard_layout_hkl, resolve_focus_target,
};
use ime_cue::logger;
use ime_cue::state_machine::{InputStatus, ProbeSnapshot, ScreenRect, TriggerKind};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use uia::{
    ChromiumA11yState, UiaProbeInput, UiaProbeOutcome, WpfCaretQueryCache, build_cache_request,
    create_focus_handler, probe_uia_focused_element,
};
use win32::{
    LazyChromiumRenderHwnd, extract_gui_caret, extract_msaa_caret, query_window_dpi_scale,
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
    pub blacklist_processes: HashSet<String>,
    pub pause_on_fullscreen: bool,
    pub pause_on_mouse_lock: bool,
    pub allows_mouse_fallback: bool,
    pub ignore_password: bool,
    pub ime_rules: Arc<ImeRuleConfig>,
}

impl WorkerGuardConfig {
    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self {
            blacklist_processes: cfg
                .blacklist_processes
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect(),
            pause_on_fullscreen: cfg.pause_on_fullscreen,
            pause_on_mouse_lock: cfg.pause_on_mouse_lock,
            allows_mouse_fallback: cfg.anchor_target.allows_mouse_fallback(),
            ignore_password: cfg.ignore_password,
            ime_rules: Arc::new(ImeRuleConfig::from_app_config(cfg)),
        }
    }

    pub fn is_blacklisted(&self, process_name: &str) -> bool {
        if process_name.is_empty() {
            return false;
        }
        is_builtin_blacklisted_process(process_name)
            || self.blacklist_processes.contains(process_name)
            || (process_name.bytes().any(|b| b.is_ascii_uppercase())
                && self
                    .blacklist_processes
                    .contains(&process_name.to_ascii_lowercase()))
    }
}

/// Pure read-only pre-check for HKL changes and synthetic KVM input settling on the daemon timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvmPrecheckOutcome {
    Idle,
    HklInvalidated,
    HklChanged(usize),
    KvmInputSettled(u32),
}

fn query_last_input_tick() -> Option<u32> {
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
    last_raw_input_tick: u32,
    last_key_activity_tick: u32,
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
    if last_key_activity_tick != 0 && now_tick.wrapping_sub(last_key_activity_tick) < 1000 {
        return KvmPrecheckOutcome::Idle;
    }

    let Some(lii_tick) = query_last_input_tick() else {
        return KvmPrecheckOutcome::Idle;
    };
    let synth_ahead_ms = lii_tick.wrapping_sub(last_raw_input_tick) as i32;
    let idle_ms = now_tick.wrapping_sub(lii_tick);
    if synth_ahead_ms > 80 && lii_tick != last_checked_kvm_tick && idle_ms >= 200 {
        KvmPrecheckOutcome::KvmInputSettled(lii_tick)
    } else {
        KvmPrecheckOutcome::Idle
    }
}

#[derive(Debug, Clone)]
pub enum ProbeRequest {
    FocusChanged,
    ModeProbe,
    CaretFollow,
    ModeSync { hkl_changed: bool },
    ScanAnticheat(Arc<CompiledAnticheatList>),
    Preview(Option<InputStatus>),
    SetSuspended(bool),
    Shutdown,
}

pub struct CaretWorkerHandle {
    pub req_tx: Sender<ProbeRequest>,
    pub snap_rx: Receiver<ProbeSnapshot>,
    pub ac_res_rx: Receiver<Option<String>>,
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

struct ProbeWorkerState {
    self_pid: u32,
    ime_detector: ImeDetector,
    proc_cache: ProcessNameCache,
    last_observed_mode: Option<(isize, InputStatus)>,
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
            chromium_wake_stages: HashMap::new(),
            shell_retry_state: None,
        }
    }

    fn reset_on_suspend(&mut self) {
        self.last_observed_mode = None;
        self.proc_cache.invalidate();
        self.ime_detector.invalidate_caps_cache();
    }
}

struct UiaWorkerResources {
    uia: Option<IUIAutomation>,
    cache_req: Option<IUIAutomationCacheRequest>,
    wpf_caret_query: WpfCaretQueryCache,
}

impl UiaWorkerResources {
    fn init() -> Self {
        let uia: Option<IUIAutomation> =
            unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok() };
        let cache_req = uia.as_ref().and_then(build_cache_request);
        Self {
            uia,
            cache_req,
            wpf_caret_query: OnceCell::new(),
        }
    }
}

pub fn spawn_caret_worker(
    daemon_hwnd: HWND,
    guard_cfg: Arc<RwLock<WorkerGuardConfig>>,
    caps_dirty: Arc<AtomicU8>,
    start_suspended: bool,
) -> CaretWorkerHandle {
    let (req_tx, req_rx) = mpsc::channel::<ProbeRequest>();
    let (snap_tx, snap_rx) = mpsc::channel::<ProbeSnapshot>();
    let (ac_res_tx, ac_res_rx) = mpsc::channel::<Option<String>>();
    let daemon_hwnd_shared = Arc::new(AtomicIsize::new(daemon_hwnd.0 as isize));
    let worker_exited = Arc::new(AtomicBool::new(false));
    let hwnd_for_worker = daemon_hwnd_shared.clone();
    let exited_for_worker = worker_exited.clone();

    // Use the OS default 1 MB lazily-committed stack so deep COM/UIA/RPC and DllMain chains never overflow.
    let join_handle = thread::Builder::new()
        .name("ime-cue-mta-uia".into())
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
            let mut anticheat_detected = false;

            while let Ok(first_req) = req_rx.recv() {
                let mut active_probe: Option<ProbeRequest> = None;
                let mut pending_ac_scan: Option<Arc<CompiledAnticheatList>> = None;
                match first_req {
                    ProbeRequest::Shutdown => break,
                    ProbeRequest::SetSuspended(s) => {
                        apply_suspend_change(s, &mut is_suspended);
                        if s {
                            state.reset_on_suspend();
                        } else {
                            anticheat_detected = false;
                        }
                    }
                    ProbeRequest::ScanAnticheat(list) => pending_ac_scan = Some(list),
                    other => active_probe = Some(other),
                }

                // Coalesce burst of duplicate queued requests without losing SetSuspended or ScanAnticheat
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
                            } else {
                                anticheat_detected = false;
                            }
                        }
                        ProbeRequest::ScanAnticheat(list) => {
                            pending_ac_scan = Some(list);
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
                                    ProbeRequest::ModeSync { .. } | ProbeRequest::CaretFollow
                                )
                            ) {
                                active_probe = Some(ProbeRequest::ModeProbe);
                            }
                        }
                        ProbeRequest::CaretFollow => {
                            if matches!(
                                active_probe,
                                None | Some(ProbeRequest::ModeSync { .. })
                            ) {
                                active_probe = Some(ProbeRequest::CaretFollow);
                            }
                        }
                        ProbeRequest::ModeSync { hkl_changed } => match active_probe {
                            None => active_probe = Some(ProbeRequest::ModeSync { hkl_changed }),
                            Some(ProbeRequest::ModeSync { hkl_changed: prev }) => {
                                active_probe = Some(ProbeRequest::ModeSync {
                                    hkl_changed: prev || hkl_changed,
                                });
                            }
                            _ => {}
                        },
                    }
                }

                // Always execute queued anti-cheat scans even while suspended (auto-paused mode
                // relies on them to detect when the game / anti-cheat exits).
                if let Some(list) = pending_ac_scan.take() {
                    let hit = list.detect_running();
                    anticheat_detected = hit.is_some();
                    if anticheat_detected {
                        // Drop any queued probe immediately in this same batch without waiting for
                        // the UI thread round-trip to send `SetSuspended(true)`.
                        active_probe = None;
                    }
                    let notify_raw = hwnd_for_worker.load(Ordering::Acquire);
                    if notify_raw != 0 && ac_res_tx.send(hit).is_ok() {
                        let dst = HWND(notify_raw as *mut c_void);
                        let _ = unsafe {
                            PostMessageW(Some(dst), WM_APP_ANTICHEAT_RESULT, WPARAM(0), LPARAM(0))
                        };
                    }
                }

                let Some(req) = active_probe else {
                    continue;
                };
                if (is_suspended || anticheat_detected) && !matches!(req, ProbeRequest::Preview(_)) {
                    continue;
                }

                let (trigger, forced_status, mode_sync_hkl_changed) = match req {
                    ProbeRequest::FocusChanged => (TriggerKind::FocusChanged, None, None),
                    ProbeRequest::ModeProbe => (TriggerKind::ModeProbe, None, None),
                    ProbeRequest::ModeSync { hkl_changed } => {
                        (TriggerKind::ModeProbe, None, Some(hkl_changed))
                    }
                    ProbeRequest::CaretFollow => (TriggerKind::CaretFollow, None, None),
                    ProbeRequest::Preview(st) => (TriggerKind::Preview, st, None),
                    ProbeRequest::ScanAnticheat(_)
                    | ProbeRequest::SetSuspended(_)
                    | ProbeRequest::Shutdown => continue,
                };

                if let Some(mut snap) = execute_probe(
                    trigger,
                    mode_sync_hkl_changed,
                    &guard_cfg,
                    &res,
                    &mut state,
                    &caps_dirty,
                ) {
                    if trigger != TriggerKind::CaretFollow {
                        if (snap.is_editable || snap.is_fullscreen) && snap.focus_hwnd != 0 {
                            state.last_observed_mode = Some((snap.focus_hwnd, snap.status));
                        } else {
                            state.last_observed_mode = None;
                        }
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
        ac_res_rx,
        daemon_hwnd_shared,
        worker_exited,
        join_handle: Some(join_handle),
    }
}

fn empty_snapshot(
    trigger: TriggerKind,
    fg_hwnd: isize,
    process_name: String,
    retry_a11y_probe: bool,
    status: InputStatus,
) -> ProbeSnapshot {
    ProbeSnapshot {
        trigger,
        fg_hwnd,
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
    allows_mouse_fallback: bool,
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
            allows_mouse_fallback: false,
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
    } else if trigger == TriggerKind::CaretFollow {
        // CaretFollow only relocates an already-visible badge; skip fullscreen/mouse-lock checks.
        None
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
        allows_mouse_fallback: g.allows_mouse_fallback,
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
    caps_dirty: &AtomicU8,
    state: &mut ProbeWorkerState,
) -> ImeResolution {
    let cached_status = state.last_observed_mode.map(|(_, s)| s);

    // CaretFollow only needs caret geometry; never send cross-process WM_IME_CONTROL or
    // consume `caps_dirty` during CaretFollow!
    if trigger == TriggerKind::CaretFollow {
        return ImeResolution::Status(cached_status.unwrap_or(InputStatus::EnglishLayout));
    }

    let dirty_bits = caps_dirty.swap(0, Ordering::AcqRel);
    let caps_refresh = if (dirty_bits & CAPS_DIRTY_CAPS) != 0 {
        CapsRefreshMode::Force
    } else if (dirty_bits & CAPS_DIRTY_SHIFT) != 0 {
        CapsRefreshMode::IfMaybeActive
    } else {
        CapsRefreshMode::Cached
    };
    let mut status =
        state
            .ime_detector
            .detect_status(target.focus_hwnd, caps_refresh, ime_rules);
    if status.is_none() && target.focus_hwnd != target.fg_hwnd {
        // Never spawn a second CapsLock probe thread on the fg_hwnd fallback.
        status = state
            .ime_detector
            .detect_status(target.fg_hwnd, CapsRefreshMode::Cached, ime_rules);
    }

    match status {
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
    chromium_render_hwnd: &mut LazyChromiumRenderHwnd,
    el_bounds_opt: Option<ScreenRect>,
    msaa_tried_focus_and_render: bool,
    margin: i32,
) -> Option<ScreenRect> {
    let initial = if msaa_tried_focus_and_render {
        None
    } else {
        extract_msaa_caret(target.focus_hwnd)
            .or_else(|| chromium_render_hwnd.get().and_then(extract_msaa_caret))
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
    chromium_render_hwnd: &mut LazyChromiumRenderHwnd,
    chromium_a11y_state: ChromiumA11yState,
    state: &mut ProbeWorkerState,
) -> bool {
    if chromium_a11y_state != ChromiumA11yState::Active
        && let Some(render_hwnd) = chromium_render_hwnd.get()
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
                logger::log_fmt(
                    "chromium_a11y",
                    format_args!(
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

#[inline]
fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len()
        && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Exact matching for native single-control Win32 edit classes (case-insensitive, catches
/// `Edit`, `RichEditD2DPT`, `RichEdit20W`, `RICHEDIT50W`, `RICHEDIT60W`, `Scintilla`).
fn is_native_single_control_edit_class(win32_class: &str) -> bool {
    win32_class.eq_ignore_ascii_case("edit")
        || starts_with_ignore_ascii_case(win32_class, "richedit")
        || win32_class.eq_ignore_ascii_case("scintilla")
}

/// Matches true Win32 edit-control classes without false positives on app frame classes
/// like `RegEdit_RegEdit`, `EmEditor`, or `UltraEdit`.
fn is_win32_edit_class(win32_class: &str) -> bool {
    is_native_single_control_edit_class(win32_class)
        || win32_class.eq_ignore_ascii_case("tedit")
        || win32_class.eq_ignore_ascii_case("tmemo")
        || win32_class.eq_ignore_ascii_case("trichedit")
        || win32_class.eq_ignore_ascii_case("atl:edit")
        || starts_with_ignore_ascii_case(win32_class, "windowsforms10.edit.")
        || starts_with_ignore_ascii_case(win32_class, "windowsforms10.richedit")
        || starts_with_ignore_ascii_case(win32_class, "thundertextbox")
        || starts_with_ignore_ascii_case(win32_class, "thunderrt6textbox")
}

fn try_fullscreen_mouse_fast_path(
    trigger: TriggerKind,
    target: &FocusTarget,
    fg_class: &str,
    is_fullscreen: bool,
    allows_mouse_fallback: bool,
    status: InputStatus,
) -> Option<ProbeSnapshot> {
    if trigger == TriggerKind::Preview
        || !is_fullscreen
        || !allows_mouse_fallback
        || guard::is_cursor_suppressed_by_touch()
    {
        return None;
    }
    if logger::is_enabled() {
        logger::log_fmt(
            "probe",
            format_args!(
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
) -> Option<ProbeSnapshot> {
    if !is_native_single_control_edit_class(win32_class) || raw_gui_caret.is_none() {
        return None;
    }
    let is_editable = !win32_readonly;
    if logger::is_enabled() {
        logger::log_fmt(
            "probe",
            format_args!(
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

fn execute_probe(
    trigger: TriggerKind,
    mode_sync_hkl_changed: Option<bool>,
    guard_cfg: &Arc<RwLock<WorkerGuardConfig>>,
    res: &UiaWorkerResources,
    state: &mut ProbeWorkerState,
    caps_dirty: &AtomicU8,
) -> Option<ProbeSnapshot> {
    let mode_sync_prev = if mode_sync_hkl_changed.is_some() {
        Some(state.last_observed_mode?)
    } else {
        None
    };

    let Some(target) = resolve_focus_target(&mut state.proc_cache) else {
        if mode_sync_hkl_changed.is_some() {
            return None;
        }
        return Some(empty_snapshot(
            trigger,
            0,
            String::new(),
            false,
            InputStatus::EnglishLayout,
        ));
    };

    if target.pid == state.self_pid && trigger != TriggerKind::Preview {
        return None;
    }
    if let Some((prev_hwnd_raw, _)) = mode_sync_prev
        && (target.focus_hwnd.0 as isize) != prev_hwnd_raw
    {
        return None;
    }

    let fg_hwnd_raw = target.fg_hwnd.0 as isize;
    let is_shell_search = guard::is_shell_search_host_process(&target.process_name);
    let is_fullscreen = if trigger == TriggerKind::CaretFollow {
        false
    } else {
        guard::is_window_fullscreen(target.fg_hwnd, &target.fg_class, &target.process_name)
    };
    let guard_eval =
        evaluate_guard_bypass(trigger, guard_cfg, &target, &target.fg_class, is_fullscreen);

    // Early game/fullscreen/mouse-lock guard BEFORE sending any IME / UIA / MSAA cross-process queries!
    if let Some(reason) = guard_eval.bypass_reason {
        if mode_sync_hkl_changed.is_some() {
            return None;
        }
        if logger::is_enabled() {
            logger::log_fmt(
                "guard",
                format_args!(
                    "silenced={reason} proc='{}' fg_cls='{}' hwnd=0x{:X}",
                    target.process_name,
                    target.fg_class,
                    target.fg_hwnd.0 as usize
                ),
            );
        }
        return Some(empty_snapshot(
            trigger,
            fg_hwnd_raw,
            target.process_name,
            false,
            InputStatus::EnglishLayout,
        ));
    }

    // Single-pass ModeSync verification: check IME status once and abort silently if unchanged.
    let status = if let Some(hkl_changed) = mode_sync_hkl_changed {
        let (_, prev_status) = mode_sync_prev?;
        let now_status = state.ime_detector.detect_status(
            target.focus_hwnd,
            CapsRefreshMode::Force,
            &guard_eval.ime_rules,
        )?;
        if !hkl_changed && now_status == prev_status {
            return None;
        }
        now_status
    } else {
        match resolve_probe_ime_status(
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
                let fallback = state
                    .last_observed_mode
                    .map(|(_, s)| s)
                    .unwrap_or(InputStatus::EnglishLayout);
                return Some(empty_snapshot(
                    trigger,
                    fg_hwnd_raw,
                    target.process_name,
                    retry_shell,
                    fallback,
                ));
            }
        }
    };

    if let Some(snap) = try_fullscreen_mouse_fast_path(
        trigger,
        &target,
        &target.fg_class,
        is_fullscreen,
        guard_eval.allows_mouse_fallback,
        status,
    ) {
        return Some(snap);
    }

    // Stage 1: Fast Win32 GetGUIThreadInfo system caret
    let raw_gui_caret = extract_gui_caret(&target);
    let focus_class_owned;
    let win32_class: &str = if target.focus_hwnd == target.fg_hwnd {
        &target.fg_class
    } else {
        focus_class_owned = get_window_class(target.focus_hwnd);
        &focus_class_owned
    };
    let is_win32_edit = is_win32_edit_class(win32_class);
    let (win32_password, win32_readonly) = if is_win32_edit {
        let wnd_style = unsafe { GetWindowLongW(target.focus_hwnd, GWL_STYLE) as u32 };
        (
            (wnd_style & (ES_PASSWORD as u32)) != 0,
            (wnd_style & (ES_READONLY as u32)) != 0,
        )
    } else {
        (false, false)
    };

    if let Some(snap) = try_native_win32_edit_fast_path(
        trigger,
        &target,
        win32_class,
        raw_gui_caret,
        win32_password,
        win32_readonly,
        is_fullscreen,
        status,
    ) {
        return Some(snap);
    }

    let prefer_uia = is_prefer_uia_class(win32_class);
    let dpi_scale = query_window_dpi_scale(target.focus_hwnd);
    let is_chromium_host = win32_class.starts_with("Chrome_WidgetWin")
        || target.fg_class.starts_with("Chrome_WidgetWin")
        || win32_class == "Chrome_RenderWidgetHostHWND"
        || win32_class == "CefBrowserWindow"
        || target.fg_class == "CefBrowserWindow"
        || is_shell_search;
    let mut chromium_render_hwnd = LazyChromiumRenderHwnd::new(target.fg_hwnd, is_chromium_host);

    run_full_caret_probe(
        trigger,
        &target,
        win32_class,
        is_win32_edit,
        win32_password,
        win32_readonly,
        guard_eval.ignore_password,
        prefer_uia,
        dpi_scale,
        is_shell_search,
        is_fullscreen,
        raw_gui_caret,
        &mut chromium_render_hwnd,
        status,
        res,
        state,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_full_caret_probe(
    trigger: TriggerKind,
    target: &FocusTarget,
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
    chromium_render_hwnd: &mut LazyChromiumRenderHwnd,
    status: InputStatus,
    res: &UiaWorkerResources,
    state: &mut ProbeWorkerState,
) -> Option<ProbeSnapshot> {
    let focus_hwnd_raw = target.focus_hwnd.0 as isize;
    let margin = (16.0 * dpi_scale.max(1.0)).round() as i32;

    // Stage 2 & 3: UI Automation FocusedElement + TextPattern2 / TextPattern / WpfCaret
    let uia_out = if let (Some(uia), Some(cache_req)) = (res.uia.as_ref(), res.cache_req.as_ref()) {
        let mut input = UiaProbeInput {
            focus_hwnd: target.focus_hwnd,
            win32_class,
            win32_password,
            win32_readonly,
            ignore_password,
            prefer_uia,
            dpi_scale,
            is_shell_search,
            check_terminal_prompt: trigger != TriggerKind::CaretFollow,
            raw_gui_caret,
            chromium_render_hwnd,
        };
        probe_uia_focused_element(uia, cache_req, &res.wpf_caret_query, &mut input)
    } else {
        UiaProbeOutcome::default()
    };

    let any_readonly = win32_readonly || uia_out.readonly;
    let is_password = win32_password || uia_out.password;
    let suppress_msaa =
        any_readonly || (is_password && ignore_password) || uia_out.non_editable_control;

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
                    target,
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

    let has_chromium_render_hwnd = if uia_out.succeeded
        && uia_out.chromium_a11y_state == ChromiumA11yState::Active
        && !win32_class.starts_with("Chrome_WidgetWin")
    {
        chromium_render_hwnd.get().is_some()
    } else {
        false
    };

    let is_editable = resolve_is_editable(
        win32_class,
        has_chromium_render_hwnd,
        any_readonly,
        uia_out.succeeded,
        uia_out.editable,
        uia_out.chromium_a11y_state,
        gui_caret.is_some(),
        msaa_caret.is_some(),
        is_win32_edit,
    );

    let retry_a11y_probe = (!is_editable || caret_rect.is_none())
        && !any_readonly
        && !(is_password && ignore_password)
        && trigger != TriggerKind::CaretFollow
        && maybe_schedule_a11y_retry(
            target,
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
        logger::log_fmt(
            "probe",
            format_args!(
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
        process_name: target.process_name.clone(),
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
}
