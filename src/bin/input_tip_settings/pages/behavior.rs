use crate::widgets::{ConfigStore, cls, slider_setting_row, switch_setting_row};
use input_tip::config::BadgeAnchor;
use nsh_core::prelude::*;
use nsh_shadcn::{self as ui, IconName};

pub(crate) fn build_behavior_page(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    view()
        .flex_col()
        .gap_5()
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(
                    ui::card_header()
                        .child(ui::card_title("触发与隐藏"))
                        .child(ui::card_description(
                            "按需控制提示浮窗何时出现、何时隐去；总开关与暂停已统一收纳在“状态”页。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_3()
                            .child(switch_setting_row(
                                "获得焦点时提示",
                                Some("切入新的可编辑输入框或终端时弹出当前输入法状态"),
                                move || cfg_sig.with(|c| c.show_on_focus),
                                move |v| store.commit(|c| c.show_on_focus = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "忽略同一输入框重复回焦",
                                Some("点击空白区域再回到同一输入框时不重复打扰"),
                                move || cfg_sig.with(|c| c.ignore_repeat_same_input),
                                move |v| {
                                    store.commit(|c| c.ignore_repeat_same_input = v);
                                },
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "切换语言 / 模式时提示",
                                Some("按 Shift、CapsLock 或 Win+Space 切换输入状态时立即提示"),
                                move || cfg_sig.with(|c| c.show_on_mode_change),
                                move |v| store.commit(|c| c.show_on_mode_change = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "开始打字时立即隐藏",
                                Some("敲下字符键时快速淡出浮窗，避免遮挡输入内容"),
                                move || cfg_sig.with(|c| c.hide_on_typing),
                                move |v| store.commit(|c| c.hide_on_typing = v),
                            ))
                            .child(ui::separator())
                            .child(switch_setting_row(
                                "密码框内隐藏",
                                Some("聚焦系统或浏览器密码输入框时不显示提示"),
                                move || cfg_sig.with(|c| c.ignore_password),
                                move |v| store.commit(|c| c.ignore_password = v),
                            ))
                            .child(ui::separator())
                            .child(slider_setting_row(
                                "停留时长",
                                Some("浮窗出现后保持可见的毫秒数，超时后平滑淡出"),
                                move || format!("{} ms", cfg_sig.with(|c| c.duration_ms)),
                                move || cfg_sig.with(|c| c.duration_ms) as f64,
                                400.0,
                                3000.0,
                                50.0,
                                move |v| {
                                    store.preview(|c| c.duration_ms = v.round() as u32);
                                },
                                move |v| {
                                    store.commit(|c| c.duration_ms = v.round() as u32);
                                },
                            )),
                    ),
                ),
        )
        .child(
            ui::card()
                .app_class(cls("gap-4 py-5"))
                .child(
                    ui::card_header()
                        .child(ui::card_title("位置与偏移"))
                        .child(ui::card_description(
                            "设置浮窗相对文本光标的停靠象限与像素偏移，靠近屏幕边缘时会自动翻转防裁切。",
                        )),
                )
                .child(
                    ui::card_content().child(
                        view()
                            .flex_col()
                            .gap_4()
                            .child(switch_setting_row(
                                "无法获取光标时在鼠标旁显示",
                                Some("获取不到文本光标，或全屏窗口未开启自动静默时，改为在鼠标指针旁弹出并实时跟随鼠标移动"),
                                move || cfg_sig.with(|c| c.fallback_to_mouse),
                                move |v| store.commit(|c| c.fallback_to_mouse = v),
                            ))
                            .child(ui::separator())
                            .child(
                                view()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_2()
                                            .child(anchor_tile(BadgeAnchor::TopLeft, store))
                                            .child(anchor_tile(BadgeAnchor::TopRight, store)),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .gap_2()
                                            .child(anchor_tile(BadgeAnchor::BottomLeft, store))
                                            .child(anchor_tile(BadgeAnchor::BottomRight, store)),
                                    ),
                            )
                            .child(ui::separator())
                            .child(slider_setting_row(
                                "水平偏移 (X)",
                                None,
                                move || format!("{} px", cfg_sig.with(|c| c.offset_x)),
                                move || cfg_sig.with(|c| c.offset_x) as f64,
                                -40.0,
                                40.0,
                                1.0,
                                move |v| {
                                    store.preview(|c| c.offset_x = v.round() as i32);
                                },
                                move |v| {
                                    store.commit(|c| c.offset_x = v.round() as i32);
                                },
                            ))
                            .child(slider_setting_row(
                                "垂直偏移 (Y)",
                                None,
                                move || format!("{} px", cfg_sig.with(|c| c.offset_y)),
                                move || cfg_sig.with(|c| c.offset_y) as f64,
                                -40.0,
                                40.0,
                                1.0,
                                move |v| {
                                    store.preview(|c| c.offset_y = v.round() as i32);
                                },
                                move |v| {
                                    store.commit(|c| c.offset_y = v.round() as i32);
                                },
                            )),
                    ),
                ),
        )
        .into_element()
}

fn anchor_tile(anchor: BadgeAnchor, store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let selected = computed(move || cfg_sig.with(|c| c.anchor == anchor));
    view()
        .flex_1()
        .flex_row()
        .items_center()
        .justify_between()
        .px_3()
        .py_2()
        .rounded_lg()
        .cursor_pointer()
        .app_class(move || {
            if selected.get() {
                cls("border-2 border-primary bg-primary/5")
            } else {
                cls("border border-border bg-card hover:bg-accent/50")
            }
        })
        .on_press(move || store.commit(|c| c.anchor = anchor))
        .child(
            text(anchor.label())
                .font_weight(FontWeight::MEDIUM)
                .app_class(cls("text-sm text-foreground")),
        )
        .child(dynamic(move || {
            selected.get().then(|| {
                ui::icon(IconName::Check)
                    .app_class(cls("size-4 text-primary"))
                    .into_element()
            })
        }))
        .into_element()
}
