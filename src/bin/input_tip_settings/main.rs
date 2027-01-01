#![cfg_attr(not(test), windows_subsystem = "windows")]

mod pages;
mod widgets;

use input_tip::config::{
    APP_USER_MODEL_ID, ARG_FROM_DAEMON, AppConfig, DaemonRuntimeState, SETTINGS_MUTEX_NAME,
    SETTINGS_WINDOW_TITLE, SingleInstanceLock, acquire_single_instance_mutex,
    detect_system_dark_mode, find_daemon_window, focus_existing_settings_window,
    focus_existing_settings_window_with_retry, init_process_app_user_model_id,
    notify_daemon_open_settings,
};
use input_tip::ime::ImeRuleConfig;
use nsh_core::{
    desktop::{Backdrop, WindowAttributes, WindowPosition},
    element::{ImageSrc, desktop},
    prelude::*,
};
use nsh_platform_windows::{AppOptions, AppSource, Limits, Root, run_app};
use nsh_shadcn::{
    self as ui, IconName,
    theme::{BaseColor, Radius, ThemeColor, ThemeConfig},
};
use pages::about::build_about_page;
use pages::appearance::{build_appearance_page, build_live_badge_preview, preview_state_info};
use pages::behavior::build_behavior_page;
use pages::gaming::build_gaming_page;
use pages::input_method::{
    LiveImeBackgroundPoller, LiveImeSnapshot, RuleEditorSignals, build_input_method_page,
    set_settings_window_topmost,
};
use pages::status::{DaemonStatusInfo, build_status_page, query_daemon_status};
use std::env;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use widgets::{CAPS_ARROW_SVG, ConfigStore, cls, rgb_col};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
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
        // If the daemon is already running and the user launched input-tip-settings.exe directly,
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

    let initial_appearance = if detect_system_dark_mode() {
        Appearance::Dark
    } else {
        Appearance::Light
    };

    // Store window placement alongside the active config.toml (stays inside the portable folder
    // in portable mode, and under %APPDATA%\InputTipRs when installed under Program Files).
    let data_dir = AppConfig::config_path()
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
        .or_else(|| {
            env::var_os("APPDATA")
                .filter(|v| !v.is_empty())
                .map(|d| std::path::PathBuf::from(d).join("InputTipRs"))
        });

    let _ = run_app(
        AppSource::Rust(Root::of::<SettingsRoot>()),
        AppOptions {
            app_id: APP_USER_MODEL_ID.to_owned(),
            // Keep the framework's internal hidden root host title distinct from `SETTINGS_WINDOW_TITLE`
            // so `FindWindow`/window enumeration only ever targets the real `desktop::window()`.
            title: "InputTipSettingsHost".to_owned(),
            size: (880, 640),
            appearance: initial_appearance,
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

    fn subtitle(self) -> &'static str {
        match self {
            Self::Status => "控制后台输入法提示服务的启停、退出与开机自启",
            Self::Appearance => "调整提示浮窗的视觉预设、尺寸边框与各语言配色",
            Self::Behavior => "配置浮窗触发时机、隐藏规则以及相对光标的停靠位置",
            Self::InputMethod => "基于 Windows TSF 识别输入法，实时查看码值并配置自定义覆盖规则",
            Self::Gaming => "在全屏、鼠标锁定与游戏反作弊场景下自动避让",
            Self::About => "查看版本信息、管理配置文件或恢复默认设置",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Status => IconName::CircleCheck,
            Self::Appearance => IconName::Sparkles,
            Self::Behavior => IconName::Keyboard,
            Self::InputMethod => IconName::Globe,
            Self::Gaming => IconName::Lock,
            Self::About => IconName::Info,
        }
    }
}

#[component]
fn SettingsRoot() -> impl IntoElement {
    ThemeConfig::new(BaseColor::Zinc)
        .color(ThemeColor::Blue)
        .radius(Radius::Medium)
        .apply();

    let mut attrs = WindowAttributes::default();
    attrs.min_size = Some(Some(size(px(740.0), px(560.0))));
    attrs.backdrop = Some(Backdrop::Window);

    desktop::window()
        .id("settings")
        .title(SETTINGS_WINDOW_TITLE)
        .default_size(size(px(880.0), px(640.0)))
        .default_position(WindowPosition::Center)
        .restore_bounds(true)
        .attributes(attrs)
        .content(settings_shell)
}

