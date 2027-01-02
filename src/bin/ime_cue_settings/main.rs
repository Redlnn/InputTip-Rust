#![cfg_attr(not(test), windows_subsystem = "windows")]

mod pages;
mod theme;
mod widgets;

use ime_cue::config::{
    APP_USER_MODEL_ID, ARG_FROM_DAEMON, AppConfig, DaemonRuntimeState, SETTINGS_MUTEX_NAME,
    SETTINGS_WINDOW_TITLE, SingleInstanceLock, acquire_single_instance_mutex,
    find_current_process_settings_window, find_daemon_window, focus_existing_settings_window,
    focus_existing_settings_window_with_retry, init_process_app_user_model_id, notify_daemon_exit,
    notify_daemon_open_settings,
};
use ime_cue::ime::ImeRuleConfig;
use nsh_core::{
    desktop::{
        Backdrop, TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes,
        WindowPosition,
    },
    element::{ImageSrc, desktop},
    prelude::*,
};
use nsh_platform_windows::{AppOptions, AppSource, Limits, Root, run_app};
use nsh_shadcn::{self as ui, IconName};
use pages::about::build_about_page;
use pages::appearance::{build_appearance_page, build_live_badge_preview, preview_state_title};
use pages::behavior::build_behavior_page;
use pages::gaming::build_gaming_page;
use pages::input_method::{
    LiveImeBackgroundPoller, LiveImeSnapshot, RuleEditorSignals, build_input_method_page,
    set_settings_window_topmost,
};
use pages::status::{DaemonStatusInfo, build_status_page, query_daemon_status};
use std::cell::Cell;
use std::env;
use std::rc::Rc;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use widgets::{
    CAPS_ARROW_SVG, ConfirmDialogKind, ConfigStore, NAV_ABOUT_FILLED_SVG, NAV_ABOUT_OUTLINE_SVG,
    NAV_APPEARANCE_FILLED_SVG, NAV_APPEARANCE_OUTLINE_SVG, NAV_BEHAVIOR_FILLED_SVG,
    NAV_BEHAVIOR_OUTLINE_SVG, NAV_GAMING_FILLED_SVG, NAV_GAMING_OUTLINE_SVG,
    NAV_INPUT_METHOD_FILLED_SVG, NAV_INPUT_METHOD_OUTLINE_SVG, NAV_STATUS_FILLED_SVG,
    NAV_STATUS_OUTLINE_SVG, RADIUS_SUBCARD, app_icon, build_confirm_dialog_overlay, cls,
    fluent_card, fluent_icon_btn, fluent_lucide_icon, rgb_col,
};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::WindowsAndMessaging::{
    EnableMenuItem, GetCursorPos, GetSystemMenu, MF_BYCOMMAND, MF_ENABLED, MF_GRAYED,
    PostMessageW, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_MOVE, SC_RESTORE, SC_SIZE,
    SetForegroundWindow, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN,
    TrackPopupMenu, WM_CLOSE, WM_SYSCOMMAND,
};

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    init_process_app_user_model_id();
    run_settings_window();
}

