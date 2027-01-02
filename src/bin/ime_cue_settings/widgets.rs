use ime_cue::config::{AppConfig, notify_daemon_reload};
use nsh_base::{SliderThumbContext, SliderValue};
use nsh_core::{Color, element::ImageSrc, prelude::*};
use nsh_shadcn as ui;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

/// Real ImeCue vector application icon (matches `web/favicon.svg` and `build.rs` ICO glyph).
pub(crate) const APP_ICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" fill="none"><defs><linearGradient id="bg" x1="0" y1="0" x2="0" y2="32" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="#0084E0"/><stop offset="100%" stop-color="#1062BA"/></linearGradient></defs><rect x="2" y="2" width="28" height="28" rx="7" fill="url(#bg)"/><path d="M9.5 8.5H14.5M12 8.5V23.5M9.5 23.5H14.5" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round"/><rect x="17.5" y="10" width="7.5" height="7.5" rx="2" fill="#FFFFFF"/></svg>"##;

/// macOS-style filled CapsLock up-arrow + base bar SVG (matches SDF vector glyph in overlay).
pub(crate) const CAPS_ARROW_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2.5L21 12h-5.2v6h-7.6v-6H3L12 2.5z"/><rect x="8.2" y="19.6" width="7.6" height="2.6" rx="0.6"/></svg>"#;

/// Fluent 2 paired NavigationView icons (24×24): outline for inactive, filled for active.
pub(crate) const NAV_STATUS_OUTLINE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><path d="M8.5 12.25 10.75 14.5 15.75 9.5"/></svg>"#;
pub(crate) const NAV_STATUS_FILLED_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path fill-rule="evenodd" clip-rule="evenodd" d="M12 2C6.477 2 2 6.477 2 12s4.477 10 10 10 10-4.477 10-10S17.523 2 12 2zm4.28 7.22a.75.75 0 0 1 0 1.06l-5.25 5.25a.75.75 0 0 1-1.06 0l-2.25-2.25a.75.75 0 1 1 1.06-1.06l1.72 1.72 4.72-4.72a.75.75 0 0 1 1.06 0z"/></svg>"#;

pub(crate) const NAV_APPEARANCE_OUTLINE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M11 3.2c.2-.9 1.5-.9 1.7 0l1.1 5a2 2 0 0 0 1.5 1.5l5 1.1c.9.2.9 1.5 0 1.7l-5 1.1a2 2 0 0 0-1.5 1.5l-1.1 5c-.2.9-1.5.9-1.7 0l-1.1-5a2 2 0 0 0-1.5-1.5l-5-1.1c-.9-.2-.9-1.5 0-1.7l5-1.1a2 2 0 0 0 1.5-1.5z"/><path d="M19.5 3v4"/><path d="M21.5 5h-4"/><circle cx="4.5" cy="19.5" r="1.5"/></svg>"#;
pub(crate) const NAV_APPEARANCE_FILLED_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M10.7 2.8c.2-.9 1.4-.9 1.6 0l1.1 5.1a2.2 2.2 0 0 0 1.7 1.7l5.1 1.1c.9.2.9 1.4 0 1.6l-5.1 1.1a2.2 2.2 0 0 0-1.7 1.7l-1.1 5.1c-.2.9-1.4.9-1.6 0l-1.1-5.1a2.2 2.2 0 0 0-1.7-1.7l-5.1-1.1c-.9-.2-.9-1.4 0-1.6l5.1-1.1a2.2 2.2 0 0 0 1.7-1.7z"/><path d="M19.5 2l.7 2.1L22.3 4.8l-2.1.7-.7 2.1-.7-2.1-2.1-.7 2.1-.7z"/><circle cx="4.5" cy="19.5" r="1.8"/></svg>"#;

pub(crate) const NAV_BEHAVIOR_OUTLINE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="4.5" width="19" height="15" rx="2.5"/><path d="M6.5 9h.01M10.2 9h.01M13.8 9h.01M17.5 9h.01M7.5 12.5h.01M12 12.5h.01M16.5 12.5h.01"/><path d="M7.5 16h9"/></svg>"#;
pub(crate) const NAV_BEHAVIOR_FILLED_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path fill-rule="evenodd" clip-rule="evenodd" d="M4.5 4h15A2.5 2.5 0 0 1 22 6.5v11a2.5 2.5 0 0 1-2.5 2.5h-15A2.5 2.5 0 0 1 2 17.5v-11A2.5 2.5 0 0 1 4.5 4zM5 7.2h2v2H5v-2zm4 0h2v2H9v-2zm4 0h2v2h-2v-2zm4 0h2v2h-2v-2zM6.8 11h2v2h-2v-2zm4.2 0h2v2h-2v-2zm4.2 0h2v2h-2v-2zM7 15h10v1.8H7V15z"/></svg>"#;

pub(crate) const NAV_INPUT_METHOD_OUTLINE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><ellipse cx="12" cy="12" rx="4.2" ry="9.5"/><path d="M2.5 12h19"/></svg>"#;
pub(crate) const NAV_INPUT_METHOD_FILLED_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2.1c1.7 0 3.2 3.7 3.5 9.0H8.5C8.8 5.8 10.3 2.1 12 2.1z"/><path d="M8.5 12.9h7.0c-.3 5.3-1.8 9.0-3.5 9.0s-3.2-3.7-3.5-9.0z"/><path d="M2.1 11.1C2.5 6.8 5.6 3.3 9.7 2.3 8.1 4.2 7.2 7.4 7.0 11.1H2.1z"/><path d="M14.3 2.3c4.1 1.0 7.2 4.5 7.6 8.8H17.0c-.2-3.7-1.1-6.9-2.7-8.8z"/><path d="M2.1 12.9H7.0c.2 3.7 1.1 6.9 2.7 8.8-4.1-1.0-7.2-4.5-7.6-8.8z"/><path d="M17.0 12.9h4.9c-.4 4.3-3.5 7.8-7.6 8.8 1.6-1.9 2.5-5.1 2.7-8.8z"/></svg>"#;