fn settings_shell() -> impl IntoElement {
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
    let preview_idx = signal(0usize);
    let preview_text = signal("点击这里输入文字或移动光标，测试浮窗跟随效果".to_string());
    let is_dark_sig = signal(detect_system_dark_mode());
    let anticheat_text = signal(initial_cfg.anticheat_processes.join("\n"));
    let blacklist_text = signal(initial_cfg.blacklist_processes.join("\n"));
    let initial_status = query_daemon_status();
    let saw_daemon_running = signal(initial_status.is_daemon_running());
    let daemon_status = signal(initial_status);

    // Live TSF IME inspector & inline custom rule editor signals
    let live_ime = signal(LiveImeSnapshot::default());
    let monitor_paused = signal(false);
    let monitor_pinned = signal(false);
    let ime_test_text = signal(String::new());
    let rule_editor = RuleEditorSignals::new();

    // Share rule configuration with the background MTA IME poller without blocking the UI thread.
    let shared_rules = Arc::new(RwLock::new(ImeRuleConfig::from_app_config(&initial_cfg)));
    {
        let shared_rules_sync = Arc::clone(&shared_rules);
        effect(move || {
            let next_rules = cfg_sig.with(ImeRuleConfig::from_app_config);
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
                    && live_ime.with_untracked(|cur| *cur != snap)
                {
                    live_ime.set(snap);
                }
            });
            cleanup(move || poller.request_stop());
        }
        Option::<AnyElement>::None
    });

    // Sync system theme, detect daemon exit, sync tray toggle/preset edits & auto-pause state live
    set_interval(Duration::from_millis(1500), move || {
        let sys_dark = detect_system_dark_mode();
        if sys_dark != is_dark_sig.get_untracked() {
            is_dark_sig.set(sys_dark);
            set_color_scheme(if sys_dark {
                Appearance::Dark
            } else {
                Appearance::Light
            });
        }

        // Reload config if modified externally (e.g. tray pause/enable or tray theme switch).
        // Use try_load() so transient sharing/parse errors never overwrite live config with defaults.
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
            // Skip overwriting local toggle state for 300ms right after a local commit while
            // the daemon asynchronously processes msg_reload (prevents one-tick status flicker),
            // while still allowing `daemon_status` badge updates below to run normally.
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
            // Daemon exited (e.g. from tray "退出 InputTip" or exit_on_anticheat): exit settings too
            desktop::quit();
            return;
        }

        if daemon_status.with_untracked(|old| *old != status) {
            daemon_status.set(status);
        }
    });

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
                .child(
                    ui::icon_button(IconName::X, "关闭错误提示")
                        .ghost()
                        .size(ui::ButtonSize::IconXs)
                        .on_press(move || save_error.set(None)),
                )
                .into_element()
        })
    });

    view()
        .flex_1()
        .flex_row()
        .size_full()
        .app_class(cls("bg-background/90 text-foreground"))
        .child(live_poll_hook)
        .child(build_sidebar(
            active_nav,
            cfg_sig,
            preview_idx,
            is_dark_sig,
            daemon_status,
        ))
        .child(
            view()
                .flex_1()
                .flex_col()
                .min_w_0()
                .h_full()
                .child(build_content_header(active_nav))
                .child(ui::separator())
                .child(save_error_banner)
                .child(dynamic(move || {
                    let nav = active_nav.get();
                    ui::scroll_area()
                        .app_class(cls("flex-1 w-full"))
                        .child(view().flex_col().gap_5().p_6().child(match nav {
                            NavSection::Status => build_status_page(store, daemon_status),
                            NavSection::Appearance => build_appearance_page(
                                store,
                                preview_idx,
                                preview_text,
                                is_dark_sig,
                            ),
                            NavSection::Behavior => build_behavior_page(store),
                            NavSection::InputMethod => build_input_method_page(
                                store,
                                live_ime,
                                monitor_paused,
                                monitor_pinned,
                                ime_test_text,
                                rule_editor,
                            ),
                            NavSection::Gaming => {
                                build_gaming_page(store, anticheat_text, blacklist_text)
                            }
                            NavSection::About => build_about_page(
                                store,
                                anticheat_text,
                                blacklist_text,
                                rule_editor,
                            ),
                        }))
                        .into_element()
                })),
        )
}

