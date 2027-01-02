#![cfg_attr(not(test), windows_subsystem = "windows")]

mod caret;
mod hooks;
mod overlay;

use caret::{
    CaretWorkerHandle, KvmPrecheckOutcome, ProbeRequest, WM_APP_SNAPSHOT_READY, WorkerGuardConfig,
    evaluate_kvm_or_hkl_precheck, query_last_input_tick, spawn_caret_worker,
};
use hooks::{
    ActiveWindowWatchGuard, OverlayWatchEvent, RawInputAction, RawInputTracker,
    WM_APP_OVERLAY_WATCH, WM_APP_WIN_FOCUS_EVENT, WinEventHookGuard, register_raw_input,
    unregister_raw_input,
};
use input_tip::config::{
    ARG_AUTOSTART, ARG_EXIT, ARG_SILENT, AppConfig, BadgeTheme, DAEMON_MUTEX_NAME,
    DAEMON_WINDOW_CLASS, SETTINGS_MUTEX_NAME, SingleInstanceLock, WM_APP_ANTICHEAT_RESULT,
    WM_APP_MOUSE_VSYNC, acquire_single_instance_mutex, close_settings_window,
    format_daemon_window_title, init_process_app_user_model_id, is_single_instance_running,
    msg_exit_daemon, msg_open_settings, msg_preview_badge, msg_reload_config, notify_daemon_exit,
    notify_daemon_open_settings, sync_autostart,
};
use input_tip::guard::{self, CompiledAnticheatList};
use input_tip::ime::query_keyboard_layout_hkl;
use input_tip::logger;
use input_tip::state_machine::{
    BadgeAnchorMode, InputStatus, StateAction, TriggerKind, Win8StateMachine, mouse_anchor_rect,
};
use input_tip::tray;
use overlay::{BadgeOverlay, TIMER_ID_ANIM, TIMER_ID_HOLD};
use std::cell::RefCell;
use std::env;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EVENT_SYSTEM_FOREGROUND, GetCursorPos, GetForegroundWindow, GetMessageW, IsIconic, IsWindow,
    IsWindowVisible, KillTimer, MSG, MSGFLT_ALLOW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetTimer, SetWindowTextW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COMMAND,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_INPUT, WM_LBUTTONUP, WM_POWERBROADCAST,
    WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

const TIMER_ID_FOCUS_DEBOUNCE: usize = 0x3001;
const TIMER_ID_MODE_PROBE_FAST: usize = 0x3002;
const TIMER_ID_MODE_PROBE_LATE: usize = 0x3003;
const TIMER_ID_MOUSE_CHECK: usize = 0x3004;
const TIMER_ID_ANTICHEAT_CHECK: usize = 0x3006;
const TIMER_ID_KVM_MODE_SYNC: usize = 0x3007;
const TIMER_ID_CARET_FOLLOW: usize = 0x3008;
const TIMER_ID_A11Y_RETRY: usize = 0x3009;
const TIMER_ID_MOUSE_FOLLOW: usize = 0x300A;
const TIMER_ID_TRAY_RETRY: usize = 0x300B;
const TIMER_ID_NAV_VERIFY: usize = 0x300C;

fn query_raw_cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt) }
        .is_ok()
        .then_some((pt.x, pt.y))
}

fn query_live_cursor_pos() -> Option<(i32, i32)> {
    if guard::is_cursor_suppressed_by_touch() {
        return None;
    }
    query_raw_cursor_pos()
}

/// Side effects that invoke Win32 APIs capable of synchronously re-entering `daemon_wnd_proc`
/// (`SetWindowTextW`, `Shell_NotifyIconW`, `TrackPopupMenu`). Collected while `DAEMON_CTX` is
/// borrowed mutably and flushed immediately AFTER releasing the `RefCell` borrow.
#[derive(Default)]
struct DeferredWndEffects {
    window_title: Option<String>,
    tray_update: Option<(bool, bool, Option<String>)>,
    tray_menu: Option<(AppConfig, Option<String>)>,
}

struct PacerCtrl {
    active: bool,
    stop: bool,
}

/// DWM VSync-locked mouse follow pacer. Sleeps on a `Condvar` at 0% CPU whenever the badge is
/// hidden or caret-anchored; while mouse-following, wakes once per hardware DWM VSync (60–240Hz),
/// samples the freshest cursor position, and coalesces at most one `WM_APP_MOUSE_VSYNC` per frame.
struct MouseFollowPacer {
    ctrl: Arc<(Mutex<PacerCtrl>, Condvar)>,
    daemon_hwnd: Arc<AtomicIsize>,
    animating: Arc<AtomicBool>,
    pending_msg: Arc<AtomicBool>,
    latest_cursor: Arc<AtomicU64>,
    join_handle: Option<thread::JoinHandle<()>>,
}

#[inline]
fn pack_cursor_xy(x: i32, y: i32) -> u64 {
    ((x as u32 as u64) << 32) | (y as u32 as u64)
}

#[inline]
fn unpack_cursor_xy(packed: u64) -> (i32, i32) {
    ((packed >> 32) as u32 as i32, packed as u32 as i32)
}

