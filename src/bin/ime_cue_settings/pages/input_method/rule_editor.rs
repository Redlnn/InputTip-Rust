use super::monitor::LiveImeSnapshot;
use super::target_toggle_pair;
use crate::widgets::{
    ConfigStore, FLUENT_CARD_CLASS, FluentButtonStyle, cls, fluent_accent_tag, fluent_button,
    fluent_chip, fluent_icon_btn, fluent_lucide_icon, fluent_section, fluent_text_input,
    native_switch, rgb_col,
};
use ime_cue::config::{ImeCustomRule, ImeRuleTarget};
use ime_cue::ime::{describe_code_rule, match_code_rule, match_ime_filter, validate_code_rule};
use nsh_core::prelude::*;
use nsh_shadcn::{self as ui, IconName};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) struct RuleEditorSignals {
    pub(crate) open: Signal<bool>,
    pub(crate) editing_index: Signal<Option<usize>>,
    pub(crate) ime_filter: Signal<String>,
    pub(crate) open_rule: Signal<String>,
    pub(crate) conv_rule: Signal<String>,
    pub(crate) target: Signal<ImeRuleTarget>,
}

pub(crate) fn remap_index_on_remove(editing: Option<usize>, removed: usize) -> Option<usize> {
    match editing {
        Some(i) if i == removed => None,
        Some(i) if i > removed => Some(i - 1),
        other => other,
    }
}

pub(crate) fn remap_index_on_swap(editing: Option<usize>, a: usize, b: usize) -> Option<usize> {
    match editing {
        Some(i) if i == a => Some(b),
        Some(i) if i == b => Some(a),
        other => other,
    }
}

impl RuleEditorSignals {
    pub(crate) fn new() -> Self {
        Self {
            open: signal(false),
            editing_index: signal(None),
            ime_filter: signal(String::new()),
            open_rule: signal(String::new()),
            conv_rule: signal(String::new()),
            target: signal(ImeRuleTarget::Cn),
        }
    }

    pub(crate) fn open_new(
        self,
        ime_filter: String,
        open_rule: String,
        conv_rule: String,
        target: ImeRuleTarget,
    ) {
        self.editing_index.set(None);
        self.ime_filter.set(ime_filter);
        self.open_rule.set(open_rule);
        self.conv_rule.set(conv_rule);
        self.target.set(target);
        self.open.set(true);
    }

    fn open_edit(self, idx: usize, rule: &ImeCustomRule) {
        self.editing_index.set(Some(idx));
        self.ime_filter.set(rule.ime_filter.clone());
        self.open_rule.set(rule.open_rule.clone());
        self.conv_rule.set(rule.conv_rule.clone());
        self.target.set(rule.target);
        self.open.set(true);
    }

    pub(crate) fn close(self) {
        self.open.set(false);
        self.editing_index.set(None);
    }

    fn on_rule_removed(self, removed: usize) {
        let cur = self.editing_index.get_untracked();
        if cur == Some(removed) {
            self.close();
        } else {
            let next = remap_index_on_remove(cur, removed);
            if next != cur {
                self.editing_index.set(next);
            }
        }
    }

    fn on_rules_swapped(self, a: usize, b: usize) {
        let cur = self.editing_index.get_untracked();
        let next = remap_index_on_swap(cur, a, b);
        if next != cur {
            self.editing_index.set(next);
        }
    }
}

