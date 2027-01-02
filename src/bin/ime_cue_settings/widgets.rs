use ime_cue::config::{AppConfig, notify_daemon_reload};
use nsh_base::SliderValue;
use nsh_core::{Color, element::ImageSrc, prelude::*};
use nsh_shadcn::{self as ui, IconName};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

/// Real ImeCue vector application icon (matches `web/favicon.svg` and `build.rs` ICO glyph).
pub(crate) const APP_ICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" fill="none"><defs><linearGradient id="bg" x1="0" y1="0" x2="0" y2="32" gradientUnits="userSpaceOnUse"><stop offset="0%" stop-color="#0084E0"/><stop offset="100%" stop-color="#1062BA"/></linearGradient></defs><rect x="2" y="2" width="28" height="28" rx="7" fill="url(#bg)"/><path d="M9.5 8.5H14.5M12 8.5V23.5M9.5 23.5H14.5" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round"/><rect x="17.5" y="10" width="7.5" height="7.5" rx="2" fill="#FFFFFF"/></svg>"##;

/// macOS-style filled CapsLock up-arrow + base bar SVG (matches SDF vector glyph in overlay).
pub(crate) const CAPS_ARROW_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2.5L21 12h-5.2v6h-7.6v-6H3L12 2.5z"/><rect x="8.2" y="19.6" width="7.6" height="2.6" rx="0.6"/></svg>"#;

/// Fluent outline icons (24×24, stroke 1.65) for Win11 SettingsCard leading slots not in `IconName`.
pub(crate) const ICON_POWER_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="M18.36 6.64a9 9 0 1 1-12.73 0"/><line x1="12" y1="2" x2="12" y2="12"/></svg>"#;
pub(crate) const ICON_PAUSE_CIRCLE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><line x1="10" y1="9" x2="10" y2="15"/><line x1="14" y1="9" x2="14" y2="15"/></svg>"#;
pub(crate) const ICON_FOCUS_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M12 2v4M12 18v4M4.93 4.93l2.83 2.83M16.24 16.24l2.83 2.83M2 12h4M18 12h4"/></svg>"#;
pub(crate) const ICON_REPEAT_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="M17 2.1l4 4-4 4"/><path d="M3 12.2v-2a4 4 0 0 1 4-4h12.8M7 21.9l-4-4 4-4"/><path d="M21 11.8v2a4 4 0 0 1-4 4H4.2"/></svg>"#;
pub(crate) const ICON_LANGUAGES_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="m5 8 6 6M4 14l6-6 2-3M2 5h12M7 2h1M22 22l-5-10-5 10M14 18h6"/></svg>"#;

pub(crate) const RADIUS_SUBCARD: f32 = 6.0;
pub(crate) const FLUENT_CARD_CLASS: &str =
    "rounded-lg border border-border bg-card text-card-foreground";
pub(crate) const FLUENT_RADIO_SELECTED_CLASS: &str =
    "border border-primary/50 bg-primary/8 outline-none focus-visible:ring-2 focus-visible:ring-ring transition-colors";
pub(crate) const FLUENT_RADIO_IDLE_CLASS: &str =
    "border border-border bg-muted hover:bg-card outline-none focus-visible:ring-2 focus-visible:ring-ring transition-colors";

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
    pub(crate) last_mtime: Signal<Option<SystemTime>>,
    pub(crate) last_local_commit: Signal<Option<Instant>>,
    pub(crate) save_error: Signal<Option<String>>,
}

impl ConfigStore {
    /// Live in-memory update for continuous drags (in-place mutation, zero `AppConfig` clone or disk I/O).
    pub(crate) fn preview(self, mutate: impl FnOnce(&mut AppConfig)) {
        self.cfg.update(|c| {
            mutate(c);
            c.sanitize();
        });
    }

