#![cfg_attr(not(test), windows_subsystem = "windows")]

use input_tip::config::{
    AppConfig, BackdropMaterial, BadgeAnchor, BadgeTheme, DaemonRuntimeState, SETTINGS_MUTEX_NAME,
    SETTINGS_WINDOW_TITLE, compute_badge_card_size, default_anticheat_processes,
    default_game_blacklist, detect_system_dark_mode, notify_daemon_exit, notify_daemon_reload,
    query_daemon_runtime_state, spawn_daemon_subprocess,
};
use input_tip::tray;
use nsh_base::{ColorChannel, ColorFormat, ColorPickerEvent, ColorSpace, SliderValue};
use nsh_core::{
    Color,
    desktop::{Backdrop, WindowAttributes},
    element::{ImageSrc, desktop},
    prelude::*,
};
use nsh_platform_windows::{AppOptions, AppSource, Limits, Root, run_app};
use nsh_shadcn::{
    self as ui, IconName,
    theme::{BaseColor, Radius, ThemeColor, ThemeConfig},
};
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow,
};
use windows::core::PCWSTR;

/// macOS-style filled CapsLock up-arrow + base bar SVG (matches Direct2D vector glyph in overlay.rs).
const CAPS_ARROW_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2.5L21 12h-5.2v6h-7.6v-6H3L12 2.5z"/><rect x="8.2" y="19.6" width="7.6" height="2.6" rx="0.6"/></svg>"#;

struct HandleGuard(Option<HANDLE>);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    run_settings_window();
}

