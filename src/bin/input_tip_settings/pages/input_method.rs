use crate::widgets::{CAPS_ARROW_SVG, ConfigStore, cls, native_switch, rgb_col};
use input_tip::config::{
    AppConfig, ImeCustomRule, ImeDetectionMode, ImeRuleTarget, SETTINGS_WINDOW_TITLE,
};
use input_tip::ime::{
    BUILTIN_IME_PROFILES, ImeDetector, ImeMatchSource, ImeRuleConfig, ProcessNameCache,
    describe_code_rule, format_conv_flags, lang_id_short_tag, match_code_rule,
    resolve_focus_target, validate_code_rule,
};
use input_tip::state_machine::InputStatus;
use nsh_core::{element::ImageSrc, prelude::*};
use nsh_shadcn::{self as ui, IconName};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SetWindowPos,
};
use windows::core::PCWSTR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveImeSnapshot {
    pub(crate) process_name: String,
    pub(crate) display_name: String,
    pub(crate) clsid: String,
    pub(crate) profile_guid: String,
    pub(crate) dll_name: String,
    pub(crate) is_tsf: bool,
    pub(crate) hkl: usize,
    pub(crate) lang_id: u16,
    pub(crate) builtin_id: Option<&'static str>,
    pub(crate) open: Option<usize>,
    pub(crate) conv: Option<usize>,
    pub(crate) caps_lock: bool,
    pub(crate) status: Option<InputStatus>,
    pub(crate) match_source_label: String,
    pub(crate) matched_rule_idx: Option<usize>,
    pub(crate) preferred_filter: String,
}