pub(crate) const NAV_GAMING_OUTLINE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="10.5" width="16" height="10.5" rx="2.5"/><path d="M8 10.5V7a4 4 0 0 1 8 0v3.5"/></svg>"#;
pub(crate) const NAV_GAMING_FILLED_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M7 10.5V7a5 5 0 0 1 10 0v3.5h-2V7a3 3 0 0 0-6 0v3.5H7z"/><path fill-rule="evenodd" clip-rule="evenodd" d="M6 10h12a2.5 2.5 0 0 1 2.5 2.5v6.5A2.5 2.5 0 0 1 18 21.5H6A2.5 2.5 0 0 1 3.5 19v-6.5A2.5 2.5 0 0 1 6 10zm6 4.15a1.6 1.6 0 1 0 0 3.2 1.6 1.6 0 0 0 0-3.2z"/></svg>"#;

pub(crate) const NAV_ABOUT_OUTLINE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9.5"/><path d="M12 16v-4.5"/><circle cx="12" cy="8.2" r="0.9" fill="currentColor" stroke="none"/></svg>"#;
pub(crate) const NAV_ABOUT_FILLED_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path fill-rule="evenodd" clip-rule="evenodd" d="M12 2C6.477 2 2 6.477 2 12s4.477 10 10 10 10-4.477 10-10S17.523 2 12 2zm0 4.85a1.15 1.15 0 1 1 0 2.3 1.15 1.15 0 0 1 0-2.3zm-.9 4.15a.9.9 0 0 1 1.8 0v5.4a.9.9 0 0 1-1.8 0V11z"/></svg>"#;

/// Fluent outline icons (24×24, stroke 1.65) for Win11 SettingsCard leading slots not in `IconName`.
pub(crate) const ICON_POWER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="M18.36 6.64a9 9 0 1 1-12.73 0"/><line x1="12" y1="2" x2="12" y2="12"/></svg>"#;
pub(crate) const ICON_PAUSE_CIRCLE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><line x1="10" y1="9" x2="10" y2="15"/><line x1="14" y1="9" x2="14" y2="15"/></svg>"#;
pub(crate) const ICON_FOCUS_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M12 2v4M12 18v4M4.93 4.93l2.83 2.83M16.24 16.24l2.83 2.83M2 12h4M18 12h4"/></svg>"#;
pub(crate) const ICON_REPEAT_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="M17 2.1l4 4-4 4"/><path d="M3 12.2v-2a4 4 0 0 1 4-4h12.8M7 21.9l-4-4 4-4"/><path d="M21 11.8v2a4 4 0 0 1-4 4H4.2"/></svg>"#;
pub(crate) const ICON_LANGUAGES_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="m5 8 6 6M4 14l6-6 2-3M2 5h12M7 2h1M22 22l-5-10-5 10M14 18h6"/></svg>"#;
pub(crate) const ICON_LAYERS_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 2 7 12 12 22 7 12 2"/><polyline points="2 12 12 17 22 12"/><polyline points="2 17 12 22 22 17"/></svg>"#;
pub(crate) const ICON_POINTER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4l7.07 17 2.51-7.39L21 11.07z"/></svg>"#;
pub(crate) const ICON_GRID_QUADRANT_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/></svg>"#;
pub(crate) const ICON_SHIELD_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/></svg>"#;
pub(crate) const ICON_DATABASE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><ellipse cx="12" cy="5" rx="9" ry="3"/><path d="M21 12c0 1.66-4 3-9 3s-9-1.34-9-3"/><path d="M3 5v14c0 1.66 4 3 9 3s9-1.34 9-3V5"/></svg>"#;

pub(crate) const RADIUS_SUBCARD: f32 = 6.0;
pub(crate) const FLUENT_CARD_CLASS: &str =
    "rounded-lg border border-border bg-card text-card-foreground";
pub(crate) const FLUENT_TAG_CLASS: &str =
    "inline-flex items-center justify-center h-[22px] px-2 rounded-md border border-border \
     bg-accent text-muted-foreground text-[11.5px] shrink-0";

/// Pure WinUI 3 TextBox base classes (no bare `dark:` overrides, so `hover:`, `focus-visible:`,
/// and `aria-invalid:` always win cleanly in both light and dark modes).
pub(crate) const FLUENT_INPUT_BASE: &str = "shrink w-full min-w-0 rounded-md border border-input \
    border-b-foreground/45 bg-secondary text-foreground transition outline-none \
    selection:bg-primary placeholder:text-muted-foreground hover:bg-popover/90 \
    focus-visible:border-b-2 focus-visible:border-b-primary focus-visible:bg-popover \
    aria-invalid:border-destructive aria-invalid:border-b-destructive \
    disabled:pointer-events-none disabled:cursor-not-allowed disabled:opacity-50";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmDialogKind {
    Exit,
    Reset,
}