fn run_settings_window() {
    let from_daemon = env::args().any(|a| a == ARG_FROM_DAEMON);
    if !from_daemon {
        if focus_existing_settings_window() {
            return;
        }
        // If the daemon is already running and the user launched ime-cue-settings.exe directly,
        // delegate launch to the live daemon so Task Manager preserves the parent-child tree.
        if find_daemon_window().is_some() && notify_daemon_open_settings() {
            return;
        }
    }

    let _mutex_guard = match acquire_single_instance_mutex(SETTINGS_MUTEX_NAME) {
        SingleInstanceLock::Acquired(g) => Some(g),
        SingleInstanceLock::AlreadyRunning => {
            let _ = focus_existing_settings_window_with_retry();
            return;
        }
        SingleInstanceLock::Unavailable => None,
    };

    // Store window placement alongside the active config.toml (stays inside the portable folder
    // in portable mode, and under %APPDATA%\ImeCue when installed under Program Files).
    let data_dir = AppConfig::config_path()
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
        .or_else(|| {
            env::var_os("APPDATA")
                .filter(|v| !v.is_empty())
                .map(|d| std::path::PathBuf::from(d).join("ImeCue"))
        });

    let _ = run_app(
        AppSource::Rust(Root::of::<SettingsRoot>()),
        AppOptions {
            app_id: APP_USER_MODEL_ID.to_owned(),
            // Keep the framework's internal hidden root host title distinct from `SETTINGS_WINDOW_TITLE`
            // so `FindWindow`/window enumeration only ever targets the real `desktop::window()`.
            title: "ImeCueSettingsHost".to_owned(),
            size: (960, 680),
            appearance: Appearance::System,
            limits: Limits::standalone(),
            data_dir,
            ..Default::default()
        },
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavSection {
    Status,
    Appearance,
    Behavior,
    InputMethod,
    Gaming,
    About,
}

impl NavSection {
    const ALL: [Self; 6] = [
        Self::Status,
        Self::Appearance,
        Self::Behavior,
        Self::InputMethod,
        Self::Gaming,
        Self::About,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Status => "状态",
            Self::Appearance => "外观",
            Self::Behavior => "触发与定位",
            Self::InputMethod => "输入法识别",
            Self::Gaming => "游戏与安全",
            Self::About => "关于",
        }
    }

    fn icon_svg(self, filled: bool) -> &'static str {
        match (self, filled) {
            (Self::Status, false) => NAV_STATUS_OUTLINE_SVG,
            (Self::Status, true) => NAV_STATUS_FILLED_SVG,
            (Self::Appearance, false) => NAV_APPEARANCE_OUTLINE_SVG,
            (Self::Appearance, true) => NAV_APPEARANCE_FILLED_SVG,
            (Self::Behavior, false) => NAV_BEHAVIOR_OUTLINE_SVG,
            (Self::Behavior, true) => NAV_BEHAVIOR_FILLED_SVG,
            (Self::InputMethod, false) => NAV_INPUT_METHOD_OUTLINE_SVG,
            (Self::InputMethod, true) => NAV_INPUT_METHOD_FILLED_SVG,
            (Self::Gaming, false) => NAV_GAMING_OUTLINE_SVG,
            (Self::Gaming, true) => NAV_GAMING_FILLED_SVG,
            (Self::About, false) => NAV_ABOUT_OUTLINE_SVG,
            (Self::About, true) => NAV_ABOUT_FILLED_SVG,
        }
    }
}

#[component]
fn SettingsRoot() -> impl IntoElement {
    theme::apply_fluent_theme();

    // Hot-sync Windows accent color changes while the settings window is open.
    let last_accent = stored(accent_color());
    effect(move || {
        let cur = accent_color();
        if cur != last_accent.get() {
            last_accent.replace(cur);
            theme::apply_fluent_theme();
        }
    });

    let initial_backdrop = theme::initial_settings_backdrop();
    let active_backdrop = signal(initial_backdrop);

    let fixed_size = size(px(960.0), px(680.0));
    let mut title_bar = TitleBarOptions::default();
    title_bar.style = TitleBarStyle::Hidden;
    title_bar.height = Some(px(38.0));
    title_bar.controls = TitleBarControls::System;

    let mut attrs = WindowAttributes::default();
    attrs.resizable = Some(false);
    attrs.maximizable = Some(false);
    attrs.min_size = Some(Some(fixed_size));
    attrs.max_size = Some(Some(fixed_size));
    attrs.title_bar = Some(title_bar);
    attrs.backdrop = Some(initial_backdrop);

    desktop::window()
        .id("settings")
        .title(SETTINGS_WINDOW_TITLE)
        .default_size(fixed_size)
        .default_position(WindowPosition::Center)
        .restore_bounds(false)
        .attributes(attrs)
        .attributes(move || {
            let mut a = WindowAttributes::default();
            let cur = active_backdrop.get();
            if cur != initial_backdrop {
                a.backdrop = Some(cur);
            }
            a
        })
        .content(move || settings_shell(active_backdrop))
}

