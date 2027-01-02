use super::rule_editor::RuleEditorSignals;
use crate::widgets::{CAPS_ARROW_SVG, cls, rgb_col, section_card};
use input_tip::config::{AppConfig, ImeRuleTarget, find_current_process_settings_window};
use input_tip::ime::{
    ImeDetector, ImeIdentityKey, ImeMatchSource, ImeRuleConfig, ProcessNameCache,
    ResolvedImeIdentity, format_conv_flags, format_hkl_u32, lang_id_short_tag,
    resolve_focus_target,
};
use input_tip::state_machine::InputStatus;
use nsh_core::{element::ImageSrc, prelude::*};
use nsh_shadcn::{self as ui, IconName};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LiveImeSnapshot {
    pub(crate) process_name: String,
    pub(crate) identity: ResolvedImeIdentity,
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
            identity: ResolvedImeIdentity {
                key: ImeIdentityKey::Hkl(0),
                is_tsf: false,
                lang_id: 0,
                hkl: 0,
                clsid: String::new(),
                profile_guid: String::new(),
                display_name: "等待探测...".into(),
                dll_name: String::new(),
                builtin_id: None,
            },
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

/// Sets topmost strictly on the current settings process's visible window so another app
/// sharing the same title can never be altered.
pub(crate) fn set_settings_window_topmost(topmost: bool) {
    let Some(hwnd) = find_current_process_settings_window() else {
        return;
    };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(if topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            }),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

fn sample_live_ime(
    det: &mut ImeDetector,
    proc_cache: &mut ProcessNameCache,
    rule_cfg: &ImeRuleConfig,
) -> Option<LiveImeSnapshot> {
    let target = resolve_focus_target(proc_cache)?;
    let probe = det.detect_detailed(target.focus_hwnd, true, rule_cfg);
    let matched_rule_idx = match probe.match_source {
        ImeMatchSource::CustomRule { index } => Some(index),
        _ => None,
    };
    let preferred_filter = probe.identity.preferred_rule_filter();
    Some(LiveImeSnapshot {
        process_name: target.process_name,
        identity: probe.identity,
        open: probe.open,
        conv: probe.conv,
        caps_lock: probe.caps_lock,
        status: probe.status,
        match_source_label: probe.match_source.label(),
        matched_rule_idx,
        preferred_filter,
    })
}

struct ComUninitGuard(bool);

impl Drop for ComUninitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Dedicated background MTA worker for TSF/IMM live IME probing so the UI thread never calls
/// cross-process `SendMessageTimeoutW`, registry reads, or uninitialized COM APIs.
pub(crate) struct LiveImeBackgroundPoller {
    stop: Arc<(Mutex<bool>, Condvar)>,
    latest: Arc<Mutex<Option<Arc<LiveImeSnapshot>>>>,
    handle: Option<JoinHandle<()>>,
}

impl LiveImeBackgroundPoller {
    pub(crate) fn start(shared_rules: Arc<RwLock<Arc<ImeRuleConfig>>>) -> Self {
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let latest = Arc::new(Mutex::new(None));
        let stop_bg = Arc::clone(&stop);
        let latest_bg = Arc::clone(&latest);

        let handle = thread::Builder::new()
            .name("input-tip-settings-ime".to_string())
            .spawn(move || {
                let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                let _com_guard = ComUninitGuard(com_ok);

                // Keep detector scoped inside the thread so all COM interfaces drop before `_com_guard`.
                let mut det = ImeDetector::new();
                let mut proc_cache = ProcessNameCache::default();
                let mut last_published: Option<Arc<LiveImeSnapshot>> = None;

                loop {
                    let rule_cfg = shared_rules
                        .read()
                        .map(|g| Arc::clone(&*g))
                        .unwrap_or_else(|e| Arc::clone(&*e.into_inner()));

                    if let Some(snap) = sample_live_ime(&mut det, &mut proc_cache, &rule_cfg)
                        && last_published.as_deref() != Some(&snap)
                    {
                        let arc = Arc::new(snap);
                        last_published = Some(Arc::clone(&arc));
                        if let Ok(mut slot) = latest_bg.lock() {
                            *slot = Some(arc);
                        }
                    }

                    let guard = stop_bg.0.lock().unwrap_or_else(|e| e.into_inner());
                    if *guard {
                        break;
                    }
                    let (guard, _) = stop_bg
                        .1
                        .wait_timeout(guard, Duration::from_millis(150))
                        .unwrap_or_else(|e| e.into_inner());
                    if *guard {
                        break;
                    }
                }
            })
            .ok();

        Self {
            stop,
            latest,
            handle,
        }
    }

    pub(crate) fn take_latest(&self) -> Option<Arc<LiveImeSnapshot>> {
        self.latest.lock().ok().and_then(|mut slot| slot.take())
    }

    pub(crate) fn request_stop(&self) {
        let mut guard = self.stop.0.lock().unwrap_or_else(|e| e.into_inner());
        *guard = true;
        self.stop.1.notify_one();
    }
}

impl Drop for LiveImeBackgroundPoller {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// UTF-8 character-safe compact formatter for long GUIDs / identifiers.
pub(crate) fn short_guid(guid: &str) -> String {
    let chars: Vec<char> = guid.chars().collect();
    if chars.len() <= 14 {
        guid.to_string()
    } else {
        let prefix: String = chars[..9].iter().collect();
        let suffix: String = chars[chars.len() - 5..].iter().collect();
        format!("{prefix}…{suffix}")
    }
}

pub(crate) fn build_live_ime_monitor_card(
    cfg_sig: Signal<AppConfig>,
    live_ime: Signal<Arc<LiveImeSnapshot>>,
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
        cfg_sig.with(|cfg| {
            live_ime.with(|s| rgb_col(s.status.map_or([148, 163, 184], |st| st.badge_color(cfg))))
        })
    });
    let live_is_caps_arrow =
        computed(move || live_ime.with(|s| s.status.is_some_and(InputStatus::is_caps_arrow)));
    let live_badge_glyph = computed(move || {
        cfg_sig.with_untracked(|cfg| {
            live_ime.with(|s| s.status.map_or("?", |st| st.display_text(cfg)))
        })
    });
    let capture_hint = computed(move || {
        if editor.open.get() {
            return Some("规则编辑器已在下方展开，可微调条件并实时试算后保存。");
        }
        live_ime.with(|s| {
            if s.caps_lock {
                Some("提示：当前 CapsLock 已开启；自定义规则仅作用于 CapsLock 关闭时的中文输入法。")
            } else if s.identity.lang_id != 0 && (s.identity.lang_id & 0x03FF) != 0x04 {
                Some("提示：当前为非中文键盘布局；自定义规则仅对中文输入法生效。")
            } else {
                None
            }
        })
    });

    let header_actions = view()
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
                .on_press(move || monitor_paused.set(!monitor_paused.get_untracked())),
        )
        .into_element();

    let status_badge = view()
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
        }));

    let summary_panel = view()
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
                        .child(status_badge)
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
                                                live_ime.with(|s| s.identity.display_name.clone())
                                            })
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .app_class(cls("text-sm text-foreground truncate")),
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
                                                            if s.identity.is_tsf {
                                                                "TSF"
                                                            } else {
                                                                "HKL"
                                                            }
                                                        })
                                                    })
                                                    .app_class(cls("text-xs font-mono")),
                                                ),
                                        )
                                        .child(
                                            view()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .app_class(cls("border border-border bg-background"))
                                                .child(
                                                    text(move || {
                                                        live_ime.with(|s| {
                                                            if s.identity.lang_id == 0 {
                                                                "--"
                                                            } else {
                                                                lang_id_short_tag(
                                                                    s.identity.lang_id,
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
                                        live_ime
                                            .with(|s| format!("判定来源：{}", s.match_source_label))
                                    })
                                    .app_class(cls("text-xs text-muted-foreground truncate")),
                                ),
                        ),
                )
                .child(
                    view()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .app_class(cls("border border-border bg-background/80 shrink-0"))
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
                            .app_class(cls("text-xs font-mono text-muted-foreground")),
                        ),
                ),
        )
        .child(
            // Allow wrapping into 2x2 tiles at narrow window widths (e.g. 740px) instead of clipping HKL/GUID.
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(live_metric_tile(
                    "状态码 (open)",
                    move || live_ime.with(|s| s.open.map_or("--".into(), |v| v.to_string())),
                    move || {
                        live_ime.with(|s| {
                            s.open.map_or("非 CJK 或受限".into(), |v| {
                                format!(
                                    "0x{v:X} · {}",
                                    if (v & 1) == 1 { "奇数" } else { "偶数" }
                                )
                            })
                        })
                    },
                ))
                .child(live_metric_tile(
                    "转换码 (conv)",
                    move || live_ime.with(|s| s.conv.map_or("--".into(), |v| v.to_string())),
                    move || {
                        live_ime.with(|s| s.conv.map_or("非 CJK 或受限".into(), format_conv_flags))
                    },
                ))
                .child(live_metric_tile(
                    "键盘布局 (HKL)",
                    move || {
                        live_ime.with(|s| {
                            if s.identity.hkl == 0 {
                                "--".into()
                            } else {
                                format_hkl_u32(s.identity.hkl)
                            }
                        })
                    },
                    move || {
                        live_ime.with(|s| {
                            if s.caps_lock {
                                "CapsLock: 开启"
                            } else {
                                "CapsLock: 关闭"
                            }
                            .into()
                        })
                    },
                ))
                .child(live_metric_tile(
                    "TSF CLSID / 模块",
                    move || {
                        live_ime.with(|s| {
                            if s.identity.clsid.is_empty() {
                                "无 TSF".into()
                            } else {
                                short_guid(&s.identity.clsid)
                            }
                        })
                    },
                    move || {
                        live_ime.with(|s| {
                            if !s.identity.dll_name.is_empty() {
                                s.identity.dll_name.clone()
                            } else if s.identity.is_tsf {
                                "系统内置 TSF".into()
                            } else {
                                "传统键盘布局".into()
                            }
                        })
                    },
                )),
        );

    let capture_btn = |label: &'static str, target: ImeRuleTarget| {
        ui::button(label)
            .outline()
            .xs()
            .icon(IconName::Plus)
            .on_press(move || {
                live_ime.with_untracked(|snap| {
                    editor.open_new(
                        snap.preferred_filter.clone(),
                        snap.open.map(|v| v.to_string()).unwrap_or_default(),
                        snap.conv.map(|v| v.to_string()).unwrap_or_default(),
                        target,
                    );
                });
            })
    };

    section_card(
        "实时码值查看",
        Some("实时探测焦点窗口的 TSF 输入法、状态码 (open) 与转换码 (conv)。可在下方测试框切换中英文，或点击“置顶”后切到任意其他程序观察。"),
        Some(header_actions),
        view()
            .flex_col()
            .gap_3()
            .child(summary_panel)
            .child(
                view()
                    .flex_col()
                    .gap_2()
                    .child(
                        nsh_core::element::input()
                            .app_class(Some(test_input_class))
                            .value(move || ime_test_text.get())
                            .placeholder("点击这里按 Shift / Ctrl+Space / Win+Space 测试切换，上方码值将实时刷新...")
                            .on_change(move |val: &str| ime_test_text.set(val.to_string())),
                    )
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(capture_btn("捕获当前码值为「中文」规则", ImeRuleTarget::Cn))
                            .child(capture_btn("捕获当前码值为「英文」规则", ImeRuleTarget::En)),
                    )
                    .child(dynamic(move || {
                        capture_hint.get().map(|msg| {
                            text(msg)
                                .app_class(cls("text-xs text-muted-foreground"))
                                .into_element()
                        })
                    })),
            )
            .into_element(),
    )
}

fn live_metric_tile(
    label: &'static str,
    primary: impl Fn() -> String + 'static,
    secondary: impl Fn() -> String + 'static,
) -> AnyElement {
    live_metric_tile_inner(label, Box::new(primary), Box::new(secondary))
}

fn live_metric_tile_inner(
    label: &'static str,
    primary: Box<dyn Fn() -> String>,
    secondary: Box<dyn Fn() -> String>,
) -> AnyElement {
    view()
        .flex_1()
        .min_w(px(120.0))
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
        .child(
            text(secondary)
                .app_class(cls("text-xs font-mono text-muted-foreground truncate")),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_guid_handles_ascii_and_multibyte_utf8_without_panicking() {
        assert_eq!(short_guid("{123456}"), "{123456}");
        assert_eq!(
            short_guid("{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}"),
            "{81D4E9C9…E35E}"
        );
        // Multi-byte Chinese characters > 14 chars must slice on char boundaries safely.
        let cjk = "微软拼音输入法测试标识符扩展名称超长字符串";
        let shortened = short_guid(cjk);
        assert_eq!(shortened.chars().count(), 9 + 1 + 5);
        assert!(shortened.starts_with("微软拼音输入法测试"));
        assert!(shortened.ends_with("超长字符串"));
    }
}