#[derive(Clone, Copy)]
pub(crate) struct ConfigStore {
    pub(crate) cfg: Signal<AppConfig>,
    /// Incremented ONLY on durable commits & external disk reloads (never on drag previews),
    /// letting expensive list/rule subscribers skip work during continuous slider/color drags.
    pub(crate) commit_rev: Signal<u64>,
    pub(crate) last_mtime: Signal<Option<SystemTime>>,
    pub(crate) last_local_commit: Signal<Option<Instant>>,
    pub(crate) save_error: Signal<Option<String>>,
}

impl ConfigStore {
    /// Live in-memory update for continuous drags (in-place mutation, zero heap allocations or disk I/O).
    pub(crate) fn preview(self, mutate: impl FnOnce(&mut AppConfig)) {
        self.cfg.update(|c| {
            mutate(c);
            c.sanitize_scalars();
        });
    }

    pub(crate) fn bump_commit_rev(self) {
        self.commit_rev.update(|v| *v = v.wrapping_add(1));
    }

    fn save_and_notify(self, sync_autostart: bool) -> bool {
        let res = self.cfg.with_untracked(|cfg| {
            if sync_autostart {
                cfg.save()
            } else {
                cfg.save_config_only()
            }
        });
        match res {
            Ok(()) => {
                self.save_error.set(None);
                self.last_mtime.set(AppConfig::config_mtime());
                self.last_local_commit.set(Some(Instant::now()));
                notify_daemon_reload();
                true
            }
            Err(err) => {
                self.save_error.set(Some(format!("保存配置失败：{err}")));
                false
            }
        }
    }

    /// Persist `config.toml` and notify daemon once without touching `HKCU\Run`.
    /// Returns `true` when disk persistence succeeded.
    pub(crate) fn commit(self, mutate: impl FnOnce(&mut AppConfig)) -> bool {
        self.cfg.update(|c| {
            mutate(c);
            c.sanitize();
        });
        self.bump_commit_rev();
        self.save_and_notify(false)
    }

    /// Persist `config.toml` AND sync `HKCU\Run` autostart registry.
    pub(crate) fn commit_with_autostart(self, mutate: impl FnOnce(&mut AppConfig)) -> bool {
        self.cfg.update(|c| {
            mutate(c);
            c.sanitize();
        });
        self.bump_commit_rev();
        self.save_and_notify(true)
    }

    pub(crate) fn recently_committed(self) -> bool {
        self.last_local_commit
            .get_untracked()
            .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
    }
}

pub(crate) fn cls(s: &'static str) -> Option<SharedString> {
    Some(SharedString::from(s))
}

pub(crate) fn rgb_col(c: [u8; 3]) -> AdaptiveColor {
    AdaptiveColor::from(Color::rgba(c[0], c[1], c[2], 255))
}