fn run_settings_window() {
    unsafe {
        let _mutex_guard = HandleGuard(CreateMutexW(None, false, SETTINGS_MUTEX_NAME).ok());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let title_wide: Vec<u16> = SETTINGS_WINDOW_TITLE
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            if let Ok(existing) = FindWindowW(PCWSTR::null(), PCWSTR(title_wide.as_ptr()))
                && !existing.is_invalid()
            {
                let _ = ShowWindow(existing, SW_RESTORE);
                let _ = SetForegroundWindow(existing);
            }
            return;
        }

        let initial_appearance = if detect_system_dark_mode() {
            Appearance::Dark
        } else {
            Appearance::Light
        };

        let _ = run_app(
            AppSource::Rust(Root::of::<SettingsRoot>()),
            AppOptions {
                app_id: "com.inputtip.settings".to_owned(),
                title: SETTINGS_WINDOW_TITLE.to_owned(),
                size: (880, 640),
                appearance: initial_appearance,
                limits: Limits::standalone(),
                ..Default::default()
            },
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavSection {
    Status,
    Appearance,
    Behavior,
    Gaming,
    About,
}

impl NavSection {
    const ALL: [Self; 5] = [
        Self::Status,
        Self::Appearance,
        Self::Behavior,
        Self::Gaming,
        Self::About,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Status => "状态",
            Self::Appearance => "外观",
            Self::Behavior => "触发与定位",
            Self::Gaming => "游戏与安全",
            Self::About => "关于",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Status => "控制后台输入法提示服务的启停、退出与开机自启",
            Self::Appearance => "调整提示浮窗的视觉预设、尺寸边框与各语言配色",
            Self::Behavior => "配置浮窗触发时机、隐藏规则以及相对光标的停靠位置",
            Self::Gaming => "在全屏、鼠标锁定与游戏反作弊场景下自动避让",
            Self::About => "查看版本信息、管理配置文件或恢复默认设置",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Status => IconName::CircleCheck,
            Self::Appearance => IconName::Sparkles,
            Self::Behavior => IconName::Keyboard,
            Self::Gaming => IconName::Lock,
            Self::About => IconName::Info,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorSlot {
    Cn,
    En,
    Jp,
    Kr,
    Caps,
    Text,
}

impl ColorSlot {
    const ALL: [Self; 6] = [
        Self::Cn,
        Self::En,
        Self::Jp,
        Self::Kr,
        Self::Caps,
        Self::Text,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Cn => "中文",
            Self::En => "英文",
            Self::Jp => "日文",
            Self::Kr => "韩文",
            Self::Caps => "大写",
            Self::Text => "文字",
        }
    }

    fn get(self, cfg: &AppConfig) -> [u8; 3] {
        match self {
            Self::Cn => cfg.color_cn,
            Self::En => cfg.color_en,
            Self::Jp => cfg.color_jp,
            Self::Kr => cfg.color_kr,
            Self::Caps => cfg.color_caps,
            Self::Text => cfg.color_text,
        }
    }

    fn set(self, cfg: &mut AppConfig, rgb: [u8; 3]) {
        match self {
            Self::Cn => cfg.color_cn = rgb,
            Self::En => cfg.color_en = rgb,
            Self::Jp => cfg.color_jp = rgb,
            Self::Kr => cfg.color_kr = rgb,
            Self::Caps => cfg.color_caps = rgb,
            Self::Text => cfg.color_text = rgb,
        }
    }
}

const COLOR_SWATCHES: [[u8; 3]; 12] = [
    [0, 122, 255],   // macOS Blue
    [0, 120, 212],   // Fluent Azure
    [58, 58, 60],    // macOS Charcoal
    [42, 46, 54],    // Fluent Slate
    [52, 199, 89],   // macOS Green
    [16, 137, 62],   // Emerald
    [175, 82, 222],  // macOS Purple
    [122, 56, 178],  // Royal Violet
    [255, 149, 0],   // macOS Orange
    [255, 59, 48],   // macOS Red
    [255, 255, 255], // Pure White
    [24, 28, 36],    // Deep Ink
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct DaemonStatusInfo {
    state: DaemonRuntimeState,
    dot_rgb: [u8; 3],
    label: String,
    detail: String,
}

impl DaemonStatusInfo {
    fn from_runtime(state: DaemonRuntimeState) -> Self {
        match &state {
            DaemonRuntimeState::NotRunning => Self {
                state,
                dot_rgb: [217, 119, 6],
                label: "后台未运行".into(),
                detail: "托盘守护进程当前未启动，点击下方按钮可立即启动后台服务。".into(),
            },
            DaemonRuntimeState::Paused => Self {
                state,
                dot_rgb: [148, 163, 184],
                label: "已手动暂停".into(),
                detail: "已卸载所有监听钩子并隐藏浮窗；点击“启用提示”或从托盘菜单即可恢复。".into(),
            },
            DaemonRuntimeState::AutoPaused(ac) => Self {
                dot_rgb: [245, 158, 11],
                label: format!("自动暂停中 ({ac})"),
                detail: format!(
                    "检测到反作弊 {ac} 正在运行，已自动卸载全部监听钩子；关闭游戏后将自动恢复。"
                ),
                state,
            },
            DaemonRuntimeState::Running => Self {
                state,
                dot_rgb: [34, 197, 94],
                label: "运行中".into(),
                detail: "后台服务正在监听输入法状态，并将在可编辑输入框光标旁弹出提示。".into(),
            },
        }
    }

    fn is_daemon_running(&self) -> bool {
        !matches!(self.state, DaemonRuntimeState::NotRunning)
    }

    fn is_auto_paused(&self) -> bool {
        matches!(self.state, DaemonRuntimeState::AutoPaused(_))
    }
}

fn query_daemon_status() -> DaemonStatusInfo {
    DaemonStatusInfo::from_runtime(query_daemon_runtime_state())
}

fn cls(s: &'static str) -> Option<SharedString> {
    Some(SharedString::from(s))
}

fn rgb_col(c: [u8; 3]) -> AdaptiveColor {
    AdaptiveColor::from(Color::rgba(c[0], c[1], c[2], 255))
}

fn rgba_col(c: [u8; 3], alpha: f32) -> AdaptiveColor {
    AdaptiveColor::from(Color::rgba(
        c[0],
        c[1],
        c[2],
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    ))
}

pub(crate) fn rgb_to_hsla(rgb: [u8; 3]) -> Hsla {
    Hsla::from(Color::rgba(rgb[0], rgb[1], rgb[2], 255))
}

pub(crate) fn hsla_to_rgb(hsla: Hsla) -> [u8; 3] {
    let c = Color::from(hsla);
    [(c.0 >> 24) as u8, (c.0 >> 16) as u8, (c.0 >> 8) as u8]
}

fn format_hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

pub(crate) fn format_ratio(r: f32) -> String {
    let s = format!("{:.2}", r);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}:1")
}

pub(crate) fn format_px(v: f32) -> String {
    let s = format!("{:.1}", v);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed} px")
}

#[derive(Debug, Clone, Copy)]
struct PreviewStateSpec {
    glyph: &'static str,
    title: &'static str,
    is_caps_arrow: bool,
    rgb: [u8; 3],
}

const PREVIEW_STATE_COUNT: usize = 7;

fn preview_state_info(idx: usize, cfg: &AppConfig) -> PreviewStateSpec {
    match idx {
        0 => PreviewStateSpec {
            glyph: "中",
            title: "中文",
            is_caps_arrow: false,
            rgb: cfg.color_cn,
        },
        1 => PreviewStateSpec {
            glyph: "a",
            title: "组合英文",
            is_caps_arrow: false,
            rgb: cfg.color_en,
        },
        2 => PreviewStateSpec {
            glyph: "A",
            title: "组合大写",
            is_caps_arrow: false,
            rgb: cfg.color_caps,
        },
        3 => PreviewStateSpec {
            glyph: "EN",
            title: "纯英文",
            is_caps_arrow: false,
            rgb: cfg.color_en,
        },
        4 => PreviewStateSpec {
            glyph: "⇪",
            title: "纯英大写",
            is_caps_arrow: true,
            rgb: cfg.color_caps,
        },
        5 => PreviewStateSpec {
            glyph: "あ",
            title: "日文",
            is_caps_arrow: false,
            rgb: cfg.color_jp,
        },
        _ => PreviewStateSpec {
            glyph: "가",
            title: "韩文",
            is_caps_arrow: false,
            rgb: cfg.color_kr,
        },
    }
}

/// Computes visual dimensions `(card_w, card_h, font_sz)` via the shared config formula.
fn compute_badge_dims(idx: usize, cfg: &AppConfig) -> (f32, f32, f32) {
    let spec = preview_state_info(idx, cfg);
    let (w, h, font_sz) = compute_badge_card_size(
        spec.glyph,
        spec.is_caps_arrow,
        cfg.badge_height,
        cfg.font_size,
        cfg.aspect_ratio,
        1.0,
    );
    (w as f32, h as f32, font_sz)
}

#[derive(Clone, Copy)]
struct ConfigStore {
    cfg: Signal<AppConfig>,
    last_mtime: Signal<Option<SystemTime>>,
    last_local_commit: Signal<Option<Instant>>,
}

impl ConfigStore {
    /// Live in-memory update for continuous drags (zero disk/registry I/O).
    fn preview(self, mutate: impl FnOnce(&mut AppConfig)) {
        let mut next = self.cfg.get_untracked();
        mutate(&mut next);
        next.sanitize();
        self.cfg.set(next);
    }

    /// Persist `config.toml` and notify daemon once without touching `HKCU\Run`.
    fn commit(self, mutate: impl FnOnce(&mut AppConfig)) {
        self.preview(mutate);
        let cfg = self.cfg.get_untracked();
        if cfg.save_config_only().is_ok() {
            self.last_mtime.set(AppConfig::config_mtime());
            self.last_local_commit.set(Some(Instant::now()));
            notify_daemon_reload();
        }
    }

    /// Persist `config.toml` AND sync `HKCU\Run` autostart registry.
    fn commit_with_autostart(self, mutate: impl FnOnce(&mut AppConfig)) {
        self.preview(mutate);
        let cfg = self.cfg.get_untracked();
        if cfg.save().is_ok() {
            self.last_mtime.set(AppConfig::config_mtime());
            self.last_local_commit.set(Some(Instant::now()));
            notify_daemon_reload();
        }
    }

    fn recently_committed(self) -> bool {
        self.last_local_commit
            .get_untracked()
            .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
    }
}

#[component]
fn SettingsRoot() -> impl IntoElement {
    ThemeConfig::new(BaseColor::Zinc)
        .color(ThemeColor::Blue)
        .radius(Radius::Medium)
        .apply();

    let mut attrs = WindowAttributes::default();
    attrs.min_size = Some(Some(size(px(740.0), px(520.0))));
    attrs.backdrop = Some(Backdrop::Window);

    desktop::window()
        .id("settings")
        .title(SETTINGS_WINDOW_TITLE)
        .default_size(size(px(880.0), px(640.0)))
        .attributes(attrs)
        .content(settings_shell)
}

fn settings_shell() -> impl IntoElement {
    let initial_cfg = AppConfig::load();
    let cfg_sig = signal(initial_cfg.clone());
    let last_mtime = signal(AppConfig::config_mtime());
    let last_local_commit = signal(None::<Instant>);
    let store = ConfigStore {
        cfg: cfg_sig,
        last_mtime,
        last_local_commit,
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

    // Sync system theme, detect daemon exit, sync tray toggle/preset edits & auto-pause state live
    set_interval(Duration::from_millis(800), move || {
        let sys_dark = detect_system_dark_mode();
        if sys_dark != is_dark_sig.get_untracked() {
            is_dark_sig.set(sys_dark);
            set_color_scheme(if sys_dark {
                Appearance::Dark
            } else {
                Appearance::Light
            });
        }

        // Reload config if modified externally (e.g. tray pause/enable or tray theme switch)
        let cur_mtime = AppConfig::config_mtime();
        if cur_mtime.is_some() && cur_mtime != last_mtime.get_untracked() {
            last_mtime.set(cur_mtime);
            let reloaded = AppConfig::load();
            if cfg_sig.with_untracked(|cur| *cur != reloaded) {
                anticheat_text.set(reloaded.anticheat_processes.join("\n"));
                blacklist_text.set(reloaded.blacklist_processes.join("\n"));
                cfg_sig.set(reloaded);
            }
        }

        let status = query_daemon_status();
        if status.is_daemon_running() {
            if !saw_daemon_running.get_untracked() {
                saw_daemon_running.set(true);
            }
            // Skip overwriting local toggle state for 300ms right after a local commit while
            // the daemon asynchronously processes msg_reload (prevents one-tick status flicker).
            if store.recently_committed() {
                return;
            }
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
        } else if saw_daemon_running.get_untracked() {
            // Daemon exited (e.g. from tray "退出 InputTip" or exit_on_anticheat): exit settings too
            desktop::quit();
            return;
        }

        if daemon_status.with_untracked(|old| *old != status) {
            daemon_status.set(status);
        }
    });

    view()
        .flex_1()
        .flex_row()
        .size_full()
        .app_class(cls("bg-background/90 text-foreground"))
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
                .child(
                    ui::scroll_area()
                        .app_class(cls("flex-1 w-full"))
                        .child(
                            view()
                                .flex_col()
                                .gap_5()
                                .p_6()
                                .child(dynamic(move || match active_nav.get() {
                                    NavSection::Status => {
                                        build_status_page(store, daemon_status).into_element()
                                    }
                                    NavSection::Appearance => build_appearance_page(
                                        store,
                                        preview_idx,
                                        preview_text,
                                        is_dark_sig,
                                    )
                                    .into_element(),
                                    NavSection::Behavior => {
                                        build_behavior_page(store).into_element()
                                    }
                                    NavSection::Gaming => build_gaming_page(
                                        store,
                                        anticheat_text,
                                        blacklist_text,
                                    )
                                    .into_element(),
                                    NavSection::About => build_about_page(
                                        store,
                                        anticheat_text,
                                        blacklist_text,
                                    )
                                    .into_element(),
                                })),
                        ),
                ),
        )
}

fn build_sidebar(
    active_nav: Signal<NavSection>,
    cfg_sig: Signal<AppConfig>,
    preview_idx: Signal<usize>,
    is_dark_sig: Signal<bool>,
    daemon_status: Signal<DaemonStatusInfo>,
) -> impl IntoElement {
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
                .gap_4()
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
}

fn build_content_header(active_nav: Signal<NavSection>) -> impl IntoElement {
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
}

fn build_status_page(
    store: ConfigStore,
    daemon_status: Signal<DaemonStatusInfo>,
) -> impl IntoElement {
    let cfg_sig = store.cfg;
    let is_running_daemon = computed(move || daemon_status.with(|s| s.is_daemon_running()));
    let is_auto_paused = computed(move || daemon_status.with(|s| s.is_auto_paused()));

    view()
        .flex_col()
        .gap_5()
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(
                    ui::card_header()
                        .child(ui::card_title("服务控制"))
                        .child(ui::card_description(
                            "此处与托盘右键菜单的启用/暂停双向同步；游戏触发自动暂停期间将锁定状态切换，关闭游戏后自动恢复。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_4()
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap_3()
                                    .p_4()
                                    .rounded_lg()
                                    .app_class(cls("border border-border bg-muted/40"))
                                    .child(
                                        view()
                                            .w(px(12.0))
                                            .h(px(12.0))
                                            .rounded(px(6.0))
                                            .bg(move || rgb_col(daemon_status.with(|s| s.dot_rgb))),
                                    )
                                    .child(
                                        view()
                                            .flex_col()
                                            .gap_1()
                                            .flex_1()
                                            .child(
                                                text(move || daemon_status.with(|s| s.label.clone()))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .app_class(cls("text-sm text-foreground")),
                                            )
                                            .child(
                                                text(move || daemon_status.with(|s| s.detail.clone()))
                                                    .app_class(cls("text-xs text-muted-foreground")),
                                            ),
                                    ),
                            )
                            .child(dynamic(move || {
                                if is_running_daemon.get() {
                                    view()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_2()
                                        .child(
                                            ui::button("启用提示")
                                                .sm()
                                                .icon(IconName::CircleCheck)
                                                .disabled(move || {
                                                    is_auto_paused.get()
                                                        || cfg_sig.with(|c| c.enabled)
                                                })
                                                .on_press(move || {
                                                    store.commit(|c| c.enabled = true);
                                                    daemon_status.set(
                                                        DaemonStatusInfo::from_runtime(
                                                            DaemonRuntimeState::Running,
                                                        ),
                                                    );
                                                }),
                                        )
                                        .child(
                                            ui::button("暂停提示")
                                                .outline()
                                                .sm()
                                                .icon(IconName::EyeOff)
                                                .disabled(move || {
                                                    is_auto_paused.get()
                                                        || cfg_sig.with(|c| !c.enabled)
                                                })
                                                .on_press(move || {
                                                    store.commit(|c| c.enabled = false);
                                                    daemon_status.set(
                                                        DaemonStatusInfo::from_runtime(
                                                            DaemonRuntimeState::Paused,
                                                        ),
                                                    );
                                                }),
                                        )
                                        .child(
                                            ui::button("退出程序")
                                                .destructive()
                                                .sm()
                                                .icon(IconName::LogOut)
                                                .on_press(move || {
                                                    notify_daemon_exit();
                                                    desktop::quit();
                                                }),
                                        )
                                        .into_element()
                                } else {
                                    view()
                                        .flex_row()
                                        .flex_wrap()
                                        .gap_2()
                                        .child(
                                            ui::button("启动后台服务")
                                                .sm()
                                                .icon(IconName::CircleCheck)
                                                .on_press(move || {
                                                    spawn_daemon_subprocess();
                                                }),
                                        )
                                        .child(
                                            ui::button("退出设置")
                                                .destructive()
                                                .sm()
                                                .icon(IconName::LogOut)
                                                .on_press(move || {
                                                    desktop::quit();
                                                }),
                                        )
                                        .into_element()
                                }
                            })),
                    ),
                ),
        )
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(ui::card_header().child(ui::card_title("启动项")))
                .child(
                    ui::card_content().child(switch_setting_row(
                        "开机自动启动",
                        Some("随 Windows 登录自动在系统托盘启动 InputTip 后台服务"),
                        move || cfg_sig.with(|c| c.launch_at_startup),
                        move |v| {
                            store.commit_with_autostart(|c| {
                                c.launch_at_startup = v;
                            });
                        },
                    )),
                ),
        )
}