impl Default for LiveImeSnapshot {
    fn default() -> Self {
        Self {
            process_name: String::new(),
            display_name: "等待探测...".into(),
            clsid: String::new(),
            profile_guid: String::new(),
            dll_name: String::new(),
            is_tsf: false,
            hkl: 0,
            lang_id: 0,
            builtin_id: None,
            open: None,
            conv: None,
            caps_lock: false,
            status: None,
            match_source_label: "等待切换或聚焦输入框".into(),
            matched_rule_idx: None,
            preferred_filter: String::new(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RuleEditorSignals {
    pub(crate) open: Signal<bool>,
    pub(crate) editing_index: Signal<Option<usize>>,
    pub(crate) ime_filter: Signal<String>,
    pub(crate) open_rule: Signal<String>,
    pub(crate) conv_rule: Signal<String>,
    pub(crate) target: Signal<ImeRuleTarget>,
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

    fn close(self) {
        self.open.set(false);
        self.editing_index.set(None);
    }
}

fn set_settings_window_topmost(topmost: bool) {
    unsafe {
        let title_wide: Vec<u16> = SETTINGS_WINDOW_TITLE
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title_wide.as_ptr()))
            && !hwnd.is_invalid()
        {
            let insert_after = if topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            let _ = SetWindowPos(
                hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

pub(crate) fn sample_live_ime(
    det: &mut ImeDetector,
    proc_cache: &mut ProcessNameCache,
    cfg: &AppConfig,
) -> Option<LiveImeSnapshot> {
    let target = resolve_focus_target(proc_cache)?;
    let rule_cfg = ImeRuleConfig::from_app_config(cfg);
    let probe = det.detect_detailed(target.focus_hwnd, false, &rule_cfg);
    let matched_rule_idx = match probe.match_source {
        ImeMatchSource::CustomRule { index } => Some(index),
        _ => None,
    };
    let preferred_filter = probe.identity.preferred_rule_filter();
    Some(LiveImeSnapshot {
        process_name: target.process_name,
        display_name: probe.identity.display_name,
        clsid: probe.identity.clsid,
        profile_guid: probe.identity.profile_guid,
        dll_name: probe.identity.dll_name,
        is_tsf: probe.identity.is_tsf,
        hkl: probe.hkl,
        lang_id: probe.lang_id,
        builtin_id: probe.identity.builtin_id,
        open: probe.open,
        conv: probe.conv,
        caps_lock: probe.caps_lock,
        status: probe.status,
        match_source_label: probe.match_source.label(),
        matched_rule_idx,
        preferred_filter,
    })
}

fn short_guid(guid: &str) -> String {
    if guid.len() <= 14 {
        guid.to_string()
    } else {
        format!("{}…{}", &guid[..9], &guid[guid.len() - 5..])
    }
}

fn live_snapshot_matches_filter(snap: &LiveImeSnapshot, filter: &str) -> bool {
    let needle = filter.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    if snap.display_name.to_ascii_lowercase().contains(&needle)
        || snap.clsid.to_ascii_lowercase().contains(&needle)
        || snap.profile_guid.to_ascii_lowercase().contains(&needle)
        || snap.dll_name.to_ascii_lowercase().contains(&needle)
        || format!("0x{:08x}", snap.hkl).contains(&needle)
    {
        return true;
    }
    if let Some(bid) = snap.builtin_id
        && let Some(bp) = input_tip::ime::find_builtin_profile_by_id(bid)
        && (bp.id.to_ascii_lowercase().contains(&needle)
            || bp.name.to_ascii_lowercase().contains(&needle))
    {
        return true;
    }
    false
}

pub(crate) fn build_input_method_page(
    store: ConfigStore,
    live_ime: Signal<LiveImeSnapshot>,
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

fn build_live_ime_monitor_card(
    cfg_sig: Signal<AppConfig>,
    live_ime: Signal<LiveImeSnapshot>,
    monitor_paused: Signal<bool>,
    monitor_pinned: Signal<bool>,
    ime_test_text: Signal<String>,
    editor: RuleEditorSignals,
) -> AnyElement {
    let test_input_class = SharedString::from(format!(
        "{} bg-background text-foreground h-9 px-3 text-xs",
        ui::input_classes()
    ));

    let live_badge_bg = computed(move || {
        let cfg = cfg_sig.get();
        live_ime.with(|s| match s.status {
            Some(st) => rgb_col(st.badge_color(&cfg)),
            None => rgb_col([148, 163, 184]),
        })
    });

    let live_is_caps_arrow = computed(move || {
        live_ime.with(|s| s.status.is_some_and(InputStatus::is_caps_arrow))
    });

    let live_badge_glyph = computed(move || {
        let cfg = cfg_sig.get();
        live_ime.with(|s| match s.status {
            Some(st) => st.display_text(&cfg),
            None => "?",
        })
    });

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .action(
                    ui::card_action().child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(
                                ui::button("置顶")
                                    .xs()
                                    .icon(IconName::Bookmark)
                                    .variant(move || {
                                        if monitor_pinned.get() {
                                            ui::ButtonVariant::Default
                                        } else {
                                            ui::ButtonVariant::Outline
                                        }
                                    })
                                    .on_press(move || {
                                        let next = !monitor_pinned.get_untracked();
                                        monitor_pinned.set(next);
                                        set_settings_window_topmost(next);
                                    }),
                            )
                            .child(
                                ui::button("冻结")
                                    .xs()
                                    .outline()
                                    .icon(move || {
                                        if monitor_paused.get() {
                                            IconName::Eye
                                        } else {
                                            IconName::EyeOff
                                        }
                                    })
                                    .label(move || {
                                        Some(SharedString::from(if monitor_paused.get() {
                                            "继续"
                                        } else {
                                            "冻结"
                                        }))
                                    })
                                    .on_press(move || {
                                        let next = !monitor_paused.get_untracked();
                                        monitor_paused.set(next);
                                    }),
                            ),
                    ),
                )
                .child(ui::card_title("实时码值查看"))
                .child(ui::card_description(
                    "实时探测焦点窗口的 TSF 输入法、状态码 (open) 与转换码 (conv)。可在下方测试框切换中英文，或点击“置顶”后切到任意其他程序观察。",
                )),
        )
        .child(
            ui::card_content().child(
                view()
                    .flex_col()
                    .gap_3()
                    .child(
                        view()
                            .flex_col()
                            .gap_3()
                            .p_4()
                            .rounded_lg()
                            .app_class(cls("border border-border bg-muted/40"))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_3()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                view()
                                                    .w(px(36.0))
                                                    .h(px(30.0))
                                                    .rounded_md()
                                                    .items_center()
                                                    .justify_center()
                                                    .app_class(cls("shrink-0 shadow-xs"))
                                                    .bg(move || live_badge_bg.get())
                                                    .child(dynamic(move || {
                                                        if live_is_caps_arrow.get() {
                                                            svg(ImageSrc::svg_markup(CAPS_ARROW_SVG))
                                                                .size(px(14.0))
                                                                .text_color(rgb_col([255, 255, 255]))
                                                                .into_element()
                                                        } else {
                                                            text(move || live_badge_glyph.get())
                                                                .font_weight(FontWeight::BOLD)
                                                                .text_color(rgb_col([255, 255, 255]))
                                                                .app_class(cls("text-xs"))
                                                                .into_element()
                                                        }
                                                    })),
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
                                                            .flex_wrap()
                                                            .child(
                                                                text(move || {
                                                                    live_ime.with(|s| {
                                                                        s.display_name.clone()
                                                                    })
                                                                })
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .app_class(cls(
                                                                    "text-sm text-foreground truncate",
                                                                )),
                                                            )
                                                            .child(
                                                                view()
                                                                    .px_1p5()
                                                                    .py_0p5()
                                                                    .rounded_sm()
                                                                    .app_class(cls(
                                                                        "bg-secondary text-secondary-foreground",
                                                                    ))
                                                                    .child(
                                                                        text(move || {
                                                                            live_ime.with(|s| {
                                                                                if s.is_tsf {
                                                                                    "TSF"
                                                                                } else {
                                                                                    "HKL"
                                                                                }
                                                                            })
                                                                        })
                                                                        .app_class(cls(
                                                                            "text-xs font-mono",
                                                                        )),
                                                                    ),
                                                            )
                                                            .child(
                                                                view()
                                                                    .px_1p5()
                                                                    .py_0p5()
                                                                    .rounded_sm()
                                                                    .app_class(cls(
                                                                        "border border-border bg-background",
                                                                    ))
                                                                    .child(
                                                                        text(move || {
                                                                            live_ime.with(|s| {
                                                                                if s.lang_id == 0 {
                                                                                    "--"
                                                                                } else {
                                                                                    lang_id_short_tag(
                                                                                        s.lang_id,
                                                                                    )
                                                                                }
                                                                            })
                                                                        })
                                                                        .app_class(cls(
                                                                            "text-xs font-mono text-muted-foreground",
                                                                        )),
                                                                    ),
                                                            ),
                                                    )
                                                    .child(
                                                        text(move || {
                                                            live_ime.with(|s| {
                                                                format!(
                                                                    "判定来源：{}",
                                                                    s.match_source_label
                                                                )
                                                            })
                                                        })
                                                        .app_class(cls(
                                                            "text-xs text-muted-foreground truncate",
                                                        )),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .px_2()
                                            .py_1()
                                            .rounded_md()
                                            .app_class(cls(
                                                "border border-border bg-background/80 shrink-0",
                                            ))
                                            .child(
                                                text(move || {
                                                    live_ime.with(|s| {
                                                        if s.process_name.is_empty() {
                                                            "进程: --".to_string()
                                                        } else {
                                                            format!("进程: {}", s.process_name)
                                                        }
                                                    })
                                                })
                                                .app_class(cls(
                                                    "text-xs font-mono text-muted-foreground",
                                                )),
                                            ),
                                    ),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .gap_2()
                                    .child(live_metric_tile(
                                        "状态码 (open)",
                                        move || {
                                            live_ime.with(|s| match s.open {
                                                Some(v) => v.to_string(),
                                                None => "--".to_string(),
                                            })
                                        },
                                        move || {
                                            live_ime.with(|s| match s.open {
                                                Some(v) => format!(
                                                    "0x{v:X} · {}",
                                                    if (v & 1) == 1 { "奇数" } else { "偶数" }
                                                ),
                                                None => "非 CJK 或受限".to_string(),
                                            })
                                        },
                                    ))
                                    .child(live_metric_tile(
                                        "转换码 (conv)",
                                        move || {
                                            live_ime.with(|s| match s.conv {
                                                Some(v) => v.to_string(),
                                                None => "--".to_string(),
                                            })
                                        },
                                        move || {
                                            live_ime.with(|s| match s.conv {
                                                Some(v) => format_conv_flags(v),
                                                None => "非 CJK 或受限".to_string(),
                                            })
                                        },
                                    ))
                                    .child(live_metric_tile(
                                        "键盘布局 (HKL)",
                                        move || {
                                            live_ime.with(|s| {
                                                if s.hkl == 0 {
                                                    "--".to_string()
                                                } else {
                                                    format!("0x{:08X}", s.hkl)
                                                }
                                            })
                                        },
                                        move || {
                                            live_ime.with(|s| {
                                                if s.caps_lock {
                                                    "CapsLock: 开启".to_string()
                                                } else {
                                                    "CapsLock: 关闭".to_string()
                                                }
                                            })
                                        },
                                    ))
                                    .child(live_metric_tile(
                                        "TSF CLSID / 模块",
                                        move || {
                                            live_ime.with(|s| {
                                                if s.clsid.is_empty() {
                                                    "无 TSF".to_string()
                                                } else {
                                                    short_guid(&s.clsid)
                                                }
                                            })
                                        },
                                        move || {
                                            live_ime.with(|s| {
                                                if !s.dll_name.is_empty() {
                                                    s.dll_name.clone()
                                                } else if s.is_tsf {
                                                    "系统内置 TSF".to_string()
                                                } else {
                                                    "传统键盘布局".to_string()
                                                }
                                            })
                                        },
                                    )),
                            ),
                    )
                    .child(
                        view()
                            .flex_col()
                            .gap_2()
                            .child(
                                nsh_core::element::input()
                                    .app_class(Some(test_input_class))
                                    .value(move || ime_test_text.get())
                                    .placeholder(
                                        "点击这里按 Shift / Ctrl+Space / Win+Space 测试切换，上方码值将实时刷新...",
                                    )
                                    .on_change(move |val: &str| {
                                        ime_test_text.set(val.to_string());
                                    }),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        ui::button("捕获当前码值为「中文」规则")
                                            .outline()
                                            .xs()
                                            .icon(IconName::Plus)
                                            .on_press(move || {
                                                let snap = live_ime.get_untracked();
                                                editor.open_new(
                                                    snap.preferred_filter,
                                                    snap.open
                                                        .map(|v| v.to_string())
                                                        .unwrap_or_default(),
                                                    snap.conv
                                                        .map(|v| v.to_string())
                                                        .unwrap_or_default(),
                                                    ImeRuleTarget::Cn,
                                                );
                                            }),
                                    )
                                    .child(
                                        ui::button("捕获当前码值为「英文」规则")
                                            .outline()
                                            .xs()
                                            .icon(IconName::Plus)
                                            .on_press(move || {
                                                let snap = live_ime.get_untracked();
                                                editor.open_new(
                                                    snap.preferred_filter,
                                                    snap.open
                                                        .map(|v| v.to_string())
                                                        .unwrap_or_default(),
                                                    snap.conv
                                                        .map(|v| v.to_string())
                                                        .unwrap_or_default(),
                                                    ImeRuleTarget::En,
                                                );
                                            }),
                                    ),
                            ),
                    ),
            ),
        )
        .into_element()
}

fn live_metric_tile(
    label: &'static str,
    primary: impl Fn() -> String + 'static,
    secondary: impl Fn() -> String + 'static,
) -> AnyElement {
    view()
        .flex_1()
        .min_w_0()
        .flex_col()
        .gap_0p5()
        .px_2p5()
        .py_2()
        .rounded_md()
        .app_class(cls("border border-border/80 bg-background/85"))
        .child(text(label).app_class(cls("text-xs text-muted-foreground truncate")))
        .child(
            text(primary)
                .font_weight(FontWeight::SEMIBOLD)
                .app_class(cls("text-sm font-mono text-foreground truncate")),
        )
        .child(text(secondary).app_class(cls("text-xs font-mono text-muted-foreground truncate")))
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
                store.commit(|c| c.ime_detection_mode = mode);
            })
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(mode.label())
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
                .child(ui::card_title("中文输入法识别策略"))
                .child(ui::card_description(
                    "日常推荐使用“智能识别 + 规则覆盖”；仅当需要完全接管特定冷门输入法时切换纯自定义模式。",
                )),
        )
        .child(
            ui::card_content().child(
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
                                                    text(
                                                        "纯自定义模式下，所有启用规则都不匹配时返回此状态",
                                                    )
                                                    .app_class(cls(
                                                        "text-xs text-muted-foreground",
                                                    )),
                                                ),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .gap_2()
                                                .child(
                                                    ui::button(ImeRuleTarget::En.label())
                                                        .xs()
                                                        .variant(move || {
                                                            if cfg_sig.with(|c| {
                                                                c.ime_custom_base_state
                                                                    == ImeRuleTarget::En
                                                            }) {
                                                                ui::ButtonVariant::Default
                                                            } else {
                                                                ui::ButtonVariant::Outline
                                                            }
                                                        })
                                                        .on_press(move || {
                                                            store.commit(|c| {
                                                                c.ime_custom_base_state =
                                                                    ImeRuleTarget::En;
                                                            });
                                                        }),
                                                )
                                                .child(
                                                    ui::button(ImeRuleTarget::Cn.label())
                                                        .xs()
                                                        .variant(move || {
                                                            if cfg_sig.with(|c| {
                                                                c.ime_custom_base_state
                                                                    == ImeRuleTarget::Cn
                                                            }) {
                                                                ui::ButtonVariant::Default
                                                            } else {
                                                                ui::ButtonVariant::Outline
                                                            }
                                                        })
                                                        .on_press(move || {
                                                            store.commit(|c| {
                                                                c.ime_custom_base_state =
                                                                    ImeRuleTarget::Cn;
                                                            });
                                                        }),
                                                ),
                                        ),
                                )
                                .into_element()
                        })
                    })),
            ),
        )
        .into_element()
}

