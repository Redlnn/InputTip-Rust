use crate::widgets::{
    ConfigStore, cls, divided_stack, parse_process_lines, section_card, switch_setting_row,
};
use input_tip::config::{default_anticheat_processes, default_game_blacklist};
use nsh_core::prelude::*;
use nsh_shadcn::{self as ui, IconName};

pub(crate) fn build_gaming_page(
    store: ConfigStore,
    anticheat_text: Signal<String>,
    blacklist_text: Signal<String>,
) -> AnyElement {
    let cfg_sig = store.cfg;

    let protection_body = divided_stack(
        "gap-3",
        vec![
            switch_setting_row(
                "检测到反作弊时自动暂停",
                Some("自动卸载所有钩子与输入监听，游戏退出后自动恢复（不改变手动开关）"),
                move || cfg_sig.with(|c| c.stop_on_anticheat),
                move |v| store.commit(|c| c.stop_on_anticheat = v),
            ),
            switch_setting_row(
                "检测到反作弊时直接退出",
                Some("检测到反作弊后立即彻底退出守护进程与设置窗口"),
                move || cfg_sig.with(|c| c.exit_on_anticheat),
                move |v| store.commit(|c| c.exit_on_anticheat = v),
            ),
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
                "每行一个 .exe 或 .sys（如 hoyokprotect.sys），命中时卸载全部监听钩子",
                "每行一个进程名或驱动名，例如 sguard64.exe 或 hoyokprotect.sys",
                "重置",
                IconName::RotateCcw,
                anticheat_text,
                move || {
                    let defaults = default_anticheat_processes();
                    anticheat_text.set(defaults.join("\n"));
                    store.commit(|c| c.anticheat_processes = defaults);
                },
                move |parsed| store.commit(|c| c.anticheat_processes = parsed),
            ),
            process_list_block(
                "排除黑名单",
                "前台窗口命中时仅隐藏浮窗，不影响切回桌面后的即时响应",
                "每行一个进程名，例如 cs2.exe",
                "补充常见游戏",
                IconName::Plus,
                blacklist_text,
                move || {
                    let mut cur = parse_process_lines(&blacklist_text.get_untracked());
                    for g in default_game_blacklist() {
                        if !cur.contains(&g) {
                            cur.push(g);
                        }
                    }
                    blacklist_text.set(cur.join("\n"));
                    store.commit(|c| c.blacklist_processes = cur);
                },
                move |parsed| store.commit(|c| c.blacklist_processes = parsed),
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
    on_commit: impl Fn(Vec<String>) + 'static,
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
                            let s = val.to_string();
                            text_sig.set(s.clone());
                            on_commit(parse_process_lines(&s));
                        }),
                ),
        )
        .into_element()
}