fn settings_shell(active_backdrop: Signal<Backdrop>) -> impl IntoElement {
    let initial_cfg = AppConfig::load();
    let cfg_sig = signal(initial_cfg.clone());
    let last_mtime = signal(AppConfig::config_mtime());
    let last_local_commit = signal(None::<Instant>);
    let save_error = signal(None::<String>);
    let store = ConfigStore {
        cfg: cfg_sig,
        last_mtime,
        last_local_commit,
        save_error,
    };
    let active_nav = signal(NavSection::Status);
    let confirm_dialog = signal(None::<ConfirmDialogKind>);
    let preview_idx = signal(0usize);
    let preview_text = signal("点击这里输入文字或移动光标，测试浮窗跟随效果".to_string());
    let anticheat_text = signal(initial_cfg.anticheat_processes.join("\n"));
    let blacklist_text = signal(initial_cfg.blacklist_processes.join("\n"));
    let initial_status = query_daemon_status();
    let saw_daemon_running = signal(initial_status.is_daemon_running());
    let daemon_status = signal(initial_status);

    // Live TSF IME inspector & inline custom rule editor signals
    let live_ime = signal(Arc::new(LiveImeSnapshot::default()));
    let monitor_paused = signal(false);
    let monitor_pinned = signal(false);
    let ime_test_text = signal(String::new());
    let rule_editor = RuleEditorSignals::new();

    // Share rule configuration with the background MTA IME poller via `Arc` and memoize on IME
    // fields only so dragging appearance sliders never clones rules or locks `shared_rules`.
    let shared_rules = Arc::new(RwLock::new(Arc::new(ImeRuleConfig::from_app_config(
        &initial_cfg,
    ))));
    let ime_rules_memo = computed(move || cfg_sig.with(ImeRuleConfig::from_app_config));
    {
        let shared_rules_sync = Arc::clone(&shared_rules);
        effect(move || {
            let next_rules = Arc::new(ime_rules_memo.get());
            if let Ok(mut guard) = shared_rules_sync.write() {
                *guard = next_rules;
            }
        });
    }

    // Scope "置顶" strictly to the InputMethod page and reset on unmount.
    effect(move || {
        let should_pin = active_nav.get() == NavSection::InputMethod && monitor_pinned.get();
        set_settings_window_topmost(should_pin);
    });
    cleanup(|| set_settings_window_topmost(false));

    // Only keep the background MTA IME worker alive while viewing InputMethod and unpaused;
    // switching to any other page stops and joins the worker thread (0% idle CPU, zero UI COM/IPC).
    let live_poll_active = computed(move || {
        active_nav.get() == NavSection::InputMethod && !monitor_paused.get()
    });
    let live_poll_hook = dynamic(move || {
        if live_poll_active.get() {
            let poller = Arc::new(LiveImeBackgroundPoller::start(Arc::clone(&shared_rules)));
            let poller_tick = Arc::clone(&poller);
            set_interval(Duration::from_millis(150), move || {
                if let Some(snap) = poller_tick.take_latest()
                    && live_ime.with_untracked(|cur| **cur != *snap)
                {
                    live_ime.set(snap);
                }
            });
            cleanup(move || poller.request_stop());
        }
        Option::<AnyElement>::None
    });

    // Detect daemon exit, sync tray toggle/preset edits & auto-pause state live.
    set_interval(Duration::from_millis(1500), move || {
        let cur_mtime = AppConfig::config_mtime();
        if cur_mtime.is_some()
            && cur_mtime != last_mtime.get_untracked()
            && let Some(reloaded) = AppConfig::try_load()
        {
            last_mtime.set(cur_mtime);
            let (changed, ac_changed, bl_changed, rules_changed) = cfg_sig.with_untracked(|cur| {
                (
                    *cur != reloaded,
                    cur.anticheat_processes != reloaded.anticheat_processes,
                    cur.blacklist_processes != reloaded.blacklist_processes,
                    cur.ime_custom_rules != reloaded.ime_custom_rules,
                )
            });
            if changed {
                if ac_changed {
                    anticheat_text.set(reloaded.anticheat_processes.join("\n"));
                }
                if bl_changed {
                    blacklist_text.set(reloaded.blacklist_processes.join("\n"));
                }
                if rules_changed {
                    rule_editor.close();
                }
                cfg_sig.set(reloaded);
            }
        }

        let status = query_daemon_status();
        if status.is_daemon_running() {
            if !saw_daemon_running.get_untracked() {
                saw_daemon_running.set(true);
            }
            if !store.recently_committed() {
                let runtime_enabled = match &status.state {
                    DaemonRuntimeState::Paused => Some(false),
                    DaemonRuntimeState::Running | DaemonRuntimeState::AutoPaused(_) => Some(true),
                    DaemonRuntimeState::NotRunning => None,
                };
                if let Some(en) = runtime_enabled
                    && cfg_sig.with_untracked(|c| c.enabled != en)
                {
                    store.preview(|c| c.enabled = en);
                }
            }
        } else if saw_daemon_running.get_untracked() {
            desktop::quit();
            return;
        }

        if daemon_status.with_untracked(|old| *old != status) {
            daemon_status.set(status);
        }
    });

    // Event-driven Mica verification: reacts to NSH's `WindowEvent::State` when the HWND
    // becomes visible (zero timers / zero polling), falling back to solid if DWM rejects Mica.
    if active_backdrop.get_untracked() != Backdrop::None {
        let verified = stored(false);
        let win = desktop::current_window();
        effect(move || {
            let _state = win.state();
            if verified.get() {
                return;
            }
            if let Some(hwnd) = find_current_process_settings_window() {
                verified.replace(true);
                let resolved = theme::verify_or_fallback_backdrop(hwnd);
                if resolved != active_backdrop.get_untracked() {
                    active_backdrop.set(resolved);
                }
            }
        });
    }

    let save_error_banner = dynamic(move || {
        save_error.get().map(|err| {
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .px_6()
                .py_2()
                .app_class(cls(
                    "border-b border-destructive/30 bg-destructive/10 text-destructive",
                ))
                .child(
                    text(err)
                        .font_weight(FontWeight::MEDIUM)
                        .app_class(cls("text-xs flex-1 min-w-0")),
                )
                .child(fluent_icon_btn(
                    fluent_lucide_icon(IconName::X, "size-4"),
                    false,
                    true,
                    move || save_error.set(None),
                ))
                .into_element()
        })
    });

    let dialog_overlay = build_confirm_dialog_overlay(
        confirm_dialog,
        || {
            notify_daemon_exit();
            desktop::quit();
        },
        move || {
            rule_editor.close();
            let def = AppConfig::default();
            anticheat_text.set(def.anticheat_processes.join("\n"));
            blacklist_text.set(def.blacklist_processes.join("\n"));
            store.commit_with_autostart(|c| *c = def);
        },
    );

    view()
        .relative()
        .flex_1()
        .flex_col()
        .size_full()
        .app_class(move || {
            if active_backdrop.get() == Backdrop::None {
                cls("bg-background text-foreground")
            } else {
                cls("bg-transparent text-foreground")
            }
        })
        .child(live_poll_hook)
        .child(build_title_bar())
        .child(save_error_banner)
        .child(
            view()
                .flex_1()
                .flex_row()
                .min_h_0()
                .w_full()
                .child(build_sidebar(
                    active_nav,
                    cfg_sig,
                    preview_idx,
                    daemon_status,
                ))
                .child(dynamic(move || {
                    let nav = active_nav.get();
                    ui::scroll_area()
                        .app_class(cls("flex-1 min-w-0 h-full"))
                        .child(
                            view()
                                .w_full()
                                .px_8()
                                .pt_3()
                                .pb_10()
                                .child(view().w_full().max_w(px(840.0)).flex_col().child(
                                    match nav {
                                        NavSection::Status => build_status_page(
                                            store,
                                            daemon_status,
                                            confirm_dialog,
                                        ),
                                        NavSection::Appearance => {
                                            build_appearance_page(store, preview_idx, preview_text)
                                        }
                                        NavSection::Behavior => build_behavior_page(store),
                                        NavSection::InputMethod => build_input_method_page(
                                            store,
                                            live_ime,
                                            monitor_paused,
                                            monitor_pinned,
                                            ime_test_text,
                                            rule_editor,
                                        ),
                                        NavSection::Gaming => build_gaming_page(
                                            store,
                                            anticheat_text,
                                            blacklist_text,
                                        ),
                                        NavSection::About => build_about_page(confirm_dialog),
                                    },
                                )),
                        )
                        .into_element()
                })),
        )
        .child(dialog_overlay)
}