fn build_appearance_page(
    store: ConfigStore,
    preview_idx: Signal<usize>,
    preview_text: Signal<String>,
    is_dark_sig: Signal<bool>,
) -> impl IntoElement {
    view()
        .flex_col()
        .gap_5()
        .child(build_live_preview_card(
            store.cfg,
            preview_idx,
            preview_text,
            is_dark_sig,
        ))
        .child(build_presets_and_material_card(store))
        .child(build_geometry_card(store))
        .child(build_color_palette_card(store))
}

fn build_live_preview_card(
    cfg_sig: Signal<AppConfig>,
    preview_idx: Signal<usize>,
    preview_text: Signal<String>,
    is_dark_sig: Signal<bool>,
) -> impl IntoElement {
    let stage_size = signal(Size::<Points>::new(px(520.0), px(152.0)));
    let input_box = signal(Bounds::<Points>::new(
        Point::new(px(20.0), px(56.0)),
        Size::new(px(480.0), px(38.0)),
    ));
    let caret_local = signal(Bounds::<Points>::new(
        Point::new(px(164.0), px(9.0)),
        Size::new(px(2.0), px(20.0)),
    ));
    // Precompute input classes once instead of formatting inside a reactive closure
    let preview_input_class = SharedString::from(format!(
        "{} bg-background text-foreground h-10 px-3.5 text-sm",
        ui::input_classes()
    ));

    let badge_pos = computed(move || {
        let cfg = cfg_sig.get();
        let idx = preview_idx.get();
        let (badge_w, badge_h, _) = compute_badge_dims(idx, &cfg);
        let stage = stage_size.get();
        let ib = input_box.get();
        let cl = caret_local.get();

        let caret_left = ib.origin.x.0 + cl.origin.x.0;
        let caret_right = caret_left + cl.size.width.0.max(1.5);
        let caret_top = ib.origin.y.0 + cl.origin.y.0;
        let caret_bottom = caret_top + cl.size.height.0.max(18.0);

        let ox = cfg.offset_x as f32;
        let oy = cfg.offset_y as f32;

        let (raw_x, raw_y) = match cfg.anchor {
            BadgeAnchor::BottomRight => (caret_right + ox, caret_bottom + oy),
            BadgeAnchor::TopRight => (caret_right + ox, caret_top - badge_h - oy),
            BadgeAnchor::BottomLeft => (caret_left - badge_w - ox, caret_bottom + oy),
            BadgeAnchor::TopLeft => (caret_left - badge_w - ox, caret_top - badge_h - oy),
        };

        let max_x = (stage.width.0 - badge_w - 8.0).max(8.0);
        let max_y = (stage.height.0 - badge_h - 8.0).max(8.0);
        (raw_x.clamp(8.0, max_x), raw_y.clamp(8.0, max_y))
    });

    let state_pills: Vec<AnyElement> = (0..PREVIEW_STATE_COUNT)
        .map(|idx| {
            let selected = computed(move || preview_idx.get() == idx);
            let spec_static = preview_state_info(idx, &AppConfig::default());
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_2p5()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .app_class(move || {
                    if selected.get() {
                        cls("bg-primary text-primary-foreground shadow-xs")
                    } else {
                        cls("border border-border bg-card text-foreground hover:bg-accent")
                    }
                })
                .on_press(move || preview_idx.set(idx))
                .child(if spec_static.is_caps_arrow {
                    svg(ImageSrc::svg_markup(CAPS_ARROW_SVG))
                        .size(px(12.0))
                        .into_element()
                } else {
                    text(spec_static.glyph)
                        .font_weight(FontWeight::SEMIBOLD)
                        .app_class(cls("text-xs"))
                        .into_element()
                })
                .child(
                    text(spec_static.title).app_class(move || {
                        if selected.get() {
                            cls("text-xs text-primary-foreground/90")
                        } else {
                            cls("text-xs text-muted-foreground")
                        }
                    }),
                )
                .into_element()
        })
        .collect();

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .child(ui::card_title("交互预览"))
                .child(ui::card_description(
                    "在下方真实输入框内点击、输入或按方向键移动光标，浮窗将常驻并实时跟随；点击下方状态标签切换语言样式。",
                )),
        )
        .child(
            ui::card_content().child(
                view()
                    .flex_col()
                    .gap_3()
                    .child(
                        view()
                            .w_full()
                            .h(px(152.0))
                            .rounded_lg()
                            .relative()
                            .px_5()
                            .items_center()
                            .justify_center()
                            .app_class(cls("border border-border overflow-hidden"))
                            .bg(move || {
                                if is_dark_sig.get() {
                                    rgb_col([24, 26, 33])
                                } else {
                                    rgb_col([244, 246, 250])
                                }
                            })
                            .on_layout(move |b: &Bounds<Points>| {
                                stage_size.set(b.size);
                            })
                            .child(
                                view()
                                    .w_full()
                                    .on_layout(move |b: &Bounds<Points>| {
                                        input_box.set(*b);
                                    })
                                    .child(
                                        nsh_core::element::input()
                                            .app_class(Some(preview_input_class))
                                            .value(move || preview_text.get())
                                            .placeholder("在这里输入文字或点击移动光标...")
                                            .on_change(move |val: &str| {
                                                preview_text.set(val.to_string());
                                            })
                                            .on_caret_move(move |e: &CaretEvent| {
                                                if e.bounds.size.height.0 > 0.5 {
                                                    caret_local.set(e.bounds);
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                view()
                                    .absolute()
                                    .pointer_events(PointerEvents::None)
                                    .left(move || px(badge_pos.with(|p| p.0)))
                                    .top(move || px(badge_pos.with(|p| p.1)))
                                    .child(build_live_badge_preview(
                                        cfg_sig,
                                        preview_idx,
                                        is_dark_sig,
                                    )),
                            ),
                    )
                    .child(view().flex_row().flex_wrap().gap_1p5().children(state_pills)),
            ),
        )
}

#[derive(Clone, PartialEq)]
struct BadgePreviewMetrics {
    glyph: &'static str,
    is_caps_arrow: bool,
    card_w: f32,
    card_h: f32,
    radius: f32,
    font_sz: f32,
    bg_color: AdaptiveColor,
    fg_color: AdaptiveColor,
    border_col: AdaptiveColor,
    inner_border: bool,
    inner_border_col: AdaptiveColor,
    inner_radius: f32,
    bold: bool,
}

fn build_live_badge_preview(
    cfg_sig: Signal<AppConfig>,
    preview_idx: Signal<usize>,
    is_dark_sig: Signal<bool>,
) -> impl IntoElement {
    let badge_metrics = computed(move || {
        let cfg = cfg_sig.get();
        let idx = preview_idx.get();
        let is_dark = is_dark_sig.get();
        let spec = preview_state_info(idx, &cfg);
        let bg_rgb = spec.rgb;
        let (card_w, card_h, font_sz) = compute_badge_dims(idx, &cfg);

        let is_sys = cfg.backdrop.is_system_material();
        let radius = if is_sys {
            if cfg.corner_radius > 0.05 { 4.0 } else { 0.0 }
        } else {
            (card_h * 0.5 * cfg.corner_radius).min(card_w.min(card_h) * 0.5)
        };

        let bg_color = if is_sys {
            let base = if is_dark {
                [38, 41, 49]
            } else {
                [244, 246, 250]
            };
            let t = cfg.material_tint.clamp(0.0, 0.65);
            let mix = |a: u8, b: u8| ((a as f32) * (1.0 - t) + (b as f32) * t).round() as u8;
            rgba_col(
                [
                    mix(base[0], bg_rgb[0]),
                    mix(base[1], bg_rgb[1]),
                    mix(base[2], bg_rgb[2]),
                ],
                0.88,
            )
        } else {
            rgba_col(bg_rgb, cfg.opacity)
        };

        let fg_rgb = if is_sys && cfg.auto_text_color && cfg.material_tint < 0.45 {
            if is_dark {
                [246, 248, 252]
            } else {
                [24, 28, 36]
            }
        } else {
            cfg.color_text
        };

        let border_col = if is_sys {
            if is_dark {
                rgba_col([255, 255, 255], 0.16)
            } else {
                rgba_col([0, 0, 0], 0.14)
            }
        } else if cfg.theme == BadgeTheme::MacOsPill {
            rgba_col([255, 255, 255], 0.10)
        } else {
            rgba_col([255, 255, 255], 0.24)
        };

        let inner_border_col = if is_sys {
            if is_dark {
                rgba_col([255, 255, 255], 0.28)
            } else {
                rgba_col([0, 0, 0], 0.24)
            }
        } else {
            let lum = 0.299 * (bg_rgb[0] as f32 / 255.0)
                + 0.587 * (bg_rgb[1] as f32 / 255.0)
                + 0.114 * (bg_rgb[2] as f32 / 255.0);
            if lum > 0.72 {
                rgba_col([0, 0, 0], 0.30)
            } else {
                rgba_col([255, 255, 255], 0.36)
            }
        };

        let inner_radius = if radius <= 0.5 {
            0.0
        } else {
            (radius - 2.5).max(1.0)
        };

        let bold = matches!(cfg.theme, BadgeTheme::Win8Classic | BadgeTheme::MacOsPill);
        BadgePreviewMetrics {
            glyph: spec.glyph,
            is_caps_arrow: spec.is_caps_arrow,
            card_w,
            card_h,
            radius,
            font_sz,
            bg_color,
            fg_color: rgb_col(fg_rgb),
            border_col,
            inner_border: cfg.inner_border,
            inner_border_col,
            inner_radius,
            bold,
        }
    });

    // Borrowed `.with(...)` reads avoid cloning BadgePreviewMetrics 11x per tick
    let is_caps_arrow = computed(move || badge_metrics.with(|m| m.is_caps_arrow));
    let has_inner_border = computed(move || badge_metrics.with(|m| m.inner_border));

    view()
        .relative()
        .items_center()
        .justify_center()
        .border_1()
        .app_class(cls("shadow-md"))
        .w(move || px(badge_metrics.with(|m| m.card_w)))
        .h(move || px(badge_metrics.with(|m| m.card_h)))
        .rounded(move || px(badge_metrics.with(|m| m.radius)))
        .bg(move || badge_metrics.with(|m| m.bg_color))
        .border_color(move || badge_metrics.with(|m| m.border_col))
        .child(dynamic(move || {
            has_inner_border.get().then(|| {
                view()
                    .absolute()
                    .inset(px(2.5))
                    .border_1()
                    .pointer_events(PointerEvents::None)
                    .rounded(move || px(badge_metrics.with(|m| m.inner_radius)))
                    .border_color(move || badge_metrics.with(|m| m.inner_border_col))
                    .into_element()
            })
        }))
        .child(dynamic(move || {
            if is_caps_arrow.get() {
                svg(ImageSrc::svg_markup(CAPS_ARROW_SVG))
                    .size(move || {
                        badge_metrics.with(|m| px((m.font_sz * 0.96).min(m.card_h * 0.62)))
                    })
                    .text_color(move || badge_metrics.with(|m| m.fg_color))
                    .into_element()
            } else {
                text(move || badge_metrics.with(|m| m.glyph))
                    .text_size(move || px(badge_metrics.with(|m| m.font_sz)))
                    .text_color(move || badge_metrics.with(|m| m.fg_color))
                    .font_weight(FontWeight::SEMIBOLD)
                    .style_when(
                        move || badge_metrics.with(|m| m.bold),
                        |s| s.font_weight(FontWeight::BOLD),
                    )
                    .into_element()
            }
        }))
}

fn build_presets_and_material_card(store: ConfigStore) -> impl IntoElement {
    let cfg_sig = store.cfg;
    let preset_cards: Vec<AnyElement> = [
        (BadgeTheme::FluentCapsule, "圆角系统材质 · 自适应深浅"),
        (BadgeTheme::MacOsPill, "1.3:1 彩色胶囊 · 全圆角"),
        (BadgeTheme::Win8Classic, "直角系统材质 · 经典内边框"),
    ]
    .into_iter()
    .map(|(preset, desc)| {
        let selected = computed(move || cfg_sig.with(|c| c.theme == preset));
        let (thumb_w, thumb_h, thumb_r, thumb_bg, thumb_fg, thumb_border, has_inner) =
            match preset {
                BadgeTheme::FluentCapsule => (
                    26.0,
                    26.0,
                    6.0,
                    rgba_col([236, 240, 247], 0.92),
                    rgb_col([28, 32, 40]),
                    rgba_col([0, 0, 0], 0.14),
                    false,
                ),
                BadgeTheme::MacOsPill => (
                    34.0,
                    26.0,
                    13.0,
                    rgb_col([0, 122, 255]),
                    rgb_col([255, 255, 255]),
                    rgba_col([255, 255, 255], 0.12),
                    false,
                ),
                BadgeTheme::Win8Classic => (
                    26.0,
                    26.0,
                    0.0,
                    rgba_col([236, 240, 247], 0.92),
                    rgb_col([28, 32, 40]),
                    rgba_col([0, 0, 0], 0.18),
                    true,
                ),
            };

        let mut thumb = view()
            .relative()
            .w(px(thumb_w))
            .h(px(thumb_h))
            .rounded(px(thumb_r))
            .bg(thumb_bg)
            .border_1()
            .border_color(thumb_border)
            .items_center()
            .justify_center()
            .app_class(cls("shadow-sm"));

        if has_inner {
            thumb = thumb.child(
                view()
                    .absolute()
                    .inset(px(2.5))
                    .border_1()
                    .border_color(rgba_col([0, 0, 0], 0.24))
                    .pointer_events(PointerEvents::None),
            );
        }

        thumb = thumb.child(
            text("中")
                .text_size(px(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(thumb_fg),
        );

        view()
            .flex_1()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .cursor_pointer()
            .app_class(move || {
                if selected.get() {
                    cls("border-2 border-primary bg-primary/5")
                } else {
                    cls("border border-border bg-card hover:bg-accent/50")
                }
            })
            .on_press(move || {
                store.commit(|c| c.apply_theme_preset(preset));
            })
            .child(
                view()
                    .w_full()
                    .h(px(48.0))
                    .rounded_md()
                    .items_center()
                    .justify_center()
                    .app_class(cls("bg-muted/60"))
                    .child(thumb),
            )
            .child(
                view()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text(preset.label())
                                    .font_weight(FontWeight::MEDIUM)
                                    .app_class(cls("text-sm text-foreground")),
                            )
                            .child(dynamic(move || {
                                selected.get().then(|| {
                                    ui::icon(IconName::CircleCheck)
                                        .app_class(cls("size-4 text-primary"))
                                        .into_element()
                                })
                            })),
                    )
                    .child(text(desc).app_class(cls("text-xs text-muted-foreground"))),
            )
            .into_element()
    })
    .collect();

    let mat_buttons: Vec<AnyElement> = [
        (
            BackdropMaterial::System,
            "Win11 原生云母 / Win10 亚克力，自动跟随系统深浅色",
        ),
        (
            BackdropMaterial::Solid,
            "Direct2D 纯色卡片，支持任意圆角与透明阴影",
        ),
    ]
    .into_iter()
    .map(|(mat, desc)| {
        let selected = computed(move || cfg_sig.with(|c| c.backdrop == mat));
        view()
            .flex_1()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2p5()
            .rounded_lg()
            .cursor_pointer()
            .app_class(move || {
                if selected.get() {
                    cls("border-2 border-primary bg-primary/5")
                } else {
                    cls("border border-border bg-card hover:bg-accent/50")
                }
            })
            .on_press(move || {
                store.commit(|c| c.backdrop = mat);
            })
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(mat.label())
                            .font_weight(FontWeight::MEDIUM)
                            .app_class(cls("text-sm text-foreground")),
                    )
                    .child(dynamic(move || {
                        selected.get().then(|| {
                            ui::icon(IconName::Check)
                                .app_class(cls("size-4 text-primary"))
                                .into_element()
                        })
                    })),
            )
            .child(text(desc).app_class(cls("text-xs text-muted-foreground")))
            .into_element()
    })
    .collect();

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .child(ui::card_title("预设与材质"))
                .child(ui::card_description("选择视觉预设快速应用，或自由切换背景材质。")),
        )
        .child(
            ui::card_content().child(
                view()
                    .flex_col()
                    .gap_4()
                    .child(view().flex_row().gap_3().children(preset_cards))
                    .child(ui::separator())
                    .child(
                        view()
                            .flex_col()
                            .gap_2()
                            .child(
                                text("背景材质")
                                    .font_weight(FontWeight::MEDIUM)
                                    .app_class(cls("text-sm text-foreground")),
                            )
                            .child(view().flex_row().gap_3().children(mat_buttons)),
                    ),
            ),
        )
}