    fn save_and_notify(self, sync_autostart: bool) {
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
            }
            Err(err) => {
                self.save_error.set(Some(format!("保存配置失败：{err}")));
            }
        }
    }

    /// Persist `config.toml` and notify daemon once without touching `HKCU\Run`.
    pub(crate) fn commit(self, mutate: impl FnOnce(&mut AppConfig)) {
        self.preview(mutate);
        self.save_and_notify(false);
    }

    /// Persist `config.toml` AND sync `HKCU\Run` autostart registry.
    pub(crate) fn commit_with_autostart(self, mutate: impl FnOnce(&mut AppConfig)) {
        self.preview(mutate);
        self.save_and_notify(true);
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
    let s = format!("{r:.2}");
    format!("{}:1", s.trim_end_matches('0').trim_end_matches('.'))
}

pub(crate) fn format_px(v: f32) -> String {
    let s = format!("{v:.1}");
    format!("{} px", s.trim_end_matches('0').trim_end_matches('.'))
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
        "inline-flex items-center h-[22px] px-2 rounded-md border border-border bg-accent \
         text-muted-foreground text-[11.5px] font-mono shrink-0"
    } else {
        "inline-flex items-center h-[22px] px-2 rounded-md border border-border bg-accent \
         text-muted-foreground text-[11.5px] shrink-0"
    };
    view()
        .app_class(cls(class))
        .child(text(label.into()))
        .into_element()
}

/// Reactive WinUI 3 `4px` monospace tag.
pub(crate) fn fluent_dynamic_mono_tag(label: impl Fn() -> String + 'static) -> AnyElement {
    view()
        .app_class(cls(
            "inline-flex items-center h-[22px] px-2 rounded-md border border-border bg-accent \
             text-muted-foreground text-[11.5px] font-mono shrink-0",
        ))
        .child(text(label))
        .into_element()
}