fn build_custom_ime_rules_card(
    store: ConfigStore,
    live_ime: Signal<LiveImeSnapshot>,
    editor: RuleEditorSignals,
) -> AnyElement {
    let cfg_sig = store.cfg;
    let rules_memo = computed(move || cfg_sig.with(|c| c.ime_custom_rules.clone()));

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .action(
                    ui::card_action().child(
                        ui::button("添加规则")
                            .sm()
                            .icon(IconName::Plus)
                            .on_press(move || {
                                editor.open_new(
                                    String::new(),
                                    String::new(),
                                    String::new(),
                                    ImeRuleTarget::Cn,
                                );
                            }),
                    ),
                )
                .child(ui::card_title("自定义规则覆盖"))
                .child(ui::card_description(
                    "按从上到下顺序匹配，命中的第一条生效。支持单值 (1)、多值 (1/1025)、odd (奇数)、even (偶数)、位掩码 (&1) 或留空表示不限制。",
                )),
        )
        .child(
            ui::card_content().child(
                view()
                    .flex_col()
                    .gap_3()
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
                                .py_6()
                                .px_4()
                                .rounded_lg()
                                .app_class(cls("border border-dashed border-border bg-muted/20"))
                                .child(
                                    text("暂无自定义覆盖规则")
                                        .font_weight(FontWeight::MEDIUM)
                                        .app_class(cls("text-sm text-foreground")),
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
                            .map(|(idx, rule)| {
                                build_custom_rule_row(store, live_ime, editor, idx, total, rule)
                            })
                            .collect();

                        view().flex_col().gap_2().children(rows).into_element()
                    })),
            ),
        )
        .into_element()
}