impl MouseFollowPacer {
    fn spawn(daemon_hwnd: HWND) -> Self {
        let ctrl = Arc::new((
            Mutex::new(PacerCtrl {
                active: false,
                stop: false,
            }),
            Condvar::new(),
        ));
        let daemon_hwnd = Arc::new(AtomicIsize::new(daemon_hwnd.0 as isize));
        let animating = Arc::new(AtomicBool::new(false));
        let pending_msg = Arc::new(AtomicBool::new(false));
        let latest_cursor = Arc::new(AtomicU64::new(0));

        let ctrl_bg = Arc::clone(&ctrl);
        let hwnd_bg = Arc::clone(&daemon_hwnd);
        let anim_bg = Arc::clone(&animating);
        let pending_bg = Arc::clone(&pending_msg);
        let cursor_bg = Arc::clone(&latest_cursor);

        let join_handle = thread::Builder::new()
            .name("input-tip-vsync".into())
            .spawn(move || {
                let mut last_posted: Option<(i32, i32)> = None;
                loop {
                    {
                        let mut guard = ctrl_bg.0.lock().unwrap_or_else(|e| e.into_inner());
                        while !guard.active && !guard.stop {
                            last_posted = None;
                            guard = ctrl_bg.1.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        if guard.stop {
                            break;
                        }
                    }

                    let t0 = Instant::now();
                    let dwm_ok = unsafe { DwmFlush() }.is_ok();
                    // Guard against RDP / headless / DWM-disabled environments where DwmFlush
                    // returns immediately, preventing any spin-loop.
                    if !dwm_ok || t0.elapsed() < Duration::from_millis(2) {
                        thread::sleep(Duration::from_millis(8));
                    }

                    {
                        let guard = ctrl_bg.0.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.stop {
                            break;
                        }
                        if !guard.active {
                            continue;
                        }
                    }

                    let cur = query_raw_cursor_pos();
                    let moved = cur.is_some() && cur != last_posted;
                    let is_anim = anim_bg.load(Ordering::Acquire);
                    if !moved && !is_anim {
                        continue;
                    }
                    if let Some((mx, my)) = cur {
                        last_posted = Some((mx, my));
                        cursor_bg.store(pack_cursor_xy(mx, my), Ordering::Release);
                    }
                    let raw = hwnd_bg.load(Ordering::Acquire);
                    if raw != 0 && !pending_bg.swap(true, Ordering::AcqRel) {
                        let dst = HWND(raw as *mut c_void);
                        let _ = unsafe {
                            PostMessageW(Some(dst), WM_APP_MOUSE_VSYNC, WPARAM(0), LPARAM(0))
                        };
                    }
                }
            })
            .ok();

        Self {
            ctrl,
            daemon_hwnd,
            animating,
            pending_msg,
            latest_cursor,
            join_handle,
        }
    }

    fn set_active(&self, active: bool, animating: bool, initial_cursor: Option<(i32, i32)>) {
        self.animating.store(animating, Ordering::Release);
        if let Some((mx, my)) = initial_cursor {
            self.latest_cursor
                .store(pack_cursor_xy(mx, my), Ordering::Release);
        }
        if !active {
            self.pending_msg.store(false, Ordering::Release);
        }
        let mut guard = self.ctrl.0.lock().unwrap_or_else(|e| e.into_inner());
        let changed = guard.active != active;
        guard.active = active;
        if changed && active {
            self.ctrl.1.notify_one();
        }
    }

    fn set_animating(&self, animating: bool) {
        self.animating.store(animating, Ordering::Release);
    }

    fn consume_cursor(&self) -> (i32, i32) {
        self.pending_msg.store(false, Ordering::Release);
        unpack_cursor_xy(self.latest_cursor.load(Ordering::Acquire))
    }

    fn detach_hwnd(&self) {
        self.daemon_hwnd.store(0, Ordering::SeqCst);
        self.set_active(false, false, None);
    }

    fn shutdown_and_join(mut self) {
        self.daemon_hwnd.store(0, Ordering::SeqCst);
        {
            let mut guard = self.ctrl.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.active = false;
            guard.stop = true;
            self.ctrl.1.notify_one();
        }
        if let Some(h) = self.join_handle.take() {
            let _ = h.join();
        }
    }
}

struct DaemonContext {
    hwnd: HWND,
    cfg: AppConfig,
    compiled_anticheat: CompiledAnticheatList,
    worker_guard_cfg: Arc<RwLock<WorkerGuardConfig>>,
    hook_guard: Option<WinEventHookGuard>,
    active_watch: Option<ActiveWindowWatchGuard>,
    active_badge_fg_hwnd: isize,
    raw_input_registered: bool,
    raw_tracker: RawInputTracker,
    last_raw_input_tick: u32,
    last_key_activity_tick: u32,
    caps_dirty: Arc<AtomicBool>,
    anticheat_stopped_by: Option<String>,
    anticheat_scan_in_flight: bool,
    last_ac_scan: Instant,
    anticheat_timer_ms: u32,
    kvm_timer_on: bool,
    tray_retry_count: u8,
    system_suspended: bool,
    last_observed_focus_hkl: Option<(isize, usize)>,
    last_kvm_precheck_tick: u32,
    last_window_title: String,
    state_machine: Win8StateMachine,
    overlay: BadgeOverlay,
    worker: CaretWorkerHandle,
    mouse_pacer: MouseFollowPacer,
    tray: tray::TrayIcon,
    last_mouse_click: Option<(i32, i32, Instant)>,
    mouse_follow_active: bool,
    mouse_follow_full_monitor: bool,
    caret_follow_started_at: Option<Instant>,
    caret_follow_last_input_tick: Option<u32>,
    msg_reload: u32,
    msg_preview: u32,
    msg_exit: u32,
    msg_open_settings: u32,
}

impl DaemonContext {
    fn is_monitoring_active(&self) -> bool {
        self.cfg.enabled && self.anticheat_stopped_by.is_none() && !self.system_suspended
    }