fn build_geometry_card(store: ConfigStore) -> impl IntoElement {
    let cfg_sig = store.cfg;
    let is_sys = computed(move || cfg_sig.with(|c| c.backdrop.is_system_material()));

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .child(ui::card_title("尺寸与边框"))
                .child(ui::card_description(
                    "外框尺寸、文字大小与圆角均可独立微调，左侧边栏可实时对照效果。",
                )),
        )
        .child(
            ui::card_content().child(
                view()
                    .flex_col()
                    .gap_4()
                    .child(slider_setting_row(
                        "外框高度",
                        None,
                        move || format_px(cfg_sig.with(|c| c.badge_height)),
                        move || cfg_sig.with(|c| c.badge_height) as f64,
                        18.0,
                        56.0,
                        1.0,
                        move |v| store.preview(|c| c.badge_height = v as f32),
                        move |v| store.commit(|c| c.badge_height = v as f32),
                    ))
                    .child(ui::separator())
                    .child(slider_setting_row(
                        "文字大小",
                        None,
                        move || format_px(cfg_sig.with(|c| c.font_size)),
                        move || cfg_sig.with(|c| c.font_size) as f64,
                        8.0,
                        28.0,
                        0.5,
                        move |v| store.preview(|c| c.font_size = v as f32),
                        move |v| store.commit(|c| c.font_size = v as f32),
                    ))
                    .child(ui::separator())
                    .child(
                        view()
                            .flex_col()
                            .gap_2()
                            .child(slider_setting_row(
                                "宽高比",
                                None,
                                move || format_ratio(cfg_sig.with(|c| c.aspect_ratio)),
                                move || (cfg_sig.with(|c| c.aspect_ratio) * 100.0).round() as f64,
                                75.0,
                                220.0,
                                5.0,
                                move |v| {
                                    store.preview(|c| {
                                        c.aspect_ratio = (v as f32) / 100.0;
                                    });
                                },
                                move |v| {
                                    store.commit(|c| {
                                        c.aspect_ratio = (v as f32) / 100.0;
                                    });
                                },
                            ))
                            .child(
                                view()
                                    .flex_row()
                                    .gap_2()
                                    .child(quick_ratio_btn("1:1", 1.0, store))
                                    .child(quick_ratio_btn("1.3:1", 1.3, store))
                                    .child(quick_ratio_btn("1.5:1", 1.5, store))
                                    .child(quick_ratio_btn("1.8:1", 1.8, store)),
                            ),
                    )
                    .child(ui::separator())
                    .child(
                        view()
                            .flex_col()
                            .gap_2()
                            .child(slider_setting_row(
                                "圆角",
                                Some("系统材质下 0% 为 Win8 直角，大于 5% 启用 Windows 原生小圆角"),
                                move || {
                                    format!(
                                        "{}%",
                                        (cfg_sig.with(|c| c.corner_radius) * 100.0).round() as i32
                                    )
                                },
                                move || (cfg_sig.with(|c| c.corner_radius) * 100.0).round() as f64,
                                0.0,
                                100.0,
                                2.0,
                                move |v| {
                                    store.preview(|c| {
                                        c.corner_radius = (v as f32) / 100.0;
                                    });
                                },
                                move |v| {
                                    store.commit(|c| {
                                        c.corner_radius = (v as f32) / 100.0;
                                    });
                                },
                            ))
                            .child(
                                view()
                                    .flex_row()
                                    .gap_2()
                                    .child(quick_radius_btn("0%", 0.0, store))
                                    .child(quick_radius_btn("58%", 0.58, store))
                                    .child(quick_radius_btn("100%", 1.0, store)),
                            ),
                    )
                    .child(ui::separator())
                    .child(switch_setting_row(
                        "内边框",
                        Some("在浮窗内侧绘制经典 Win8 风格内嵌细边框"),
                        move || cfg_sig.with(|c| c.inner_border),
                        move |v| store.commit(|c| c.inner_border = v),
                    ))
                    .child(ui::separator())
                    .child(dynamic(move || {
                        if is_sys.get() {
                            view()
                                .flex_col()
                                .gap_4()
                                .child(slider_setting_row(
                                    "材质染色",
                                    Some("将当前输入法状态颜色以半透明色调混入系统材质表面"),
                                    move || {
                                        format!(
                                            "{}%",
                                            (cfg_sig.with(|c| c.material_tint) * 100.0).round()
                                                as i32
                                        )
                                    },
                                    move || {
                                        (cfg_sig.with(|c| c.material_tint) * 100.0).round() as f64
                                    },
                                    0.0,
                                    60.0,
                                    1.0,
                                    move |v| {
                                        store.preview(|c| {
                                            c.material_tint = (v as f32) / 100.0;
                                        });
                                    },
                                    move |v| {
                                        store.commit(|c| {
                                            c.material_tint = (v as f32) / 100.0;
                                        });
                                    },
                                ))
                                .child(switch_setting_row(
                                    "文字自动适配深浅色",
                                    Some("系统材质下自动选择高对比度文字颜色，关闭后固定使用下方文字配色"),
                                    move || cfg_sig.with(|c| c.auto_text_color),
                                    move |v| store.commit(|c| c.auto_text_color = v),
                                ))
                                .into_element()
                        } else {
                            slider_setting_row(
                                "不透明度",
                                Some("控制纯色卡片的整体透明度"),
                                move || {
                                    format!(
                                        "{}%",
                                        (cfg_sig.with(|c| c.opacity) * 100.0).round() as i32
                                    )
                                },
                                move || (cfg_sig.with(|c| c.opacity) * 100.0).round() as f64,
                                40.0,
                                100.0,
                                1.0,
                                move |v| {
                                    store.preview(|c| {
                                        c.opacity = (v as f32) / 100.0;
                                    });
                                },
                                move |v| {
                                    store.commit(|c| {
                                        c.opacity = (v as f32) / 100.0;
                                    });
                                },
                            )
                            .into_element()
                        }
                    })),
            ),
        )
}