/// Accent-tinted WinUI 3 `4px` tag (`fluent-tag-accent`).
pub(crate) fn fluent_accent_tag(label: &'static str) -> AnyElement {
    view()
        .app_class(cls(
            "inline-flex items-center h-[22px] px-2 rounded-md border border-primary/45 \
             bg-primary/10 text-primary text-[11.5px] font-medium shrink-0",
        ))
        .child(text(label))
        .into_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FluentButtonStyle {
    Standard,
    Accent,
    DangerText,
    Toggled,
}

/// WinUI 3 Fluent Button (`4px` radius, bottom-edge border lighting, zero `dark:` rank conflicts).
#[allow(clippy::too_many_arguments)]
pub(crate) fn fluent_button(
    label: impl Into<SharedString>,
    icon: Option<AnyElement>,
    style: impl Fn() -> FluentButtonStyle + 'static,
    disabled: impl Fn() -> bool + 'static,
    compact: bool,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    fluent_button_inner(
        label.into(),
        icon,
        Box::new(style),
        Box::new(disabled),
        compact,
        Box::new(on_press),
    )
}

fn fluent_button_inner(
    label: SharedString,
    icon: Option<AnyElement>,
    style: Box<dyn Fn() -> FluentButtonStyle>,
    disabled: Box<dyn Fn() -> bool>,
    compact: bool,
    on_press: Box<dyn Fn()>,
) -> AnyElement {
    let disabled = Rc::new(disabled);
    let disabled_cls = Rc::clone(&disabled);
    let disabled_press = Rc::clone(&disabled);

    let mut btn = view()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1p5()
        .rounded_md()
        .app_class(move || {
            let size_cls = if compact {
                "h-7 px-2.5 text-xs"
            } else {
                "h-8 px-3.5 text-[13px]"
            };
            let is_disabled = disabled_cls();
            let look = match (style(), is_disabled) {
                (FluentButtonStyle::Accent, true) => {
                    "bg-primary text-primary-foreground border border-border font-medium \
                     opacity-45 cursor-not-allowed"
                }
                (FluentButtonStyle::Accent, false) => {
                    "bg-primary text-primary-foreground border border-border border-b-foreground/25 \
                     font-medium hover:bg-primary/90 active:bg-primary/80 cursor-pointer"
                }
                (FluentButtonStyle::DangerText, true) => {
                    "bg-muted border border-border text-muted-foreground/60 cursor-not-allowed"
                }
                (FluentButtonStyle::DangerText, false) => {
                    "bg-secondary border border-input border-b-foreground/20 text-destructive \
                     hover:bg-destructive/10 hover:border-destructive/35 active:bg-destructive/15 \
                     cursor-pointer"
                }
                (FluentButtonStyle::Toggled, true) => {
                    "bg-primary/8 border border-primary/35 text-primary/60 font-medium cursor-not-allowed"
                }
                (FluentButtonStyle::Toggled, false) => {
                    "bg-primary/10 border border-primary/45 text-primary font-medium \
                     hover:bg-primary/15 cursor-pointer"
                }
                (FluentButtonStyle::Standard, true) => {
                    "bg-muted border border-border text-muted-foreground/60 cursor-not-allowed"
                }
                (FluentButtonStyle::Standard, false) => {
                    "bg-secondary border border-input border-b-foreground/20 text-foreground \
                     hover:bg-popover/95 active:bg-accent active:border-b-input cursor-pointer"
                }
            };
            Some(SharedString::from(format!(
                "inline-flex shrink-0 transition-colors outline-none \
                 focus-visible:ring-2 focus-visible:ring-ring {size_cls} {look}"
            )))
        })
        .on_press(move || {
            if !disabled_press() {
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
    let size_cls = if compact { "w-7 h-7" } else { "w-8 h-8" };
    let state_cls = if disabled {
        "opacity-35 cursor-not-allowed text-muted-foreground"
    } else {
        "text-muted-foreground hover:bg-accent hover:text-foreground hover:border-border cursor-pointer"
    };
    view()
        .items_center()
        .justify_center()
        .rounded_md()
        .app_class(Some(SharedString::from(format!(
            "inline-flex shrink-0 border border-transparent transition-colors outline-none \
             focus-visible:ring-2 focus-visible:ring-ring {size_cls} {state_cls}"
        ))))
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
    view()
        .items_center()
        .justify_center()
        .h(px(26.0))
        .px_2p5()
        .rounded_md()
        .cursor_pointer()
        .app_class(move || {
            if active() {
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
    height_class: &'static str,
    on_change: impl Fn(&str) + 'static,
) -> AnyElement {
    let focused = signal(false);
    let content_h = signal(112.0_f32);

    view()
        .w_full()
        .rounded_md()
        .app_class(move || {
            let border_and_bg = if focused.get() {
                "border border-input border-b-2 border-b-primary bg-popover"
            } else {
                "border border-input border-b-foreground/45 bg-secondary hover:bg-popover/90"
            };
            Some(SharedString::from(format!(
                "{height_class} {border_and_bg} transition-colors overflow-hidden"
            )))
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

/// WinUI 3 RadioButton glyph (`18px` circle: hollow outline unselected, accent disc + center dot selected).
pub(crate) fn fluent_radio_dot(selected: Memo<bool>) -> AnyElement {
    dynamic(move || {
        if selected.get() {
            view()
                .w(px(18.0))
                .h(px(18.0))
                .rounded_full()
                .items_center()
                .justify_center()
                .app_class(cls("bg-primary shrink-0"))
                .child(
                    view()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded_full()
                        .app_class(cls("bg-primary-foreground")),
                )
                .into_element()
        } else {
            view()
                .w(px(18.0))
                .h(px(18.0))
                .rounded_full()
                .app_class(cls("border border-foreground/45 bg-transparent shrink-0"))
                .into_element()
        }
    })
    .into_element()
}

/// Strictly top-aligned WinUI 3 Radio Card (`8px` radius, subtle sub-surface -> accent-subtle selected).
pub(crate) fn selectable_option_card(
    title: &'static str,
    description: Option<&'static str>,
    selected: Memo<bool>,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    selectable_option_card_inner(title, description, selected, Box::new(on_press))
}

fn selectable_option_card_inner(
    title: &'static str,
    description: Option<&'static str>,
    selected: Memo<bool>,
    on_press: Box<dyn Fn()>,
) -> AnyElement {
    let mut card = view()
        .flex_1()
        .min_w_0()
        .flex_col()
        .justify_start()
        .gap_1p5()
        .px_3p5()
        .py_3()
        .rounded_lg()
        .cursor_pointer()
        .app_class(move || {
            if selected.get() {
                cls(FLUENT_RADIO_SELECTED_CLASS)
            } else {
                cls(FLUENT_RADIO_IDLE_CLASS)
            }
        })
        .on_press(on_press)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .min_w_0()
                .child(
                    text(title)
                        .font_weight(FontWeight::SEMIBOLD)
                        .app_class(cls("text-[13.5px] text-foreground flex-1 min-w-0")),
                )
                .child(fluent_radio_dot(selected)),
        );
    if let Some(desc) = description {
        card = card.child(text(desc).app_class(cls("text-xs leading-relaxed text-muted-foreground")));
    }
    card.into_element()
}

pub(crate) fn disabled_option_card(
    title: &'static str,
    badge_label: &'static str,
    description: Option<&'static str>,
) -> AnyElement {
    let mut card = view()
        .flex_1()
        .flex_col()
        .justify_start()
        .gap_1p5()
        .px_3p5()
        .py_3()
        .rounded_lg()
        .app_class(cls(
            "border border-border bg-muted opacity-55 cursor-not-allowed select-none",
        ))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    text(title)
                        .font_weight(FontWeight::SEMIBOLD)
                        .app_class(cls("text-[13.5px] text-muted-foreground")),
                )
                .child(fluent_tag(badge_label, false)),
        );
    if let Some(desc) = description {
        card = card.child(text(desc).app_class(cls("text-xs leading-relaxed text-muted-foreground")));
    }
    card.into_element()
}

pub(crate) fn native_switch(
    checked: impl Fn() -> bool + 'static,
    on_change: impl Fn(bool) + 'static,
) -> AnyElement {
    native_switch_inner(Box::new(checked), Box::new(on_change))
}

fn native_switch_inner(
    checked: Box<dyn Fn() -> bool>,
    on_change: Box<dyn Fn(bool)>,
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
             transition-transform translate-x-0 checked:translate-x-5 \
             checked:bg-primary-foreground",
        ))
        .into_element()
}

#[cfg(test)]
pub(crate) fn native_slider(
    min: f64,
    max: f64,
    step: f64,
    value: impl Fn() -> f64 + 'static,
    on_change: impl Fn(f64) + 'static,
    on_commit: impl Fn(f64) + 'static,
) -> AnyElement {
    native_slider_inner(
        min,
        max,
        step,
        Box::new(value),
        Box::new(on_change),
        Box::new(on_commit),
    )
}

fn native_slider_inner(
    min: f64,
    max: f64,
    step: f64,
    value: Box<dyn Fn() -> f64>,
    on_change: Box<dyn Fn(f64)>,
    on_commit: Box<dyn Fn(f64)>,
) -> AnyElement {
    // WinUI 3 Slider: slim 4px rail with filled accent range (`range_class`) + double-ring thumb.
    // Uses semantic `border-popover` and `ring-border` (no `dark:` prefix) so hover/focus rings
    // are never masked in dark mode.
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
            "box-border block size-5 shrink-0 rounded-full bg-primary \
             border-4 border-popover shadow-xs ring-1 ring-border \
             hover:ring-2 hover:ring-primary/45 focus-visible:ring-2 focus-visible:ring-ring \
             focus-visible:outline-hidden",
        ))
        .into_element()
}

/// Standalone WinUI 3 ToggleSwitch `SettingsCard` with optional 20px leading icon and `开/关` label.
pub(crate) fn switch_setting_card(
    leading_icon: Option<AnyElement>,
    title: &'static str,
    description: Option<&'static str>,
    checked: impl Fn() -> bool + 'static,
    on_change: impl Fn(bool) + 'static,
) -> AnyElement {
    switch_setting_card_inner(
        leading_icon,
        title,
        description,
        Box::new(checked),
        Box::new(on_change),
    )
}

fn switch_setting_card_inner(
    leading_icon: Option<AnyElement>,
    title: &'static str,
    description: Option<&'static str>,
    checked: Box<dyn Fn() -> bool>,
    on_change: Box<dyn Fn(bool)>,
) -> AnyElement {
    let checked = Rc::new(checked);
    let checked_label = Rc::clone(&checked);
    let checked_ctrl = Rc::clone(&checked);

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
                        text(move || if checked_label() { "开" } else { "关" })
                            .app_class(cls("text-[13px] text-foreground")),
                    )
                    .child(native_switch_inner(
                        Box::new(move || checked_ctrl()),
                        on_change,
                    )),
            )
            .into_element(),
    )
}

