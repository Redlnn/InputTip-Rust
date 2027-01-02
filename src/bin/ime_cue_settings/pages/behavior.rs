use crate::widgets::{
    ConfigStore, ICON_FOCUS_SVG, ICON_GRID_QUADRANT_SVG, ICON_LANGUAGES_SVG, ICON_POINTER_SVG,
    ICON_REPEAT_SVG, SegmentedOption, SubtitleTone, fluent_lucide_icon, fluent_section,
    fluent_stack, page_title, segmented_setting_card, slider_setting_card, svg_icon,
    switch_setting_card,
};
use ime_cue::config::{AnchorTarget, BadgeAnchor};
use nsh_core::prelude::*;
use nsh_shadcn::IconName;

pub(crate) fn build_behavior_page(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;

    let trigger_cards = fluent_stack(vec![
        switch_setting_card(
            Some(svg_icon(
                ICON_FOCUS_SVG,
                20.0,
                "text-muted-foreground shrink-0",
            )),
            "获得焦点时提示",
            Some("切入新的可编辑输入框或终端时弹出当前输入法状态"),
            move || cfg_sig.with(|c| c.show_on_focus),
            move |v| {
                store.commit(|c| c.show_on_focus = v);
            },
        ),
        switch_setting_card(
            Some(svg_icon(
                ICON_REPEAT_SVG,
                20.0,
                "text-muted-foreground shrink-0",
            )),
            "忽略同一输入框重复回焦",
            Some("点击空白区域再回到同一输入框时不重复打扰"),
            move || cfg_sig.with(|c| c.ignore_repeat_same_input),
            move |v| {
                store.commit(|c| c.ignore_repeat_same_input = v);
            },
        ),
        switch_setting_card(
            Some(svg_icon(
                ICON_LANGUAGES_SVG,
                20.0,
                "text-muted-foreground shrink-0",
            )),
            "切换语言 / 模式时提示",
            Some("按 Shift、CapsLock 或 Win+Space 切换输入状态时立即提示"),
            move || cfg_sig.with(|c| c.show_on_mode_change),
            move |v| {
                store.commit(|c| c.show_on_mode_change = v);
            },
        ),
        switch_setting_card(
            Some(fluent_lucide_icon(
                IconName::EyeOff,
                "size-5 text-muted-foreground",
            )),
            "开始打字时立即隐藏",
            Some("敲下字符键时快速淡出浮窗，避免遮挡输入内容"),
            move || cfg_sig.with(|c| c.hide_on_typing),
            move |v| {
                store.commit(|c| c.hide_on_typing = v);
            },
        ),
        switch_setting_card(
            Some(fluent_lucide_icon(
                IconName::Lock,
                "size-5 text-muted-foreground",
            )),
            "密码框内隐藏",
            Some("聚焦系统或浏览器密码输入框时不显示提示"),
            move || cfg_sig.with(|c| c.ignore_password),
            move |v| {
                store.commit(|c| c.ignore_password = v);
            },
        ),
        slider_setting_card(
            "停留时长",
            Some("浮窗出现后保持可见的毫秒数，超时后平滑淡出"),
            |v| format!("{} ms", v.round() as u32),
            move || cfg_sig.with(|c| c.duration_ms) as f64,
            400.0,
            3000.0,
            50.0,
            move |v| store.preview(|c| c.duration_ms = v.round() as u32),
            move |v| {
                store.commit(|c| c.duration_ms = v.round() as u32);
            },
            None,
        ),
    ]);

    let target_card = segmented_setting_card(
        svg_icon(ICON_POINTER_SVG, 20.0, "text-muted-foreground shrink-0"),
        "跟随目标",
        move || {
            let desc = match cfg_sig.with(|c| c.anchor_target) {
                AnchorTarget::CaretOnly => "仅在获取到文本光标时显示在光标旁",
                AnchorTarget::CaretOrMouse => {
                    "优先贴近文本光标；拿不到光标或全屏未静默时改在鼠标旁弹出并跟随"
                }
                AnchorTarget::AlwaysMouse => {
                    "弹出时始终显示在鼠标指针旁，并在显示期间实时跟随鼠标移动"
                }
            };
            (desc, SubtitleTone::Normal)
        },
        vec![
            SegmentedOption::new(AnchorTarget::CaretOnly, AnchorTarget::CaretOnly.label()),
            SegmentedOption::new(AnchorTarget::CaretOrMouse, AnchorTarget::CaretOrMouse.label()),
            SegmentedOption::new(AnchorTarget::AlwaysMouse, AnchorTarget::AlwaysMouse.label()),
        ],
        move || cfg_sig.with(|c| c.anchor_target),
        move |target| {
            store.commit(|c| c.anchor_target = target);
        },
    );

    let anchor_card = segmented_setting_card(
        svg_icon(
            ICON_GRID_QUADRANT_SVG,
            20.0,
            "text-muted-foreground shrink-0",
        ),
        "停靠象限",
        move || {
            let desc = match cfg_sig.with(|c| c.anchor) {
                BadgeAnchor::TopLeft => "相对锚点停靠在左上方",
                BadgeAnchor::TopRight => "相对锚点停靠在右上方",
                BadgeAnchor::BottomLeft => "相对锚点停靠在左下方",
                BadgeAnchor::BottomRight => "相对锚点停靠在右下方",
            };
            (desc, SubtitleTone::Normal)
        },
        vec![
            SegmentedOption::new(BadgeAnchor::TopLeft, "左上"),
            SegmentedOption::new(BadgeAnchor::TopRight, "右上"),
            SegmentedOption::new(BadgeAnchor::BottomLeft, "左下"),
            SegmentedOption::new(BadgeAnchor::BottomRight, "右下"),
        ],
        move || cfg_sig.with(|c| c.anchor),
        move |anchor| {
            store.commit(|c| c.anchor = anchor);
        },
    );

    let position_cards = fluent_stack(vec![
        target_card,
        anchor_card,
        slider_setting_card(
            "水平偏移 (X)",
            None,
            |v| format!("{} px", v.round() as i32),
            move || cfg_sig.with(|c| c.offset_x) as f64,
            -40.0,
            40.0,
            1.0,
            move |v| store.preview(|c| c.offset_x = v.round() as i32),
            move |v| {
                store.commit(|c| c.offset_x = v.round() as i32);
            },
            None,
        ),
        slider_setting_card(
            "垂直偏移 (Y)",
            None,
            |v| format!("{} px", v.round() as i32),
            move || cfg_sig.with(|c| c.offset_y) as f64,
            -40.0,
            40.0,
            1.0,
            move |v| store.preview(|c| c.offset_y = v.round() as i32),
            move |v| {
                store.commit(|c| c.offset_y = v.round() as i32);
            },
            None,
        ),
    ]);

    view()
        .flex_col()
        .gap_6()
        .child(page_title("触发与定位"))
        .child(fluent_section(
            "触发与隐藏",
            Some("按需控制提示浮窗何时出现、何时隐去；总开关与暂停已统一收纳在“状态”页。"),
            None,
            trigger_cards,
        ))
        .child(fluent_section(
            "位置与偏移",
            Some("设置浮窗的跟随目标、相对锚点的停靠象限与像素偏移，靠近屏幕边缘时会自动翻转防裁切。"),
            None,
            position_cards,
        ))
        .into_element()
}