fn quick_ratio_btn(
    label: &'static str,
    target: f32,
    store: ConfigStore,
) -> impl IntoElement {
    let cfg_sig = store.cfg;
    ui::button(label)
        .xs()
        .variant(move || {
            let cur = cfg_sig.with(|c| c.aspect_ratio);
            if (cur - target).abs() < 0.03 {
                ui::ButtonVariant::Secondary
            } else {
                ui::ButtonVariant::Outline
            }
        })
        .on_press(move || {
            store.commit(|c| c.aspect_ratio = target);
        })
}

fn quick_radius_btn(
    label: &'static str,
    target: f32,
    store: ConfigStore,
) -> impl IntoElement {
    let cfg_sig = store.cfg;
    ui::button(label)
        .xs()
        .variant(move || {
            let cur = cfg_sig.with(|c| c.corner_radius);
            if (cur - target).abs() < 0.03 {
                ui::ButtonVariant::Secondary
            } else {
                ui::ButtonVariant::Outline
            }
        })
        .on_press(move || {
            store.commit(|c| c.corner_radius = target);
        })
}

/// Floating popover color picker using NSH's built-in `ui::popover()` + `nsh_base::color_picker()`
/// with per-slot memoization so unrelated slider drags never re-format HEX labels.
fn build_color_palette_card(store: ConfigStore) -> impl IntoElement {
    let cfg_sig = store.cfg;
    let chips: Vec<AnyElement> = ColorSlot::ALL
        .into_iter()
        .map(|slot| {
            let slot_rgb = computed(move || cfg_sig.with(|c| slot.get(c)));
            let trigger = view()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_lg()
                .cursor_pointer()
                .app_class(cls("border border-border bg-card hover:bg-accent/60"))
                .child(
                    view()
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded(px(5.0))
                        .border_1()
                        .app_class(cls("border-border"))
                        .bg(move || rgb_col(slot_rgb.get())),
                )
                .child(
                    view()
                        .flex_col()
                        .child(
                            text(slot.label())
                                .font_weight(FontWeight::MEDIUM)
                                .app_class(cls("text-xs text-foreground")),
                        )
                        .child(
                            text(move || format_hex(slot_rgb.get()))
                                .app_class(cls("text-xs font-mono text-muted-foreground")),
                        ),
                );

            let swatches: Vec<AnyElement> = COLOR_SWATCHES
                .into_iter()
                .map(|sw| {
                    nsh_base::color_swatch()
                        .color(Some(rgb_to_hsla(sw)))
                        .app_class(cls(
                            "size-5 rounded-sm border border-border cursor-pointer",
                        ))
                        .into_element()
                })
                .collect();

            ui::popover()
                .side(Placement::Top)
                .align(Align::Start)
                .trigger(trigger)
                .child(
                    ui::popover_content()
                        .app_class(cls("w-64 p-3"))
                        .child(
                            nsh_base::color_picker()
                                .value(move || Some(rgb_to_hsla(slot_rgb.get())))
                                .on_change(move |e: &ColorPickerEvent| {
                                    if let ColorPickerEvent::Change(hsla, _) = e {
                                        let rgb = hsla_to_rgb(*hsla);
                                        store.preview(|c| slot.set(c, rgb));
                                    }
                                })
                                .on_change_end(move |e: &ColorPickerEvent| {
                                    if let ColorPickerEvent::ChangeEnd(hsla, _) = e {
                                        let rgb = hsla_to_rgb(*hsla);
                                        store.commit(|c| slot.set(c, rgb));
                                    }
                                })
                                .child(
                                    view()
                                        .flex_col()
                                        .gap_3()
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(
                                                            view()
                                                                .w(px(14.0))
                                                                .h(px(14.0))
                                                                .rounded(px(4.0))
                                                                .border_1()
                                                                .app_class(cls("border-border"))
                                                                .bg(move || {
                                                                    rgb_col(slot_rgb.get())
                                                                }),
                                                        )
                                                        .child(
                                                            text(slot.label())
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .app_class(cls(
                                                                    "text-xs text-foreground",
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    text(move || format_hex(slot_rgb.get()))
                                                        .app_class(cls(
                                                            "text-xs font-mono text-muted-foreground",
                                                        )),
                                                ),
                                        )
                                        .child(
                                            nsh_base::color_area()
                                                .app_class(cls("w-full h-36 rounded-md"))
                                                .panel_class(cls(
                                                    "rounded-md border border-border",
                                                ))
                                                .thumb_class(cls(
                                                    "size-4 rounded-full border-2 border-white shadow-md",
                                                ))
                                                .fill_thumb(true),
                                        )
                                        .child(
                                            nsh_base::color_slider()
                                                .color_space(ColorSpace::Hsb)
                                                .channel(ColorChannel::Hue)
                                                .app_class(cls("w-full h-5 flex items-center"))
                                                .track_class(cls("h-3 w-full rounded-full"))
                                                .thumb_class(cls(
                                                    "size-4 rounded-full border-2 border-white shadow-md",
                                                ))
                                                .fill_thumb(true),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .flex_wrap()
                                                .gap_1p5()
                                                .children(swatches),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    text("HEX").app_class(cls(
                                                        "text-xs text-muted-foreground shrink-0",
                                                    )),
                                                )
                                                .child(
                                                    nsh_base::color_field()
                                                        .format(ColorFormat::Hex)
                                                        .app_class(cls(
                                                            "h-8 flex-1 rounded-md border border-input \
                                                             bg-transparent px-2.5 text-xs font-mono text-foreground",
                                                        )),
                                                ),
                                        ),
                                ),
                        ),
                )
                .into_element()
        })
        .collect();

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .child(ui::card_title("状态配色"))
                .child(ui::card_description(
                    "点击任意状态色块即可弹出浮层取色器，支持色域拖拽、色相条与 HEX 输入。",
                )),
        )
        .child(ui::card_content().child(view().flex_row().flex_wrap().gap_2().children(chips)))
}