fn build_inline_rule_editor(
    store: ConfigStore,
    live_ime: Signal<LiveImeSnapshot>,
    editor: RuleEditorSignals,
) -> AnyElement {
    let open_err = computed(move || validate_code_rule(&editor.open_rule.get()).err());
    let conv_err = computed(move || validate_code_rule(&editor.conv_rule.get()).err());
    let has_err = computed(move || open_err.get().is_some() || conv_err.get().is_some());

    let draft_match_text = computed(move || {
        let snap = live_ime.get();
        let filter = editor.ime_filter.get();
        let orule = editor.open_rule.get();
        let crule = editor.conv_rule.get();
        let target = editor.target.get();

        if validate_code_rule(&orule).is_err() || validate_code_rule(&crule).is_err() {
            return ("规则表达式格式有误".to_string(), false);
        }
        let (Some(ov), Some(cv)) = (snap.open, snap.conv) else {
            return ("当前焦点窗口无中文码值可试算".to_string(), false);
        };
        let matched = live_snapshot_matches_filter(&snap, &filter)
            && match_code_rule(ov, &orule)
            && match_code_rule(cv, &crule);
        if matched {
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
    });

    let open_presets: Vec<AnyElement> = [
        ("不限制", ""),
        ("0", "0"),
        ("1", "1"),
        ("1/3", "1/3"),
        ("奇数", "odd"),
        ("偶数", "even"),
    ]
    .into_iter()
    .map(|(lbl, val)| {
        ui::button(lbl)
            .xs()
            .variant(move || {
                if editor.open_rule.with(|cur| cur.trim() == val) {
                    ui::ButtonVariant::Secondary
                } else {
                    ui::ButtonVariant::Outline
                }
            })
            .on_press(move || editor.open_rule.set(val.to_string()))
            .into_element()
    })
    .collect();

    let conv_presets: Vec<AnyElement> = [
        ("不限制", ""),
        ("0", "0"),
        ("1", "1"),
        ("1/1025", "1/1025"),
        ("1024", "1024"),
        ("奇数", "odd"),
        ("偶数", "even"),
        ("&1", "&1"),
    ]
    .into_iter()
    .map(|(lbl, val)| {
        ui::button(lbl)
            .xs()
            .variant(move || {
                if editor.conv_rule.with(|cur| cur.trim() == val) {
                    ui::ButtonVariant::Secondary
                } else {
                    ui::ButtonVariant::Outline
                }
            })
            .on_press(move || editor.conv_rule.set(val.to_string()))
            .into_element()
    })
    .collect();

    view()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded_lg()
        .app_class(cls("border-2 border-primary/40 bg-muted/35"))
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
                .child(
                    ui::icon_button(IconName::X, "关闭编辑器")
                        .ghost()
                        .size(ui::ButtonSize::IconXs)
                        .on_press(move || editor.close()),
                ),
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
                                .child(
                                    ui::button("填入当前输入法")
                                        .outline()
                                        .xs()
                                        .on_press(move || {
                                            let f = live_ime.with_untracked(|s| {
                                                s.preferred_filter.clone()
                                            });
                                            editor.ime_filter.set(f);
                                        }),
                                )
                                .child(
                                    ui::button("全部中文输入法")
                                        .outline()
                                        .xs()
                                        .on_press(move || editor.ime_filter.set(String::new())),
                                ),
                        ),
                )
                .child(
                    ui::input()
                        .app_class(cls("h-8 text-xs font-mono"))
                        .placeholder(Some(SharedString::from(
                            "留空匹配全部中文输入法，或填输入法名称 / CLSID / DLL（如 小狼毫）",
                        )))
                        .value(move || Some(SharedString::from(editor.ime_filter.get())))
                        .on_change(move |v: &SharedString| editor.ime_filter.set(v.to_string())),
                ),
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
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(
                            ui::button(ImeRuleTarget::Cn.label())
                                .xs()
                                .variant(move || {
                                    if editor.target.get() == ImeRuleTarget::Cn {
                                        ui::ButtonVariant::Default
                                    } else {
                                        ui::ButtonVariant::Outline
                                    }
                                })
                                .on_press(move || editor.target.set(ImeRuleTarget::Cn)),
                        )
                        .child(
                            ui::button(ImeRuleTarget::En.label())
                                .xs()
                                .variant(move || {
                                    if editor.target.get() == ImeRuleTarget::En {
                                        ui::ButtonVariant::Default
                                    } else {
                                        ui::ButtonVariant::Outline
                                    }
                                })
                                .on_press(move || editor.target.set(ImeRuleTarget::En)),
                        ),
                ),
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
                            text("状态码规则 (open)")
                                .font_weight(FontWeight::MEDIUM)
                                .app_class(cls("text-xs text-foreground")),
                        )
                        .child(
                            ui::button("填入当前 open")
                                .outline()
                                .xs()
                                .on_press(move || {
                                    if let Some(v) = live_ime.with_untracked(|s| s.open) {
                                        editor.open_rule.set(v.to_string());
                                    }
                                }),
                        ),
                )
                .child(
                    ui::input()
                        .app_class(cls("h-8 text-xs font-mono"))
                        .invalid(move || open_err.get().is_some())
                        .placeholder(Some(SharedString::from(
                            "留空不限制，如: 1、0、1/3、odd、even",
                        )))
                        .value(move || Some(SharedString::from(editor.open_rule.get())))
                        .on_change(move |v: &SharedString| editor.open_rule.set(v.to_string())),
                )
                .child(dynamic(move || {
                    open_err.get().map(|err| {
                        text(err)
                            .app_class(cls("text-xs text-destructive"))
                            .into_element()
                    })
                }))
                .child(view().flex_row().flex_wrap().gap_1p5().children(open_presets)),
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
                            text("转换码规则 (conv)")
                                .font_weight(FontWeight::MEDIUM)
                                .app_class(cls("text-xs text-foreground")),
                        )
                        .child(
                            ui::button("填入当前 conv")
                                .outline()
                                .xs()
                                .on_press(move || {
                                    if let Some(v) = live_ime.with_untracked(|s| s.conv) {
                                        editor.conv_rule.set(v.to_string());
                                    }
                                }),
                        ),
                )
                .child(
                    ui::input()
                        .app_class(cls("h-8 text-xs font-mono"))
                        .invalid(move || conv_err.get().is_some())
                        .placeholder(Some(SharedString::from(
                            "留空不限制，如: 0、1/1025、1024、odd、even、&1",
                        )))
                        .value(move || Some(SharedString::from(editor.conv_rule.get())))
                        .on_change(move |v: &SharedString| editor.conv_rule.set(v.to_string())),
                )
                .child(dynamic(move || {
                    conv_err.get().map(|err| {
                        text(err)
                            .app_class(cls("text-xs text-destructive"))
                            .into_element()
                    })
                }))
                .child(view().flex_row().flex_wrap().gap_1p5().children(conv_presets)),
        )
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
                        .child(
                            ui::button("取消")
                                .outline()
                                .xs()
                                .on_press(move || editor.close()),
                        )
                        .child(
                            ui::button("保存规则")
                                .xs()
                                .icon(IconName::Check)
                                .disabled(move || has_err.get())
                                .on_press(move || {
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
                                            let prev_enabled = c.ime_custom_rules[i].enabled;
                                            let mut r = new_rule;
                                            r.enabled = prev_enabled;
                                            c.ime_custom_rules[i] = r;
                                        }
                                        _ => {
                                            c.ime_custom_rules.push(new_rule);
                                        }
                                    });
                                    editor.close();
                                }),
                        ),
                ),
        )
        .into_element()
}

