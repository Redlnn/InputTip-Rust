use input_tip::config::{AppConfig, notify_daemon_reload};
use nsh_base::SliderValue;
use nsh_core::{Color, prelude::*};
use std::time::{Duration, Instant, SystemTime};

/// macOS-style filled CapsLock up-arrow + base bar SVG (matches SDF vector glyph in overlay).
pub(crate) const CAPS_ARROW_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 2.5L21 12h-5.2v6h-7.6v-6H3L12 2.5z"/><rect x="8.2" y="19.6" width="7.6" height="2.6" rx="0.6"/></svg>"#;

#[derive(Clone, Copy)]
pub(crate) struct ConfigStore {
    pub(crate) cfg: Signal<AppConfig>,
    pub(crate) last_mtime: Signal<Option<SystemTime>>,
    pub(crate) last_local_commit: Signal<Option<Instant>>,
}

impl ConfigStore {
    /// Live in-memory update for continuous drags (zero disk/registry I/O).
    pub(crate) fn preview(self, mutate: impl FnOnce(&mut AppConfig)) {
        let mut next = self.cfg.get_untracked();
        mutate(&mut next);
        next.sanitize();
        self.cfg.set(next);
    }

    /// Persist `config.toml` and notify daemon once without touching `HKCU\Run`.
    pub(crate) fn commit(self, mutate: impl FnOnce(&mut AppConfig)) {
        self.preview(mutate);
        let cfg = self.cfg.get_untracked();
        if cfg.save_config_only().is_ok() {
            self.last_mtime.set(AppConfig::config_mtime());
            self.last_local_commit.set(Some(Instant::now()));
            notify_daemon_reload();
        }
    }

    /// Persist `config.toml` AND sync `HKCU\Run` autostart registry.
    pub(crate) fn commit_with_autostart(self, mutate: impl FnOnce(&mut AppConfig)) {
        self.preview(mutate);
        let cfg = self.cfg.get_untracked();
        if cfg.save().is_ok() {
            self.last_mtime.set(AppConfig::config_mtime());
            self.last_local_commit.set(Some(Instant::now()));
            notify_daemon_reload();
        }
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
    let s = format!("{:.2}", r);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}:1")
}

pub(crate) fn format_px(v: f32) -> String {
    let s = format!("{:.1}", v);
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed} px")
}

pub(crate) fn native_switch(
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

pub(crate) fn native_slider(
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

pub(crate) fn switch_setting_row(
    title: &'static str,
    description: Option<&'static str>,
    checked: impl Fn() -> bool + 'static,
    on_change: impl Fn(bool) + 'static,
) -> AnyElement {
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
        .into_element()
}

pub(crate) fn parse_process_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}