/// Standalone WinUI 3 Slider `SettingsCard` with tight spacing beneath subtitle, filled accent track,
/// monospace value tag, and optional quick-select chips footer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_setting_card(
    title: &'static str,
    description: Option<&'static str>,
    value_label: impl Fn() -> String + 'static,
    value: impl Fn() -> f64 + 'static,
    min: f64,
    max: f64,
    step: f64,
    on_change: impl Fn(f64) + 'static,
    on_commit: impl Fn(f64) + 'static,
    footer: Option<AnyElement>,
) -> AnyElement {
    slider_setting_card_inner(
        title,
        description,
        Box::new(value_label),
        Box::new(value),
        min,
        max,
        step,
        Box::new(on_change),
        Box::new(on_commit),
        footer,
    )
}

#[allow(clippy::too_many_arguments)]
fn slider_setting_card_inner(
    title: &'static str,
    description: Option<&'static str>,
    value_label: Box<dyn Fn() -> String>,
    value: Box<dyn Fn() -> f64>,
    min: f64,
    max: f64,
    step: f64,
    on_change: Box<dyn Fn(f64)>,
    on_commit: Box<dyn Fn(f64)>,
    footer: Option<AnyElement>,
) -> AnyElement {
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
            .child(fluent_dynamic_mono_tag(value_label)),
    );
    if let Some(desc) = description {
        header_col = header_col.child(text(desc).app_class(cls("text-xs text-muted-foreground")));
    }

    // Tight 4px (`gap-1`) between subtitle and slim `h-5` slider track.
    let mut content = view()
        .flex_col()
        .gap_1()
        .child(header_col)
        .child(native_slider_inner(
            min, max, step, value, on_change, on_commit,
        ));
    if let Some(foot) = footer {
        content = content.child(view().pt_1().child(foot));
    }

    fluent_card("px-4 py-3.5", content.into_element())
}