fn build_behavior_page(store: ConfigStore) -> impl IntoElement {
    let cfg_sig = store.cfg;
    view()
        .flex_col()
        .gap_5()
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(
                    ui::card_header()
                        .child(ui::card_title("触发与隐藏"))
                        .child(ui::card_description(
                            "按需控制提示浮窗何时出现、何时隐去；总开关与暂停已统一收纳在“状态”页。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_3()
                            .child(switch_setting_row(
                                "获得焦点时提示",
                                Some("切入新的可编辑输入框或终端时弹出当前输入法状态"),
                                move || cfg_sig.with(|c| c.show_on_focus),
                                move |v| store.commit(|c| c.show_on_focus = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "忽略同一输入框重复回焦",
                                Some("点击空白区域再回到同一输入框时不重复打扰"),
                                move || cfg_sig.with(|c| c.ignore_repeat_same_input),
                                move |v| {
                                    store.commit(|c| c.ignore_repeat_same_input = v);
                                },
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "切换语言 / 模式时提示",
                                Some("按 Shift、CapsLock 或 Win+Space 切换输入状态时立即提示"),
                                move || cfg_sig.with(|c| c.show_on_mode_change),
                                move |v| store.commit(|c| c.show_on_mode_change = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "开始打字时立即隐藏",
                                Some("敲下字符键时快速淡出浮窗，避免遮挡输入内容"),
                                move || cfg_sig.with(|c| c.hide_on_typing),
                                move |v| store.commit(|c| c.hide_on_typing = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "密码框内隐藏",
                                Some("聚焦系统或浏览器密码输入框时不显示提示"),
                                move || cfg_sig.with(|c| c.ignore_password),
                                move |v| store.commit(|c| c.ignore_password = v),
                            ))
                            .child(ui::separator())
                            .child(slider_setting_row(
                                "停留时长",
                                Some("浮窗出现后保持可见的毫秒数，超时后平滑淡出"),
                                move || format!("{} ms", cfg_sig.with(|c| c.duration_ms)),
                                move || cfg_sig.with(|c| c.duration_ms) as f64,
                                400.0,
                                3000.0,
                                50.0,
                                move |v| {
                                    store.preview(|c| c.duration_ms = v.round() as u32);
                                },
                                move |v| {
                                    store.commit(|c| c.duration_ms = v.round() as u32);
                                },
                            )),
                    ),
                ),
        )
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(
                    ui::card_header()
                        .child(ui::card_title("位置与偏移"))
                        .child(ui::card_description(
                            "设置浮窗相对文本光标的停靠象限与像素偏移，靠近屏幕边缘时会自动翻转防裁切。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_4()
                            .child(
                                view()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_2()
                                            .child(anchor_tile(BadgeAnchor::TopLeft, store))
                                            .child(anchor_tile(BadgeAnchor::TopRight, store)),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_2()
                                            .child(anchor_tile(BadgeAnchor::BottomLeft, store))
                                            .child(anchor_tile(BadgeAnchor::BottomRight, store)),
                                    ),
                            )
                            .child(ui::separator())
                            .child(slider_setting_row(
                                "水平偏移 (X)",
                                None,
                                move || format!("{} px", cfg_sig.with(|c| c.offset_x)),
                                move || cfg_sig.with(|c| c.offset_x) as f64,
                                -40.0,
                                40.0,
                                1.0,
                                move |v| {
                                    store.preview(|c| c.offset_x = v.round() as i32);
                                },
                                move |v| {
                                    store.commit(|c| c.offset_x = v.round() as i32);
                                },
                            ))
                            .child(slider_setting_row(
                                "垂直偏移 (Y)",
                                None,
                                move || format!("{} px", cfg_sig.with(|c| c.offset_y)),
                                move || cfg_sig.with(|c| c.offset_y) as f64,
                                -40.0,
                                40.0,
                                1.0,
                                move |v| {
                                    store.preview(|c| c.offset_y = v.round() as i32);
                                },
                                move |v| {
                                    store.commit(|c| c.offset_y = v.round() as i32);
                                },
                            )),
                    ),
                ),
        )
}

fn anchor_tile(anchor: BadgeAnchor, store: ConfigStore) -> impl IntoElement {
    let cfg_sig = store.cfg;
    let selected = computed(move || cfg_sig.with(|c| c.anchor == anchor));
    view()
        .flex_1()
        .flex_row()
        .items_center()
        .justify_between()
        .px_3()
        .py_2()
        .rounded_lg()
        .cursor_pointer()
        .app_class(move || {
            if selected.get() {
                cls("border-2 border-primary bg-primary/5")
            } else {
                cls("border border-border bg-card hover:bg-accent/50")
            }
        })
        .on_press(move || store.commit(|c| c.anchor = anchor))
        .child(
            text(anchor.label())
                .font_weight(FontWeight::MEDIUM)
                .app_class(cls("text-sm text-foreground")),
        )
        .child(dynamic(move || {
            selected.get().then(|| {
                ui::icon(IconName::Check)
                    .app_class(cls("size-4 text-primary"))
                    .into_element()
            })
        }))
}

fn build_gaming_page(
    store: ConfigStore,
    anticheat_text: Signal<String>,
    blacklist_text: Signal<String>,
) -> impl IntoElement {
    let cfg_sig = store.cfg;
    view()
        .flex_col()
        .gap_5()
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(
                    ui::card_header()
                        .child(ui::card_title("游戏保护"))
                        .child(ui::card_description(
                            "全程仅使用只读查询，不打开游戏进程句柄，不触发反作弊保护回调。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_3()
                            .child(switch_setting_row(
                                "检测到反作弊时自动暂停",
                                Some("自动卸载所有钩子与输入监听，游戏退出后自动恢复（不改变手动开关）"),
                                move || cfg_sig.with(|c| c.stop_on_anticheat),
                                move |v| store.commit(|c| c.stop_on_anticheat = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "检测到反作弊时直接退出",
                                Some("检测到反作弊后立即彻底退出守护进程与设置窗口"),
                                move || cfg_sig.with(|c| c.exit_on_anticheat),
                                move |v| store.commit(|c| c.exit_on_anticheat = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "全屏窗口自动静默",
                                Some("独占或无边框全屏游戏及全屏视频时暂停弹出提示"),
                                move || cfg_sig.with(|c| c.pause_on_fullscreen),
                                move |v| store.commit(|c| c.pause_on_fullscreen = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "鼠标锁定时自动静默",
                                Some("窗口化 3D/FPS 游戏锁定视角或隐藏指针时暂停弹出提示"),
                                move || cfg_sig.with(|c| c.pause_on_mouse_lock),
                                move |v| store.commit(|c| c.pause_on_mouse_lock = v),
                            )),
                    ),
                ),
        )
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(
                    ui::card_header()
                        .child(ui::card_title("反作弊与排除名单"))
                        .child(ui::card_description(
                            "支持同时填写用户态进程名（.exe）与游戏加载的内核驱动名（.sys）。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_4()
                            .child(
                                view()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                view()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        text("反作弊进程与驱动")
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .app_class(cls("text-sm text-foreground")),
                                                    )
                                                    .child(
                                                        text("每行一个 .exe 或 .sys（如 hoyokprotect.sys），命中时卸载全部监听钩子")
                                                            .app_class(cls("text-xs text-muted-foreground")),
                                                    ),
                                            )
                                            .child(
                                                ui::button("重置")
                                                    .outline()
                                                    .xs()
                                                    .icon(IconName::RotateCcw)
                                                    .on_press(move || {
                                                        let defaults =
                                                            default_anticheat_processes();
                                                        anticheat_text.set(defaults.join("\n"));
                                                        store.commit(|c| {
                                                            c.anticheat_processes = defaults;
                                                        });
                                                    }),
                                            ),
                                    )
                                    .child(
                                        ui::scroll_area()
                                            .app_class(cls(
                                                "h-36 w-full rounded-md border border-input bg-transparent",
                                            ))
                                            .child(
                                                ui::textarea()
                                                    .app_class(cls(
                                                        "font-mono text-xs min-h-32 border-0 shadow-none",
                                                    ))
                                                    .placeholder(Some(SharedString::from(
                                                        "每行一个进程名或驱动名，例如 sguard64.exe 或 hoyokprotect.sys",
                                                    )))
                                                    .value(move || {
                                                        Some(SharedString::from(
                                                            anticheat_text.get(),
                                                        ))
                                                    })
                                                    .on_change(move |val: &SharedString| {
                                                        let s = val.to_string();
                                                        anticheat_text.set(s.clone());
                                                        let parsed = parse_process_lines(&s);
                                                        store.commit(|c| {
                                                            c.anticheat_processes = parsed;
                                                        });
                                                    }),
                                            ),
                                    ),
                            )
                            .child(ui::separator())
                            .child(
                                view()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                view()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        text("排除黑名单")
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .app_class(cls("text-sm text-foreground")),
                                                    )
                                                    .child(
                                                        text("前台窗口命中时仅隐藏浮窗，不影响切回桌面后的即时响应")
                                                            .app_class(cls("text-xs text-muted-foreground")),
                                                    ),
                                            )
                                            .child(
                                                ui::button("补充常见游戏")
                                                    .outline()
                                                    .xs()
                                                    .icon(IconName::Plus)
                                                    .on_press(move || {
                                                        let mut cur = parse_process_lines(
                                                            &blacklist_text.get_untracked(),
                                                        );
                                                        for g in default_game_blacklist() {
                                                            if !cur.contains(&g) {
                                                                cur.push(g);
                                                            }
                                                        }
                                                        blacklist_text.set(cur.join("\n"));
                                                        store.commit(|c| {
                                                            c.blacklist_processes = cur;
                                                        });
                                                    }),
                                            ),
                                    )
                                    .child(
                                        ui::scroll_area()
                                            .app_class(cls(
                                                "h-36 w-full rounded-md border border-input bg-transparent",
                                            ))
                                            .child(
                                                ui::textarea()
                                                    .app_class(cls(
                                                        "font-mono text-xs min-h-32 border-0 shadow-none",
                                                    ))
                                                    .placeholder(Some(SharedString::from(
                                                        "每行一个进程名，例如 cs2.exe",
                                                    )))
                                                    .value(move || {
                                                        Some(SharedString::from(
                                                            blacklist_text.get(),
                                                        ))
                                                    })
                                                    .on_change(move |val: &SharedString| {
                                                        let s = val.to_string();
                                                        blacklist_text.set(s.clone());
                                                        let parsed = parse_process_lines(&s);
                                                        store.commit(|c| {
                                                            c.blacklist_processes = parsed;
                                                        });
                                                    }),
                                            ),
                                    ),
                            ),
                    ),
                ),
        )
}