pub(crate) fn rgba_col(c: [u8; 3], alpha: f32) -> AdaptiveColor {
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

pub(crate) fn format_hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

pub(crate) fn format_ratio(r: f32) -> String {
    let mut s = format!("{r:.2}");
    let trimmed_len = s.trim_end_matches('0').trim_end_matches('.').len();
    s.truncate(trimmed_len);
    s.push_str(":1");
    s
}

pub(crate) fn format_px(v: f32) -> String {
    let mut s = format!("{v:.1}");
    let trimmed_len = s.trim_end_matches('0').trim_end_matches('.').len();
    s.truncate(trimmed_len);
    s.push_str(" px");
    s
}

/// Shared 3px Fluent 2 left accent indicator pill (`rounded-full` fixed height or `top..bottom` inset).
pub(crate) fn active_indicator_bar(top_px: f32, height_or_bottom: Result<f32, f32>) -> AnyElement {
    let bar = view()
        .absolute()
        .left_0()
        .top(px(top_px))
        .w(px(3.0))
        .pointer_events(PointerEvents::None);
    match height_or_bottom {
        Ok(height_px) => bar
            .h(px(height_px))
            .rounded_full()
            .app_class(cls("bg-primary"))
            .into_element(),
        Err(bottom_px) => bar
            .bottom(px(bottom_px))
            .app_class(cls("rounded-r-full bg-primary"))
            .into_element(),
    }
}

/// Renders our real ImeCue vector icon at `size_px` × `size_px`.
pub(crate) fn app_icon(size_px: f32) -> AnyElement {
    svg(ImageSrc::svg_markup(APP_ICON_SVG))
        .size(px(size_px))
        .app_class(cls("shrink-0"))
        .into_element()
}

/// Renders an inline Fluent line icon (16px or 20px) inheriting `text-muted-foreground` or custom class.
pub(crate) fn svg_icon(markup: &'static str, size_px: f32, class: &'static str) -> AnyElement {
    svg(ImageSrc::svg_markup(markup))
        .size(px(size_px))
        .app_class(cls(class))
        .into_element()
}

/// Renders a Windows 11 Settings page H1 heading (`28px` semibold).
pub(crate) fn page_title(title: &'static str) -> AnyElement {
    text(title)
        .font_weight(FontWeight::SEMIBOLD)
        .app_class(cls("text-[28px] tracking-tight leading-tight text-foreground"))
        .into_element()
}

/// Renders a Windows 11 Settings section header floating directly on Mica above its card(s).
pub(crate) fn section_heading(
    title: &'static str,
    description: Option<&'static str>,
    action: Option<AnyElement>,
) -> AnyElement {
    let mut left = view().flex_col().gap_1().flex_1().min_w_0().child(
        text(title)
            .font_weight(FontWeight::SEMIBOLD)
            .app_class(cls("text-sm text-foreground")),
    );
    if let Some(desc) = description {
        left = left.child(text(desc).app_class(cls("text-xs text-muted-foreground")));
    }

    let mut row = view()
        .flex_row()
        .items_end()
        .justify_between()
        .gap_3()
        .px_0p5()
        .child(left);
    if let Some(act) = action {
        row = row.child(view().app_class(cls("shrink-0")).child(act));
    }
    row.into_element()
}

/// Combines a Windows 11 Settings section header with its body (`fluent_card_box` or `fluent_stack`).
pub(crate) fn fluent_section(
    title: &'static str,
    description: Option<&'static str>,
    action: Option<AnyElement>,
    body: AnyElement,
) -> AnyElement {
    view()
        .flex_col()
        .gap_2p5()
        .child(section_heading(title, description, action))
        .child(body)
        .into_element()
}

/// Standalone WinUI 3 `SettingsCard` container (`8px` radius, crisp 1px stroke, zero drop shadow).
pub(crate) fn fluent_card(padding_class: &'static str, body: AnyElement) -> AnyElement {
    view()
        .flex_col()
        .app_class(Some(SharedString::from(format!(
            "{FLUENT_CARD_CLASS} {padding_class}"
        ))))
        .child(body)
        .into_element()
}

/// Tight `4px` (`gap-1`) vertical stack of standalone WinUI 3 `SettingsCard`s.
pub(crate) fn fluent_stack(items: Vec<AnyElement>) -> AnyElement {
    view().flex_col().gap_1().children(items).into_element()
}

/// Crisp WinUI 3 `4px` rectangular tag (`fluent-tag`).
pub(crate) fn fluent_tag(label: impl Into<SharedString>, mono: bool) -> AnyElement {
    let class = if mono {
        "inline-flex items-center justify-center h-[22px] px-2 rounded-md border border-border \
         bg-accent text-muted-foreground text-[11.5px] font-mono shrink-0"
    } else {
        FLUENT_TAG_CLASS
    };
    view()
        .app_class(cls(class))
        .child(text(label.into()))
        .into_element()
}

/// Reactive WinUI 3 `4px` monospace tag (accepts `SharedString` for zero-alloc static labels).
pub(crate) fn fluent_dynamic_mono_tag(label: impl Fn() -> SharedString + 'static) -> AnyElement {
    view()
        .app_class(cls(
            "inline-flex items-center justify-center h-[22px] px-2 rounded-md border \
             border-border bg-accent text-muted-foreground text-[11.5px] font-mono shrink-0",
        ))
        .child(text(label))
        .into_element()
}

/// Accent-tinted WinUI 3 `4px` tag (`fluent-tag-accent`).
pub(crate) fn fluent_accent_tag(label: &'static str) -> AnyElement {
    view()
        .app_class(cls(
            "inline-flex items-center justify-center h-[22px] px-2 rounded-md border \
             border-primary/45 bg-primary/10 text-primary text-[11.5px] font-medium shrink-0",
        ))
        .child(text(label))
        .into_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FluentButtonStyle {
    Standard,
    Accent,
    DangerText,
    DangerFilled,
    Toggled,
}

fn fluent_button_class(style: FluentButtonStyle, disabled: bool, compact: bool) -> &'static str {
    // Explicit `text-[12px]` (compact) / `text-[13px]` (regular) rely on natural font metrics
    // rather than `text-xs`'s 16pt line-height box, keeping icon & CJK glyph centers aligned.
    // Zero-allocation static `&'static str` lookup avoids per-tick `format!`.
    match (compact, style, disabled) {
        (true, FluentButtonStyle::Accent, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-primary text-primary-foreground \
             border border-border font-medium opacity-45 cursor-not-allowed"
        }
        (true, FluentButtonStyle::Accent, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-primary text-primary-foreground \
             border border-border border-b-foreground/25 font-medium hover:bg-primary/90 \
             active:bg-primary/80 cursor-pointer"
        }
        (false, FluentButtonStyle::Accent, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-3.5 text-[13px] bg-primary text-primary-foreground \
             border border-border font-medium opacity-45 cursor-not-allowed"
        }
        (false, FluentButtonStyle::Accent, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-3.5 text-[13px] bg-primary text-primary-foreground \
             border border-border border-b-foreground/25 font-medium hover:bg-primary/90 \
             active:bg-primary/80 cursor-pointer"
        }
        (true, FluentButtonStyle::DangerText, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-muted border border-border \
             text-muted-foreground/60 cursor-not-allowed"
        }
        (true, FluentButtonStyle::DangerText, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-secondary border border-input \
             border-b-foreground/20 text-destructive hover:bg-destructive/10 \
             hover:border-destructive/35 active:bg-destructive/15 cursor-pointer"
        }
        (false, FluentButtonStyle::DangerText, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-3.5 text-[13px] bg-muted border border-border \
             text-muted-foreground/60 cursor-not-allowed"
        }
        (false, FluentButtonStyle::DangerText, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-3.5 text-[13px] bg-secondary border border-input \
             border-b-foreground/20 text-destructive hover:bg-destructive/10 \
             hover:border-destructive/35 active:bg-destructive/15 cursor-pointer"
        }
        (true, FluentButtonStyle::DangerFilled, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-destructive \
             text-destructive-foreground border border-border font-medium opacity-45 \
             cursor-not-allowed"
        }
        (true, FluentButtonStyle::DangerFilled, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-destructive \
             text-destructive-foreground border border-black/10 font-medium \
             hover:bg-destructive/90 active:bg-destructive/80 cursor-pointer"
        }
        (false, FluentButtonStyle::DangerFilled, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-4 text-[13px] bg-destructive \
             text-destructive-foreground border border-border font-medium opacity-45 \
             cursor-not-allowed"
        }
        (false, FluentButtonStyle::DangerFilled, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-4 text-[13px] bg-destructive \
             text-destructive-foreground border border-black/10 font-medium \
             hover:bg-destructive/90 active:bg-destructive/80 cursor-pointer"
        }
        (true, FluentButtonStyle::Toggled, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-primary/8 border \
             border-primary/35 text-primary/60 font-medium cursor-not-allowed"
        }
        (true, FluentButtonStyle::Toggled, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-primary/10 border \
             border-primary/45 text-primary font-medium hover:bg-primary/15 cursor-pointer"
        }
        (false, FluentButtonStyle::Toggled, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-3.5 text-[13px] bg-primary/8 border \
             border-primary/35 text-primary/60 font-medium cursor-not-allowed"
        }
        (false, FluentButtonStyle::Toggled, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-3.5 text-[13px] bg-primary/10 border \
             border-primary/45 text-primary font-medium hover:bg-primary/15 cursor-pointer"
        }
        (true, FluentButtonStyle::Standard, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-muted border border-border \
             text-muted-foreground/60 cursor-not-allowed"
        }
        (true, FluentButtonStyle::Standard, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-7 px-2.5 text-[12px] bg-secondary border border-input \
             border-b-foreground/20 text-foreground hover:bg-popover/95 active:bg-accent \
             active:border-b-input cursor-pointer"
        }
        (false, FluentButtonStyle::Standard, true) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-3.5 text-[13px] bg-muted border border-border \
             text-muted-foreground/60 cursor-not-allowed"
        }
        (false, FluentButtonStyle::Standard, false) => {
            "shrink-0 whitespace-nowrap transition-colors outline-none focus-visible:ring-2 \
             focus-visible:ring-ring h-8 px-3.5 text-[13px] bg-secondary border border-input \
             border-b-foreground/20 text-foreground hover:bg-popover/95 active:bg-accent \
             active:border-b-input cursor-pointer"
        }
    }
}