fn build_sidebar(
    active_nav: Signal<NavSection>,
    cfg_sig: Signal<AppConfig>,
    preview_idx: Signal<usize>,
    is_dark_sig: Signal<bool>,
    daemon_status: Signal<DaemonStatusInfo>,
) -> AnyElement {
    let nav_items: Vec<AnyElement> = NavSection::ALL
        .into_iter()
        .map(|sec| {
            let active = computed(move || active_nav.get() == sec);
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_lg()
                .cursor_pointer()
                .app_class(move || {
                    if active.get() {
                        cls("bg-primary/12 text-primary font-medium")
                    } else {
                        cls("text-muted-foreground hover:bg-accent hover:text-accent-foreground")
                    }
                })
                .on_press(move || active_nav.set(sec))
                .child(ui::icon(sec.icon()).app_class(cls("size-4")))
                .child(text(sec.title()).app_class(cls("text-sm")))
                .into_element()
        })
        .collect();

    let mini_chips: Vec<AnyElement> = [0usize, 1, 2, 3, 4]
        .into_iter()
        .map(|idx| {
            let selected = computed(move || preview_idx.get() == idx);
            view()
                .flex_1()
                .h(px(24.0))
                .rounded_md()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .app_class(move || {
                    if selected.get() {
                        cls("bg-primary text-primary-foreground")
                    } else {
                        cls("bg-muted/70 text-muted-foreground hover:bg-accent hover:text-accent-foreground")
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
                .into_element()
        })
        .collect();

    view()
        .w(px(220.0))
        .h_full()
        .flex_col()
        .justify_between()
        .p_4()
        .app_class(cls("border-r border-border bg-sidebar/80 shrink-0"))
        .child(
            view()
                .flex_col()
                .gap_3()
                .flex_1()
                .min_h_0()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .px_1()
                        .child(
                            view()
                                .w(px(30.0))
                                .h(px(30.0))
                                .rounded_lg()
                                .items_center()
                                .justify_center()
                                .bg(rgb_col([0, 122, 255]))
                                .child(
                                    text("中")
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb_col([255, 255, 255]))
                                        .app_class(cls("text-xs")),
                                ),
                        )
                        .child(
                            text("InputTip")
                                .font_weight(FontWeight::SEMIBOLD)
                                .app_class(cls("text-base text-foreground")),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .cursor_pointer()
                        .app_class(cls("border border-border bg-card/85 hover:bg-accent/50"))
                        .on_press(move || active_nav.set(NavSection::Status))
                        .child(
                            view()
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded(px(4.0))
                                .bg(move || rgb_col(daemon_status.with(|s| s.dot_rgb))),
                        )
                        .child(
                            text(move || daemon_status.with(|s| s.label.clone()))
                                .app_class(cls("text-xs font-medium text-foreground truncate")),
                        ),
                )
                .child(ui::separator())
                .child(view().flex_col().gap_1().children(nav_items)),
        )
        .child(
            view()
                .flex_col()
                .gap_2()
                .child(ui::separator())
                .child(
                    view()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded_lg()
                        .app_class(cls("border border-border bg-card/90"))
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
                                    text(move || {
                                        cfg_sig.with(|c| {
                                            preview_state_info(preview_idx.get(), c).title
                                        })
                                    })
                                    .app_class(cls("text-xs text-muted-foreground")),
                                ),
                        )
                        .child(
                            view()
                                .w_full()
                                .h(px(64.0))
                                .rounded_md()
                                .items_center()
                                .justify_center()
                                .app_class(cls("border border-border/70"))
                                .bg(move || {
                                    if is_dark_sig.get() {
                                        rgb_col([24, 26, 33])
                                    } else {
                                        rgb_col([244, 246, 250])
                                    }
                                })
                                .child(build_live_badge_preview(
                                    cfg_sig,
                                    preview_idx,
                                    is_dark_sig,
                                )),
                        )
                        .child(view().flex_row().gap_1().children(mini_chips)),
                ),
        )
        .into_element()
}

