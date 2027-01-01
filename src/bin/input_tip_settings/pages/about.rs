use crate::widgets::{ConfigStore, cls};
use input_tip::config::AppConfig;
use input_tip::tray;
use nsh_core::prelude::*;
use nsh_shadcn::{self as ui, IconName};

pub(crate) fn build_about_page(
    store: ConfigStore,
    anticheat_text: Signal<String>,
    blacklist_text: Signal<String>,
) -> AnyElement {
    let config_path_str = AppConfig::config_path().display().to_string();

    view()
        .flex_col()
        .gap_5()
        .child(
            ui::card()
                .app_class(cls("gap-3 py-5"))
                .child(
                    ui::card_header()
                        .action(
                            ui::card_action()
                                .child(ui::badge(concat!("v", env!("CARGO_PKG_VERSION"))).secondary()),
                        )
                        .child(ui::card_title("InputTip"))
                        .child(ui::card_description(
                            "原生 Rust + 纯 CPU SDF / DirectWrite 实现的 Windows 光标旁输入法状态提示工具，常驻守护进程与设置界面解耦，零注入、超低内存占用。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .child(ui::badge("中 / a / A / EN / ⇪").outline())
                            .child(ui::badge("CPU SDF + DirectWrite").outline())
                            .child(ui::badge("只读反作弊保护").outline()),
                    ),
                ),
        )
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(ui::card_header().child(ui::card_title("配置与维护")))
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_4()
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .child(
                                        view()
                                            .flex_col()
                                            .gap_1()
                                            .flex_1()
                                            .child(
                                                text("配置文件")
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .app_class(cls("text-sm text-foreground")),
                                            )
                                            .child(
                                                text(config_path_str).app_class(cls(
                                                    "text-xs font-mono text-muted-foreground",
                                                )),
                                            ),
                                    )
                                    .child(
                                        ui::button("打开目录")
                                            .outline()
                                            .sm()
                                            .icon(IconName::Folder)
                                            .on_press(|| {
                                                tray::open_config_location();
                                            }),
                                    ),
                            )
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
                                                text("恢复默认设置")
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .app_class(cls("text-sm text-foreground")),
                                            )
                                            .child(
                                                text("将所有外观、触发与游戏名单恢复为出厂默认值")
                                                    .app_class(cls("text-xs text-muted-foreground")),
                                            ),
                                    )
                                    .child(
                                        ui::button("重置")
                                            .destructive()
                                            .sm()
                                            .icon(IconName::RotateCcw)
                                            .on_press(move || {
                                                let def = AppConfig::default();
                                                anticheat_text
                                                    .set(def.anticheat_processes.join("\n"));
                                                blacklist_text
                                                    .set(def.blacklist_processes.join("\n"));
                                                store.commit_with_autostart(|c| *c = def);
                                            }),
                                    ),
                            ),
                    ),
                ),
        )
        .into_element()
}