    fn stop_mouse_follow(&mut self) {
        self.mouse_follow_active = false;
        self.mouse_pacer.set_active(false, false, None);
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_ID_MOUSE_FOLLOW);
        }
    }

    fn handle_mouse_vsync(&mut self) {
        let (mx, my) = self.mouse_pacer.consume_cursor();
        if !self.is_monitoring_active()
            || !self.mouse_follow_active
            || self.overlay.is_hidden()
        {
            self.stop_mouse_follow();
            return;
        }
        self.overlay.sync_mouse_vsync_frame(
            self.hwnd,
            mouse_anchor_rect(mx, my),
            &self.cfg,
            self.mouse_follow_full_monitor,
        );
        if self.overlay.is_hidden() {
            self.stop_mouse_follow();
            self.stop_active_overlay_watch();
        } else {
            self.mouse_pacer.set_animating(self.overlay.is_animating());
        }
    }

    fn check_mouse_follow_liveness(&mut self) {
        if !self.is_monitoring_active()
            || !self.mouse_follow_active
            || self.overlay.is_hidden()
        {
            self.stop_mouse_follow();
        } else if self.is_active_badge_window_gone() {
            self.dismiss_overlay_immediate();
            self.state_machine.on_active_window_vanished();
            self.sync_kvm_timer();
        } else if guard::is_cursor_suppressed_by_touch() {
            self.stop_mouse_follow();
            self.overlay.fade_out_fast(self.hwnd);
        }
    }

    fn stop_active_overlay_watch(&mut self) {
        self.active_watch = None;
        self.active_badge_fg_hwnd = 0;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_ID_NAV_VERIFY);
        }
    }

    fn dismiss_overlay_immediate(&mut self) {
        self.overlay.hide_immediate(self.hwnd);
        self.stop_mouse_follow();
        self.stop_active_overlay_watch();
        self.caret_follow_started_at = None;
        self.caret_follow_last_input_tick = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW);
        }
    }

    /// Pure local kernel-table liveness check (~1us, zero cross-process IPC).
    fn is_active_badge_window_gone(&self) -> bool {
        let fg_raw = self.active_badge_fg_hwnd;
        if fg_raw == 0 {
            return false;
        }
        let hwnd = HWND(fg_raw as *mut c_void);
        unsafe {
            !IsWindow(Some(hwnd)).as_bool()
                || !IsWindowVisible(hwnd).as_bool()
                || IsIconic(hwnd).as_bool()
                || GetForegroundWindow() != hwnd
        }
    }

    fn kill_probe_timers(&mut self) {
        self.stop_mouse_follow();
        self.stop_active_overlay_watch();
        self.caret_follow_started_at = None;
        self.caret_follow_last_input_tick = None;
        unsafe {
            for tid in [
                TIMER_ID_FOCUS_DEBOUNCE,
                TIMER_ID_MODE_PROBE_FAST,
                TIMER_ID_MODE_PROBE_LATE,
                TIMER_ID_MOUSE_CHECK,
                TIMER_ID_CARET_FOLLOW,
                TIMER_ID_A11Y_RETRY,
                TIMER_ID_NAV_VERIFY,
            ] {
                let _ = KillTimer(Some(self.hwnd), tid);
            }
        }
    }

    fn sync_anticheat_timer(&mut self) {
        // Zero idle background polling during normal desktop use: foreground switches, startup,
        // and config reload already trigger on-demand scans. Only poll every 2.5s while auto-paused
        // so InputTip resumes promptly after the game / anti-cheat exits.
        let want_ms = if !self.system_suspended
            && self.cfg.enabled
            && self.cfg.is_anticheat_guard_enabled()
            && !self.compiled_anticheat.is_empty()
            && self.anticheat_stopped_by.is_some()
        {
            2500
        } else {
            0
        };
        if want_ms == self.anticheat_timer_ms {
            return;
        }
        unsafe {
            if want_ms > 0 {
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_ANTICHEAT_CHECK, want_ms, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_ANTICHEAT_CHECK);
            }
        }
        self.anticheat_timer_ms = want_ms;
    }

    fn sync_kvm_timer(&mut self) {
        let want = self.is_monitoring_active()
            && self.cfg.show_on_mode_change
            && self.state_machine.is_active_editable();
        if want == self.kvm_timer_on {
            return;
        }
        unsafe {
            if want {
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_KVM_MODE_SYNC, 1000, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_KVM_MODE_SYNC);
            }
        }
        self.kvm_timer_on = want;
    }

    fn queue_window_title_if_changed(&mut self, effects: &mut DeferredWndEffects) {
        let title =
            format_daemon_window_title(self.cfg.enabled, self.anticheat_stopped_by.as_deref());
        if self.last_window_title == title {
            return;
        }
        self.last_window_title = title.clone();
        effects.window_title = Some(title);
    }

    fn schedule_anticheat_scan(&mut self, force: bool) {
        if self.system_suspended
            || !self.cfg.enabled
            || !self.cfg.is_anticheat_guard_enabled()
            || self.compiled_anticheat.is_empty()
        {
            return;
        }
        if self.anticheat_scan_in_flight {
            return;
        }
        if !force && self.last_ac_scan.elapsed() < Duration::from_millis(800) {
            return;
        }
        self.last_ac_scan = Instant::now();
        self.anticheat_scan_in_flight = true;
        let _ = self
            .worker
            .req_tx
            .send(ProbeRequest::ScanAnticheat(self.compiled_anticheat.clone()));
    }

    /// Cleanly terminates the daemon AND closes any open settings window, uninstalling hooks,
    /// RawInput, timers, and overlay before posting `WM_QUIT`.
    fn shutdown_all(&mut self) {
        self.hook_guard = None;
        if self.raw_input_registered {
            let _ = unregister_raw_input();
            self.raw_input_registered = false;
        }
        self.kill_probe_timers();
        unsafe {
            if self.anticheat_timer_ms > 0 {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_ANTICHEAT_CHECK);
                self.anticheat_timer_ms = 0;
            }
            if self.kvm_timer_on {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_KVM_MODE_SYNC);
                self.kvm_timer_on = false;
            }
            let _ = KillTimer(Some(self.hwnd), TIMER_ID_TRAY_RETRY);
        }
        self.overlay.hide_immediate(self.hwnd);
        self.mouse_pacer.detach_hwnd();
        self.worker.detach_hwnd();
        let _ = self.worker.req_tx.send(ProbeRequest::Shutdown);
        close_settings_window();
        unsafe {
            PostQuitMessage(0);
        }
    }

    /// Synchronizes WinEvent hooks, RawInput, worker suspension, timers, title, and tray state.
    /// Anti-cheat scans run asynchronously on the MTA worker so the Win32 message loop never stalls.
    fn sync_runtime_state(
        &mut self,
        request_ac_scan: bool,
        force_ac_scan: bool,
        effects: &mut DeferredWndEffects,
    ) {
        if !self.cfg.enabled || !self.cfg.is_anticheat_guard_enabled() {
            self.anticheat_stopped_by = None;
        } else if request_ac_scan {
            self.schedule_anticheat_scan(force_ac_scan);
        }

        if self.is_monitoring_active() {
            let mut newly_resumed = false;
            if self.hook_guard.is_none() {
                self.hook_guard = WinEventHookGuard::install(self.hwnd);
                if self.hook_guard.is_some() {
                    newly_resumed = true;
                }
            }
            if !self.raw_input_registered && register_raw_input(self.hwnd).is_ok() {
                self.raw_input_registered = true;
                newly_resumed = true;
            }
            if newly_resumed {
                self.raw_tracker.reset();
                let _ = self.worker.req_tx.send(ProbeRequest::SetSuspended(false));
                let _ = self.worker.req_tx.send(ProbeRequest::FocusChanged);
            }
        } else {
            if self.hook_guard.is_some() {
                self.hook_guard = None;
            }
            if self.raw_input_registered {
                let _ = unregister_raw_input();
                self.raw_input_registered = false;
            }
            self.raw_tracker.reset();
            let _ = self.worker.req_tx.send(ProbeRequest::SetSuspended(true));
            self.kill_probe_timers();
            self.state_machine.reset();
            self.dismiss_overlay_immediate();
        }

        self.sync_anticheat_timer();
        self.sync_kvm_timer();
        self.queue_window_title_if_changed(effects);
        effects.tray_update = Some((false, self.cfg.enabled, self.anticheat_stopped_by.clone()));
    }

    fn handle_anticheat_results(&mut self, effects: &mut DeferredWndEffects) {
        let mut latest_hit: Option<Option<String>> = None;
        while let Ok(hit) = self.worker.ac_res_rx.try_recv() {
            latest_hit = Some(hit);
        }
        self.anticheat_scan_in_flight = false;

        let Some(hit) = latest_hit else {
            return;
        };
        let effective_hit = if self.cfg.enabled && self.cfg.is_anticheat_guard_enabled() {
            hit
        } else {
            None
        };

        if effective_hit != self.anticheat_stopped_by && logger::is_enabled() {
            logger::log_event(
                "anticheat",
                &format!(
                    "state changed: {:?} -> {:?}",
                    self.anticheat_stopped_by, effective_hit
                ),
            );
        }
        self.anticheat_stopped_by = effective_hit;

        if self.anticheat_stopped_by.is_some() && self.cfg.exit_on_anticheat {
            self.shutdown_all();
            return;
        }
        self.sync_runtime_state(false, false, effects);
    }

    fn handle_reload_config(&mut self, effects: &mut DeferredWndEffects) {
        let Some(reloaded) = AppConfig::try_load() else {
            return;
        };
        self.cfg = reloaded;
        self.compiled_anticheat = CompiledAnticheatList::from_list(&self.cfg.anticheat_processes);
        if let Ok(mut wg) = self.worker_guard_cfg.write() {
            *wg = WorkerGuardConfig::from_app_config(&self.cfg);
        }
        self.sync_runtime_state(true, true, effects);
    }

    fn handle_focus_event(&mut self, event: usize, effects: &mut DeferredWndEffects) {
        if event == EVENT_SYSTEM_FOREGROUND as usize {
            // If the window that owned the visible badge already lost foreground / closed / minimized,
            // dismiss immediately in 0ms instead of waiting for debounce + cross-process UIA probe.
            if !self.overlay.is_hidden() && self.is_active_badge_window_gone() {
                self.dismiss_overlay_immediate();
            }
            self.sync_runtime_state(true, false, effects);
        }
        if self.is_monitoring_active() {
            unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_FOCUS_DEBOUNCE, 16, None);
            }
        }
    }

    fn handle_overlay_watch_event(&mut self, wparam: usize) {
        if self.overlay.is_hidden() {
            self.stop_active_overlay_watch();
            return;
        }
        match OverlayWatchEvent::from_wparam(wparam) {
            Some(OverlayWatchEvent::InstantHide) => {
                self.dismiss_overlay_immediate();
                self.state_machine.on_active_window_vanished();
                self.sync_kvm_timer();
            }
            Some(OverlayWatchEvent::VerifyInput) => {
                if self.is_active_badge_window_gone() {
                    self.dismiss_overlay_immediate();
                    self.state_machine.on_active_window_vanished();
                    self.sync_kvm_timer();
                    return;
                }
                if self.is_monitoring_active() {
                    unsafe {
                        let _ = SetTimer(Some(self.hwnd), TIMER_ID_FOCUS_DEBOUNCE, 25, None);
                    }
                }
            }
            None => {}
        }
    }

    fn schedule_visible_nav_verify(&self, initial_delay_ms: u32) {
        if self.overlay.is_hidden() || !self.is_monitoring_active() {
            return;
        }
        unsafe {
            let _ = SetTimer(Some(self.hwnd), TIMER_ID_FOCUS_DEBOUNCE, initial_delay_ms, None);
            // Single one-shot follow-up catches async SPA modal closes / page navigations
            // triggered by links, submit buttons, Enter, Esc, or browser shortcuts (zero polling).
            let _ = SetTimer(Some(self.hwnd), TIMER_ID_NAV_VERIFY, 220, None);
        }
    }

    fn handle_raw_input(&mut self, lparam: LPARAM) {
        if !self.is_monitoring_active() {
            return;
        }
        let decoded = self
            .raw_tracker
            .decode_raw_input(lparam, &self.caps_dirty);
        if decoded.is_input {
            let tick = unsafe { GetTickCount() };
            self.last_raw_input_tick = tick;
            if decoded.is_keyboard {
                self.last_key_activity_tick = tick;
            }
        }
        match decoded.action {
            RawInputAction::TypingKey => {
                if matches!(
                    self.state_machine.on_typing_key(&self.cfg),
                    StateAction::FadeOutFast
                ) {
                    self.stop_mouse_follow();
                    self.overlay.fade_out_fast(self.hwnd);
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW);
                    }
                }
            }
            RawInputAction::EnterKey => {
                if matches!(
                    self.state_machine.on_typing_key(&self.cfg),
                    StateAction::FadeOutFast
                ) {
                    self.stop_mouse_follow();
                    self.overlay.fade_out_fast(self.hwnd);
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW);
                    }
                } else {
                    // When hide_on_typing is off, Enter may still submit a form / navigate away.
                    self.schedule_visible_nav_verify(40);
                }
            }
            RawInputAction::DismissCheck => {
                self.schedule_visible_nav_verify(35);
            }
            RawInputAction::ModeSwitchTrigger => unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_MODE_PROBE_FAST, 28, None);
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_MODE_PROBE_LATE, 130, None);
            },
            RawInputAction::FocusFollowUp => unsafe {
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_FOCUS_DEBOUNCE, 35, None);
            },
            RawInputAction::MouseLeftUp(x, y) => {
                self.last_mouse_click = Some((x, y, Instant::now()));
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER_ID_MOUSE_CHECK, 55, None);
                    if !self.overlay.is_hidden() {
                        let _ = SetTimer(Some(self.hwnd), TIMER_ID_NAV_VERIFY, 220, None);
                    }
                }
            }
            RawInputAction::None => {}
        }
    }

    fn handle_timer(&mut self, timer_id: usize, effects: &mut DeferredWndEffects) {
        match timer_id {
            TIMER_ID_ANIM => {
                self.overlay.on_anim_tick(self.hwnd);
                if self.overlay.is_hidden() {
                    self.stop_mouse_follow();
                    self.stop_active_overlay_watch();
                } else if self.mouse_follow_active {
                    self.mouse_pacer.set_animating(self.overlay.is_animating());
                }
            }
            TIMER_ID_HOLD => {
                self.overlay.on_hold_timeout(self.hwnd);
                if self.overlay.is_hidden() {
                    self.stop_mouse_follow();
                    self.stop_active_overlay_watch();
                } else if self.mouse_follow_active {
                    self.mouse_pacer.set_animating(self.overlay.is_animating());
                }
            }
            TIMER_ID_TRAY_RETRY => {
                if self.tray.is_added() || self.tray_retry_count >= 10 {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_TRAY_RETRY);
                    }
                } else {
                    self.tray_retry_count += 1;
                    effects.tray_update =
                        Some((true, self.cfg.enabled, self.anticheat_stopped_by.clone()));
                }
            }
            TIMER_ID_ANTICHEAT_CHECK => {
                self.schedule_anticheat_scan(true);
            }
            TIMER_ID_KVM_MODE_SYNC => {
                if self.is_monitoring_active()
                    && self.cfg.show_on_mode_change
                    && self.state_machine.is_active_editable()
                {
                    match evaluate_kvm_or_hkl_precheck(
                        self.last_observed_focus_hkl,
                        self.last_raw_input_tick,
                        self.last_key_activity_tick,
                        self.last_kvm_precheck_tick,
                    ) {
                        KvmPrecheckOutcome::Idle => {}
                        KvmPrecheckOutcome::HklInvalidated => {
                            self.last_observed_focus_hkl = None;
                        }
                        KvmPrecheckOutcome::HklChanged(new_hkl) => {
                            if let Some((hwnd_raw, _)) = self.last_observed_focus_hkl {
                                self.last_observed_focus_hkl = Some((hwnd_raw, new_hkl));
                            }
                            let _ = self
                                .worker
                                .req_tx
                                .send(ProbeRequest::ModeSync { hkl_changed: true });
                        }
                        KvmPrecheckOutcome::KvmInputSettled(tick) => {
                            self.last_kvm_precheck_tick = tick;
                            let _ = self
                                .worker
                                .req_tx
                                .send(ProbeRequest::ModeSync { hkl_changed: false });
                        }
                    }
                } else {
                    self.sync_kvm_timer();
                }
            }
            TIMER_ID_CARET_FOLLOW => {
                if !self.is_monitoring_active() {
                    self.caret_follow_started_at = None;
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW);
                    }
                } else if !self.overlay.is_hidden() && self.is_active_badge_window_gone() {
                    self.dismiss_overlay_immediate();
                    self.state_machine.on_active_window_vanished();
                    self.sync_kvm_timer();
                } else if self.state_machine.is_awaiting_terminal_prompt() {
                    let _ = self.worker.req_tx.send(ProbeRequest::FocusChanged);
                } else if self.overlay.is_active_for_follow()
                    && self.state_machine.is_active_editable()
                {
                    let in_settle_window = self
                        .caret_follow_started_at
                        .is_none_or(|ts| ts.elapsed() < Duration::from_millis(260));
                    let cur_input = query_last_input_tick();
                    let input_moved = match (cur_input, self.caret_follow_last_input_tick) {
                        (Some(cur), Some(prev)) => cur != prev,
                        _ => true,
                    };
                    if in_settle_window || input_moved {
                        self.caret_follow_last_input_tick = cur_input;
                        let _ = self.worker.req_tx.send(ProbeRequest::CaretFollow);
                    }
                } else {
                    self.caret_follow_started_at = None;
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW);
                    }
                }
            }
            TIMER_ID_MOUSE_FOLLOW => {
                self.check_mouse_follow_liveness();
            }
            TIMER_ID_FOCUS_DEBOUNCE => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_FOCUS_DEBOUNCE);
                }
                if self.is_monitoring_active() {
                    let _ = self.worker.req_tx.send(ProbeRequest::FocusChanged);
                }
            }
            TIMER_ID_MODE_PROBE_FAST | TIMER_ID_MODE_PROBE_LATE => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), timer_id);
                }
                if self.is_monitoring_active() {
                    let _ = self.worker.req_tx.send(ProbeRequest::ModeProbe);
                }
            }
            TIMER_ID_MOUSE_CHECK | TIMER_ID_A11Y_RETRY => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), timer_id);
                }
                if self.is_monitoring_active() {
                    let _ = self.worker.req_tx.send(ProbeRequest::FocusChanged);
                }
            }
            TIMER_ID_NAV_VERIFY => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_ID_NAV_VERIFY);
                }
                if self.is_monitoring_active() && !self.overlay.is_hidden() {
                    if self.is_active_badge_window_gone() {
                        self.dismiss_overlay_immediate();
                        self.state_machine.on_active_window_vanished();
                        self.sync_kvm_timer();
                    } else {
                        let _ = self.worker.req_tx.send(ProbeRequest::FocusChanged);
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_snapshot_ready(&mut self) {
        while let Ok(snap) = self.worker.snap_rx.try_recv() {
            if !self.is_monitoring_active() && snap.trigger != TriggerKind::Preview {
                continue;
            }
            let trigger = snap.trigger;
            let snap_fg_hwnd = snap.fg_hwnd;
            let snap_focus_hwnd = snap.focus_hwnd;
            if trigger != TriggerKind::CaretFollow {
                if (snap.is_editable || snap.is_fullscreen) && snap.focus_hwnd != 0 {
                    let hkl = query_keyboard_layout_hkl(HWND(snap.focus_hwnd as *mut c_void));
                    self.last_observed_focus_hkl = (hkl != 0).then_some((snap.focus_hwnd, hkl));
                } else {
                    self.last_observed_focus_hkl = None;
                }
            }
            if snap.retry_a11y_probe {
                unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER_ID_A11Y_RETRY, 180, None);
                }
            }
            let cursor_pos = query_live_cursor_pos();
            let action = self.state_machine.on_snapshot(
                snap,
                &self.cfg,
                self.last_mouse_click,
                cursor_pos,
            );
            self.sync_kvm_timer();
            if logger::is_enabled() {
                logger::log_event("action", &format!("{action:?}"));
            }
            match action {
                StateAction::ShowBadge {
                    status,
                    rect,
                    anchor_mode,
                    full_monitor_clamp,
                } => {
                    if trigger == TriggerKind::ModeProbe {
                        unsafe {
                            let _ = KillTimer(Some(self.hwnd), TIMER_ID_MODE_PROBE_LATE);
                        }
                    }
                    let is_mouse_anchor = anchor_mode == BadgeAnchorMode::Mouse;
                    self.overlay.show_at(
                        self.hwnd,
                        status,
                        rect,
                        &self.cfg,
                        full_monitor_clamp,
                        is_mouse_anchor,
                    );
                    if !self.overlay.is_hidden() && trigger != TriggerKind::Preview {
                        self.active_badge_fg_hwnd = snap_fg_hwnd;
                        ActiveWindowWatchGuard::watch_or_update(
                            &mut self.active_watch,
                            snap_fg_hwnd,
                            snap_focus_hwnd,
                        );
                    } else if self.overlay.is_hidden() {
                        self.stop_active_overlay_watch();
                    }
                    match anchor_mode {
                        BadgeAnchorMode::Caret => {
                            self.stop_mouse_follow();
                            self.caret_follow_started_at = Some(Instant::now());
                            self.caret_follow_last_input_tick = query_last_input_tick();
                            unsafe {
                                let _ = SetTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW, 85, None);
                            }
                        }
                        BadgeAnchorMode::Mouse => {
                            self.mouse_follow_active = true;
                            self.mouse_follow_full_monitor = full_monitor_clamp;
                            self.mouse_pacer.set_active(
                                true,
                                self.overlay.is_animating(),
                                cursor_pos,
                            );
                            unsafe {
                                let _ = KillTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW);
                                // Low-frequency liveness/touch-suppression check; movement and
                                // fade animation run locked to DWM VSync via `mouse_pacer`.
                                let _ = SetTimer(Some(self.hwnd), TIMER_ID_MOUSE_FOLLOW, 120, None);
                            }
                        }
                    }
                }
                StateAction::RelocateBadge {
                    rect,
                    full_monitor_clamp,
                } => {
                    self.overlay
                        .relocate_to(rect, &self.cfg, full_monitor_clamp);
                }
                StateAction::DeferPrompt => unsafe {
                    let _ = SetTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW, 75, None);
                },
                StateAction::FadeOutNormal => {
                    self.stop_mouse_follow();
                    self.overlay.fade_out_normal(self.hwnd);
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW);
                    }
                }
                StateAction::FadeOutFast => {
                    self.stop_mouse_follow();
                    self.overlay.fade_out_fast(self.hwnd);
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_ID_CARET_FOLLOW);
                    }
                }
                StateAction::HideImmediate => {
                    self.dismiss_overlay_immediate();
                }
                StateAction::None => {}
            }
        }
    }

    fn handle_command(&mut self, cmd: usize, effects: &mut DeferredWndEffects) {
        match cmd {
            tray::CMD_OPEN_SETTINGS => {
                tray::spawn_settings_subprocess();
            }
            tray::CMD_PREVIEW_BADGE => {
                if self.anticheat_stopped_by.is_none() {
                    let _ = self.worker.req_tx.send(ProbeRequest::Preview(None));
                }
            }
            tray::CMD_TOGGLE_ENABLED => {
                if self.anticheat_stopped_by.is_none() {
                    self.cfg.enabled = !self.cfg.enabled;
                    let _ = self.cfg.save_config_only();
                    self.sync_runtime_state(true, true, effects);
                }
            }
            tray::CMD_THEME_FLUENT => {
                self.cfg.apply_theme_preset(BadgeTheme::FluentCapsule);
                let _ = self.cfg.save_config_only();
                if self.anticheat_stopped_by.is_none() {
                    let _ = self.worker.req_tx.send(ProbeRequest::Preview(None));
                }
            }
            tray::CMD_THEME_MACOS => {
                self.cfg.apply_theme_preset(BadgeTheme::MacOsPill);
                let _ = self.cfg.save_config_only();
                if self.anticheat_stopped_by.is_none() {
                    let _ = self.worker.req_tx.send(ProbeRequest::Preview(None));
                }
            }
            tray::CMD_THEME_WIN8 => {
                self.cfg.apply_theme_preset(BadgeTheme::Win8Classic);
                let _ = self.cfg.save_config_only();
                if self.anticheat_stopped_by.is_none() {
                    let _ = self.worker.req_tx.send(ProbeRequest::Preview(None));
                }
            }
            tray::CMD_OPEN_CONFIG_DIR => {
                tray::open_config_location();
            }
            tray::CMD_EXIT => {
                self.shutdown_all();
            }
            _ => {}
        }
    }

    fn handle_power_broadcast(&mut self, event: usize, effects: &mut DeferredWndEffects) {
        match event {
            // PBT_APMSUSPEND (0x0004): pause timers and hide badge cleanly before sleep.
            0x0004 => {
                self.system_suspended = true;
                self.last_observed_focus_hkl = None;
                self.sync_runtime_state(false, false, effects);
            }
            // PBT_APMRESUMESUSPEND (0x0007) / PBT_APMRESUMEAUTOMATIC (0x0012):
            // Clear stale timers, reset input state, and refresh focus after waking from sleep.
            0x0007 | 0x0012 => {
                self.system_suspended = false;
                self.kill_probe_timers();
                self.raw_tracker.reset();
                self.caps_dirty.store(true, Ordering::Release);
                self.last_observed_focus_hkl = None;
                self.state_machine.reset();
                self.overlay.hide_immediate(self.hwnd);
                self.overlay.invalidate_theme_cache();
                self.sync_runtime_state(true, true, effects);
                if self.is_monitoring_active() {
                    let _ = self.worker.req_tx.send(ProbeRequest::FocusChanged);
                }
            }
            _ => {}
        }
    }
}