pub(crate) fn build_custom_ime_rules_card(
    store: ConfigStore,
    live_ime: Signal<Arc<LiveImeSnapshot>>,
    editor: RuleEditorSignals,
) -> AnyElement {
    let cfg_sig = store.cfg;
    let rules_memo = computed(move || cfg_sig.with(|c| c.ime_custom_rules.clone()));

    let add_btn = fluent_button(
        "添加规则",
        Some(fluent_lucide_icon(IconName::Plus, "size-4")),
        || FluentButtonStyle::Accent,
        || false,
        false,
        move || {
            editor.open_new(
                String::new(),
                String::new(),
                String::new(),
                ImeRuleTarget::Cn,
            );
        },
    );

    let body = view()
        .flex_col()
        .child(dynamic(move || {
            editor
                .open
                .get()
                .then(|| build_inline_rule_editor(store, live_ime, editor))
        }))
        .child(dynamic(move || {
            let rules = rules_memo.get();
            if rules.is_empty() {
                return view()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .py_7()
                    .px_4()
                    .child(
                        text("暂无自定义覆盖规则")
                            .font_weight(FontWeight::MEDIUM)
                            .app_class(cls("text-[13.5px] text-foreground")),
                    )
                    .child(
                        text("常见主流输入法已由下方内置特征表自动适配；若遇到特殊输入法，可点击上方“捕获当前码值”或“添加规则”快速覆盖。")
                            .app_class(cls("text-xs text-muted-foreground")),
                    )
                    .into_element();
            }

            let total = rules.len();
            let rows: Vec<AnyElement> = rules
                .into_iter()
                .enumerate()
                .map(|(idx, rule)| build_custom_rule_row(store, live_ime, editor, idx, total, rule))
                .collect();
            view().flex_col().children(rows).into_element()
        }))
        .into_element();

    fluent_section(
        "自定义规则覆盖",
        Some("按从上到下顺序匹配，命中的第一条生效。支持单值 (1)、多值 (1/1025)、odd (奇数)、even (偶数)、位掩码 (&1) 或留空表示不限制。"),
        Some(add_btn),
        view()
            .flex_col()
            .app_class(Some(SharedString::from(format!(
                "{FLUENT_CARD_CLASS} overflow-hidden"
            ))))
            .child(body)
            .into_element(),
    )
}

#[allow(clippy::too_many_arguments)]
fn code_rule_field(
    title: &'static str,
    fill_label: &'static str,
    placeholder: &'static str,
    rule_sig: Signal<String>,
    err_memo: Memo<Option<&'static str>>,
    presets: &'static [(&'static str, &'static str)],
    on_fill: impl Fn() + 'static,
) -> AnyElement {
    code_rule_field_inner(
        title,
        fill_label,
        placeholder,
        rule_sig,
        err_memo,
        presets,
        Box::new(on_fill),
    )
}

#[allow(clippy::too_many_arguments)]
fn code_rule_field_inner(
    title: &'static str,
    fill_label: &'static str,
    placeholder: &'static str,
    rule_sig: Signal<String>,
    err_memo: Memo<Option<&'static str>>,
    presets: &'static [(&'static str, &'static str)],
    on_fill: Box<dyn Fn()>,
) -> AnyElement {
    let chips: Vec<AnyElement> = presets
        .iter()
        .map(|&(lbl, val)| {
            fluent_chip(
                lbl,
                move || rule_sig.with(|cur| cur.trim() == val),
                move || rule_sig.set(val.to_string()),
            )
        })
        .collect();

    view()
        .flex_col()
        .gap_1p5()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(title)
                        .font_weight(FontWeight::MEDIUM)
                        .app_class(cls("text-xs text-foreground")),
                )
                .child(fluent_button(
                    fill_label,
                    None,
                    || FluentButtonStyle::Standard,
                    || false,
                    true,
                    on_fill,
                )),
        )
        .child(fluent_text_input(
            move || rule_sig.get(),
            placeholder,
            "h-8 px-2.5 text-xs font-mono",
            move || err_memo.get().is_some(),
            move |v| rule_sig.set(v.to_string()),
        ))
        .child(dynamic(move || {
            err_memo.get().map(|err| {
                text(err)
                    .app_class(cls("text-xs text-destructive"))
                    .into_element()
            })
        }))
        .child(view().flex_row().flex_wrap().gap_1p5().children(chips))
        .into_element()
}

fn evaluate_draft_match(
    snap: &LiveImeSnapshot,
    filter: &str,
    orule: &str,
    crule: &str,
    target: ImeRuleTarget,
) -> (String, bool) {
    if validate_code_rule(orule).is_err() || validate_code_rule(crule).is_err() {
        return ("规则表达式格式有误".to_string(), false);
    }
    if snap.caps_lock {
        return ("实时试算：CapsLock 已开启（大写状态优先于自定义规则）".to_string(), false);
    }
    if (snap.identity.lang_id & 0x03FF) != 0x04 {
        return ("实时试算：当前非中文键盘布局，自定义规则仅作用于中文输入法".to_string(), false);
    }
    let (Some(ov), Some(cv)) = (snap.open, snap.conv) else {
        return ("当前焦点窗口无中文码值可试算".to_string(), false);
    };
    if match_ime_filter(&snap.identity, filter)
        && match_code_rule(ov, orule)
        && match_code_rule(cv, crule)
    {
        (
            format!(
                "实时试算：命中当前码值 (open={ov}, conv={cv}) → {}",
                target.label()
            ),
            true,
        )
    } else {
        (
            format!("实时试算：当前码值 (open={ov}, conv={cv}) 未命中"),
            false,
        )
    }
}

