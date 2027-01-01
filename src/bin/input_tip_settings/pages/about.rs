use crate::pages::input_method::RuleEditorSignals;
use crate::widgets::{ConfigStore, cls, divided_stack, section_card};
use input_tip::config::AppConfig;
use input_tip::tray;
use nsh_core::prelude::*;
use nsh_shadcn::{self as ui, IconName};

pub(crate) fn build_about_page(
    store: ConfigStore,
    anticheat_text: Signal<String>,
    blacklist_text: Signal<String>,
    rule_editor: RuleEditorSignals,
) -> AnyElement {
    let config_path_str = AppConfig::config_path().display().to_string();
    let mode_label = if AppConfig::is_portable_mode() {
        "便携模式"
    } else {
        "安装模式"
    };
    let confirming_reset = signal(false);

    let about_badges = view()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .child(ui::badge("中 / a / A / EN / ⇪").outline())
        .child(ui::badge("CPU SDF + DirectWrite").outline())
        .child(ui::badge("只读反作弊保护").outline())
        .into_element();

    let config_row = view()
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
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text("配置文件")
                                .font_weight(FontWeight::MEDIUM)
                                .app_class(cls("text-sm text-foreground")),
                        )
                        .child(ui::badge(mode_label).secondary()),
                )
                .child(
                    text(config_path_str).app_class(cls("text-xs font-mono text-muted-foreground")),
                ),
        )
        .child(
            ui::button("打开目录")
                .outline()
                .sm()
                .icon(IconName::Folder)
                .on_press(tray::open_config_location),
        )
        .into_element();

    let reset_row = view()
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
                    text("将所有外观、触发、自定义规则与游戏名单恢复为出厂默认值")
                        .app_class(cls("text-xs text-muted-foreground")),
                ),
        )
        .child(dynamic(move || {
            if confirming_reset.get() {
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(
                        ui::button("取消")
                            .outline()
                            .sm()
                            .on_press(move || confirming_reset.set(false)),
                    )
                    .child(
                        ui::button("确认重置")
                            .destructive()
                            .sm()
                            .icon(IconName::Check)
                            .on_press(move || {
                                confirming_reset.set(false);
                                rule_editor.close();
                                let def = AppConfig::default();
                                anticheat_text.set(def.anticheat_processes.join("\n"));
                                blacklist_text.set(def.blacklist_processes.join("\n"));
                                store.commit_with_autostart(|c| *c = def);
                            }),
                    )
                    .into_element()
            } else {
                ui::button("重置")
                    .destructive()
                    .sm()
                    .icon(IconName::RotateCcw)
                    .on_press(move || confirming_reset.set(true))
                    .into_element()
            }
        }))
        .into_element();

    view()
        .flex_col()
        .gap_5()
        .child(section_card(
            "InputTip",
            Some("原生 Rust + 纯 CPU SDF / DirectWrite 实现的 Windows 光标旁输入法状态提示工具，常驻守护进程与设置界面解耦，零注入、超低内存占用。"),
            Some(ui::badge(concat!("v", env!("CARGO_PKG_VERSION"))).secondary().into_element()),
            about_badges,
        ))
        .child(section_card(
            "配置与维护",
            None,
            None,
            divided_stack("gap-4", vec![config_row, reset_row]),
        ))
        .into_element()
}