/// WinUI 3 Fluent Button (`4px` radius, memoized style & disabled state, zero `dark:` conflicts).
pub(crate) fn fluent_button(
    label: impl IntoReactive<SharedString>,
    icon: Option<AnyElement>,
    style: impl Fn() -> FluentButtonStyle + 'static,
    disabled: impl Fn() -> bool + 'static,
    compact: bool,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let style_memo = computed(style);
    let disabled_memo = computed(disabled);

    let mut btn = view()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded_sm()
        .app_class(move || cls(fluent_button_class(style_memo.get(), disabled_memo.get(), compact)))
        .on_press(move || {
            if !disabled_memo.get_untracked() {
                on_press();
            }
        });

    if let Some(ic) = icon {
        btn = btn.child(ic);
    }
    btn.child(text(label)).into_element()
}

/// Subtle WinUI 3 icon-only button (`32×32` or `28×28`, `4px` radius).
pub(crate) fn fluent_icon_btn(
    icon: AnyElement,
    disabled: bool,
    compact: bool,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let class = match (compact, disabled) {
        (true, true) => {
            "shrink-0 border border-transparent transition-colors outline-none \
             focus-visible:ring-2 focus-visible:ring-ring w-7 h-7 opacity-35 \
             cursor-not-allowed text-muted-foreground"
        }
        (true, false) => {
            "shrink-0 border border-transparent transition-colors outline-none \
             focus-visible:ring-2 focus-visible:ring-ring w-7 h-7 text-muted-foreground \
             hover:bg-accent hover:text-foreground hover:border-border cursor-pointer"
        }
        (false, true) => {
            "shrink-0 border border-transparent transition-colors outline-none \
             focus-visible:ring-2 focus-visible:ring-ring w-8 h-8 opacity-35 \
             cursor-not-allowed text-muted-foreground"
        }
        (false, false) => {
            "shrink-0 border border-transparent transition-colors outline-none \
             focus-visible:ring-2 focus-visible:ring-ring w-8 h-8 text-muted-foreground \
             hover:bg-accent hover:text-foreground hover:border-border cursor-pointer"
        }
    };
    view()
        .items_center()
        .justify_center()
        .rounded_sm()
        .app_class(cls(class))
        .on_press(move || {
            if !disabled {
                on_press();
            }
        })
        .child(icon)
        .into_element()
}

/// WinUI 3 `4px` quick-select chip (`1:1`, `58%`, preview states, etc.).
pub(crate) fn fluent_chip(
    label: &'static str,
    active: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let active_memo = computed(active);
    view()
        .items_center()
        .justify_center()
        .h(px(26.0))
        .px_2p5()
        .rounded_sm()
        .cursor_pointer()
        .app_class(move || {
            if active_memo.get() {
                cls("border border-primary bg-primary text-primary-foreground text-xs font-medium \
                     transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring")
            } else {
                cls("border border-input bg-secondary text-muted-foreground text-xs \
                     hover:bg-popover/95 hover:text-foreground transition-colors outline-none \
                     focus-visible:ring-2 focus-visible:ring-ring")
            }
        })
        .on_press(on_press)
        .child(text(label))
        .into_element()
}