/// WinUI 3 `ContentDialog` modal overlay for destructive confirmations (Reset / Exit).
pub(crate) fn build_confirm_dialog_overlay(
    dialog_sig: Signal<Option<ConfirmDialogKind>>,
    on_confirm_exit: impl Fn() + 'static,
    on_confirm_reset: impl Fn() + 'static,
) -> AnyElement {
    let on_confirm_exit = Rc::new(on_confirm_exit);
    let on_confirm_reset = Rc::new(on_confirm_reset);

    dynamic(move || {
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
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .app_class(cls("bg-black/45 p-4"))
                .child(
                    view()
                        .w_full()
                        .max_w(px(400.0))
                        .flex_col()
                        .rounded_lg()
                        .app_class(cls("border border-border bg-popover shadow-xl overflow-hidden"))
                        .child(
                            view()
                                .flex_col()
                                .gap_2p5()
                                .p_6()
                                .child(
                                    text(title)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .app_class(cls("text-lg leading-snug text-foreground")),
                                )
                                .child(
                                    text(body).app_class(cls(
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
                                .child(
                                    view()
                                        .items_center()
                                        .justify_center()
                                        .h(px(32.0))
                                        .px_4()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .app_class(cls(
                                            "bg-[#C42B1C] hover:bg-[#B32619] text-white text-[13px] \
                                             font-medium border border-black/10 transition-colors",
                                        ))
                                        .on_press(move || {
                                            dialog_sig.set(None);
                                            match kind {
                                                ConfirmDialogKind::Exit => on_exit(),
                                                ConfirmDialogKind::Reset => on_reset(),
                                            }
                                        })
                                        .child(text(confirm_label)),
                                )
                                .child(fluent_button(
                                    "取消",
                                    None,
                                    || FluentButtonStyle::Standard,
                                    || false,
                                    false,
                                    move || dialog_sig.set(None),
                                )),
                        ),
                )
                .into_element(),
        )
    })
    .into_element()
}

pub(crate) fn fluent_lucide_icon(icon: IconName, size_class: &'static str) -> AnyElement {
    ui::icon(icon).app_class(cls(size_class)).into_element()
}

pub(crate) fn parse_process_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}