fn build_about_page(
    store: ConfigStore,
    anticheat_text: Signal<String>,
    blacklist_text: Signal<String>,
) -> impl IntoElement {
    let config_path_str = AppConfig::config_path().display().to_string();

    view()
        .flex_col()
        .gap_5()
        .child(
            ui::card()
                .app_class(cls("gap-3 py-5"))
                .child(
                    ui::card_header()
                        .action(ui::card_action().child(ui::badge("v0.1.0").secondary()))
                        .child(ui::card_title("InputTip"))
                        .child(ui::card_description(
                            "原生 Rust + 纯 CPU SDF / DirectWrite 实现的 Windows 光标旁输入法状态提示工具，常驻守护进程与设置界面解耦，零注入、超低内存占用。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .child(ui::badge("中 / a / A / EN / ⇪").outline())
                            .child(ui::badge("CPU SDF + DirectWrite").outline())
                            .child(ui::badge("只读反作弊保护").outline()),
                    ),
                ),
        )
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(ui::card_header().child(ui::card_title("配置与维护")))
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_4()
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        view()
                                            .flex_col()
                                            .gap_1()
                                            .flex_1()
                                            .child(
                                                text("配置文件")
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .app_class(cls("text-sm text-foreground")),
                                            )
                                            .child(
                                                text(config_path_str).app_class(cls(
                                                    "text-xs font-mono text-muted-foreground",
                                                )),
                                            ),
                                    )
                                    .child(
                                        ui::button("打开目录")
                                            .outline()
                                            .sm()
                                            .icon(IconName::Folder)
                                            .on_press(|| {
                                                tray::open_config_location();
                                            }),
                                    ),
                            )
                            .child(ui::separator())
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        view()
                                            .flex_col()
                                            .gap_0p5()
                                            .child(
                                                text("恢复默认设置")
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .app_class(cls("text-sm text-foreground")),
                                            )
                                            .child(
                                                text("将所有外观、触发与游戏名单恢复为出厂默认值")
                                                    .app_class(cls("text-xs text-muted-foreground")),
                                            ),
                                    )
                                    .child(
                                        ui::button("重置")
                                            .destructive()
                                            .sm()
                                            .icon(IconName::RotateCcw)
                                            .on_press(move || {
                                                let def = AppConfig::default();
                                                anticheat_text
                                                    .set(def.anticheat_processes.join("\n"));
                                                blacklist_text
                                                    .set(def.blacklist_processes.join("\n"));
                                                store.commit_with_autostart(|c| *c = def);
                                            }),
                                    ),
                            ),
                    ),
                ),
        )
}

