use crate::widgets::{ConfigStore, cls, parse_process_lines, switch_setting_row};
use input_tip::config::{default_anticheat_processes, default_game_blacklist};
use nsh_core::prelude::*;
use nsh_shadcn::{self as ui, IconName};

pub(crate) fn build_gaming_page(
    store: ConfigStore,
    anticheat_text: Signal<String>,
    blacklist_text: Signal<String>,
) -> AnyElement {
    let cfg_sig = store.cfg;
    view()
        .flex_col()
        .gap_5()
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(
                    ui::card_header()
                        .child(ui::card_title("游戏保护"))
                        .child(ui::card_description(
                            "全程仅使用只读查询，不打开游戏进程句柄，不触发反作弊保护回调。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_3()
                            .child(switch_setting_row(
                                "检测到反作弊时自动暂停",
                                Some("自动卸载所有钩子与输入监听，游戏退出后自动恢复（不改变手动开关）"),
                                move || cfg_sig.with(|c| c.stop_on_anticheat),
                                move |v| store.commit(|c| c.stop_on_anticheat = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "检测到反作弊时直接退出",
                                Some("检测到反作弊后立即彻底退出守护进程与设置窗口"),
                                move || cfg_sig.with(|c| c.exit_on_anticheat),
                                move |v| store.commit(|c| c.exit_on_anticheat = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "全屏窗口自动静默",
                                Some("独占或无边框全屏游戏及全屏视频时暂停弹出提示；关闭后若启用“在鼠标旁显示”，全屏下将改为跟随鼠标弹出"),
                                move || cfg_sig.with(|c| c.pause_on_fullscreen),
                                move |v| store.commit(|c| c.pause_on_fullscreen = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "鼠标锁定时自动静默",
                                Some("窗口化 3D/FPS 游戏锁定视角或隐藏指针时暂停弹出提示"),
                                move || cfg_sig.with(|c| c.pause_on_mouse_lock),
                                move |v| store.commit(|c| c.pause_on_mouse_lock = v),
                            )),
                    ),
                ),
        )
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(
                    ui::card_header()
                        .child(ui::card_title("反作弊与排除名单"))
                        .child(ui::card_description(
                            "支持同时填写用户态进程名（.exe）与游戏加载的内核驱动名（.sys）。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_4()
                            .child(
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
                                                        text("反作弊进程与驱动")
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .app_class(cls("text-sm text-foreground")),
                                                    )
                                                    .child(
                                                        text("每行一个 .exe 或 .sys（如 hoyokprotect.sys），命中时卸载全部监听钩子")
                                                            .app_class(cls("text-xs text-muted-foreground")),
                                                    ),
                                            )
                                            .child(
                                                ui::button("重置")
                                                    .outline()
                                                    .xs()
                                                    .icon(IconName::RotateCcw)
                                                    .on_press(move || {
                                                        let defaults =
                                                            default_anticheat_processes();
                                                        anticheat_text.set(defaults.join("\n"));
                                                        store.commit(|c| {
                                                            c.anticheat_processes = defaults;
                                                        });
                                                    }),
                                            ),
                                    )
                                    .child(
                                        ui::scroll_area()
                                            .app_class(cls(
                                                "h-36 w-full rounded-md border border-input bg-transparent",
                                            ))
                                            .child(
                                                ui::textarea()
                                                    .app_class(cls(
                                                        "font-mono text-xs min-h-32 border-0 shadow-none",
                                                    ))
                                                    .placeholder(Some(SharedString::from(
                                                        "每行一个进程名或驱动名，例如 sguard64.exe 或 hoyokprotect.sys",
                                                    )))
                                                    .value(move || {
                                                        Some(SharedString::from(
                                                            anticheat_text.get(),
                                                        ))
                                                    })
                                                    .on_change(move |val: &SharedString| {
                                                        let s = val.to_string();
                                                        anticheat_text.set(s.clone());
                                                        let parsed = parse_process_lines(&s);
                                                        store.commit(|c| {
                                                            c.anticheat_processes = parsed;
                                                        });
                                                    }),
                                            ),
                                    ),
                            )
                            .child(ui::separator())
                            .child(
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
                                                        text("排除黑名单")
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .app_class(cls("text-sm text-foreground")),
                                                    )
                                                    .child(
                                                        text("前台窗口命中时仅隐藏浮窗，不影响切回桌面后的即时响应")
                                                            .app_class(cls("text-xs text-muted-foreground")),
                                                    ),
                                            )
                                            .child(
                                                ui::button("补充常见游戏")
                                                    .outline()
                                                    .xs()
                                                    .icon(IconName::Plus)
                                                    .on_press(move || {
                                                        let mut cur = parse_process_lines(
                                                            &blacklist_text.get_untracked(),
                                                        );
                                                        for g in default_game_blacklist() {
                                                            if !cur.contains(&g) {
                                                                cur.push(g);
                                                            }
                                                        }
                                                        blacklist_text.set(cur.join("\n"));
                                                        store.commit(|c| {
                                                            c.blacklist_processes = cur;
                                                        });
                                                    }),
                                            ),
                                    )
                                    .child(
                                        ui::scroll_area()
                                            .app_class(cls(
                                                "h-36 w-full rounded-md border border-input bg-transparent",
                                            ))
                                            .child(
                                                ui::textarea()
                                                    .app_class(cls(
                                                        "font-mono text-xs min-h-32 border-0 shadow-none",
                                                    ))
                                                    .placeholder(Some(SharedString::from(
                                                        "每行一个进程名，例如 cs2.exe",
                                                    )))
                                                    .value(move || {
                                                        Some(SharedString::from(
                                                            blacklist_text.get(),
                                                        ))
                                                    })
                                                    .on_change(move |val: &SharedString| {
                                                        let s = val.to_string();
                                                        blacklist_text.set(s.clone());
                                                        let parsed = parse_process_lines(&s);
                                                        store.commit(|c| {
                                                            c.blacklist_processes = parsed;
                                                        });
                                                    }),
                                            ),
                                    ),
                            ),
                    ),
                ),
        )
        .into_element()
}