/// Pure native WinUI 3 single-line TextBox (`nsh_core::element::input()` directly, zero shadcn bleed).
pub(crate) fn fluent_text_input(
    value: impl Fn() -> String + 'static,
    placeholder: &'static str,
    extra_class: &'static str,
    invalid: impl Fn() -> bool + 'static,
    on_change: impl Fn(&str) + 'static,
) -> AnyElement {
    let class = SharedString::from(format!("{FLUENT_INPUT_BASE} {extra_class}"));
    nsh_core::element::input()
        .multiline(false)
        .submit_behavior(SubmitBehavior::BlurAndSubmit)
        .app_class(Some(class))
        .placeholder(placeholder)
        .value(value)
        .accessibility_state(move || AccessibilityState {
            invalid: invalid(),
            ..AccessibilityState::default()
        })
        .on_change(on_change)
        .into_element()
}

/// Pure native WinUI 3 multiline TextBox inside a scrollable container with live focus underline.
pub(crate) fn fluent_textarea(
    value: impl Fn() -> String + 'static,
    placeholder: &'static str,
    height_px: f32,
    on_change: impl Fn(&str) + 'static,
) -> AnyElement {
    let focused = signal(false);
    let content_h = signal(112.0_f32);

    view()
        .w_full()
        .h(px(height_px))
        .rounded_sm()
        .app_class(move || {
            if focused.get() {
                cls("border border-input border-b-2 border-b-primary bg-popover \
                     transition-colors overflow-hidden")
            } else {
                cls("border border-input border-b-foreground/45 bg-secondary \
                     hover:bg-popover/90 transition-colors overflow-hidden")
            }
        })
        .child(
            ui::scroll_area()
                .app_class(cls("h-full w-full"))
                .child(
                    nsh_core::element::input()
                        .multiline(true)
                        .submit_behavior(SubmitBehavior::Newline)
                        .app_class(cls(
                            "w-full min-h-32 px-3 py-2 bg-transparent border-0 text-xs font-mono \
                             text-foreground outline-none selection:bg-primary \
                             placeholder:text-muted-foreground",
                        ))
                        .placeholder(placeholder)
                        .value(value)
                        .on_focus(move || focused.set(true))
                        .on_blur(move || focused.set(false))
                        .on_content_size_change(move |sz: &Size<Points>| {
                            content_h.set(sz.height.0.max(112.0));
                        })
                        .h(move || px(content_h.get() + 18.0))
                        .on_change(on_change),
                ),
        )
        .into_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubtitleTone {
    Normal,
    Caution,
    Danger,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SegmentedOption<T: Copy + PartialEq + 'static> {
    pub(crate) value: T,
    pub(crate) label: &'static str,
    pub(crate) disabled: bool,
}

impl<T: Copy + PartialEq + 'static> SegmentedOption<T> {
    pub(crate) const fn new(value: T, label: &'static str) -> Self {
        Self {
            value,
            label,
            disabled: false,
        }
    }

    pub(crate) const fn with_disabled(value: T, label: &'static str, disabled: bool) -> Self {
        Self {
            value,
            label,
            disabled,
        }
    }
}

/// Clean WinUI 3 Fluent Segmented Control (concentric 7px outer / 4px inner, no bottom bar).
pub(crate) fn fluent_segmented<T: Copy + PartialEq + 'static>(
    options: Vec<SegmentedOption<T>>,
    current: impl Fn() -> T + 'static,
    on_select: impl Fn(T) + 'static,
) -> AnyElement {
    let current = Rc::new(current);
    let on_select = Rc::new(on_select);

    let buttons: Vec<AnyElement> = options
        .into_iter()
        .map(|opt| {
            let cur = Rc::clone(&current);
            let sel = Rc::clone(&on_select);
            let active = computed(move || cur() == opt.value);
            view()
                .flex_row()
                .items_center()
                .justify_center()
                .h(px(28.0))
                .px_2p5()
                .rounded(px(4.0))
                .app_class(move || {
                    if opt.disabled {
                        cls("shrink-0 whitespace-nowrap text-[12px] text-muted-foreground/45 \
                             bg-transparent border border-transparent cursor-not-allowed")
                    } else if active.get() {
                        cls("shrink-0 whitespace-nowrap text-[12px] font-medium text-foreground \
                             bg-popover border border-input border-b-foreground/20 shadow-xs \
                             cursor-pointer transition-colors")
                    } else {
                        cls("shrink-0 whitespace-nowrap text-[12px] text-muted-foreground \
                             bg-transparent border border-transparent hover:text-foreground \
                             hover:bg-popover/55 cursor-pointer transition-colors")
                    }
                })
                .on_press(move || {
                    if !opt.disabled {
                        sel(opt.value);
                    }
                })
                .child(text(opt.label))
                .into_element()
        })
        .collect();

    view()
        .flex_row()
        .items_center()
        .gap_0p5()
        .p_0p5()
        .rounded(px(7.0))
        .app_class(cls("border border-border bg-sidebar-accent shrink-0"))
        .children(buttons)
        .into_element()
}