/// Shows the native Win32 window system menu (`移动 / 最小化 / 关闭`) at the cursor position.
fn show_window_system_menu(hwnd: HWND) {
    unsafe {
        let hmenu = GetSystemMenu(hwnd, false);
        if hmenu.is_invalid() {
            return;
        }
        // Sync disabled items for our fixed-size, non-maximizable window.
        let _ = EnableMenuItem(hmenu, SC_RESTORE, MF_BYCOMMAND | MF_GRAYED);
        let _ = EnableMenuItem(hmenu, SC_SIZE, MF_BYCOMMAND | MF_GRAYED);
        let _ = EnableMenuItem(hmenu, SC_MAXIMIZE, MF_BYCOMMAND | MF_GRAYED);
        let _ = EnableMenuItem(hmenu, SC_MOVE, MF_BYCOMMAND | MF_ENABLED);
        let _ = EnableMenuItem(hmenu, SC_MINIMIZE, MF_BYCOMMAND | MF_ENABLED);
        let _ = EnableMenuItem(hmenu, SC_CLOSE, MF_BYCOMMAND | MF_ENABLED);

        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return;
        }
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        if cmd.0 != 0 {
            let _ = PostMessageW(
                Some(hwnd),
                WM_SYSCOMMAND,
                WPARAM(cmd.0 as usize),
                LPARAM(0),
            );
        }
    }
}

