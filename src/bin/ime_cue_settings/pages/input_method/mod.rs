mod monitor;
mod rule_editor;

pub(crate) use monitor::{
    LiveImeBackgroundPoller, LiveImeSnapshot, set_settings_window_topmost,
};
pub(crate) use rule_editor::RuleEditorSignals;

use crate::widgets::{
    ConfigStore, FLUENT_CARD_CLASS, ICON_DATABASE_SVG, ICON_LANGUAGES_SVG, SegmentedOption,
    SubtitleTone, cls, fluent_accent_tag, fluent_card, fluent_lucide_icon, fluent_section,
    fluent_segmented, fluent_stack, fluent_tag, page_title, segmented_setting_card, svg_icon,
};
use ime_cue::config::{ImeDetectionMode, ImeRuleTarget};
use ime_cue::ime::BUILTIN_IME_PROFILES;
use monitor::build_live_ime_monitor_card;
use nsh_core::prelude::*;
use nsh_shadcn::IconName;
use rule_editor::build_custom_ime_rules_card;
use std::sync::Arc;

pub(crate) fn build_input_method_page(
    store: ConfigStore,
    live_ime: Signal<Arc<LiveImeSnapshot>>,
    monitor_paused: Signal<bool>,
    monitor_pinned: Signal<bool>,
    ime_test_text: Signal<String>,
    editor: RuleEditorSignals,
) -> AnyElement {
    view()
        .flex_col()
        .gap_6()
        .child(page_title("输入法识别"))
        .child(build_live_ime_monitor_card(
            store.cfg,
            live_ime,
            monitor_paused,
            monitor_pinned,
            ime_test_text,
            editor,
        ))
        .child(build_ime_mode_section(store))
        .child(build_custom_ime_rules_card(store, live_ime, editor))
        .child(build_builtin_ime_expander(live_ime))
        .into_element()
}

pub(crate) fn target_toggle_pair(
    order: [ImeRuleTarget; 2],
    current: impl Fn() -> ImeRuleTarget + Copy + 'static,
    on_select: impl Fn(ImeRuleTarget) + Copy + 'static,
) -> AnyElement {
    fluent_segmented(
        order
            .into_iter()
            .map(|t| SegmentedOption::new(t, t.label()))
            .collect(),
        current,
        on_select,
    )
}

fn build_ime_mode_section(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let is_custom =
        computed(move || cfg_sig.with(|c| c.ime_detection_mode == ImeDetectionMode::Custom));

    let mode_row = segmented_setting_card(
        svg_icon(ICON_LANGUAGES_SVG, 20.0, "text-muted-foreground shrink-0"),
        "中文输入法识别策略",
        move || {
            let desc = match cfg_sig.with(|c| c.ime_detection_mode) {
                ImeDetectionMode::Auto => {
                    "优先命中启用的自定义规则；未命中时按 TSF 匹配内置特征表，未知输入法自动走差分学习（推荐）"
                }
                ImeDetectionMode::Custom => {
                    "严格按下方自定义规则顺序判定，均未命中时回退到默认状态（规则表为空时自动回退智能识别）"
                }
            };
            (desc, SubtitleTone::Normal)
        },
        vec![
            SegmentedOption::new(ImeDetectionMode::Auto, ImeDetectionMode::Auto.label()),
            SegmentedOption::new(ImeDetectionMode::Custom, ImeDetectionMode::Custom.label()),
        ],
        move || cfg_sig.with(|c| c.ime_detection_mode),
        move |mode| store.commit(|c| c.ime_detection_mode = mode),
    );

    let custom_base_row = dynamic(move || {
        is_custom.get().then(|| {
            fluent_card(
                "px-4 py-3.5",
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
                                text("未命中规则时的默认状态")
                                    .font_weight(FontWeight::MEDIUM)
                                    .app_class(cls("text-sm text-foreground")),
                            )
                            .child(
                                text("纯自定义模式下，所有启用规则都不匹配时返回此状态")
                                    .app_class(cls("text-xs text-muted-foreground")),
                            ),
                    )
                    .child(target_toggle_pair(
                        [ImeRuleTarget::En, ImeRuleTarget::Cn],
                        move || cfg_sig.with(|c| c.ime_custom_base_state),
                        move |t| store.commit(|c| c.ime_custom_base_state = t),
                    ))
                    .into_element(),
            )
        })
    })
    .into_element();

    fluent_section(
        "识别策略",
        None,
        None,
        fluent_stack(vec![mode_row, custom_base_row]),
    )
}

