use crate::widgets::{
    ConfigStore, cls, divided_stack, parse_process_lines, section_card, selectable_option_card,
    switch_setting_row,
};
use input_tip::config::{AnticheatAction, default_anticheat_processes, default_game_blacklist};
use nsh_core::prelude::*;
use nsh_shadcn::{self as ui, IconName};
use std::time::{Duration, Instant};

const LIST_SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

pub(crate) fn build_gaming_page(
    store: ConfigStore,
    anticheat_text: Signal<String>,
    blacklist_text: Signal<String>,
) -> AnyElement {
    let cfg_sig = store.cfg;
    let ac_dirty_at = signal(None::<Instant>);
    let bl_dirty_at = signal(None::<Instant>);

    let flush_if_changed = move || {
        let mut need_ac = false;
        let mut need_bl = false;
        let ac_parsed = parse_process_lines(&anticheat_text.get_untracked());
        let bl_parsed = parse_process_lines(&blacklist_text.get_untracked());
        cfg_sig.with_untracked(|c| {
            if ac_dirty_at.get_untracked().is_some() && c.anticheat_processes != ac_parsed {
                need_ac = true;
            }
            if bl_dirty_at.get_untracked().is_some() && c.blacklist_processes != bl_parsed {
                need_bl = true;
            }
        });
        if need_ac || need_bl {
            store.commit(|c| {
                if need_ac {
                    c.anticheat_processes = ac_parsed;
                }
                if need_bl {
                    c.blacklist_processes = bl_parsed;
                }
            });
        }
        ac_dirty_at.set(None);
        bl_dirty_at.set(None);
    };

    // Debounce textarea edits (500ms) so typing a process/driver name never triggers per-keystroke
    // disk fsyncs or mid-word anti-cheat exits.
    set_interval(Duration::from_millis(200), move || {
        let ac_ready = ac_dirty_at
            .get_untracked()
            .is_some_and(|t| t.elapsed() >= LIST_SAVE_DEBOUNCE);
        let bl_ready = bl_dirty_at
            .get_untracked()
            .is_some_and(|t| t.elapsed() >= LIST_SAVE_DEBOUNCE);
        if !ac_ready && !bl_ready {
            return;
        }
        let ac_parsed = ac_ready.then(|| parse_process_lines(&anticheat_text.get_untracked()));
        let bl_parsed = bl_ready.then(|| parse_process_lines(&blacklist_text.get_untracked()));
        if ac_ready {
            ac_dirty_at.set(None);
        }
        if bl_ready {
            bl_dirty_at.set(None);
        }
        let changed = cfg_sig.with_untracked(|c| {
            ac_parsed
                .as_ref()
                .is_some_and(|v| *v != c.anticheat_processes)
                || bl_parsed
                    .as_ref()
                    .is_some_and(|v| *v != c.blacklist_processes)
        });
        if changed {
            store.commit(|c| {
                if let Some(v) = ac_parsed {
                    c.anticheat_processes = v;
                }
                if let Some(v) = bl_parsed {
                    c.blacklist_processes = v;
                }
            });
        }
    });
    cleanup(flush_if_changed);

    let ac_action_cards: Vec<AnyElement> = [
        (
            AnticheatAction::Disabled,
            "关闭保护",
            "不检测反作弊进程或内核驱动，保持常规监听",
        ),
        (
            AnticheatAction::Pause,
            "自动暂停（推荐）",
            "命中反作弊时卸载所有钩子，退出游戏后自动恢复",
        ),
        (
            AnticheatAction::Exit,
            "直接退出",
            "命中反作弊后立即彻底退出守护进程与设置窗口",
        ),
    ]
    .into_iter()
    .map(|(action, label, desc)| {
        let selected = computed(move || cfg_sig.with(|c| c.anticheat_action() == action));
        selectable_option_card(label, Some(desc), selected, move || {
            store.commit(|c| c.set_anticheat_action(action));
        })
    })
    .collect();

    let anticheat_strategy_block = view()
        .flex_col()
        .gap_2()
        .child(
            view()
                .flex_col()
                .gap_0p5()
                .child(
                    text("反作弊检测响应策略")
                        .font_weight(FontWeight::MEDIUM)
                        .app_class(cls("text-sm text-foreground")),
                )
                .child(
                    text("统一选择命中反作弊时的动作，避免独立开关组合产生冲突")
                        .app_class(cls("text-xs text-muted-foreground")),
                ),
        )
        .child(view().flex_row().gap_2p5().children(ac_action_cards))
        .into_element();

    let protection_body = divided_stack(
        "gap-3",
        vec![
            anticheat_strategy_block,
            switch_setting_row(
                "全屏窗口自动静默",
                Some("独占或无边框全屏游戏及全屏视频时暂停弹出提示；关闭后若启用“在鼠标旁显示”，全屏下将改为跟随鼠标弹出"),
                move || cfg_sig.with(|c| c.pause_on_fullscreen),
                move |v| store.commit(|c| c.pause_on_fullscreen = v),
            ),
            switch_setting_row(
                "鼠标锁定时自动静默",
                Some("窗口化 3D/FPS 游戏锁定视角或隐藏指针时暂停弹出提示"),
                move || cfg_sig.with(|c| c.pause_on_mouse_lock),
                move |v| store.commit(|c| c.pause_on_mouse_lock = v),
            ),
        ],
    );

    let lists_body = divided_stack(
        "gap-4",
        vec![
            process_list_block(
                "反作弊进程与驱动",
                "每行一个 .exe 或 .sys（如 mhyprot2.sys），输入停止 0.5 秒后自动保存",
                "每行一个进程名或驱动名，例如 sguard64.exe 或 bedaisy.sys",
                "重置",
                IconName::RotateCcw,
                anticheat_text,
                move || {
                    ac_dirty_at.set(None);
                    let defaults = default_anticheat_processes();
                    anticheat_text.set(defaults.join("\n"));
                    store.commit(|c| c.anticheat_processes = defaults);
                },
                move || ac_dirty_at.set(Some(Instant::now())),
            ),
            process_list_block(
                "排除黑名单",
                "前台窗口命中时仅隐藏浮窗（设置进程已内置静默，无需手动填写），停止输入 0.5 秒后自动保存",
                "每行一个进程名，例如 cs2.exe",
                "补充常见游戏",
                IconName::Plus,
                blacklist_text,
                move || {
                    bl_dirty_at.set(None);
                    let mut cur = parse_process_lines(&blacklist_text.get_untracked());
                    for g in default_game_blacklist() {
                        if !cur.contains(&g) {
                            cur.push(g);
                        }
                    }
                    blacklist_text.set(cur.join("\n"));
                    store.commit(|c| c.blacklist_processes = cur);
                },
                move || bl_dirty_at.set(Some(Instant::now())),
            ),
        ],
    );

    view()
        .flex_col()
        .gap_5()
        .child(section_card(
            "游戏保护",
            Some("全程仅使用只读查询，不打开游戏进程句柄，不触发反作弊保护回调。"),
            None,
            protection_body,
        ))
        .child(section_card(
            "反作弊与排除名单",
            Some("支持同时填写用户态进程名（.exe）与游戏加载的内核驱动名（.sys）。"),
            None,
            lists_body,
        ))
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn process_list_block(
    title: &'static str,
    description: &'static str,
    placeholder: &'static str,
    action_label: &'static str,
    action_icon: IconName,
    text_sig: Signal<String>,
    on_action: impl Fn() + 'static,
    on_dirty: impl Fn() + 'static,
) -> AnyElement {
    view()
        .flex_col()
        .gap_2()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            text(title)
                                .font_weight(FontWeight::MEDIUM)
                                .app_class(cls("text-sm text-foreground")),
                        )
                        .child(text(description).app_class(cls("text-xs text-muted-foreground"))),
                )
                .child(
                    ui::button(action_label)
                        .outline()
                        .xs()
                        .icon(action_icon)
                        .on_press(on_action),
                ),
        )
        .child(
            ui::scroll_area()
                .app_class(cls("h-36 w-full rounded-md border border-input bg-transparent"))
                .child(
                    ui::textarea()
                        .app_class(cls("font-mono text-xs min-h-32 border-0 shadow-none"))
                        .placeholder(Some(SharedString::from(placeholder)))
                        .value(move || Some(SharedString::from(text_sig.get())))
                        .on_change(move |val: &SharedString| {
                            text_sig.set(val.to_string());
                            on_dirty();
                        }),
                ),
        )
        .into_element()
}
