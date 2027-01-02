use crate::widgets::{
    ConfigStore, FluentButtonStyle, cls, fluent_button, fluent_card, fluent_lucide_icon,
    fluent_section, fluent_stack, fluent_textarea, page_title, parse_process_lines,
    selectable_option_card, switch_setting_card,
};
use ime_cue::config::{AnticheatAction, default_anticheat_processes, default_game_blacklist};
use nsh_core::prelude::*;
use nsh_shadcn::IconName;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const LIST_SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

pub(crate) fn build_gaming_page(
    store: ConfigStore,
    anticheat_text: Signal<String>,
    blacklist_text: Signal<String>,
) -> AnyElement {
    let cfg_sig = store.cfg;
    let ac_dirty = Rc::new(Cell::new(false));
    let bl_dirty = Rc::new(Cell::new(false));
    let debounce_task: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));

    let flush_if_changed = {
        let ac_dirty = Rc::clone(&ac_dirty);
        let bl_dirty = Rc::clone(&bl_dirty);
        let debounce_task = Rc::clone(&debounce_task);
        move || {
            let _ = debounce_task.borrow_mut().take();
            let want_ac = ac_dirty.replace(false);
            let want_bl = bl_dirty.replace(false);
            if !want_ac && !want_bl {
                return;
            }
            let ac_parsed = want_ac.then(|| parse_process_lines(&anticheat_text.get_untracked()));
            let bl_parsed = want_bl.then(|| parse_process_lines(&blacklist_text.get_untracked()));
            let (need_ac, need_bl) = cfg_sig.with_untracked(|c| {
                (
                    ac_parsed
                        .as_ref()
                        .is_some_and(|v| *v != c.anticheat_processes),
                    bl_parsed
                        .as_ref()
                        .is_some_and(|v| *v != c.blacklist_processes),
                )
            });
            if need_ac || need_bl {
                store.commit(|c| {
                    if need_ac && let Some(v) = ac_parsed {
                        c.anticheat_processes = v;
                    }
                    if need_bl && let Some(v) = bl_parsed {
                        c.blacklist_processes = v;
                    }
                });
            }
        }
    };

    // One-shot debounced save via `set_timeout`: 0 idle wakeups when not actively editing.
    let schedule_debounced_save = {
        let debounce_task = Rc::clone(&debounce_task);
        let flush = flush_if_changed.clone();
        move || {
            if let Some(prev) = debounce_task.borrow_mut().take() {
                prev.cancel();
            }
            let flush_run = flush.clone();
            *debounce_task.borrow_mut() = Some(set_timeout(LIST_SAVE_DEBOUNCE, flush_run));
        }
    };

    {
        let debounce_task = Rc::clone(&debounce_task);
        let flush = flush_if_changed.clone();
        cleanup(move || {
            if let Some(prev) = debounce_task.borrow_mut().take() {
                prev.cancel();
            }
            flush();
        });
    }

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

    let strategy_card = fluent_card(
        "p-4",
        view()
            .flex_col()
            .gap_3()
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
            .child(view().flex_row().items_stretch().gap_2p5().children(ac_action_cards))
            .into_element(),
    );

    let protection_cards = fluent_stack(vec![
        strategy_card,
        switch_setting_card(
            None,
            "全屏窗口自动静默",
            Some("独占或无边框全屏游戏及全屏视频时暂停弹出提示；关闭后若启用“在鼠标旁显示”，全屏下将改为跟随鼠标弹出"),
            move || cfg_sig.with(|c| c.pause_on_fullscreen),
            move |v| store.commit(|c| c.pause_on_fullscreen = v),
        ),
        switch_setting_card(
            None,
            "鼠标锁定时自动静默",
            Some("窗口化 3D/FPS 游戏锁定视角或隐藏指针时暂停弹出提示"),
            move || cfg_sig.with(|c| c.pause_on_mouse_lock),
            move |v| store.commit(|c| c.pause_on_mouse_lock = v),
        ),
    ]);

    let ac_dirty_reset = Rc::clone(&ac_dirty);
    let ac_dirty_edit = Rc::clone(&ac_dirty);
    let bl_dirty_reset = Rc::clone(&bl_dirty);
    let bl_dirty_edit = Rc::clone(&bl_dirty);
    let schedule_ac = schedule_debounced_save.clone();
    let schedule_bl = schedule_debounced_save;

    let lists_cards = fluent_stack(vec![
        process_list_card(
            "反作弊进程与驱动",
            "每行一个 .exe 或 .sys（如 mhyprot2.sys），输入停止 0.5 秒后自动保存",
            "每行一个进程名或驱动名，例如 sguard64.exe 或 bedaisy.sys",
            "重置",
            IconName::RotateCcw,
            anticheat_text,
            move || {
                ac_dirty_reset.set(false);
                let defaults = default_anticheat_processes();
                anticheat_text.set(defaults.join("\n"));
                store.commit(|c| c.anticheat_processes = defaults);
            },
            move || {
                ac_dirty_edit.set(true);
                schedule_ac();
            },
        ),
        process_list_card(
            "排除黑名单",
            "前台窗口命中时仅隐藏浮窗（设置进程已内置静默，无需手动填写），停止输入 0.5 秒后自动保存",
            "每行一个进程名，例如 cs2.exe",
            "补充常见游戏",
            IconName::Plus,
            blacklist_text,
            move || {
                bl_dirty_reset.set(false);
                let mut cur = parse_process_lines(&blacklist_text.get_untracked());
                for g in default_game_blacklist() {
                    if !cur.contains(&g) {
                        cur.push(g);
                    }
                }
                blacklist_text.set(cur.join("\n"));
                store.commit(|c| c.blacklist_processes = cur);
            },
            move || {
                bl_dirty_edit.set(true);
                schedule_bl();
            },
        ),
    ]);

    view()
        .flex_col()
        .gap_6()
        .child(page_title("游戏与安全"))
        .child(fluent_section(
            "游戏保护",
            Some("全程仅使用只读查询，不打开游戏进程句柄，不触发反作弊保护回调。"),
            None,
            protection_cards,
        ))
        .child(fluent_section(
            "反作弊与排除名单",
            Some("支持同时填写用户态进程名（.exe）与游戏加载的内核驱动名（.sys）。"),
            None,
            lists_cards,
        ))
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn process_list_card(
    title: &'static str,
    description: &'static str,
    placeholder: &'static str,
    action_label: &'static str,
    action_icon: IconName,
    text_sig: Signal<String>,
    on_action: impl Fn() + 'static,
    on_dirty: impl Fn() + 'static,
) -> AnyElement {
    process_list_card_inner(
        title,
        description,
        placeholder,
        action_label,
        action_icon,
        text_sig,
        Box::new(on_action),
        Box::new(on_dirty),
    )
}