fn build_inline_rule_editor(
    store: ConfigStore,
    live_ime: Signal<Arc<LiveImeSnapshot>>,
    editor: RuleEditorSignals,
) -> AnyElement {
    const OPEN_PRESETS: &[(&str, &str)] = &[
        ("不限制", ""),
        ("0", "0"),
        ("1", "1"),
        ("1/3", "1/3"),
        ("奇数", "odd"),
        ("偶数", "even"),
    ];
    const CONV_PRESETS: &[(&str, &str)] = &[
        ("不限制", ""),
        ("0", "0"),
        ("1", "1"),
        ("1/1025", "1/1025"),
        ("1024", "1024"),
        ("奇数", "odd"),
        ("偶数", "even"),
        ("&1", "&1"),
    ];

    let open_err = computed(move || editor.open_rule.with(|s| validate_code_rule(s).err()));
    let conv_err = computed(move || editor.conv_rule.with(|s| validate_code_rule(s).err()));
    let has_err = computed(move || open_err.get().is_some() || conv_err.get().is_some());

    let draft_match_text = computed(move || {
        let target = editor.target.get();
        live_ime.with(|snap| {
            editor.ime_filter.with(|filter| {
                editor.open_rule.with(|orule| {
                    editor
                        .conv_rule
                        .with(|crule| evaluate_draft_match(snap, filter, orule, crule, target))
                })
            })
        })
    });

    view()
        .relative()
        .flex_col()
        .gap_3()
        .p_4()
        .app_class(cls("border-b border-border bg-muted"))
        .child(
            view()
                .absolute()
                .left_0()
                .top(px(10.0))
                .bottom(px(10.0))
                .w(px(3.0))
                .pointer_events(PointerEvents::None)
                .app_class(cls("rounded-r-full bg-primary")),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(move || match editor.editing_index.get() {
                        Some(i) => format!("编辑自定义规则 #{}", i + 1),
                        None => "新增自定义覆盖规则".to_string(),
                    })
                    .font_weight(FontWeight::SEMIBOLD)
                    .app_class(cls("text-sm text-foreground")),
                )
                .child(fluent_icon_btn(
                    fluent_lucide_icon(IconName::X, "size-4"),
                    false,
                    true,
                    move || editor.close(),
                )),
        )
        .child(
            view()
                .flex_col()
                .gap_1p5()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text("适用输入法（可选）")
                                .font_weight(FontWeight::MEDIUM)
                                .app_class(cls("text-xs text-foreground")),
                        )
                        .child(
                            view()
                                .flex_row()
                                .gap_1p5()
                                .child(fluent_button(
                                    "填入当前输入法",
                                    None,
                                    || FluentButtonStyle::Standard,
                                    || false,
                                    true,
                                    move || {
                                        let f =
                                            live_ime.with_untracked(|s| s.preferred_filter.clone());
                                        editor.ime_filter.set(f);
                                    },
                                ))
                                .child(fluent_button(
                                    "全部中文输入法",
                                    None,
                                    || FluentButtonStyle::Standard,
                                    || false,
                                    true,
                                    move || editor.ime_filter.set(String::new()),
                                )),
                        ),
                )
                .child(fluent_text_input(
                    move || editor.ime_filter.get(),
                    "留空匹配全部中文输入法，或填输入法名称 / CLSID / DLL（如 小狼毫）",
                    "h-8 px-2.5 text-xs font-mono",
                    || false,
                    move |v| editor.ime_filter.set(v.to_string()),
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    text("命中后判定为")
                        .font_weight(FontWeight::MEDIUM)
                        .app_class(cls("text-xs text-foreground")),
                )
                .child(target_toggle_pair(
                    [ImeRuleTarget::Cn, ImeRuleTarget::En],
                    move || editor.target.get(),
                    move |t| editor.target.set(t),
                )),
        )
        .child(code_rule_field(
            "状态码规则 (open)",
            "填入当前 open",
            "留空不限制，如: 1、0、1/3、odd、even",
            editor.open_rule,
            open_err,
            OPEN_PRESETS,
            move || {
                if let Some(v) = live_ime.with_untracked(|s| s.open) {
                    editor.open_rule.set(v.to_string());
                }
            },
        ))
        .child(code_rule_field(
            "转换码规则 (conv)",
            "填入当前 conv",
            "留空不限制，如: 0、1/1025、1024、odd、even、&1",
            editor.conv_rule,
            conv_err,
            CONV_PRESETS,
            move || {
                if let Some(v) = live_ime.with_untracked(|s| s.conv) {
                    editor.conv_rule.set(v.to_string());
                }
            },
        ))
        .child(ui::separator())
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(
                    text(move || draft_match_text.with(|(t, _)| t.clone())).app_class(move || {
                        if draft_match_text.with(|(_, hit)| *hit) {
                            cls("text-xs font-medium text-primary")
                        } else {
                            cls("text-xs text-muted-foreground")
                        }
                    }),
                )
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(fluent_button(
                            "取消",
                            None,
                            || FluentButtonStyle::Standard,
                            || false,
                            true,
                            move || editor.close(),
                        ))
                        .child(fluent_button(
                            "保存规则",
                            Some(fluent_lucide_icon(IconName::Check, "size-4")),
                            || FluentButtonStyle::Accent,
                            move || has_err.get(),
                            true,
                            move || {
                                let new_rule = ImeCustomRule {
                                    enabled: true,
                                    ime_filter: editor.ime_filter.get_untracked(),
                                    open_rule: editor.open_rule.get_untracked(),
                                    conv_rule: editor.conv_rule.get_untracked(),
                                    target: editor.target.get_untracked(),
                                };
                                let edit_idx = editor.editing_index.get_untracked();
                                store.commit(|c| match edit_idx {
                                    Some(i) if i < c.ime_custom_rules.len() => {
                                        let mut r = new_rule;
                                        r.enabled = c.ime_custom_rules[i].enabled;
                                        c.ime_custom_rules[i] = r;
                                    }
                                    _ => c.ime_custom_rules.push(new_rule),
                                });
                                editor.close();
                            },
                        )),
                ),
        )
        .into_element()
}