/// Custom 38px Windows 11 seamless Mica title bar.
/// Leaves `desktop::title_bar().right` clear for NSH's native Minimize & Close caption buttons.
/// Supports native Win32 icon behaviors: double-click app icon to close, right-click for window menu.
fn build_title_bar() -> AnyElement {
    let last_icon_click: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    let icon_click_ref = Rc::clone(&last_icon_click);

    let icon_target = view()
        .w(px(28.0))
        .h(px(28.0))
        .items_center()
        .justify_center()
        .rounded_sm()
        .window_drag(false)
        .on_press(move || {
            let now = Instant::now();
            let threshold_ms = unsafe { GetDoubleClickTime() }.clamp(150, 1200) as u64;
            if let Some(prev) = icon_click_ref.get()
                && now.saturating_duration_since(prev) <= Duration::from_millis(threshold_ms)
            {
                icon_click_ref.set(None);
                if let Some(hwnd) = find_current_process_settings_window() {
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                } else {
                    desktop::quit();
                }
            } else {
                icon_click_ref.set(Some(now));
            }
        })
        .on_context_menu(move |_: &ContextMenuEvent| {
            if let Some(hwnd) = find_current_process_settings_window() {
                show_window_system_menu(hwnd);
            }
        })
        .child(app_icon(16.0));

    view()
        .w_full()
        .h(move || px(desktop::title_bar().top.0.max(38.0)))
        .flex_row()
        .items_center()
        .justify_between()
        .pl_2()
        .pr(move || px(desktop::title_bar().right.0.max(92.0)))
        .window_drag(true)
        .app_class(cls("shrink-0 select-none"))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(icon_target)
                .child(text(SETTINGS_WINDOW_TITLE).app_class(cls("text-xs text-foreground"))),
        )
        .into_element()
}