fn build_custom_rule_row(
    store: ConfigStore,
    live_ime: Signal<LiveImeSnapshot>,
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
    let badge_rgb = match rule.target {
        ImeRuleTarget::Cn => store.cfg.with_untracked(|c| c.color_cn),
        ImeRuleTarget::En => store.cfg.with_untracked(|c| c.color_en),
    };
    let rule_for_edit = rule.clone();
    let is_enabled = rule.enabled;

    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_2p5()
        .rounded_lg()
        .app_class(move || {
            if is_live_hit.get() {
                cls("border-2 border-primary bg-primary/5")
            } else if !is_enabled {
                cls("border border-border bg-card opacity-55")
            } else {
                cls("border border-border bg-card")
            }
        })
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
                        .rounded_sm()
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
                                        .app_class(cls("text-xs text-foreground truncate")),
                                )
                                .child(dynamic(move || {
                                    is_live_hit
                                        .get()
                                        .then(|| ui::badge("当前命中").into_element())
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
                .gap_1()
                .app_class(cls("shrink-0"))
                .child(
                    ui::icon_button(IconName::ArrowUp, "上移规则")
                        .ghost()
                        .size(ui::ButtonSize::IconXs)
                        .disabled(idx == 0)
                        .on_press(move || {
                            if idx > 0 {
                                store.commit(|c| {
                                    if idx < c.ime_custom_rules.len() {
                                        c.ime_custom_rules.swap(idx, idx - 1);
                                    }
                                });
                            }
                        }),
                )
                .child(
                    ui::icon_button(IconName::ArrowDown, "下移规则")
                        .ghost()
                        .size(ui::ButtonSize::IconXs)
                        .disabled(idx + 1 >= total)
                        .on_press(move || {
                            store.commit(|c| {
                                if idx + 1 < c.ime_custom_rules.len() {
                                    c.ime_custom_rules.swap(idx, idx + 1);
                                }
                            });
                        }),
                )
                .child(
                    ui::icon_button(IconName::SquarePen, "编辑规则")
                        .ghost()
                        .size(ui::ButtonSize::IconXs)
                        .on_press(move || {
                            editor.open_edit(idx, &rule_for_edit);
                        }),
                )
                .child(
                    ui::icon_button(IconName::Trash2, "删除规则")
                        .ghost()
                        .size(ui::ButtonSize::IconXs)
                        .on_press(move || {
                            if editor.editing_index.get_untracked() == Some(idx) {
                                editor.close();
                            }
                            store.commit(|c| {
                                if idx < c.ime_custom_rules.len() {
                                    c.ime_custom_rules.remove(idx);
                                }
                            });
                        }),
                ),
        )
        .into_element()
}

fn build_builtin_ime_table_card(live_ime: Signal<LiveImeSnapshot>) -> AnyElement {
    let rows: Vec<AnyElement> = BUILTIN_IME_PROFILES
        .iter()
        .map(|profile| {
            let pid = profile.id;
            let is_active = computed(move || live_ime.with(|s| s.builtin_id == Some(pid)));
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

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .action(
                    ui::card_action().child(
                        ui::badge(format!("{} 项内置", BUILTIN_IME_PROFILES.len())).secondary(),
                    ),
                )
                .child(ui::card_title("内置常见输入法特征表"))
                .child(ui::card_description(
                    "通过 TSF CLSID、Profile 描述与模块名自动识别以下输入法并隔离学习状态，避免共享 HKL (0x08040804) 导致的多输入法串扰。",
                )),
        )
        .child(ui::card_content().child(view().flex_col().gap_2().children(rows)))
        .into_element()
}
