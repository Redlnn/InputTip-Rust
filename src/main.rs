#![cfg_attr(not(test), windows_subsystem = "windows")]

mod caret;
mod hooks;
mod overlay;

use caret::{
    CaretWorkerHandle, ProbeRequest, WM_APP_SNAPSHOT_READY, WorkerGuardConfig, spawn_caret_worker,
};
use hooks::{
    RawInputAction, RawInputTracker, WM_APP_WIN_FOCUS_EVENT, WinEventHookGuard,
    register_raw_input, unregister_raw_input,
};
use input_tip::config::{
    AppConfig, BadgeTheme, DAEMON_MUTEX_NAME, DAEMON_WINDOW_CLASS, SingleInstanceLock,
    acquire_single_instance_mutex, close_settings_window, format_daemon_window_title,
    init_process_app_user_model_id, msg_exit_daemon, msg_open_settings, msg_preview_badge,
    msg_reload_config, notify_daemon_open_settings,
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
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EVENT_SYSTEM_FOREGROUND, GetCursorPos, GetMessageW, KillTimer, MSG, MSGFLT_ALLOW,
    PostQuitMessage, RegisterClassW, SetTimer, SetWindowTextW, TranslateMessage, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_COMMAND, WM_DESTROY, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_INPUT, WM_LBUTTONUP,
    WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

const TIMER_ID_FOCUS_DEBOUNCE: usize = 0x3001;
const TIMER_ID_MODE_PROBE_FAST: usize = 0x3002;
const TIMER_ID_MODE_PROBE_LATE: usize = 0x3003;
const TIMER_ID_MOUSE_CHECK: usize = 0x3004;
const TIMER_ID_MODE_PROBE_FINAL: usize = 0x3005;
const TIMER_ID_ANTICHEAT_CHECK: usize = 0x3006;
const TIMER_ID_KVM_MODE_SYNC: usize = 0x3007;
const TIMER_ID_CARET_FOLLOW: usize = 0x3008;
const TIMER_ID_A11Y_RETRY: usize = 0x3009;
const TIMER_ID_MOUSE_FOLLOW: usize = 0x300A;

fn query_raw_cursor_pos() -> Option<(i32, i32)> {
    unsafe {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt).is_ok().then_some((pt.x, pt.y))
    }
}