fn build_custom_rule_row(
    store: ConfigStore,
    live_ime: Signal<Arc<LiveImeSnapshot>>,
    editor: RuleEditorSignals,
    idx: usize,
    total: usize,
    rule: ImeCustomRule,
) -> AnyElement {
    let is_live_hit = computed(move || live_ime.with(|s| s.matched_rule_idx == Some(idx)));
    let scope_label = if rule.ime_filter.is_empty() {
        "全部中文输入法".to_string()
    } else {
        rule.ime_filter.clone()
    };
    let rule_spec = format!(
        "open: {}  ·  conv: {}",
        describe_code_rule(&rule.open_rule),
        describe_code_rule(&rule.conv_rule)
    );
    let badge_rgb = store.cfg.with_untracked(|c| match rule.target {
        ImeRuleTarget::Cn => c.color_cn,
        ImeRuleTarget::En => c.color_en,
    });
    let rule_for_edit = rule.clone();
    let is_enabled = rule.enabled;

    let divider = if idx > 0 { "border-t border-border" } else { "" };

    view()
        .relative()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .px_4()
        .py_3()
        .app_class(move || {
            if is_live_hit.get() {
                Some(SharedString::from(format!(
                    "{divider} bg-primary/6 transition-colors"
                )))
            } else if !is_enabled {
                Some(SharedString::from(format!(
                    "{divider} bg-transparent opacity-55 transition-colors"
                )))
            } else {
                Some(SharedString::from(format!(
                    "{divider} bg-transparent hover:bg-accent/45 transition-colors"
                )))
            }
        })
        .child(dynamic(move || {
            is_live_hit.get().then(|| {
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
                .flex_row()
                .items_center()
                .gap_2p5()
                .flex_1()
                .min_w_0()
                .child(
                    text(format!("#{}", idx + 1))
                        .font_weight(FontWeight::MEDIUM)
                        .app_class(cls("text-xs font-mono text-muted-foreground w-5 shrink-0")),
                )
                .child(native_switch(
                    move || rule.enabled,
                    move |v| {
                        store.commit(|c| {
                            if let Some(r) = c.ime_custom_rules.get_mut(idx) {
                                r.enabled = v;
                            }
                        });
                    },
                ))
                .child(
                    view()
                        .w(px(26.0))
                        .h(px(22.0))
                        .rounded_md()
                        .items_center()
                        .justify_center()
                        .app_class(cls("shrink-0"))
                        .bg(rgb_col(badge_rgb))
                        .child(
                            text(rule.target.short_glyph())
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb_col([255, 255, 255]))
                                .app_class(cls("text-xs")),
                        ),
                )
                .child(
                    view()
                        .flex_col()
                        .gap_0p5()
                        .flex_1()
                        .min_w_0()
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    text(scope_label)
                                        .font_weight(FontWeight::MEDIUM)
                                        .app_class(cls("text-[13px] text-foreground truncate")),
                                )
                                .child(dynamic(move || {
                                    is_live_hit.get().then(|| fluent_accent_tag("当前命中"))
                                })),
                        )
                        .child(
                            text(rule_spec)
                                .app_class(cls("text-xs font-mono text-muted-foreground truncate")),
                        ),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_0p5()
                .app_class(cls("shrink-0"))
                .child(fluent_icon_btn(
                    fluent_lucide_icon(IconName::ArrowUp, "size-4"),
                    idx == 0,
                    true,
                    move || {
                        if idx > 0 {
                            store.commit(|c| {
                                if idx < c.ime_custom_rules.len() {
                                    c.ime_custom_rules.swap(idx, idx - 1);
                                }
                            });
                            editor.on_rules_swapped(idx, idx - 1);
                        }
                    },
                ))
                .child(fluent_icon_btn(
                    fluent_lucide_icon(IconName::ArrowDown, "size-4"),
                    idx + 1 >= total,
                    true,
                    move || {
                        let mut swapped = false;
                        store.commit(|c| {
                            if idx + 1 < c.ime_custom_rules.len() {
                                c.ime_custom_rules.swap(idx, idx + 1);
                                swapped = true;
                            }
                        });
                        if swapped {
                            editor.on_rules_swapped(idx, idx + 1);
                        }
                    },
                ))
                .child(fluent_icon_btn(
                    fluent_lucide_icon(IconName::SquarePen, "size-4"),
                    false,
                    true,
                    move || editor.open_edit(idx, &rule_for_edit),
                ))
                .child(fluent_icon_btn(
                    fluent_lucide_icon(IconName::Trash2, "size-4 text-destructive"),
                    false,
                    true,
                    move || {
                        editor.on_rule_removed(idx);
                        store.commit(|c| {
                            if idx < c.ime_custom_rules.len() {
                                c.ime_custom_rules.remove(idx);
                            }
                        });
                    },
                )),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ime_cue::ime::{ImeIdentityKey, ResolvedImeIdentity};

    #[test]
    fn editing_index_remaps_correctly_on_remove_and_swap() {
        assert_eq!(remap_index_on_remove(Some(2), 0), Some(1));
        assert_eq!(remap_index_on_remove(Some(1), 1), None);
        assert_eq!(remap_index_on_remove(Some(1), 2), Some(1));
        assert_eq!(remap_index_on_remove(None, 0), None);

        assert_eq!(remap_index_on_swap(Some(2), 1, 2), Some(1));
        assert_eq!(remap_index_on_swap(Some(1), 1, 2), Some(2));
        assert_eq!(remap_index_on_swap(Some(0), 1, 2), Some(0));
    }

    #[test]
    fn draft_match_rejects_caps_lock_and_non_chinese_layouts() {
        let mut snap = LiveImeSnapshot {
            identity: ResolvedImeIdentity {
                key: ImeIdentityKey::Hkl(0x04110411),
                is_tsf: true,
                lang_id: 0x0411,
                hkl: 0x04110411,
                clsid: String::new(),
                profile_guid: String::new(),
                display_name: "Microsoft IME".into(),
                dll_name: String::new(),
                builtin_id: None,
            },
            open: Some(1),
            conv: Some(1),
            caps_lock: false,
            ..Default::default()
        };
        let (msg, hit) = evaluate_draft_match(&snap, "", "1", "1", ImeRuleTarget::Cn);
        assert!(!hit);
        assert!(msg.contains("非中文"));

        snap.identity.lang_id = 0x0804;
        snap.caps_lock = true;
        let (msg, hit) = evaluate_draft_match(&snap, "", "1", "1", ImeRuleTarget::Cn);
        assert!(!hit);
        assert!(msg.contains("CapsLock"));

        snap.caps_lock = false;
        let (_msg, hit) = evaluate_draft_match(&snap, "", "1", "1", ImeRuleTarget::Cn);
        assert!(hit);
    }
}
