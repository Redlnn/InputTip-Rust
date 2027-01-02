use crate::widgets::{ConfigStore, cls, fluent_card, fluent_lucide_icon};
use ime_cue::config::{
    InstalledFont, SYSTEM_FONT_PLACEHOLDER_LABEL, enumerate_installed_fonts, filter_fonts,
};
use nsh_core::prelude::*;
use nsh_shadcn::{self as ui, IconName};
use std::sync::OnceLock;

static INSTALLED_FONTS: OnceLock<Vec<InstalledFont>> = OnceLock::new();

fn installed_fonts() -> &'static [InstalledFont] {
    INSTALLED_FONTS.get_or_init(enumerate_installed_fonts)
}

/// Formats a configured `font_family` for NSH's CSS `fontFamily` style property.
///
/// Empty string (`""` = `"系统字体"` placeholder) maps to `"system-ui"`, which NSH resolves
/// dynamically via Windows' `SPI_GETNONCLIENTMETRICS`. Non-empty family names are CSS-quoted
/// with `"system-ui"` fallback so uninstalled or Latin-only fonts degrade cleanly.
pub(crate) fn css_font_family_value(configured: &str) -> SharedString {
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        return SharedString::from("system-ui");
    }
    let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
    SharedString::from(format!("\"{escaped}\", system-ui"))
}

/// Resolves the trigger button display text for a configured `font_family`.
fn trigger_display_label(configured: &str) -> String {
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        return SYSTEM_FONT_PLACEHOLDER_LABEL.to_owned();
    }
    if let Some(found) = installed_fonts()
        .iter()
        .find(|f| f.family.eq_ignore_ascii_case(trimmed))
    {
        return found.display.clone();
    }
    trimmed.to_owned()
}

/// Renders one selectable row inside the WinUI 3 font picker flyout.
fn font_option_row(
    label: String,
    secondary: Option<String>,
    selected: bool,
    on_select: impl Fn() + 'static,
) -> AnyElement {
    let mut row = view()
        .relative()
        .w_full()
        .h(px(32.0))
        .px_2p5()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .rounded_md()
        .cursor_pointer()
        .app_class(cls(if selected {
            "bg-accent text-foreground font-medium transition-colors"
        } else {
            "text-foreground hover:bg-accent/70 transition-colors"
        }))
        .on_press(on_select)
        .child(if selected {
            view()
                .absolute()
                .left_0()
                .top(px(8.0))
                .w(px(3.0))
                .h(px(16.0))
                .rounded_full()
                .pointer_events(PointerEvents::None)
                .app_class(cls("bg-primary"))
                .into_element()
        } else {
            view().w(px(0.0)).h(px(0.0)).into_element()
        })
        .child(
            text(label)
                .app_class(cls("text-[13px] truncate flex-1 min-w-0")),
        );

    let mut right = view().flex_row().items_center().gap_1p5().app_class(cls("shrink-0"));
    if let Some(sub) = secondary {
        right = right.child(
            text(sub).app_class(cls("text-[11px] text-muted-foreground truncate max-w-[108px]")),
        );
    }
    if selected {
        right = right.child(fluent_lucide_icon(IconName::Check, "size-4 text-primary shrink-0"));
    }
    row = row.child(right);
    row.into_element()
}