fn build_content_header(active_nav: Signal<NavSection>) -> AnyElement {
    view()
        .flex_col()
        .gap_1()
        .px_6()
        .py_4()
        .child(
            text(move || active_nav.get().title())
                .font_weight(FontWeight::SEMIBOLD)
                .app_class(cls("text-lg leading-none text-foreground")),
        )
        .child(
            text(move || active_nav.get().subtitle())
                .app_class(cls("text-xs text-muted-foreground")),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::appearance::{
        COLOR_SWATCHES, build_color_palette_card, build_live_preview_card,
    };
    use crate::widgets::{format_px, format_ratio, hsla_to_rgb, native_slider, native_switch, rgb_to_hsla};
    use input_tip::config::{ImeCustomRule, ImeRuleTarget};
    use input_tip::ime::{ImeIdentityKey, ResolvedImeIdentity};
    use input_tip::state_machine::InputStatus;
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SendMessageW, TranslateMessage,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    };

    type SwitchGeomSlot = Arc<Mutex<Option<(Bounds<Points>, Bounds<Points>)>>>;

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

    #[test]
    fn status_info_reflects_auto_pause_and_locks_manual_toggle() {
        let auto = DaemonStatusInfo::from_runtime(DaemonRuntimeState::AutoPaused(
            "demo_ac.sys".into(),
        ));
        assert!(auto.is_daemon_running());
        assert!(auto.is_auto_paused());
        assert!(auto.label.contains("自动暂停中"));
        assert!(auto.label.contains("demo_ac.sys"));

        let paused = DaemonStatusInfo::from_runtime(DaemonRuntimeState::Paused);
        assert!(paused.is_daemon_running());
        assert!(!paused.is_auto_paused());
        assert_eq!(paused.label, "已手动暂停");
    }

    static DRAG_EVENTS: std::sync::LazyLock<Arc<Mutex<Vec<f64>>>> =
        std::sync::LazyLock::new(|| Arc::new(Mutex::new(Vec::new())));
    static COMMIT_EVENTS: std::sync::LazyLock<Arc<Mutex<Vec<f64>>>> =
        std::sync::LazyLock::new(|| Arc::new(Mutex::new(Vec::new())));
    static SWITCH_GEOM: std::sync::LazyLock<SwitchGeomSlot> =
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

        view()
            .w(px(420.0))
            .h(px(200.0))
            .p_4()
            .flex_col()
            .gap_4()
            .child(dynamic(move || {
                if is_sys.get() {
                    native_slider(
                        0.0,
                        60.0,
                        1.0,
                        move || (cfg.with(|c| c.material_tint) * 100.0).round() as f64,
                        move |v| {
                            DRAG_EVENTS.lock().unwrap().push(v);
                            store.preview(|c| c.material_tint = (v as f32) / 100.0);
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
                    .w(px(36.0))
                    .h(px(20.0))
                    .on_layout(move |b: &Bounds<Points>| {
                        root_b.replace(*b);
                    })
                    .child(native_switch(
                        move || cfg.with(|c| c.enabled),
                        move |v| store.preview(|c| c.enabled = v),
                    )),
            )
            .child(
                view()
                    .w(px(36.0))
                    .h(px(20.0))
                    .rounded_full()
                    .p_0p5()
                    .items_center()
                    .on_layout(move |rb: &Bounds<Points>| {
                        root_b.replace(*rb);
                    })
                    .child(
                        view()
                            .w(px(16.0))
                            .h(px(16.0))
                            .on_layout(move |tb: &Bounds<Points>| {
                                *SWITCH_GEOM.lock().unwrap() = Some((root_b.get(), *tb));
                            }),
                    ),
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

        let view = nsh_platform_windows::AppView::new(
            None,
            AppOptions {
                size: (420, 200),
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

        let y = (28.0 * dpi).round() as i32;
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
        view.stop();

        assert!(
            drags.len() >= 4,
            "expected continuous drag events, got: {drags:?}"
        );
        assert_eq!(commits.len(), 1, "expected 1 commit on release: {commits:?}");

        let (outer, inner) = geom.expect("switch layout recorded");
        assert_eq!(outer.size.height.0, 20.0);
        assert_eq!(inner.size.height.0, 16.0);
        assert_eq!(inner.origin.y.0, 2.0);
        assert_eq!(
            outer.size.height.0 - (inner.origin.y.0 + inner.size.height.0),
            2.0
        );
    }

    #[component]
    fn AppearancePreviewAndPopoverHarness() -> impl IntoElement {
        ThemeConfig::new(BaseColor::Zinc)
            .color(ThemeColor::Blue)
            .radius(Radius::Medium)
            .apply();
        let store = ConfigStore {
            cfg: signal(AppConfig::default()),
            last_mtime: signal(None),
            last_local_commit: signal(None),
            save_error: signal(None),
        };
        let preview_idx = signal(4usize);
        let preview_text = signal("Hello InputTip".to_string());
        let is_dark = signal(false);

        view()
            .w(px(640.0))
            .h(px(600.0))
            .flex_col()
            .gap_4()
            .p_4()
            .child(build_live_preview_card(
                store.cfg,
                preview_idx,
                preview_text,
                is_dark,
            ))
            .child(build_color_palette_card(store))
    }

    #[test]
    fn appearance_interactive_input_and_popover_color_picker_mount_cleanly() {
        let view = nsh_platform_windows::AppView::new(
            None,
            AppOptions {
                size: (640, 600),
                headless: true,
                background: true,
                ..Default::default()
            },
        )
        .expect("AppView");
        view.load(nsh_platform_windows::App::Rust(
            Root::of::<AppearancePreviewAndPopoverHarness>(),
        ));
        pump_messages(250);
        view.stop();
    }

    #[component]
    fn InputMethodInspectorAndRulesHarness() -> impl IntoElement {
        ThemeConfig::new(BaseColor::Zinc)
            .color(ThemeColor::Blue)
            .radius(Radius::Medium)
            .apply();
        let mut cfg = AppConfig::default();
        cfg.ime_custom_rules.push(ImeCustomRule {
            enabled: true,
            ime_filter: "微软拼音".into(),
            open_rule: "1".into(),
            conv_rule: "1/1025".into(),
            target: ImeRuleTarget::Cn,
        });
        let store = ConfigStore {
            cfg: signal(cfg),
            last_mtime: signal(None),
            last_local_commit: signal(None),
            save_error: signal(None),
        };
        let live_ime = signal(LiveImeSnapshot {
            process_name: "notepad.exe".into(),
            identity: ResolvedImeIdentity {
                key: ImeIdentityKey::Tsf {
                    clsid: "{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}".into(),
                    profile_guid: "{FA550B04-5AD7-411F-A5AC-CA038EC515D7}".into(),
                    lang_id: 0x0804,
                },
                is_tsf: true,
                lang_id: 0x0804,
                hkl: 0x08040804,
                clsid: "{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}".into(),
                profile_guid: "{FA550B04-5AD7-411F-A5AC-CA038EC515D7}".into(),
                display_name: "微软拼音".into(),
                dll_name: "chsime.exe".into(),
                builtin_id: Some("ms_pinyin"),
            },
            open: Some(1),
            conv: Some(1025),
            caps_lock: false,
            status: Some(InputStatus::ChineseNative),
            match_source_label: "自定义规则 #1".into(),
            matched_rule_idx: Some(0),
            preferred_filter: "微软拼音".into(),
        });
        let monitor_paused = signal(false);
        let monitor_pinned = signal(false);
        let ime_test_text = signal(String::new());
        let editor = RuleEditorSignals::new();
        editor.open_new("微软拼音".into(), "1".into(), "1025".into(), ImeRuleTarget::Cn);

        view()
            .w(px(720.0))
            .h(px(640.0))
            .p_4()
            .child(build_input_method_page(
                store,
                live_ime,
                monitor_paused,
                monitor_pinned,
                ime_test_text,
                editor,
            ))
    }

    #[test]
    fn input_method_inspector_rule_editor_and_builtin_table_mount_cleanly() {
        let view = nsh_platform_windows::AppView::new(
            None,
            AppOptions {
                size: (720, 640),
                headless: true,
                background: true,
                ..Default::default()
            },
        )
        .expect("AppView");
        view.load(nsh_platform_windows::App::Rust(
            Root::of::<InputMethodInspectorAndRulesHarness>(),
        ));
        pump_messages(250);
        view.stop();
    }

    #[component]
    fn GamingAndAboutHarness() -> impl IntoElement {
        ThemeConfig::new(BaseColor::Zinc)
            .color(ThemeColor::Blue)
            .radius(Radius::Medium)
            .apply();
        let cfg = AppConfig::default();
        let anticheat_text = signal(cfg.anticheat_processes.join("\n"));
        let blacklist_text = signal(cfg.blacklist_processes.join("\n"));
        let store = ConfigStore {
            cfg: signal(cfg),
            last_mtime: signal(None),
            last_local_commit: signal(None),
            save_error: signal(None),
        };
        let editor = RuleEditorSignals::new();

        view()
            .w(px(720.0))
            .h(px(640.0))
            .flex_col()
            .gap_4()
            .p_4()
            .child(build_gaming_page(store, anticheat_text, blacklist_text))
            .child(build_about_page(store, anticheat_text, blacklist_text, editor))
    }

    #[test]
    fn gaming_three_state_anticheat_and_about_reset_confirm_mount_cleanly() {
        let view = nsh_platform_windows::AppView::new(
            None,
            AppOptions {
                size: (720, 640),
                headless: true,
                background: true,
                ..Default::default()
            },
        )
        .expect("AppView");
        view.load(nsh_platform_windows::App::Rust(
            Root::of::<GamingAndAboutHarness>(),
        ));
        pump_messages(250);
        view.stop();
    }
}