/// Authentic WinUI 3 `SettingsExpander` for the 13 built-in IME profiles: flat full-width rows
/// separated by 1px hairline dividers over a sunken secondary surface (no nested cards).
fn build_builtin_ime_expander(live_ime: Signal<Arc<LiveImeSnapshot>>) -> AnyElement {
    let expanded = signal(true);

    let header = view()
        .w_full()
        .px_4()
        .py_3p5()
        .flex_row()
        .items_start()
        .justify_between()
        .gap_4()
        .cursor_pointer()
        .app_class(cls("hover:bg-accent/50 transition-colors"))
        .on_press(move || expanded.set(!expanded.get_untracked()))
        .child(
            view()
                .flex_row()
                .items_start()
                .gap_3p5()
                .flex_1()
                .min_w_0()
                .child(svg_icon(
                    ICON_DATABASE_SVG,
                    20.0,
                    "text-muted-foreground shrink-0 mt-0.5",
                ))
                .child(
                    view()
                        .flex_col()
                        .gap_1()
                        .flex_1()
                        .min_w_0()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    text("内置常见输入法特征表")
                                        .font_weight(FontWeight::MEDIUM)
                                        .app_class(cls("text-sm text-foreground")),
                                )
                                .child(fluent_tag(
                                    format!("{} 项内置", BUILTIN_IME_PROFILES.len()),
                                    false,
                                )),
                        )
                        .child(
                            text("通过 TSF CLSID、Profile 描述与模块名自动识别以下输入法并隔离学习状态，避免共享 HKL (0x08040804) 导致的多输入法串扰")
                                .app_class(cls("text-[12.5px] leading-relaxed text-muted-foreground")),
                        ),
                ),
        )
        .child(
            view().mt_0p5().child(dynamic(move || {
                let icon = if expanded.get() {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                };
                fluent_lucide_icon(icon, "size-4 text-muted-foreground shrink-0")
            })),
        );

    let body = dynamic(move || {
        expanded.get().then(|| {
            let rows: Vec<AnyElement> = BUILTIN_IME_PROFILES
                .iter()
                .enumerate()
                .map(|(idx, profile)| {
                    let pid = profile.id;
                    let is_active =
                        computed(move || live_ime.with(|s| s.identity.builtin_id == Some(pid)));
                    let divider = if idx > 0 { "border-t border-border" } else { "" };
                    view()
                        .relative()
                        .w_full()
                        .px_4()
                        .py_3()
                        .flex_row()
                        .items_start()
                        .justify_between()
                        .flex_wrap()
                        .gap_3()
                        .app_class(move || {
                            if is_active.get() {
                                Some(SharedString::from(format!(
                                    "{divider} bg-primary/6 transition-colors"
                                )))
                            } else {
                                Some(SharedString::from(format!(
                                    "{divider} bg-transparent hover:bg-accent/45 transition-colors"
                                )))
                            }
                        })
                        .child(dynamic(move || {
                            is_active.get().then(|| {
                                view()
                                    .absolute()
                                    .left_0()
                                    .top(px(10.0))
                                    .bottom(px(10.0))
                                    .w(px(3.0))
                                    .pointer_events(PointerEvents::None)
                                    .app_class(cls("rounded-r-full bg-primary"))
                                    .into_element()
                            })
                        }))
                        .child(
                            view()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap_2()
                                        .flex_wrap()
                                        .child(
                                            text(profile.name)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .app_class(cls("text-[13.5px] text-foreground")),
                                        )
                                        .child(fluent_tag(profile.lang_tag, true))
                                        .child(dynamic(move || {
                                            is_active.get().then(|| fluent_accent_tag("当前活动"))
                                        })),
                                )
                                .child(
                                    text(profile.typical_codes)
                                        .app_class(cls("text-xs font-mono text-foreground mt-1.5")),
                                )
                                .child(
                                    text(profile.note).app_class(cls(
                                        "text-xs leading-snug text-muted-foreground mt-0.5",
                                    )),
                                ),
                        )
                        .child(fluent_tag(profile.strategy.label(), false))
                        .into_element()
                })
                .collect();

            view()
                .flex_col()
                .app_class(cls("border-t border-border bg-muted"))
                .children(rows)
                .into_element()
        })
    });

    view()
        .flex_col()
        .app_class(Some(SharedString::from(format!(
            "{FLUENT_CARD_CLASS} overflow-hidden"
        ))))
        .child(header)
        .child(body)
        .into_element()
}