fn query_live_cursor_pos() -> Option<(i32, i32)> {
    if guard::is_cursor_suppressed_by_touch() {
        return None;
    }
    query_raw_cursor_pos()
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

struct DaemonContext {
    hwnd: HWND,
    cfg: AppConfig,
    compiled_anticheat: CompiledAnticheatList,
    worker_guard_cfg: Arc<RwLock<WorkerGuardConfig>>,
    hook_guard: Option<WinEventHookGuard>,
    raw_input_registered: bool,
    raw_tracker: RawInputTracker,
    last_raw_input_tick: Arc<AtomicU32>,
    last_key_activity_tick: Arc<AtomicU32>,
    caps_dirty: Arc<AtomicBool>,
    anticheat_stopped_by: Option<String>,
    last_ac_scan: Instant,
    anticheat_timer_ms: u32,
    kvm_timer_on: bool,
    last_observed_focus_hkl: Option<(isize, usize)>,
    last_kvm_precheck_tick: u32,
    last_window_title: String,
    state_machine: Win8StateMachine,
    overlay: BadgeOverlay,
    worker: CaretWorkerHandle,
    tray: tray::TrayIcon,
    last_mouse_click: Option<(i32, i32, Instant)>,
    mouse_follow_active: bool,
    mouse_follow_full_monitor: bool,
    last_follow_cursor: Option<(i32, i32)>,
    caret_follow_started_at: Option<Instant>,
    caret_follow_last_input_tick: Option<u32>,
    msg_reload: u32,
    msg_preview: u32,
    msg_exit: u32,
    msg_open_settings: u32,
}

impl DaemonContext {
    fn is_monitoring_active(&self) -> bool {
        self.cfg.enabled && self.anticheat_stopped_by.is_none()
    }

    fn stop_mouse_follow(&mut self) {
        self.mouse_follow_active = false;
        self.last_follow_cursor = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_ID_MOUSE_FOLLOW);
        }
    }

    fn kill_probe_timers(&mut self) {
        self.stop_mouse_follow();
        self.caret_follow_started_at = None;
        self.caret_follow_last_input_tick = None;
        unsafe {
            for tid in [
                TIMER_ID_FOCUS_DEBOUNCE,
                TIMER_ID_MODE_PROBE_FAST,
                TIMER_ID_MODE_PROBE_LATE,
                TIMER_ID_MODE_PROBE_FINAL,
                TIMER_ID_MOUSE_CHECK,
                TIMER_ID_CARET_FOLLOW,
                TIMER_ID_A11Y_RETRY,
            ] {
                let _ = KillTimer(Some(self.hwnd), tid);
            }
        }
    }

    fn sync_anticheat_timer(&mut self) {
        let want_ms =
            if self.cfg.enabled && self.cfg.stop_on_anticheat && !self.compiled_anticheat.is_empty()
            {
                // Foreground switches already trigger immediate scans while monitoring is active;
                // use a slower 6s fallback when active and 2.5s while auto-paused (hooks unloaded).
                if self.anticheat_stopped_by.is_some() {
                    2500
                } else {
                    6000
                }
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
                let _ = SetTimer(Some(self.hwnd), TIMER_ID_KVM_MODE_SYNC, 500, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_KVM_MODE_SYNC);
            }
        }
        self.kvm_timer_on = want;
    }

    fn update_window_title_if_changed(&mut self) {
        let title =
            format_daemon_window_title(self.cfg.enabled, self.anticheat_stopped_by.as_deref());
        if self.last_window_title == title {
            return;
        }
        self.last_window_title = title.clone();
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        }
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
        }
        self.overlay.hide_immediate(self.hwnd);
        self.worker.detach_hwnd();
        let _ = self.worker.req_tx.send(ProbeRequest::Shutdown);
        close_settings_window();
        unsafe {
            PostQuitMessage(0);
        }
    }

    /// Scans running processes/drivers for anti-cheats (throttled unless `force_ac_scan` is true),
    /// unloads or restores all hooks/RawInput/UIA handlers accordingly, and returns `true`
    /// if the daemon should terminate immediately (`exit_on_anticheat`).
    fn sync_runtime_hooks_and_anticheat(&mut self, force_ac_scan: bool) -> bool {
        if self.cfg.enabled && self.cfg.stop_on_anticheat {
            if force_ac_scan || self.last_ac_scan.elapsed() >= Duration::from_millis(800) {
                self.last_ac_scan = Instant::now();
                let prev = self.anticheat_stopped_by.clone();
                self.anticheat_stopped_by = self.compiled_anticheat.detect_running();

                if self.anticheat_stopped_by != prev && logger::is_enabled() {
                    logger::log_event(
                        "anticheat",
                        &format!("state changed: {:?} -> {:?}", prev, self.anticheat_stopped_by),
                    );
                }

                if self.anticheat_stopped_by.is_some() && self.cfg.exit_on_anticheat {
                    self.shutdown_all();
                    return true;
                }
            }
        } else {
            self.anticheat_stopped_by = None;
        }

        if self.is_monitoring_active() {
            let mut newly_resumed = false;
            if self.hook_guard.is_none() {
                self.hook_guard = Some(WinEventHookGuard::install(self.hwnd));
                newly_resumed = true;
            }
            if !self.raw_input_registered {
                if register_raw_input(self.hwnd).is_ok() {
                    self.raw_input_registered = true;
                }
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
            self.overlay.hide_immediate(self.hwnd);
        }

        self.sync_anticheat_timer();
        self.sync_kvm_timer();
        self.update_window_title_if_changed();
        self.tray.add_or_update(
            false,
            self.cfg.enabled,
            self.anticheat_stopped_by.as_deref(),
        );
        false
    }
}

thread_local! {
    static DAEMON_CTX: RefCell<Option<DaemonContext>> = const { RefCell::new(None) };
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    init_process_app_user_model_id();

    let args: Vec<String> = env::args().collect();
    logger::init_if_requested(&args);
    if args.iter().any(|a| a == "--settings") {
        if !notify_daemon_open_settings() {
            tray::spawn_settings_subprocess();
        }
        return;
    }

    run_daemon();
}