thread_local! {
    static DAEMON_CTX: RefCell<Option<DaemonContext>> = const { RefCell::new(None) };
}

fn notify_running_daemon_open_settings_with_retry() -> bool {
    for attempt in 0..10 {
        if notify_daemon_open_settings() {
            return true;
        }
        if attempt < 9 {
            thread::sleep(Duration::from_millis(50));
        }
    }
    false
}

fn exit_running_instances() {
    notify_daemon_exit();
    close_settings_window();
    // Wait briefly for both daemon and settings processes to flush cleanup and release file locks
    // (used by installer upgrades and uninstalls so no ghost tray icons or locked EXEs remain).
    for _ in 0..50 {
        if !is_single_instance_running(DAEMON_MUTEX_NAME)
            && !is_single_instance_running(SETTINGS_MUTEX_NAME)
        {
            break;
        }
        thread::sleep(Duration::from_millis(40));
    }
}

fn should_open_settings_on_first_run(
    is_first_run: bool,
    args: &[String],
    initial_anticheat_active: bool,
) -> bool {
    if !is_first_run || initial_anticheat_active {
        return false;
    }
    !args
        .iter()
        .any(|a| a == ARG_AUTOSTART || a == ARG_SILENT)
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    init_process_app_user_model_id();

    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == ARG_EXIT) {
        exit_running_instances();
        return;
    }
    if args.iter().any(|a| a == "--settings") {
        if !notify_daemon_open_settings() {
            tray::spawn_settings_subprocess();
        }
        return;
    }

    run_daemon(&args);
}