fn native_switch(
    checked: impl Fn() -> bool + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    nsh_base::switch()
        .checked(checked)
        .on_change(move |v: &bool| on_change(*v))
        .app_class(cls(
            "inline-flex shrink-0 h-5 w-9 items-center rounded-full p-0.5 shadow-xs \
             transition-colors outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50 \
             disabled:cursor-not-allowed disabled:opacity-50 bg-input dark:bg-input/80 \
             checked:bg-primary dark:checked:bg-primary cursor-pointer",
        ))
        .track_class(cls("flex flex-1 items-center self-stretch"))
        .thumb_class(cls(
            "pointer-events-none block size-4 rounded-full bg-background shadow-xs \
             transition-transform translate-x-0 checked:translate-x-4 \
             dark:bg-foreground dark:checked:bg-primary-foreground",
        ))
}

fn native_slider(
    min: f64,
    max: f64,
    step: f64,
    value: impl Fn() -> f64 + 'static,
    on_change: impl Fn(f64) + 'static,
    on_commit: impl Fn(f64) + 'static,
) -> impl IntoElement {
    nsh_base::slider()
        .min(min)
        .max(max)
        .step(step)
        .value(move || Some(SliderValue::Single(value())))
        .on_change(move |v: &SliderValue| on_change(v.end()))
        .on_change_end(move |v: &SliderValue| on_commit(v.end()))
        .app_class(cls(
            "relative flex w-full items-center select-none disabled:opacity-50",
        ))
        .track_class(cls("relative flex flex-1 items-center h-6 cursor-pointer"))
        .indicator_class(cls("relative h-1.5 w-full rounded-full bg-muted"))
        .range_class(cls("absolute h-full rounded-full bg-primary"))
        .thumb_class(cls(
            "block size-4 shrink-0 rounded-full border-2 border-primary bg-background \
             shadow-sm hover:ring-4 focus-visible:ring-4 ring-ring/50 focus-visible:outline-hidden",
        ))
}

fn switch_setting_row(
    title: &'static str,
    description: Option<&'static str>,
    checked: impl Fn() -> bool + 'static,
    on_change: impl Fn(bool) + 'static,
) -> impl IntoElement {
    let mut label_col = view().flex_col().gap_0p5().flex_1().child(
        text(title)
            .font_weight(FontWeight::MEDIUM)
            .app_class(cls("text-sm text-foreground")),
    );
    if let Some(desc) = description {
        label_col = label_col.child(text(desc).app_class(cls("text-xs text-muted-foreground")));
    }

    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .py_0p5()
        .child(label_col)
        .child(native_switch(checked, on_change))
}

#[allow(clippy::too_many_arguments)]
fn slider_setting_row(
    title: &'static str,
    description: Option<&'static str>,
    value_label: impl Fn() -> String + 'static,
    value: impl Fn() -> f64 + 'static,
    min: f64,
    max: f64,
    step: f64,
    on_change: impl Fn(f64) + 'static,
    on_commit: impl Fn(f64) + 'static,
) -> impl IntoElement {
    let mut header_left = view().flex_col().gap_0p5().flex_1().child(
        text(title)
            .font_weight(FontWeight::MEDIUM)
            .app_class(cls("text-sm text-foreground")),
    );
    if let Some(desc) = description {
        header_left =
            header_left.child(text(desc).app_class(cls("text-xs text-muted-foreground")));
    }

    view()
        .flex_col()
        .gap_1()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(header_left)
                .child(
                    view()
                        .px_2()
                        .py_0p5()
                        .rounded_md()
                        .app_class(cls("bg-muted shrink-0"))
                        .child(
                            text(value_label)
                                .app_class(cls("text-xs font-mono font-medium text-foreground")),
                        ),
                ),
        )
        .child(native_slider(min, max, step, value, on_change, on_commit))
}

fn parse_process_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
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
            "hoyokprotect.sys".into(),
        ));
        assert!(auto.is_daemon_running());
        assert!(auto.is_auto_paused());
        assert!(auto.label.contains("自动暂停中"));
        assert!(auto.label.contains("hoyokprotect.sys"));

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
}