/// Standalone WinUI 3 `SettingsCard` with a searchable dropdown for selecting the overlay font.
///
/// The first entry is always the `"系统字体"` placeholder (stored as `""`), never pinned to a
/// hardcoded font name, followed by all installed Windows fonts discovered lazily via DirectWrite.
pub(crate) fn build_font_picker_card(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let is_open = signal(false);
    let has_opened = signal(false);
    let query = signal(String::new());
    let current_font = computed(move || cfg_sig.with(|c| c.font_family.clone()));

    let trigger = view()
        .w(px(232.0))
        .h(px(32.0))
        .px_3()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .rounded_md()
        .cursor_pointer()
        .app_class(cls(
            "border border-input border-b-foreground/20 bg-secondary text-foreground \
             hover:bg-popover/95 active:bg-accent outline-none \
             focus-visible:ring-2 focus-visible:ring-ring transition-colors shrink-0",
        ))
        .child(
            text(move || trigger_display_label(&current_font.get()))
                .app_class(cls("text-[13px] truncate flex-1 min-w-0 text-left")),
        )
        .child(fluent_lucide_icon(
            IconName::ChevronDown,
            "size-4 text-muted-foreground shrink-0",
        ));

    // Lazily mount popover content on first open so startup pays 0ms and `ui::popover` keeps its
    // native open/close animation. Keep the search input outside the `query`-reactive list so
    // typing never remounts the input or drops focus/IME composition.
    let popover_body = dynamic(move || {
        has_opened.get().then(|| {
            let fonts = installed_fonts();

            let search_bar = view()
                .p_2()
                .app_class(cls("border-b border-border bg-popover"))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .h(px(32.0))
                        .px_2p5()
                        .rounded_md()
                        .app_class(cls(
                            "border border-input border-b-foreground/45 bg-secondary \
                             hover:bg-popover/90 focus-within:border-b-2 \
                             focus-within:border-b-primary focus-within:bg-popover transition-colors",
                        ))
                        .child(fluent_lucide_icon(
                            IconName::Search,
                            "size-4 text-muted-foreground shrink-0",
                        ))
                        .child(
                            nsh_core::element::input()
                                .app_class(cls(
                                    "flex-1 min-w-0 h-full bg-transparent text-[12.5px] \
                                     text-foreground placeholder:text-muted-foreground outline-none",
                                ))
                                .value(move || query.get())
                                .placeholder("搜索字体名称...")
                                .on_change(move |val: &str| query.set(val.to_string())),
                        )
                        .child(dynamic(move || {
                            (!query.with(|q| q.is_empty())).then(|| {
                                view()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .items_center()
                                    .justify_center()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .app_class(cls(
                                        "text-muted-foreground hover:bg-accent \
                                         hover:text-foreground transition-colors shrink-0",
                                    ))
                                    .on_press(move || query.set(String::new()))
                                    .child(fluent_lucide_icon(IconName::X, "size-3"))
                                    .into_element()
                            })
                        })),
                );

            let options_list = ui::scroll_area()
                .app_class(cls("w-full h-[268px]"))
                .child(dynamic(move || {
                    let q = query.get();
                    let cur = current_font.get();
                    let (include_system, matches) = filter_fonts(fonts, &q);

                    let cur_is_missing = !cur.is_empty()
                        && !fonts.iter().any(|f| f.family.eq_ignore_ascii_case(&cur));
                    let include_missing = cur_is_missing
                        && (q.trim().is_empty()
                            || cur.to_lowercase().contains(&q.trim().to_lowercase()));

                    let mut items: Vec<AnyElement> = Vec::with_capacity(matches.len() + 3);

                    if include_system {
                        items.push(font_option_row(
                            SYSTEM_FONT_PLACEHOLDER_LABEL.to_owned(),
                            Some("默认".to_owned()),
                            cur.is_empty(),
                            move || {
                                store.commit(|c| c.font_family.clear());
                                query.set(String::new());
                                is_open.set(false);
                            },
                        ));
                        if include_missing || !matches.is_empty() {
                            items.push(
                                view()
                                    .h(px(1.0))
                                    .mx_1p5()
                                    .my_1()
                                    .app_class(cls("bg-border"))
                                    .into_element(),
                            );
                        }
                    }

                    if include_missing {
                        let missing_family = cur.clone();
                        items.push(font_option_row(
                            cur.clone(),
                            Some("未安装".to_owned()),
                            true,
                            move || {
                                store.commit(|c| c.font_family = missing_family.clone());
                                query.set(String::new());
                                is_open.set(false);
                            },
                        ));
                    }

                    for font in matches {
                        let selected = !cur.is_empty() && cur.eq_ignore_ascii_case(&font.family);
                        let secondary = (!font.display.eq_ignore_ascii_case(&font.family))
                            .then(|| font.family.clone());
                        let family_val = font.family.clone();
                        items.push(font_option_row(
                            font.display.clone(),
                            secondary,
                            selected,
                            move || {
                                store.commit(|c| c.font_family = family_val.clone());
                                query.set(String::new());
                                is_open.set(false);
                            },
                        ));
                    }

                    if items.is_empty() {
                        return view()
                            .w_full()
                            .py_8()
                            .items_center()
                            .justify_center()
                            .child(
                                text("未找到匹配的字体")
                                    .app_class(cls("text-xs text-muted-foreground")),
                            )
                            .into_element();
                    }

                    view()
                        .w_full()
                        .flex_col()
                        .gap_0p5()
                        .p_1p5()
                        .children(items)
                        .into_element()
                }));

            ui::popover_content()
                .app_class(cls(
                    "w-[296px] p-0 rounded-lg border border-border bg-popover \
                     shadow-xl overflow-hidden",
                ))
                .child(view().flex_col().child(search_bar).child(options_list))
                .into_element()
        })
    });

    fluent_card(
        "px-4 py-3.5",
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                view()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(
                        text("浮窗字体")
                            .font_weight(FontWeight::MEDIUM)
                            .app_class(cls("text-sm text-foreground")),
                    )
                    .child(
                        text("默认跟随系统界面字体，也可搜索选择已安装的任意字体")
                            .app_class(cls("text-[12.5px] text-muted-foreground")),
                    ),
            )
            .child(
                ui::popover()
                    .open(move || Some(is_open.get()))
                    .side(Placement::Bottom)
                    .align(Align::End)
                    .trigger(trigger)
                    .on_open_change(move |open: &bool| {
                        if *open && !has_opened.get_untracked() {
                            has_opened.set(true);
                        }
                        is_open.set(*open);
                        if !*open {
                            query.set(String::new());
                        }
                    })
                    .child(popover_body),
            )
            .into_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_font_family_value_handles_placeholder_and_special_characters() {
        assert_eq!(css_font_family_value("").as_str(), "system-ui");
        assert_eq!(css_font_family_value("   ").as_str(), "system-ui");
        assert_eq!(
            css_font_family_value("Microsoft YaHei UI").as_str(),
            "\"Microsoft YaHei UI\", system-ui"
        );
        assert_eq!(
            css_font_family_value("ACME, \"Pro\"").as_str(),
            "\"ACME, \\\"Pro\\\"\", system-ui"
        );
    }
}
