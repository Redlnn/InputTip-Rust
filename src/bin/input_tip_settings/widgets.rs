use input_tip::config::{AppConfig, notify_daemon_reload};
use nsh_base::SliderValue;
use nsh_core::{Color, prelude::*};
use nsh_shadcn::{self as ui, IconName};
use std::time::{Duration, Instant, SystemTime};

/// macOS-style filled CapsLock up-arrow + base bar SVG (matches SDF vector glyph in overlay).
pub(crate) const CAPS_ARROW_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2.5L21 12h-5.2v6h-7.6v-6H3L12 2.5z"/><rect x="8.2" y="19.6" width="7.6" height="2.6" rx="0.6"/></svg>"#;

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

pub(crate) fn section_card(
    title: &'static str,
    description: Option<&'static str>,
    action: Option<AnyElement>,
    body: AnyElement,
) -> AnyElement {
    let mut header = ui::card_header().child(ui::card_title(title));
    if let Some(desc) = description {
        header = header.child(ui::card_description(desc));
    }
    if let Some(act) = action {
        header = header.action(ui::card_action().child(act));
    }
    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(header)
        .child(ui::card_content().child(body))
        .into_element()
}

pub(crate) fn divided_stack(gap_class: &'static str, items: Vec<AnyElement>) -> AnyElement {
    let mut children = Vec::with_capacity(items.len().saturating_mul(2));
    for (idx, item) in items.into_iter().enumerate() {
        if idx > 0 {
            children.push(ui::separator().into_element());
        }
        children.push(item);
    }
    view()
        .flex_col()
        .app_class(cls(gap_class))
        .children(children)
        .into_element()
}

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
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .rounded_lg()
        .cursor_pointer()
        .app_class(move || {
            if selected.get() {
                cls("border-2 border-primary bg-primary/5 outline-none focus-visible:ring-2 focus-visible:ring-ring")
            } else {
                cls("border border-border bg-card hover:bg-accent/50 outline-none focus-visible:ring-2 focus-visible:ring-ring")
            }
        })
        .on_press(on_press)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(title)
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
        );
    if let Some(desc) = description {
        card = card.child(text(desc).app_class(cls("text-xs text-muted-foreground")));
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
        .gap_1()
        .px_3()
        .py_2()
        .rounded_lg()
        .app_class(cls(
            "border border-border bg-muted/40 opacity-55 cursor-not-allowed select-none",
        ))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    text(title)
                        .font_weight(FontWeight::MEDIUM)
                        .app_class(cls("text-sm text-muted-foreground")),
                )
                .child(ui::badge(badge_label).outline()),
        );
    if let Some(desc) = description {
        card = card.child(text(desc).app_class(cls("text-xs text-muted-foreground")));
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
    nsh_base::slider()
        .min(min)
        .max(max)
        .step(step)
        .value(move || Some(SliderValue::Single(value())))
        .on_change(move |v: &SliderValue| on_change(v.end()))
        .on_change_end(move |v: &SliderValue| on_commit(v.end()))
        .app_class(cls("relative flex w-full items-center select-none disabled:opacity-50"))
        .track_class(cls("relative flex flex-1 items-center h-6 cursor-pointer"))
        .indicator_class(cls("relative h-1.5 w-full rounded-full bg-muted"))
        .range_class(cls("absolute h-full rounded-full bg-primary"))
        .thumb_class(cls(
            "block size-4 shrink-0 rounded-full border-2 border-primary bg-background \
             shadow-sm hover:ring-4 focus-visible:ring-4 ring-ring/50 focus-visible:outline-hidden",
        ))
        .into_element()
}

fn setting_label_col(title: &'static str, description: Option<&'static str>) -> AnyElement {
    let mut col = view().flex_col().gap_0p5().flex_1().child(
        text(title)
            .font_weight(FontWeight::MEDIUM)
            .app_class(cls("text-sm text-foreground")),
    );
    if let Some(desc) = description {
        col = col.child(text(desc).app_class(cls("text-xs text-muted-foreground")));
    }
    col.into_element()
}

pub(crate) fn switch_setting_row(
    title: &'static str,
    description: Option<&'static str>,
    checked: impl Fn() -> bool + 'static,
    on_change: impl Fn(bool) + 'static,
) -> AnyElement {
    switch_setting_row_inner(title, description, Box::new(checked), Box::new(on_change))
}

fn switch_setting_row_inner(
    title: &'static str,
    description: Option<&'static str>,
    checked: Box<dyn Fn() -> bool>,
    on_change: Box<dyn Fn(bool)>,
) -> AnyElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .py_0p5()
        .child(setting_label_col(title, description))
        .child(native_switch_inner(checked, on_change))
        .into_element()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_setting_row(
    title: &'static str,
    description: Option<&'static str>,
    value_label: impl Fn() -> String + 'static,
    value: impl Fn() -> f64 + 'static,
    min: f64,
    max: f64,
    step: f64,
    on_change: impl Fn(f64) + 'static,
    on_commit: impl Fn(f64) + 'static,
) -> AnyElement {
    slider_setting_row_inner(
        title,
        description,
        Box::new(value_label),
        Box::new(value),
        min,
        max,
        step,
        Box::new(on_change),
        Box::new(on_commit),
    )
}

#[allow(clippy::too_many_arguments)]
fn slider_setting_row_inner(
    title: &'static str,
    description: Option<&'static str>,
    value_label: Box<dyn Fn() -> String>,
    value: Box<dyn Fn() -> f64>,
    min: f64,
    max: f64,
    step: f64,
    on_change: Box<dyn Fn(f64)>,
    on_commit: Box<dyn Fn(f64)>,
) -> AnyElement {
    view()
        .flex_col()
        .gap_1()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(setting_label_col(title, description))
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
        .child(native_slider_inner(
            min, max, step, value, on_change, on_commit,
        ))
        .into_element()
}

pub(crate) fn parse_process_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}