/// De-nested WinUI 3 A1 single-row `SettingsCard` pairing a leading 20px icon, title + reactive
/// semantic subtitle on the left with a clean Fluent Segmented Control on the right.
pub(crate) fn segmented_setting_card<T: Copy + PartialEq + 'static>(
    leading_icon: AnyElement,
    title: &'static str,
    subtitle: impl Fn() -> (&'static str, SubtitleTone) + 'static,
    options: Vec<SegmentedOption<T>>,
    current: impl Fn() -> T + 'static,
    on_select: impl Fn(T) + 'static,
) -> AnyElement {
    let sub_memo = computed(subtitle);

    fluent_card(
        "px-4 py-3.5",
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap_4()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_3p5()
                    .flex_1()
                    .min_w(px(220.0))
                    .child(leading_icon)
                    .child(
                        view()
                            .flex_col()
                            .gap_0p5()
                            .flex_1()
                            .min_w_0()
                            .child(
                                text(title)
                                    .font_weight(FontWeight::MEDIUM)
                                    .app_class(cls("text-sm leading-snug text-foreground")),
                            )
                            .child(
                                text(move || sub_memo.get().0).app_class(move || {
                                    match sub_memo.get().1 {
                                        SubtitleTone::Normal => cls(
                                            "text-[12.5px] leading-snug text-muted-foreground",
                                        ),
                                        SubtitleTone::Caution => cls(
                                            "text-[12.5px] leading-snug text-[#9D5D00] \
                                             dark:text-[#FCE100]",
                                        ),
                                        SubtitleTone::Danger => {
                                            cls("text-[12.5px] leading-snug text-destructive")
                                        }
                                    }
                                }),
                            ),
                    ),
            )
            .child(fluent_segmented(options, current, on_select))
            .into_element(),
    )
}

pub(crate) fn native_switch(
    checked: impl Fn() -> bool + 'static,
    on_change: impl Fn(bool) + 'static,
) -> AnyElement {
    // WinUI 3 ToggleSwitch: 40x20 capsule, hollow stroked pill when off, filled accent pill when on.
    // Geometry: 40px - 2px border - 6px padding (`p-[3px]`) = 32px track; 12px (`size-3`) knob
    // travels 20px (`translate-x-5`), giving an exact 4px inset on all four sides (even physical
    // pixels at 100%, 150%, and 200% DPI).
    nsh_base::switch()
        .checked(checked)
        .on_change(move |v: &bool| on_change(*v))
        .app_class(cls(
            "inline-flex shrink-0 h-5 w-10 items-center rounded-full p-[3px] \
             border border-foreground/50 bg-transparent hover:bg-accent \
             transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring/50 \
             disabled:cursor-not-allowed disabled:opacity-50 \
             checked:border-primary checked:bg-primary checked:hover:bg-primary/90 cursor-pointer",
        ))
        .track_class(cls("flex flex-1 items-center self-stretch"))
        .thumb_class(cls(
            "pointer-events-none block size-3 rounded-full bg-foreground/65 \
             origin-center transition-transform duration-150 translate-x-0 \
             checked:translate-x-5 checked:bg-primary-foreground \
             hover:scale-117 active:scale-x-130 active:scale-y-112",
        ))
        .into_element()
}

pub(crate) fn native_slider(
    min: f64,
    max: f64,
    step: f64,
    value: impl Fn() -> f64 + 'static,
    on_change: impl Fn(f64) + 'static,
    on_commit: impl Fn(f64) + 'static,
) -> AnyElement {
    // WinUI 3 Slider: slim 4px rail with filled accent range (`range_class`) + white outer thumb
    // containing a centered accent inner dot that expands on hover (10px -> 12px) and contracts
    // while pressed/dragging (10px -> 8px), without adding a colored outer hover ring.
    nsh_base::slider()
        .min(min)
        .max(max)
        .step(step)
        .value(move || Some(SliderValue::Single(value())))
        .on_change(move |v: &SliderValue| on_change(v.end()))
        .on_change_end(move |v: &SliderValue| on_commit(v.end()))
        .app_class(cls("relative flex w-full items-center select-none disabled:opacity-50"))
        .track_class(cls("relative flex flex-1 items-center h-5 cursor-pointer"))
        .indicator_class(cls("relative h-1 w-full rounded-full bg-foreground/20"))
        .range_class(cls("absolute h-full rounded-full bg-primary"))
        .thumb_class(cls(
            "box-border block size-5 shrink-0 rounded-full bg-popover \
             border border-input border-b-foreground/20 shadow-xs \
             focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-hidden",
        ))
        .render_thumb(|_: &SliderThumbContext| {
            view()
                .flex_row()
                .items_center()
                .justify_center()
                .size_full()
                .child(
                    view().app_class(cls(
                        "block size-2.5 rounded-full bg-primary origin-center \
                         transition-transform duration-150 scale-100 \
                         group-hover:scale-120 group-active:scale-80 group-data-dragging:scale-80",
                    )),
                )
        })
        .into_element()
}

/// Standalone WinUI 3 ToggleSwitch `SettingsCard` with optional 20px leading icon and memoized `开/关` label.
pub(crate) fn switch_setting_card(
    leading_icon: Option<AnyElement>,
    title: &'static str,
    description: Option<&'static str>,
    checked: impl Fn() -> bool + 'static,
    on_change: impl Fn(bool) + 'static,
) -> AnyElement {
    let is_on = computed(checked);

    let mut label_col = view().flex_col().gap_0p5().flex_1().min_w_0().child(
        text(title)
            .font_weight(FontWeight::MEDIUM)
            .app_class(cls("text-sm text-foreground")),
    );
    if let Some(desc) = description {
        label_col = label_col.child(text(desc).app_class(cls("text-[12.5px] text-muted-foreground")));
    }

    let mut left = view().flex_row().items_center().gap_3p5().flex_1().min_w_0();
    if let Some(ic) = leading_icon {
        left = left.child(ic);
    }
    left = left.child(label_col);

    fluent_card(
        "px-4 py-3.5",
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .child(left)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2p5()
                    .app_class(cls("shrink-0"))
                    .child(
                        text(move || if is_on.get() { "开" } else { "关" })
                            .app_class(cls("text-[13px] text-foreground")),
                    )
                    .child(native_switch(move || is_on.get(), on_change)),
            )
            .into_element(),
    )
}