#[allow(clippy::too_many_arguments)]
fn process_list_card_inner(
    title: &'static str,
    description: &'static str,
    placeholder: &'static str,
    action_label: &'static str,
    action_icon: IconName,
    text_sig: Signal<String>,
    on_action: Box<dyn Fn()>,
    on_dirty: Box<dyn Fn()>,
) -> AnyElement {
    fluent_card(
        "p-4",
        view()
            .flex_col()
            .gap_2p5()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        view()
                            .flex_col()
                            .gap_0p5()
                            .flex_1()
                            .min_w_0()
                            .child(
                                text(title)
                                    .font_weight(FontWeight::MEDIUM)
                                    .app_class(cls("text-sm text-foreground")),
                            )
                            .child(
                                text(description).app_class(cls("text-xs text-muted-foreground")),
                            ),
                    )
                    .child(fluent_button(
                        action_label,
                        Some(fluent_lucide_icon(action_icon, "size-3.5")),
                        || FluentButtonStyle::Standard,
                        || false,
                        true,
                        on_action,
                    )),
            )
            .child(fluent_textarea(
                move || text_sig.get(),
                placeholder,
                "h-36",
                move |val| {
                    text_sig.set(val.to_string());
                    on_dirty();
                },
            ))
            .into_element(),
    )
}