fn run_daemon() {
    let _mutex_guard = match acquire_single_instance_mutex(DAEMON_MUTEX_NAME) {
        SingleInstanceLock::Acquired(g) => Some(g),
        SingleInstanceLock::AlreadyRunning => {
            // Daemon is already running in tray: ask the live daemon to focus/spawn settings
            // so the settings UI stays parented to the running daemon instead of becoming an orphan.
            if !notify_daemon_open_settings() {
                tray::spawn_settings_subprocess();
            }
            return;
        }
        SingleInstanceLock::Unavailable => None,
    };

    unsafe {
        let cfg = AppConfig::load();
        let compiled_anticheat = CompiledAnticheatList::from_list(&cfg.anticheat_processes);
        let initial_ac = if cfg.enabled && cfg.stop_on_anticheat {
            compiled_anticheat.detect_running()
        } else {
            None
        };
        if initial_ac.is_some() && cfg.exit_on_anticheat {
            return;
        }

        let Ok(hinstance) = GetModuleHandleW(None) else {
            return;
        };

        let wc = WNDCLASSW {
            lpfnWndProc: Some(daemon_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: DAEMON_WINDOW_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let Ok(hwnd) = CreateWindowExW(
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
        ) else {
            return;
        };

        let Ok(overlay) = BadgeOverlay::new() else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let worker_guard_cfg = Arc::new(RwLock::new(WorkerGuardConfig::from_app_config(&cfg)));
        let now_tick = GetTickCount();
        let last_raw_input_tick = Arc::new(AtomicU32::new(now_tick));
        let last_key_activity_tick = Arc::new(AtomicU32::new(0));
        let caps_dirty = Arc::new(AtomicBool::new(true));
        let start_suspended = !cfg.enabled || initial_ac.is_some();
        let worker = spawn_caret_worker(
            hwnd,
            worker_guard_cfg.clone(),
            last_raw_input_tick.clone(),
            last_key_activity_tick.clone(),
            caps_dirty.clone(),
            start_suspended,
        );
        let tray = tray::TrayIcon::new(hwnd, cfg.enabled, initial_ac.as_deref());

        let (hook_guard, raw_input_registered) = if !start_suspended {
            let hg = Some(WinEventHookGuard::install(hwnd));
            let ri = register_raw_input(hwnd).is_ok();
            let _ = worker.req_tx.send(ProbeRequest::FocusChanged);
            (hg, ri)
        } else {
            (None, false)
        };

        let mut ctx = DaemonContext {
            hwnd,
            cfg,
            compiled_anticheat,
            worker_guard_cfg,
            hook_guard,
            raw_input_registered,
            raw_tracker: RawInputTracker::new(),
            last_raw_input_tick,
            last_key_activity_tick,
            caps_dirty,
            anticheat_stopped_by: initial_ac,
            last_ac_scan: Instant::now(),
            anticheat_timer_ms: 0,
            kvm_timer_on: false,
            last_observed_focus_hkl: None,
            last_kvm_precheck_tick: 0,
            last_window_title: String::new(),
            state_machine: Win8StateMachine::new(),
            overlay,
            worker,
            tray,
            last_mouse_click: None,
            mouse_follow_active: false,
            mouse_follow_full_monitor: false,
            last_follow_cursor: None,
            caret_follow_started_at: None,
            caret_follow_last_input_tick: None,
            msg_reload: msg_reload_config(),
            msg_preview: msg_preview_badge(),
            msg_exit: msg_exit_daemon(),
            msg_open_settings: msg_open_settings(),
        };
        // Allow all settings/daemon IPC messages across UIPI (required when built with INPUTTIP_UIACCESS=1)
        for ipc_msg in [
            ctx.msg_reload,
            ctx.msg_preview,
            ctx.msg_exit,
            ctx.msg_open_settings,
        ] {
            let _ = ChangeWindowMessageFilterEx(hwnd, ipc_msg, MSGFLT_ALLOW, None);
        }
        ctx.sync_anticheat_timer();
        ctx.update_window_title_if_changed();

        DAEMON_CTX.with(|cell| {
            *cell.borrow_mut() = Some(ctx);
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        DAEMON_CTX.with(|cell| {
            if let Some(ctx) = cell.borrow_mut().take() {
                let DaemonContext {
                    hwnd: daemon_hwnd,
                    hook_guard,
                    raw_input_registered,
                    overlay,
                    worker,
                    tray,
                    ..
                } = ctx;
                drop(hook_guard);
                if raw_input_registered {
                    let _ = unregister_raw_input();
                }
                drop(overlay);
                drop(tray);
                worker.shutdown_and_join();
                let _ = DestroyWindow(daemon_hwnd);
            }
        });
    }
}

unsafe extern "system" fn daemon_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let mut show_tray_menu_info: Option<(AppConfig, Option<String>)> = None;

    let handled = DAEMON_CTX.with(|cell| -> Option<LRESULT> {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return None;
        };
        let ctx = borrow.as_mut()?;

        if msg == ctx.msg_reload {
            ctx.cfg = AppConfig::load();
            ctx.compiled_anticheat =
                CompiledAnticheatList::from_list(&ctx.cfg.anticheat_processes);
            if let Ok(mut wg) = ctx.worker_guard_cfg.write() {
                *wg = WorkerGuardConfig::from_app_config(&ctx.cfg);
            }
            let _ = ctx.sync_runtime_hooks_and_anticheat(true);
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
            return Some(LRESULT(0));
        }

        if msg == ctx.tray.msg_taskbar_created && ctx.tray.msg_taskbar_created != 0 {
            ctx.tray.add_or_update(
                true,
                ctx.cfg.enabled,
                ctx.anticheat_stopped_by.as_deref(),
            );
            return Some(LRESULT(0));
        }

        match msg {
            WM_APP_WIN_FOCUS_EVENT => {
                if wparam.0 == EVENT_SYSTEM_FOREGROUND as usize
                    && ctx.sync_runtime_hooks_and_anticheat(false)
                {
                    return Some(LRESULT(0));
                }
                if ctx.is_monitoring_active() {
                    unsafe {
                        let _ = SetTimer(Some(ctx.hwnd), TIMER_ID_FOCUS_DEBOUNCE, 16, None);
                    }
                }
                Some(LRESULT(0))
            }
            WM_INPUT => {
                if ctx.is_monitoring_active() {
                    let decoded = ctx.raw_tracker.decode_raw_input(lparam, &ctx.caps_dirty);
                    if decoded.is_input {
                        let tick = unsafe { GetTickCount() };
                        ctx.last_raw_input_tick.store(tick, Ordering::Relaxed);
                        if decoded.is_keyboard {
                            ctx.last_key_activity_tick.store(tick, Ordering::Relaxed);
                        }
                    }
                    match decoded.action {
                        RawInputAction::TypingKey => {
                            if matches!(
                                ctx.state_machine.on_typing_key(&ctx.cfg),
                                StateAction::FadeOutFast
                            ) {
                                ctx.overlay.fade_out_fast(ctx.hwnd);
                                unsafe {
                                    let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_CARET_FOLLOW);
                                }
                            }
                        }
                        RawInputAction::ModeSwitchTrigger => unsafe {
                            let _ = SetTimer(Some(ctx.hwnd), TIMER_ID_MODE_PROBE_FAST, 24, None);
                            let _ = SetTimer(Some(ctx.hwnd), TIMER_ID_MODE_PROBE_LATE, 95, None);
                            let _ = SetTimer(Some(ctx.hwnd), TIMER_ID_MODE_PROBE_FINAL, 190, None);
                        },
                        RawInputAction::FocusFollowUp => unsafe {
                            let _ = SetTimer(Some(ctx.hwnd), TIMER_ID_FOCUS_DEBOUNCE, 35, None);
                        },
                        RawInputAction::MouseLeftUp(x, y) => unsafe {
                            ctx.last_mouse_click = Some((x, y, Instant::now()));
                            let _ = SetTimer(Some(ctx.hwnd), TIMER_ID_MOUSE_CHECK, 55, None);
                        },
                        RawInputAction::None => {}
                    }
                }
                None // Let DefWindowProcW clean up WM_INPUT
            }
            WM_TIMER => {
                let timer_id = wparam.0;
                match timer_id {
                    TIMER_ID_ANIM => {
                        ctx.overlay.on_anim_tick(ctx.hwnd);
                    }
                    TIMER_ID_HOLD => {
                        ctx.overlay.on_hold_timeout(ctx.hwnd);
                    }
                    TIMER_ID_ANTICHEAT_CHECK => {
                        let _ = ctx.sync_runtime_hooks_and_anticheat(true);
                    }
                    TIMER_ID_KVM_MODE_SYNC => {
                        if ctx.is_monitoring_active()
                            && ctx.cfg.show_on_mode_change
                            && ctx.state_machine.is_active_editable()
                        {
                            // Pre-filter on the daemon thread with pure read-only kernel queries so
                            // the MTA worker thread stays 100% asleep on idle 500ms ticks.
                            let hkl_changed = if let Some((prev_hwnd_raw, prev_hkl)) =
                                ctx.last_observed_focus_hkl
                            {
                                let cur_hkl = query_keyboard_layout_hkl(HWND(
                                    prev_hwnd_raw as *mut std::ffi::c_void,
                                ));
                                cur_hkl != 0 && cur_hkl != prev_hkl
                            } else {
                                false
                            };
                            let kvm_settled = if !hkl_changed {
                                let now_tick = unsafe { GetTickCount() };
                                let key_tick = ctx.last_key_activity_tick.load(Ordering::Relaxed);
                                if key_tick != 0 && now_tick.wrapping_sub(key_tick) < 1000 {
                                    false
                                } else if let Some(lii_tick) = query_last_input_tick() {
                                    let raw_tick =
                                        ctx.last_raw_input_tick.load(Ordering::Relaxed);
                                    let synth_ahead_ms = lii_tick.wrapping_sub(raw_tick) as i32;
                                    let idle_ms = now_tick.wrapping_sub(lii_tick);
                                    if synth_ahead_ms > 80
                                        && lii_tick != ctx.last_kvm_precheck_tick
                                        && idle_ms >= 200
                                    {
                                        ctx.last_kvm_precheck_tick = lii_tick;
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            } else {
                                false
                            };

                            if hkl_changed || kvm_settled {
                                let _ = ctx.worker.req_tx.send(ProbeRequest::LightweightModeSync);
                            }
                        } else {
                            ctx.sync_kvm_timer();
                        }
                    }
                    TIMER_ID_CARET_FOLLOW => unsafe {
                        if !ctx.is_monitoring_active() {
                            ctx.caret_follow_started_at = None;
                            let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_CARET_FOLLOW);
                        } else if ctx.state_machine.is_awaiting_terminal_prompt() {
                            let _ = ctx.worker.req_tx.send(ProbeRequest::FocusChanged);
                        } else if ctx.overlay.is_active_for_follow()
                            && ctx.state_machine.is_active_editable()
                        {
                            // Poll freely during the initial 260ms settle window (catches async
                            // layout shifts right after focus); thereafter only re-probe when
                            // keyboard/mouse/wheel/KVM input actually occurred.
                            let in_settle_window = ctx
                                .caret_follow_started_at
                                .is_none_or(|ts| ts.elapsed() < Duration::from_millis(260));
                            let cur_input = query_last_input_tick();
                            let input_moved = match (cur_input, ctx.caret_follow_last_input_tick) {
                                (Some(cur), Some(prev)) => cur != prev,
                                _ => true,
                            };
                            if in_settle_window || input_moved {
                                ctx.caret_follow_last_input_tick = cur_input;
                                let _ = ctx.worker.req_tx.send(ProbeRequest::CaretFollow);
                            }
                        } else {
                            ctx.caret_follow_started_at = None;
                            let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_CARET_FOLLOW);
                        }
                    },
                    TIMER_ID_MOUSE_FOLLOW => {
                        if !ctx.is_monitoring_active()
                            || !ctx.mouse_follow_active
                            || ctx.overlay.is_hidden()
                        {
                            ctx.stop_mouse_follow();
                        } else if guard::is_cursor_suppressed_by_touch() {
                            // Touch/pen hid the mouse pointer: pause mouse-anchored badge cleanly.
                            ctx.stop_mouse_follow();
                            ctx.overlay.fade_out_fast(ctx.hwnd);
                        } else if let Some((mx, my)) = query_raw_cursor_pos()
                            && ctx.last_follow_cursor != Some((mx, my))
                        {
                            ctx.last_follow_cursor = Some((mx, my));
                            ctx.overlay.relocate_to(
                                mouse_anchor_rect(mx, my),
                                &ctx.cfg,
                                ctx.mouse_follow_full_monitor,
                            );
                        }
                    }
                    TIMER_ID_FOCUS_DEBOUNCE => unsafe {
                        let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_FOCUS_DEBOUNCE);
                        if ctx.is_monitoring_active() {
                            let _ = ctx.worker.req_tx.send(ProbeRequest::FocusChanged);
                        }
                    },
                    TIMER_ID_MODE_PROBE_FAST => unsafe {
                        let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_MODE_PROBE_FAST);
                        if ctx.is_monitoring_active() {
                            let _ = ctx.worker.req_tx.send(ProbeRequest::ModeProbe);
                        }
                    },
                    TIMER_ID_MODE_PROBE_LATE => unsafe {
                        let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_MODE_PROBE_LATE);
                        if ctx.is_monitoring_active() {
                            let _ = ctx.worker.req_tx.send(ProbeRequest::ModeProbe);
                        }
                    },
                    TIMER_ID_MODE_PROBE_FINAL => unsafe {
                        let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_MODE_PROBE_FINAL);
                        if ctx.is_monitoring_active() {
                            let _ = ctx.worker.req_tx.send(ProbeRequest::ModeProbe);
                        }
                    },
                    TIMER_ID_MOUSE_CHECK => unsafe {
                        let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_MOUSE_CHECK);
                        if ctx.is_monitoring_active() {
                            let _ = ctx.worker.req_tx.send(ProbeRequest::FocusChanged);
                        }
                    },
                    TIMER_ID_A11Y_RETRY => unsafe {
                        let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_A11Y_RETRY);
                        if ctx.is_monitoring_active() {
                            let _ = ctx.worker.req_tx.send(ProbeRequest::FocusChanged);
                        }
                    },
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_APP_SNAPSHOT_READY => {
                while let Ok(snap) = ctx.worker.snap_rx.try_recv() {
                    if !ctx.is_monitoring_active() && snap.trigger != TriggerKind::Preview {
                        continue;
                    }
                    let trigger = snap.trigger;
                    if trigger != TriggerKind::CaretFollow {
                        if (snap.is_editable || snap.is_fullscreen) && snap.focus_hwnd != 0 {
                            let hkl = query_keyboard_layout_hkl(HWND(
                                snap.focus_hwnd as *mut std::ffi::c_void,
                            ));
                            ctx.last_observed_focus_hkl = Some((snap.focus_hwnd, hkl));
                        } else {
                            ctx.last_observed_focus_hkl = None;
                        }
                    }
                    if snap.retry_a11y_probe {
                        unsafe {
                            let _ = SetTimer(Some(ctx.hwnd), TIMER_ID_A11Y_RETRY, 180, None);
                        }
                    }
                    let cursor_pos = query_live_cursor_pos();
                    let action = ctx.state_machine.on_snapshot(
                        snap,
                        &ctx.cfg,
                        ctx.last_mouse_click,
                        cursor_pos,
                    );
                    ctx.sync_kvm_timer();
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
                                // Short-circuit redundant 95ms/190ms follow-up mode probes once matched!
                                unsafe {
                                    let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_MODE_PROBE_LATE);
                                    let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_MODE_PROBE_FINAL);
                                }
                            }
                            ctx.overlay
                                .show_at(ctx.hwnd, status, rect, &ctx.cfg, full_monitor_clamp);
                            unsafe {
                                match anchor_mode {
                                    BadgeAnchorMode::Caret => {
                                        ctx.stop_mouse_follow();
                                        ctx.caret_follow_started_at = Some(Instant::now());
                                        ctx.caret_follow_last_input_tick = query_last_input_tick();
                                        let _ = SetTimer(
                                            Some(ctx.hwnd),
                                            TIMER_ID_CARET_FOLLOW,
                                            85,
                                            None,
                                        );
                                    }
                                    BadgeAnchorMode::Mouse => {
                                        ctx.mouse_follow_active = true;
                                        ctx.mouse_follow_full_monitor = full_monitor_clamp;
                                        ctx.last_follow_cursor = cursor_pos;
                                        let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_CARET_FOLLOW);
                                        let _ = SetTimer(
                                            Some(ctx.hwnd),
                                            TIMER_ID_MOUSE_FOLLOW,
                                            16,
                                            None,
                                        );
                                    }
                                }
                            }
                        }
                        StateAction::RelocateBadge { rect } => {
                            ctx.overlay.relocate_to(rect, &ctx.cfg, false);
                        }
                        StateAction::DeferPrompt => unsafe {
                            let _ = SetTimer(Some(ctx.hwnd), TIMER_ID_CARET_FOLLOW, 75, None);
                        },
                        StateAction::FadeOutNormal => {
                            ctx.overlay.fade_out_normal(ctx.hwnd);
                            unsafe {
                                let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_CARET_FOLLOW);
                            }
                        }
                        StateAction::FadeOutFast => {
                            ctx.overlay.fade_out_fast(ctx.hwnd);
                            unsafe {
                                let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_CARET_FOLLOW);
                            }
                        }
                        StateAction::HideImmediate => {
                            ctx.overlay.hide_immediate(ctx.hwnd);
                            ctx.stop_mouse_follow();
                            unsafe {
                                let _ = KillTimer(Some(ctx.hwnd), TIMER_ID_CARET_FOLLOW);
                            }
                        }
                        StateAction::None => {}
                    }
                }
                Some(LRESULT(0))
            }
            tray::WM_APP_TRAY_ICON => {
                let event = (lparam.0 & 0xFFFF) as u32;
                if event == WM_LBUTTONUP {
                    tray::spawn_settings_subprocess();
                } else if event == WM_RBUTTONUP {
                    show_tray_menu_info =
                        Some((ctx.cfg.clone(), ctx.anticheat_stopped_by.clone()));
                }
                Some(LRESULT(0))
            }
            WM_COMMAND => {
                let cmd = wparam.0 & 0xFFFF;
                match cmd {
                    tray::CMD_OPEN_SETTINGS => {
                        tray::spawn_settings_subprocess();
                    }
                    tray::CMD_PREVIEW_BADGE => {
                        let _ = ctx.worker.req_tx.send(ProbeRequest::Preview(None));
                    }
                    tray::CMD_TOGGLE_ENABLED => {
                        // Guard against manual toggle while anti-cheat auto-pause is active
                        if ctx.anticheat_stopped_by.is_none() {
                            ctx.cfg.enabled = !ctx.cfg.enabled;
                            let _ = ctx.cfg.save_config_only();
                            let _ = ctx.sync_runtime_hooks_and_anticheat(true);
                        }
                    }
                    tray::CMD_THEME_FLUENT => {
                        ctx.cfg.apply_theme_preset(BadgeTheme::FluentCapsule);
                        let _ = ctx.cfg.save_config_only();
                        let _ = ctx.worker.req_tx.send(ProbeRequest::Preview(None));
                    }
                    tray::CMD_THEME_MACOS => {
                        ctx.cfg.apply_theme_preset(BadgeTheme::MacOsPill);
                        let _ = ctx.cfg.save_config_only();
                        let _ = ctx.worker.req_tx.send(ProbeRequest::Preview(None));
                    }
                    tray::CMD_THEME_WIN8 => {
                        ctx.cfg.apply_theme_preset(BadgeTheme::Win8Classic);
                        let _ = ctx.cfg.save_config_only();
                        let _ = ctx.worker.req_tx.send(ProbeRequest::Preview(None));
                    }
                    tray::CMD_OPEN_CONFIG_DIR => {
                        tray::open_config_location();
                    }
                    tray::CMD_EXIT => {
                        ctx.shutdown_all();
                    }
                    _ => {}
                }
                Some(LRESULT(0))
            }
            WM_DISPLAYCHANGE => {
                // Monitor layout or DPI scaling changed: hide stale badge & clear cached coordinates.
                ctx.kill_probe_timers();
                ctx.state_machine.reset();
                ctx.overlay.hide_immediate(ctx.hwnd);
                ctx.overlay.invalidate_theme_cache();
                Some(LRESULT(0))
            }
            WM_SETTINGCHANGE => {
                ctx.overlay.invalidate_theme_cache();
                Some(LRESULT(0))
            }
            WM_POWERBROADCAST => {
                // PBT_APMRESUMESUSPEND (0x0007) / PBT_APMRESUMEAUTOMATIC (0x0012):
                // Clear stale timers, reset input state, and refresh focus after waking from sleep.
                if matches!(wparam.0, 0x0007 | 0x0012) {
                    ctx.kill_probe_timers();
                    ctx.raw_tracker.reset();
                    ctx.caps_dirty.store(true, Ordering::Release);
                    ctx.state_machine.reset();
                    ctx.overlay.hide_immediate(ctx.hwnd);
                    ctx.overlay.invalidate_theme_cache();
                    let _ = ctx.sync_runtime_hooks_and_anticheat(true);
                    if ctx.is_monitoring_active() {
                        let _ = ctx.worker.req_tx.send(ProbeRequest::FocusChanged);
                    }
                }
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

    if let Some((cfg, ac_hit)) = show_tray_menu_info {
        tray::show_tray_context_menu(hwnd, &cfg, ac_hit.as_deref());
        return LRESULT(0);
    }

    if let Some(res) = handled {
        res
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}