/// Standalone WinUI 3 Slider `SettingsCard` with memoized scalar value (dragging one slider never
/// re-formats sibling sliders), filled accent track, monospace value tag, and optional quick chips.
#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_setting_card(
    title: &'static str,
    description: Option<&'static str>,
    format_label: impl Fn(f64) -> String + 'static,
    value: impl Fn() -> f64 + 'static,
    min: f64,
    max: f64,
    step: f64,
    on_change: impl Fn(f64) + 'static,
    on_commit: impl Fn(f64) + 'static,
    footer: Option<AnyElement>,
) -> AnyElement {
    let val_memo = computed(value);

    let mut header_col = view().flex_col().gap_0p5().child(
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                text(title)
                    .font_weight(FontWeight::MEDIUM)
                    .app_class(cls("text-sm text-foreground")),
            )
            .child(fluent_dynamic_mono_tag(move || {
                SharedString::from(format_label(val_memo.get()))
            })),
    );
    if let Some(desc) = description {
        header_col = header_col.child(text(desc).app_class(cls("text-xs text-muted-foreground")));
    }

    // Tight 4px (`gap-1`) between subtitle and slim `h-5` slider track.
    let mut content = view()
        .flex_col()
        .gap_1()
        .child(header_col)
        .child(native_slider(
            min,
            max,
            step,
            move || val_memo.get(),
            on_change,
            on_commit,
        ));
    if let Some(foot) = footer {
        content = content.child(view().pt_1().child(foot));
    }

    fluent_card("px-4 py-3.5", content.into_element())
}

/// WinUI 3 `ContentDialog` built on NSH's `ui::alert_dialog()` for native Escape dismissal,
/// keyboard focus trapping, AlertDialog accessibility role, and themed destructive button.
pub(crate) fn build_confirm_dialog_overlay(
    dialog_sig: Signal<Option<ConfirmDialogKind>>,
    on_confirm_exit: impl Fn() + 'static,
    on_confirm_reset: impl Fn() + 'static,
) -> AnyElement {
    let on_confirm_exit = Rc::new(on_confirm_exit);
    let on_confirm_reset = Rc::new(on_confirm_reset);

    ui::alert_dialog()
        .open(move || Some(dialog_sig.get().is_some()))
        .on_open_change(move |open: &bool| {
            if !*open {
                dialog_sig.set(None);
            }
        })
        .child(dynamic(move || {
            let kind = dialog_sig.get()?;
            let (title, body, confirm_label) = match kind {
                ConfirmDialogKind::Exit => (
                    "确认退出 ImeCue？",
                    "退出后将停止后台输入法状态监听服务并关闭托盘图标，您可以随时重新启动程序。",
                    "退出程序",
                ),
                ConfirmDialogKind::Reset => (
                    "确认恢复默认设置？",
                    "此操作会将所有外观样式、触发条件、自定义规则以及游戏名单恢复为出厂默认值，且无法撤销。",
                    "确认重置",
                ),
            };
            let on_exit = Rc::clone(&on_confirm_exit);
            let on_reset = Rc::clone(&on_confirm_reset);

            Some(
                ui::alert_dialog_content()
                    .app_class(cls(
                        "p-0 gap-0 max-w-[400px] sm:max-w-[400px] rounded-lg border \
                         border-border bg-popover shadow-xl overflow-hidden",
                    ))
                    .child(
                        view()
                            .flex_col()
                            .gap_2p5()
                            .p_6()
                            .child(
                                ui::alert_dialog_title(title)
                                    .app_class(cls("text-lg font-semibold leading-snug text-foreground")),
                            )
                            .child(
                                ui::alert_dialog_description(body).app_class(cls(
                                    "text-[13.5px] leading-relaxed text-muted-foreground",
                                )),
                            ),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .px_6()
                            .py_4()
                            .app_class(cls("border-t border-border bg-muted"))
                            .child(fluent_button(
                                confirm_label,
                                None,
                                || FluentButtonStyle::DangerFilled,
                                || false,
                                false,
                                move || {
                                    dialog_sig.set(None);
                                    match kind {
                                        ConfirmDialogKind::Exit => on_exit(),
                                        ConfirmDialogKind::Reset => on_reset(),
                                    }
                                },
                            ))
                            .child(fluent_button(
                                "取消",
                                None,
                                || FluentButtonStyle::Standard,
                                || false,
                                false,
                                move || dialog_sig.set(None),
                            )),
                    )
                    .into_element(),
            )
        }))
        .into_element()
}

/// Renders a Lucide icon (`ui::icon` already sets `16px` + `flex_shrink_0` natively).
/// Pass `""` when default `16px` + inherited color suffices.
pub(crate) fn fluent_lucide_icon(icon: impl IntoReactive<ImageSrc>, extra_class: &'static str) -> AnyElement {
    let el = ui::icon(icon);
    if extra_class.is_empty() {
        el.into_element()
    } else {
        el.app_class(cls(extra_class)).into_element()
    }
}

pub(crate) fn parse_process_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}
