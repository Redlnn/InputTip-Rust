mod monitor;
mod rule_editor;

pub(crate) use monitor::{
    LiveImeBackgroundPoller, LiveImeSnapshot, set_settings_window_topmost,
};
pub(crate) use rule_editor::RuleEditorSignals;

use crate::widgets::{ConfigStore, cls, section_card, selectable_option_card};
use input_tip::config::{ImeDetectionMode, ImeRuleTarget};
use input_tip::ime::BUILTIN_IME_PROFILES;
use monitor::build_live_ime_monitor_card;
use nsh_core::prelude::*;
use nsh_shadcn as ui;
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
        .gap_5()
        .child(build_live_ime_monitor_card(
            store.cfg,
            live_ime,
            monitor_paused,
            monitor_pinned,
            ime_test_text,
            editor,
        ))
        .child(build_ime_mode_card(store))
        .child(build_custom_ime_rules_card(store, live_ime, editor))
        .child(build_builtin_ime_table_card(live_ime))
        .into_element()
}

pub(crate) fn target_toggle_pair(
    order: [ImeRuleTarget; 2],
    current: impl Fn() -> ImeRuleTarget + Copy + 'static,
    on_select: impl Fn(ImeRuleTarget) + Copy + 'static,
) -> AnyElement {
    view()
        .flex_row()
        .gap_2()
        .children(order.into_iter().map(|t| {
            ui::button(t.label())
                .xs()
                .variant(move || {
                    if current() == t {
                        ui::ButtonVariant::Default
                    } else {
                        ui::ButtonVariant::Outline
                    }
                })
                .on_press(move || on_select(t))
                .into_element()
        }))
        .into_element()
}

fn build_ime_mode_card(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let is_custom =
        computed(move || cfg_sig.with(|c| c.ime_detection_mode == ImeDetectionMode::Custom));

    let mode_cards: Vec<AnyElement> = [
        (
            ImeDetectionMode::Auto,
            "优先命中启用的自定义规则；未命中时按 TSF 匹配内置常见输入法特征表，未知输入法自动走差分学习。",
        ),
        (
            ImeDetectionMode::Custom,
            "严格按下方自定义规则顺序判定，均未命中时回退到默认状态（规则表为空时自动回退智能识别）。",
        ),
    ]
    .into_iter()
    .map(|(mode, desc)| {
        let selected = computed(move || cfg_sig.with(|c| c.ime_detection_mode == mode));
        selectable_option_card(mode.label(), Some(desc), selected, move || {
            store.commit(|c| c.ime_detection_mode = mode);
        })
    })
    .collect();

    section_card(
        "中文输入法识别策略",
        Some("日常推荐使用“智能识别 + 规则覆盖”；仅当需要完全接管特定冷门输入法时切换纯自定义模式。"),
        None,
        view()
            .flex_col()
            .gap_3()
            .child(view().flex_row().gap_3().children(mode_cards))
            .child(dynamic(move || {
                is_custom.get().then(|| {
                    view()
                        .flex_col()
                        .gap_3()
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
                                )),
                        )
                        .into_element()
                })
            }))
            .into_element(),
    )
}

fn build_builtin_ime_table_card(live_ime: Signal<Arc<LiveImeSnapshot>>) -> AnyElement {
    let rows: Vec<AnyElement> = BUILTIN_IME_PROFILES
        .iter()
        .map(|profile| {
            let pid = profile.id;
            let is_active =
                computed(move || live_ime.with(|s| s.identity.builtin_id == Some(pid)));
            view()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2p5()
                .rounded_lg()
                .app_class(move || {
                    if is_active.get() {
                        cls("border-2 border-primary bg-primary/5")
                    } else {
                        cls("border border-border bg-card")
                    }
                })
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .flex_wrap()
                                .child(
                                    text(profile.name)
                                        .font_weight(FontWeight::MEDIUM)
                                        .app_class(cls("text-sm text-foreground")),
                                )
                                .child(ui::badge(profile.lang_tag).outline())
                                .child(dynamic(move || {
                                    is_active
                                        .get()
                                        .then(|| ui::badge("当前活动").into_element())
                                })),
                        )
                        .child(ui::badge(profile.strategy.label()).secondary()),
                )
                .child(
                    text(profile.typical_codes)
                        .app_class(cls("text-xs font-mono text-muted-foreground")),
                )
                .child(text(profile.note).app_class(cls("text-xs text-muted-foreground")))
                .into_element()
        })
        .collect();

    section_card(
        "内置常见输入法特征表",
        Some("通过 TSF CLSID、Profile 描述与模块名自动识别以下输入法并隔离学习状态，避免共享 HKL (0x08040804) 导致的多输入法串扰。"),
        Some(
            ui::badge(format!("{} 项内置", BUILTIN_IME_PROFILES.len()))
                .secondary()
                .into_element(),
        ),
        view().flex_col().gap_2().children(rows).into_element(),
    )
}