fn run_daemon(args: &[String]) {
    let _mutex_guard = match acquire_single_instance_mutex(DAEMON_MUTEX_NAME) {
        SingleInstanceLock::Acquired(g) => Some(g),
        SingleInstanceLock::AlreadyRunning => {
            // Wait briefly for a cold-starting daemon to finish creating its message window so
            // settings stays cleanly parented instead of launching as an orphan process.
            if !notify_running_daemon_open_settings_with_retry() {
                tray::spawn_settings_subprocess();
            }
            return;
        }
        SingleInstanceLock::Unavailable => None,
    };

    // Initialize debug logger AFTER acquiring single-instance lock so a duplicate launch never
    // truncates the live daemon's log file.
    logger::init_if_requested(args);

    // Detect first-ever launch BEFORE `AppConfig::load()` creates the default `config.toml`.
    let is_first_run = !AppConfig::config_path().exists();
    let cfg = AppConfig::load();
    if cfg.launch_at_startup {
        // Keep HKCU\Run pointing to the active executable path after upgrades or folder moves.
        sync_autostart(true);
    }
    let compiled_anticheat = CompiledAnticheatList::from_list(&cfg.anticheat_processes);
    let initial_ac = if cfg.enabled && cfg.is_anticheat_guard_enabled() {
        compiled_anticheat.detect_running()
    } else {
        None
    };
    if initial_ac.is_some() && cfg.exit_on_anticheat {
        return;
    }
    let open_settings_on_start =
        should_open_settings_on_first_run(is_first_run, args, initial_ac.is_some());

    let Ok(hinstance) = (unsafe { GetModuleHandleW(None) }) else {
        return;
    };

    let wc = WNDCLASSW {
        lpfnWndProc: Some(daemon_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: DAEMON_WINDOW_CLASS,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }

    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            DAEMON_WINDOW_CLASS,
            w!("InputTipRsDaemon"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
    }) else {
        return;
    };

    let Ok(overlay) = BadgeOverlay::new() else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    let worker_guard_cfg = Arc::new(RwLock::new(WorkerGuardConfig::from_app_config(&cfg)));
    let now_tick = unsafe { GetTickCount() };
    let caps_dirty = Arc::new(AtomicBool::new(true));
    let start_suspended = !cfg.enabled || initial_ac.is_some();
    let worker = spawn_caret_worker(
        hwnd,
        worker_guard_cfg.clone(),
        caps_dirty.clone(),
        start_suspended,
    );
    let mouse_pacer = MouseFollowPacer::spawn(hwnd);
    let tray = tray::TrayIcon::new(hwnd, cfg.enabled, initial_ac.as_deref());
    if !tray.is_added() {
        unsafe {
            let _ = SetTimer(Some(hwnd), TIMER_ID_TRAY_RETRY, 1500, None);
        }
    }

    let (hook_guard, raw_input_registered) = if !start_suspended {
        let hg = WinEventHookGuard::install(hwnd);
        let ri = register_raw_input(hwnd).is_ok();
        let _ = worker.req_tx.send(ProbeRequest::FocusChanged);
        (hg, ri)
    } else {
        (None, false)
    };

    let initial_title = format_daemon_window_title(cfg.enabled, initial_ac.as_deref());
    let mut ctx = DaemonContext {
        hwnd,
        cfg,
        compiled_anticheat,
        worker_guard_cfg,
        hook_guard,
        active_watch: None,
        active_badge_fg_hwnd: 0,
        raw_input_registered,
        raw_tracker: RawInputTracker::new(),
        last_raw_input_tick: now_tick,
        last_key_activity_tick: 0,
        caps_dirty,
        anticheat_stopped_by: initial_ac,
        anticheat_scan_in_flight: false,
        last_ac_scan: Instant::now(),
        anticheat_timer_ms: 0,
        kvm_timer_on: false,
        tray_retry_count: 0,
        system_suspended: false,
        last_observed_focus_hkl: None,
        last_kvm_precheck_tick: 0,
        last_window_title: initial_title.clone(),
        state_machine: Win8StateMachine::new(),
        overlay,
        worker,
        mouse_pacer,
        tray,
        last_mouse_click: None,
        mouse_follow_active: false,
        mouse_follow_full_monitor: false,
        caret_follow_started_at: None,
        caret_follow_last_input_tick: None,
        msg_reload: msg_reload_config(),
        msg_preview: msg_preview_badge(),
        msg_exit: msg_exit_daemon(),
        msg_open_settings: msg_open_settings(),
    };
    // Allow settings/daemon IPC messages across UIPI (required when built with INPUTTIP_UIACCESS=1).
    for ipc_msg in [
        ctx.msg_reload,
        ctx.msg_preview,
        ctx.msg_exit,
        ctx.msg_open_settings,
    ] {
        unsafe {
            let _ = ChangeWindowMessageFilterEx(hwnd, ipc_msg, MSGFLT_ALLOW, None);
        }
    }
    ctx.sync_anticheat_timer();
    set_window_title_raw(hwnd, &initial_title);

    DAEMON_CTX.with(|cell| {
        *cell.borrow_mut() = Some(ctx);
    });

    if open_settings_on_start {
        tray::spawn_settings_subprocess();
    }

    let mut msg = MSG::default();
    // Strictly check `> 0` so a Win32 `-1` error never triggers a 100% CPU infinite loop.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    DAEMON_CTX.with(|cell| {
        if let Some(ctx) = cell.borrow_mut().take() {
            let DaemonContext {
                hwnd: daemon_hwnd,
                hook_guard,
                active_watch,
                raw_input_registered,
                overlay,
                worker,
                mouse_pacer,
                tray,
                ..
            } = ctx;
            drop(active_watch);
            drop(hook_guard);
            if raw_input_registered {
                let _ = unregister_raw_input();
            }
            drop(overlay);
            drop(tray);
            mouse_pacer.shutdown_and_join();
            worker.shutdown_and_join();
            unsafe {
                let _ = DestroyWindow(daemon_hwnd);
            }
        }
    });
}

