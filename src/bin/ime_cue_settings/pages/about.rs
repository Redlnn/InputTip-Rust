use crate::widgets::{
    CAPS_ARROW_SVG, ConfirmDialogKind, FluentButtonStyle, app_icon, cls, fluent_button,
    fluent_card, fluent_icon_btn, fluent_lucide_icon, fluent_section, fluent_stack, fluent_tag,
    page_title, svg_icon,
};
use ime_cue::config::AppConfig;
use ime_cue::tray;
use nsh_core::prelude::*;
use nsh_shadcn::IconName;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

pub(crate) fn build_about_page(confirm_dialog: Signal<Option<ConfirmDialogKind>>) -> AnyElement {
    let config_path_str = AppConfig::config_path().display().to_string();
    let copy_path_str = config_path_str.clone();
    let mode_label = if AppConfig::is_portable_mode() {
        "便携模式"
    } else {
        "安装模式"
    };

    let copied = signal(false);
    let copy_timer: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));
    let copy_timer_cleanup = Rc::clone(&copy_timer);
    cleanup(move || {
        if let Some(t) = copy_timer_cleanup.borrow_mut().take() {
            t.cancel();
        }
    });

    let caps_tag = view()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(22.0))
        .px_2()
        .rounded_md()
        .app_class(cls(
            "border border-border bg-accent text-muted-foreground text-[11.5px] shrink-0",
        ))
        .child(text("中 / a / A / EN /"))
        .child(svg_icon(CAPS_ARROW_SVG, 11.0, "shrink-0"));

    let hero_card = fluent_card(
        "p-5",
        view()
            .flex_row()
            .items_start()
            .gap_4()
            .child(view().mt_0p5().child(app_icon(48.0)))
            .child(
                view()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2p5()
                            .flex_wrap()
                            .child(
                                text("ImeCue")
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .app_class(cls("text-base leading-snug text-foreground")),
                            )
                            .child(fluent_tag(concat!("v", env!("CARGO_PKG_VERSION")), true)),
                    )
                    .child(
                        text("原生 Rust + 纯 CPU SDF / DirectWrite 实现的 Windows 光标旁输入法状态提示工具，常驻守护进程与设置界面解耦，零注入、超低内存占用。")
                            .app_class(cls("mt-2 text-[13.5px] leading-relaxed text-muted-foreground")),
                    )
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .mt_3p5()
                            .child(caps_tag)
                            .child(fluent_tag("CPU SDF + DirectWrite", false))
                            .child(fluent_tag("只读反作弊保护", false)),
                    ),
            )
            .into_element(),
    );

    let config_card = fluent_card(
        "px-4 py-3.5",
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_3p5()
                    .flex_1()
                    .min_w_0()
                    .child(fluent_lucide_icon(
                        IconName::Folder,
                        "size-5 text-muted-foreground shrink-0",
                    ))
                    .child(
                        view()
                            .flex_col()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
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
                                    .child(fluent_tag(mode_label, false)),
                            )
                            .child(
                                text(config_path_str).app_class(cls(
                                    "text-xs font-mono text-muted-foreground truncate",
                                )),
                            ),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .app_class(cls("shrink-0"))
                    .child(fluent_icon_btn(
                        dynamic(move || {
                            if copied.get() {
                                fluent_lucide_icon(IconName::Check, "size-4 text-[#10B981]")
                            } else {
                                fluent_lucide_icon(IconName::Copy, "size-4")
                            }
                        })
                        .into_element(),
                        false,
                        false,
                        move || {
                            drop(set_clipboard_text(copy_path_str.clone()));
                            copied.set(true);
                            if let Some(prev) = copy_timer.borrow_mut().take() {
                                prev.cancel();
                            }
                            *copy_timer.borrow_mut() =
                                Some(set_timeout(Duration::from_millis(1600), move || {
                                    copied.set(false);
                                }));
                        },
                    ))
                    .child(fluent_button(
                        "打开目录",
                        Some(fluent_lucide_icon(IconName::ExternalLink, "size-3.5")),
                        || FluentButtonStyle::Standard,
                        || false,
                        false,
                        tray::open_config_location,
                    )),
            )
            .into_element(),
    );

    let reset_card = fluent_card(
        "px-4 py-3.5",
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_3p5()
                    .flex_1()
                    .min_w_0()
                    .child(fluent_lucide_icon(
                        IconName::RotateCcw,
                        "size-5 text-muted-foreground shrink-0",
                    ))
                    .child(
                        view()
                            .flex_col()
                            .gap_0p5()
                            .flex_1()
                            .min_w_0()
                            .child(
                                text("恢复默认设置")
                                    .font_weight(FontWeight::MEDIUM)
                                    .app_class(cls("text-sm text-foreground")),
                            )
                            .child(
                                text("将所有外观、触发、自定义规则与游戏名单恢复为出厂默认值")
                                    .app_class(cls("text-[12.5px] text-muted-foreground")),
                            ),
                    ),
            )
            .child(fluent_button(
                "重置",
                None,
                || FluentButtonStyle::DangerText,
                || false,
                false,
                move || confirm_dialog.set(Some(ConfirmDialogKind::Reset)),
            ))
            .into_element(),
    );

    view()
        .flex_col()
        .gap_6()
        .child(page_title("关于"))
        .child(hero_card)
        .child(fluent_section(
            "配置与维护",
            None,
            None,
            fluent_stack(vec![config_card, reset_card]),
        ))
        .into_element()
}