fn build_sidebar(
    active_nav: Signal<NavSection>,
    cfg_sig: Signal<AppConfig>,
    preview_idx: Signal<usize>,
    daemon_status: Signal<DaemonStatusInfo>,
) -> AnyElement {
    let nav_items: Vec<AnyElement> = NavSection::ALL
        .into_iter()
        .map(|sec| {
            let active = computed(move || active_nav.get() == sec);
            view()
                .relative()
                .flex_row()
                .items_center()
                .gap_3()
                .h(px(36.0))
                .px_3()
                .rounded_md()
                .cursor_pointer()
                .app_class(move || {
                    if active.get() {
                        cls("bg-accent text-foreground font-medium transition-colors")
                    } else {
                        cls("text-foreground hover:bg-accent/70 transition-colors")
                    }
                })
                .on_press(move || active_nav.set(sec))
                .child(dynamic(move || {
                    active.get().then(|| {
                        view()
                            .absolute()
                            .left_0()
                            .top(px(10.0))
                            .w(px(3.0))
                            .h(px(16.0))
                            .rounded_full()
                            .pointer_events(PointerEvents::None)
                            .app_class(cls("bg-primary"))
                            .into_element()
                    })
                }))
                .child(
                    svg(move || ImageSrc::svg_markup(sec.icon_svg(active.get())))
                        .size(px(16.0))
                        .app_class(move || {
                            if active.get() {
                                cls("text-primary shrink-0")
                            } else {
                                cls("text-muted-foreground shrink-0")
                            }
                        }),
                )
                .child(text(sec.title()).app_class(cls("text-[13.5px]")))
                .into_element()
        })
        .collect();

    // Windows Community Toolkit (WinUI 3) 5-state Segmented Control with concentric corners:
    // outer container 7pt radius, 1px border + 2pt padding (`p-0.5`):
    // - 100% DPI: 1px + 2px = 3px uniform inset, 7 - 3 = 4px inner radius (exact)
    // - 150% DPI: 1px + 3px = 4px uniform inset on all 4 sides (no 5px/6px snap asymmetry)
    // - 200% DPI: 2px + 4px = 6px uniform inset, 14 - 6 = 8px inner radius (exact)
    let seg_buttons: Vec<AnyElement> = [0usize, 1, 2, 3, 4]
        .into_iter()
        .map(|idx| {
            let selected = computed(move || preview_idx.get() == idx);
            view()
                .relative()
                .flex_1()
                .h(px(26.0))
                .rounded(px(4.0))
                .items_center()
                .justify_center()
                .cursor_pointer()
                .app_class(move || {
                    if selected.get() {
                        cls("bg-popover text-foreground font-medium border border-input \
                             border-b-foreground/20 shadow-xs transition-colors")
                    } else {
                        cls("bg-transparent text-muted-foreground hover:bg-popover/55 \
                             hover:text-foreground border border-transparent transition-colors")
                    }
                })
                .on_press(move || preview_idx.set(idx))
                .child(if idx == 4 {
                    svg(ImageSrc::svg_markup(CAPS_ARROW_SVG))
                        .size(px(12.0))
                        .into_element()
                } else {
                    let glyph = match idx {
                        0 => "中",
                        1 => "a",
                        2 => "A",
                        _ => "EN",
                    };
                    text(glyph)
                        .font_weight(FontWeight::MEDIUM)
                        .app_class(cls("text-xs"))
                        .into_element()
                })
                .child(dynamic(move || {
                    selected.get().then(|| {
                        view()
                            .absolute()
                            .bottom(px(2.0))
                            .w(px(14.0))
                            .h(px(2.0))
                            .rounded_full()
                            .app_class(cls("bg-primary"))
                            .into_element()
                    })
                }))
                .into_element()
        })
        .collect();

    let status_strip = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(RADIUS_SUBCARD))
        .cursor_pointer()
        .app_class(cls("border border-border bg-muted hover:bg-accent transition-colors"))
        .on_press(move || active_nav.set(NavSection::Status))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    view()
                        .w(px(8.0))
                        .h(px(8.0))
                        .rounded_full()
                        .app_class(cls("shrink-0"))
                        .bg(move || rgb_col(daemon_status.with(|s| s.dot_rgb))),
                )
                .child(
                    text(move || daemon_status.with(|s| s.label.clone()))
                        .font_weight(FontWeight::MEDIUM)
                        .app_class(cls("text-[12.5px] text-foreground truncate")),
                ),
        )
        .child(
            text(concat!("v", env!("CARGO_PKG_VERSION")))
                .app_class(cls("text-[11px] font-mono text-muted-foreground shrink-0")),
        );

    let preview_footer = fluent_card(
        "p-3",
        view()
            .flex_col()
            .gap_2()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text("实时预览")
                            .font_weight(FontWeight::MEDIUM)
                            .app_class(cls("text-xs text-foreground")),
                    )
                    .child(
                        text(move || preview_state_title(preview_idx.get()))
                            .app_class(cls("text-[11.5px] text-muted-foreground")),
                    ),
            )
            .child(
                view()
                    .w_full()
                    .h(px(72.0))
                    .rounded(px(RADIUS_SUBCARD))
                    .items_center()
                    .justify_center()
                    .app_class(cls("border border-border bg-muted overflow-hidden"))
                    .child(build_live_badge_preview(cfg_sig, preview_idx)),
            )
            .child(
                view()
                    .flex_row()
                    .gap_0p5()
                    .p_0p5()
                    .rounded(px(7.0))
                    .app_class(cls("border border-border bg-sidebar-accent"))
                    .children(seg_buttons),
            )
            .into_element(),
    );

    view()
        .w(px(252.0))
        .h_full()
        .flex_col()
        .justify_between()
        .px_3()
        .pt_1()
        .pb_3()
        .app_class(cls("bg-transparent shrink-0"))
        .child(
            view()
                .flex_col()
                .gap_0p5()
                .flex_1()
                .min_h_0()
                .children(nav_items),
        )
        .child(
            view()
                .flex_col()
                .gap_2()
                .child(status_strip)
                .child(preview_footer),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::appearance::COLOR_SWATCHES;
    use crate::widgets::{
        format_px, format_ratio, hsla_to_rgb, native_slider, native_switch, rgb_to_hsla,
    };
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SendMessageW, TranslateMessage,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    };

    type SwitchGeomSlot = Arc<Mutex<Option<(Bounds<Points>, Bounds<Points>)>>>;
    type ButtonGeomSlot = Arc<Mutex<Option<(Bounds<Points>, Bounds<Points>, Bounds<Points>)>>>;

    #[test]
    fn ratio_and_px_formatting_trim_trailing_zeros() {
        assert_eq!(format_ratio(1.0), "1:1");
        assert_eq!(format_ratio(1.3), "1.3:1");
        assert_eq!(format_ratio(1.55), "1.55:1");
        assert_eq!(format_ratio(2.0), "2:1");
        assert_eq!(format_ratio(0.75), "0.75:1");

        assert_eq!(format_px(12.0), "12 px");
        assert_eq!(format_px(12.5), "12.5 px");
        assert_eq!(format_px(26.0), "26 px");
    }

    #[test]
    fn rgb_hsla_roundtrip_preserves_colors() {
        for rgb in COLOR_SWATCHES {
            let back = hsla_to_rgb(rgb_to_hsla(rgb));
            for ch in 0..3 {
                assert!(
                    (back[ch] as i16 - rgb[ch] as i16).abs() <= 2,
                    "roundtrip drift for {rgb:?}: got {back:?}"
                );
            }
        }
    }

    static DRAG_EVENTS: std::sync::LazyLock<Arc<Mutex<Vec<f64>>>> =
        std::sync::LazyLock::new(|| Arc::new(Mutex::new(Vec::new())));
    static COMMIT_EVENTS: std::sync::LazyLock<Arc<Mutex<Vec<f64>>>> =
        std::sync::LazyLock::new(|| Arc::new(Mutex::new(Vec::new())));
    static SWITCH_GEOM: std::sync::LazyLock<SwitchGeomSlot> =
        std::sync::LazyLock::new(|| Arc::new(Mutex::new(None)));
    static SEG_GEOM: std::sync::LazyLock<SwitchGeomSlot> =
        std::sync::LazyLock::new(|| Arc::new(Mutex::new(None)));
    static BTN_COMPACT_GEOM: std::sync::LazyLock<ButtonGeomSlot> =
        std::sync::LazyLock::new(|| Arc::new(Mutex::new(None)));
    static BTN_REGULAR_GEOM: std::sync::LazyLock<ButtonGeomSlot> =
        std::sync::LazyLock::new(|| Arc::new(Mutex::new(None)));

    #[component]
    fn SliderAndSwitchHarness() -> impl IntoElement {
        let store = ConfigStore {
            cfg: signal(AppConfig::default()),
            last_mtime: signal(None),
            last_local_commit: signal(None),
            save_error: signal(None),
        };
        let cfg = store.cfg;
        let is_sys = computed(move || cfg.with(|c| c.backdrop.is_system_material()));
        let root_b = stored(Bounds::<Points>::default());
        let seg_root_b = stored(Bounds::<Points>::default());
        let bc_root = stored(Bounds::<Points>::default());
        let bc_icon = stored(Bounds::<Points>::default());
        let br_root = stored(Bounds::<Points>::default());
        let br_icon = stored(Bounds::<Points>::default());

        view()
            .w(px(420.0))
            .h(px(360.0))
            .p_4()
            .flex_col()
            .gap_4()
            .child(dynamic(move || {
                if is_sys.get() {
                    native_slider(
                        18.0,
                        56.0,
                        1.0,
                        move || cfg.with(|c| c.badge_height) as f64,
                        move |v| {
                            DRAG_EVENTS.lock().unwrap().push(v);
                            store.preview(|c| c.badge_height = v as f32);
                        },
                        move |v| {
                            COMMIT_EVENTS.lock().unwrap().push(v);
                        },
                    )
                    .into_element()
                } else {
                    view().into_element()
                }
            }))
            .child(
                view()
                    .w(px(40.0))
                    .h(px(20.0))
                    .child(native_switch(
                        move || cfg.with(|c| c.enabled),
                        move |v| store.preview(|c| c.enabled = v),
                    )),
            )
            .child(
                view()
                    .w(px(40.0))
                    .h(px(20.0))
                    .rounded_full()
                    .border_1()
                    .p(px(3.0))
                    .items_center()
                    .on_layout(move |rb: &Bounds<Points>| {
                        root_b.replace(*rb);
                    })
                    .child(
                        view()
                            .w(px(12.0))
                            .h(px(12.0))
                            .on_layout(move |tb: &Bounds<Points>| {
                                *SWITCH_GEOM.lock().unwrap() = Some((root_b.get(), *tb));
                            }),
                    ),
            )
            .child(
                view()
                    .w(px(204.0))
                    .flex_row()
                    .gap_0p5()
                    .p_0p5()
                    .rounded(px(7.0))
                    .app_class(cls("border border-border"))
                    .on_layout(move |rb: &Bounds<Points>| {
                        seg_root_b.replace(*rb);
                    })
                    .child(
                        view()
                            .flex_1()
                            .h(px(26.0))
                            .rounded(px(4.0))
                            .on_layout(move |tb: &Bounds<Points>| {
                                *SEG_GEOM.lock().unwrap() = Some((seg_root_b.get(), *tb));
                            }),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded_md()
                    .app_class(move || {
                        let _ = cfg.with(|c| c.enabled);
                        cls("inline-flex flex-row items-center justify-center shrink-0 \
                             whitespace-nowrap h-7 px-2.5 text-[12px] border border-input")
                    })
                    .on_layout(move |b: &Bounds<Points>| {
                        bc_root.replace(*b);
                    })
                    .child(
                        ui::icon(IconName::Plus)
                            .app_class(cls("size-4"))
                            .on_layout(move |b: &Bounds<Points>| {
                                bc_icon.replace(*b);
                            }),
                    )
                    .child(
                        text("捕获当前码值为「中文」规则")
                            .on_layout(move |b: &Bounds<Points>| {
                                *BTN_COMPACT_GEOM.lock().unwrap() =
                                    Some((bc_root.get(), bc_icon.get(), *b));
                            }),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .rounded_md()
                    .app_class(cls(
                        "inline-flex flex-row items-center justify-center shrink-0 \
                         whitespace-nowrap h-8 px-3.5 text-[13px] border border-input",
                    ))
                    .on_layout(move |b: &Bounds<Points>| {
                        br_root.replace(*b);
                    })
                    .child(
                        ui::icon(IconName::CircleCheck)
                            .app_class(cls("size-4"))
                            .on_layout(move |b: &Bounds<Points>| {
                                br_icon.replace(*b);
                            }),
                    )
                    .child(text("启用提示").on_layout(move |b: &Bounds<Points>| {
                        *BTN_REGULAR_GEOM.lock().unwrap() =
                            Some((br_root.get(), br_icon.get(), *b));
                    })),
            )
    }

    fn pump_messages(ms: u64) {
        let start = std::time::Instant::now();
        while start.elapsed().as_millis() < ms as u128 {
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn native_slider_drags_continuously_inside_memoized_dynamic_and_switch_centers_evenly() {
        DRAG_EVENTS.lock().unwrap().clear();
        COMMIT_EVENTS.lock().unwrap().clear();
        *SWITCH_GEOM.lock().unwrap() = None;
        *SEG_GEOM.lock().unwrap() = None;
        *BTN_COMPACT_GEOM.lock().unwrap() = None;
        *BTN_REGULAR_GEOM.lock().unwrap() = None;

        let view = nsh_platform_windows::AppView::new(
            None,
            AppOptions {
                size: (420, 360),
                headless: true,
                background: true,
                ..Default::default()
            },
        )
        .expect("AppView");
        view.load(nsh_platform_windows::App::Rust(
            Root::of::<SliderAndSwitchHarness>(),
        ));
        pump_messages(300);

        let hwnd = HWND(view.hwnd().0);
        let dpi =
            unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0;
        let pack = |x: i32, y: i32| LPARAM(((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize);

        let y = (26.0 * dpi).round() as i32;
        unsafe {
            SendMessageW(
                hwnd,
                WM_LBUTTONDOWN,
                Some(WPARAM(1)),
                Some(pack((80.0 * dpi) as i32, y)),
            );
        }
        pump_messages(30);
        for lx in [140.0f32, 200.0, 260.0, 320.0] {
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_MOUSEMOVE,
                    Some(WPARAM(1)),
                    Some(pack((lx * dpi) as i32, y)),
                );
            }
            pump_messages(25);
        }
        unsafe {
            SendMessageW(
                hwnd,
                WM_LBUTTONUP,
                Some(WPARAM(0)),
                Some(pack((320.0 * dpi) as i32, y)),
            );
        }
        pump_messages(40);

        let drags = DRAG_EVENTS.lock().unwrap().clone();
        let commits = COMMIT_EVENTS.lock().unwrap().clone();
        let geom = *SWITCH_GEOM.lock().unwrap();
        let seg_geom = *SEG_GEOM.lock().unwrap();
        view.stop();

        assert!(
            drags.len() >= 4,
            "expected continuous drag events, got: {drags:?}"
        );
        assert_eq!(commits.len(), 1, "expected 1 commit on release: {commits:?}");

        let (outer, inner) = geom.expect("switch layout recorded");
        assert_eq!(outer.size.width.0, 40.0);
        assert_eq!(outer.size.height.0, 20.0);
        assert_eq!(inner.size.height.0, 12.0);
        assert_eq!(inner.origin.y.0, 4.0);
        assert_eq!(
            outer.size.height.0 - (inner.origin.y.0 + inner.size.height.0),
            4.0
        );

        for (label, (btn, ic, txt)) in [
            ("compact", BTN_COMPACT_GEOM.lock().unwrap().expect("compact button geom")),
            ("regular", BTN_REGULAR_GEOM.lock().unwrap().expect("regular button geom")),
        ] {
            let btn_cy = btn.size.height.0 * 0.5;
            let ic_cy = ic.origin.y.0 + ic.size.height.0 * 0.5;
            let txt_cy = txt.origin.y.0 + txt.size.height.0 * 0.5;
            assert!(
                (ic_cy - btn_cy).abs() < 0.01,
                "{label} icon center {ic_cy} != button center {btn_cy} (btn={btn:?}, ic={ic:?})"
            );
            assert!(
                (ic_cy - txt_cy).abs() <= 0.35,
                "{label} icon center {ic_cy} drifted from text center {txt_cy} (ic={ic:?}, txt={txt:?})"
            );
        }

        let (seg_outer, seg_inner) = seg_geom.expect("segmented control layout recorded");
        let seg_top = seg_inner.origin.y.0;
        let seg_left = seg_inner.origin.x.0;
        let seg_bottom = seg_outer.size.height.0 - (seg_inner.origin.y.0 + seg_inner.size.height.0);
        let seg_right = seg_outer.size.width.0 - (seg_inner.origin.x.0 + seg_inner.size.width.0);
        assert!((seg_top - seg_bottom).abs() < 0.01, "top={seg_top} bottom={seg_bottom}");
        assert!((seg_left - seg_right).abs() < 0.01, "left={seg_left} right={seg_right}");
        assert!((seg_top - seg_left).abs() < 0.01, "top={seg_top} left={seg_left}");
    }
}