fn set_window_title_raw(hwnd: HWND, title: &str) {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
    }
}

fn flush_deferred_effects(hwnd: HWND, effects: DeferredWndEffects) {
    if let Some(title) = effects.window_title {
        set_window_title_raw(hwnd, &title);
    }
    if let Some((force_add, enabled, ac_hit)) = effects.tray_update {
        let added = DAEMON_CTX.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return true;
            };
            let Some(ctx) = borrow.as_mut() else {
                return true;
            };
            ctx.tray.add_or_update(force_add, enabled, ac_hit.as_deref())
        });
        if added {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ID_TRAY_RETRY);
            }
        }
    }
    if let Some((cfg, ac_hit)) = effects.tray_menu {
        tray::show_tray_context_menu(hwnd, &cfg, ac_hit.as_deref());
    }
}

unsafe extern "system" fn daemon_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let mut effects = DeferredWndEffects::default();

    let handled = DAEMON_CTX.with(|cell| -> Option<LRESULT> {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return None;
        };
        let ctx = borrow.as_mut()?;

        if msg == ctx.msg_reload {
            ctx.handle_reload_config(&mut effects);
            return Some(LRESULT(0));
        }

        if msg == ctx.msg_exit {
            ctx.shutdown_all();
            return Some(LRESULT(0));
        }

        if msg == ctx.msg_open_settings {
            tray::spawn_settings_subprocess();
            return Some(LRESULT(0));
        }

        if msg == ctx.msg_preview {
            if ctx.anticheat_stopped_by.is_none() {
                let forced = match wparam.0 {
                    1 => Some(InputStatus::ChineseNative),
                    2 => Some(InputStatus::ChineseAscii),
                    3 => Some(InputStatus::ComboCapsLock),
                    4 => Some(InputStatus::EnglishLayout),
                    5 => Some(InputStatus::CapsLock),
                    6 => Some(InputStatus::JapaneseHiragana),
                    7 => Some(InputStatus::KoreanHangul),
                    _ => None,
                };
                let _ = ctx.worker.req_tx.send(ProbeRequest::Preview(forced));
            }
            return Some(LRESULT(0));
        }

        if msg == ctx.tray.msg_taskbar_created && ctx.tray.msg_taskbar_created != 0 {
            effects.tray_update = Some((true, ctx.cfg.enabled, ctx.anticheat_stopped_by.clone()));
            return Some(LRESULT(0));
        }

        match msg {
            WM_APP_WIN_FOCUS_EVENT => {
                ctx.handle_focus_event(wparam.0, &mut effects);
                Some(LRESULT(0))
            }
            WM_APP_OVERLAY_WATCH => {
                ctx.handle_overlay_watch_event(wparam.0);
                Some(LRESULT(0))
            }
            WM_APP_ANTICHEAT_RESULT => {
                ctx.handle_anticheat_results(&mut effects);
                Some(LRESULT(0))
            }
            WM_APP_MOUSE_VSYNC => {
                ctx.handle_mouse_vsync();
                Some(LRESULT(0))
            }
            WM_INPUT => {
                ctx.handle_raw_input(lparam);
                None // Let DefWindowProcW clean up WM_INPUT
            }
            WM_TIMER => {
                ctx.handle_timer(wparam.0, &mut effects);
                Some(LRESULT(0))
            }
            WM_APP_SNAPSHOT_READY => {
                ctx.handle_snapshot_ready();
                Some(LRESULT(0))
            }
            tray::WM_APP_TRAY_ICON => {
                let event = (lparam.0 & 0xFFFF) as u32;
                if event == WM_LBUTTONUP {
                    tray::spawn_settings_subprocess();
                } else if event == WM_RBUTTONUP {
                    effects.tray_menu =
                        Some((ctx.cfg.clone(), ctx.anticheat_stopped_by.clone()));
                }
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                ctx.handle_command(wparam.0 & 0xFFFF, &mut effects);
                Some(LRESULT(0))
            }
            WM_DISPLAYCHANGE => {
                ctx.kill_probe_timers();
                ctx.state_machine.reset();
                ctx.last_observed_focus_hkl = None;
                ctx.dismiss_overlay_immediate();
                ctx.overlay.invalidate_theme_cache();
                Some(LRESULT(0))
            }
            WM_SETTINGCHANGE => {
                ctx.overlay.invalidate_theme_cache();
                Some(LRESULT(0))
            }
            WM_POWERBROADCAST => {
                ctx.handle_power_broadcast(wparam.0, &mut effects);
                Some(LRESULT(1))
            }
            WM_ENDSESSION => {
                if wparam.0 != 0 {
                    ctx.shutdown_all();
                }
                Some(LRESULT(0))
            }
            WM_DESTROY => unsafe {
                PostQuitMessage(0);
                Some(LRESULT(0))
            },
            _ => None,
        }
    });

    flush_deferred_effects(hwnd, effects);

    if let Some(res) = handled {
        res
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}
