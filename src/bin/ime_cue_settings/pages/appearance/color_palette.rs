use crate::widgets::{
    ConfigStore, FLUENT_INPUT_BASE, RADIUS_SUBCARD, cls, fluent_card, fluent_section, format_hex,
    hsla_to_rgb, rgb_col, rgb_to_hsla,
};
use ime_cue::config::AppConfig;
use nsh_base::{ColorChannel, ColorFormat, ColorPickerEvent, ColorSpace};
use nsh_core::prelude::*;
use nsh_shadcn as ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorSlot {
    Cn,
    En,
    Jp,
    Kr,
    Caps,
    Text,
}

impl ColorSlot {
    const ROWS: [[Self; 3]; 2] = [
        [Self::Cn, Self::En, Self::Jp],
        [Self::Kr, Self::Caps, Self::Text],
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Cn => "中文",
            Self::En => "英文",
            Self::Jp => "日文",
            Self::Kr => "韩文",
            Self::Caps => "大写",
            Self::Text => "文字",
        }
    }

    pub(crate) fn get(self, cfg: &AppConfig) -> [u8; 3] {
        match self {
            Self::Cn => cfg.color_cn,
            Self::En => cfg.color_en,
            Self::Jp => cfg.color_jp,
            Self::Kr => cfg.color_kr,
            Self::Caps => cfg.color_caps,
            Self::Text => cfg.color_text,
        }
    }

    fn set(self, cfg: &mut AppConfig, rgb: [u8; 3]) {
        match self {
            Self::Cn => cfg.color_cn = rgb,
            Self::En => cfg.color_en = rgb,
            Self::Jp => cfg.color_jp = rgb,
            Self::Kr => cfg.color_kr = rgb,
            Self::Caps => cfg.color_caps = rgb,
            Self::Text => cfg.color_text = rgb,
        }
    }
}

pub(crate) const COLOR_SWATCHES: [[u8; 3]; 12] = [
    [0, 122, 255],
    [0, 120, 212],
    [58, 58, 60],
    [42, 46, 54],
    [52, 199, 89],
    [16, 137, 62],
    [175, 82, 222],
    [122, 56, 178],
    [255, 149, 0],
    [255, 59, 48],
    [255, 255, 255],
    [24, 28, 36],
];

fn build_color_picker_popover_content(
    slot: ColorSlot,
    slot_rgb: Memo<[u8; 3]>,
    store: ConfigStore,
) -> AnyElement {
    let swatches: Vec<AnyElement> = COLOR_SWATCHES
        .into_iter()
        .map(|sw| {
            nsh_base::color_swatch()
                .color(Some(rgb_to_hsla(sw)))
                .app_class(cls("size-5 rounded-sm border border-border cursor-pointer"))
                .into_element()
        })
        .collect();

    let picker_body = view()
        .flex_col()
        .gap_3()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            view()
                                .w(px(14.0))
                                .h(px(14.0))
                                .rounded(px(4.0))
                                .border_1()
                                .app_class(cls("border-border"))
                                .bg(move || rgb_col(slot_rgb.get())),
                        )
                        .child(
                            text(slot.label())
                                .font_weight(FontWeight::SEMIBOLD)
                                .app_class(cls("text-xs text-foreground")),
                        ),
                )
                .child(
                    text(move || format_hex(slot_rgb.get()))
                        .app_class(cls("text-xs font-mono text-muted-foreground")),
                ),
        )
        .child(
            nsh_base::color_area()
                .app_class(cls("w-full h-36 rounded-md"))
                .panel_class(cls("rounded-md border border-border"))
                .thumb_class(cls("size-4 rounded-full border-2 border-white shadow-md"))
                .fill_thumb(true),
        )
        .child(
            nsh_base::color_slider()
                .color_space(ColorSpace::Hsb)
                .channel(ColorChannel::Hue)
                .app_class(cls("w-full h-5 flex items-center"))
                .track_class(cls("h-3 w-full rounded-full"))
                .thumb_class(cls("size-4 rounded-full border-2 border-white shadow-md"))
                .fill_thumb(true),
        )
        .child(view().flex_row().flex_wrap().gap_1p5().children(swatches))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(text("HEX").app_class(cls("text-xs text-muted-foreground shrink-0")))
                .child(
                    nsh_base::color_field()
                        .format(ColorFormat::Hex)
                        .app_class(Some(SharedString::from(format!(
                            "{FLUENT_INPUT_BASE} h-8 flex-1 px-2.5 text-xs font-mono"
                        )))),
                ),
        );

    ui::popover_content()
        .app_class(cls("w-64 p-3 rounded-lg border border-border bg-popover"))
        .child(
            nsh_base::color_picker()
                .value(move || Some(rgb_to_hsla(slot_rgb.get())))
                .on_change(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::Change(hsla, _) = e {
                        store.preview(|c| slot.set(c, hsla_to_rgb(*hsla)));
                    }
                })
                .on_change_end(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::ChangeEnd(hsla, _) = e {
                        store.commit(|c| slot.set(c, hsla_to_rgb(*hsla)));
                    }
                })
                .child(picker_body),
        )
        .into_element()
}

/// Floating popover color picker arranged in a spacious 3×2 grid so HEX values never clip or overflow.
pub(crate) fn build_color_palette_card(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let system_material_hint =
        computed(move || cfg_sig.with(|c| c.effective_backdrop().is_system_material()));

    let build_chip = |slot: ColorSlot| -> AnyElement {
        let slot_rgb = computed(move || cfg_sig.with(|c| slot.get(c)));
        let has_opened = signal(false);

        let trigger = view()
            .flex_1()
            .min_w(px(132.0))
            .flex_row()
            .items_center()
            .gap_2p5()
            .px_3()
            .py_2p5()
            .rounded(px(RADIUS_SUBCARD))
            .cursor_pointer()
            .app_class(cls(
                "border border-border bg-muted hover:bg-card outline-none \
                 focus-visible:ring-2 focus-visible:ring-ring transition-colors",
            ))
            .child(
                view()
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded_md()
                    .border_1()
                    .app_class(cls("border-foreground/15 shrink-0"))
                    .bg(move || rgb_col(slot_rgb.get())),
            )
            .child(
                view()
                    .flex_col()
                    .gap_0p5()
                    .min_w_0()
                    .flex_1()
                    .child(
                        text(slot.label())
                            .font_weight(FontWeight::MEDIUM)
                            .app_class(cls("text-[12.5px] leading-tight text-foreground")),
                    )
                    .child(
                        text(move || format_hex(slot_rgb.get()))
                            .app_class(cls("text-[11.5px] font-mono text-muted-foreground")),
                    ),
            );

        view()
            .flex_1()
            .min_w(px(132.0))
            .child(
                ui::popover()
                    .side(Placement::Top)
                    .align(Align::Start)
                    .trigger(trigger)
                    .on_open_change(move |open: &bool| {
                        if *open && !has_opened.get_untracked() {
                            has_opened.set(true);
                        }
                    })
                    .child(dynamic(move || {
                        has_opened
                            .get()
                            .then(|| build_color_picker_popover_content(slot, slot_rgb, store))
                    })),
            )
            .into_element()
    };

    let rows: Vec<AnyElement> = ColorSlot::ROWS
        .into_iter()
        .map(|row| {
            view()
                .flex_row()
                .gap_2p5()
                .children(row.into_iter().map(build_chip))
                .into_element()
        })
        .collect();

    fluent_section(
        "状态配色",
        Some("点击任意状态色块即可弹出取色器，支持色域拖拽、色相条与 HEX 输入，实时更新对应语言浮窗颜色。"),
        None,
        fluent_card(
            "p-4",
            view()
                .flex_col()
                .gap_3()
                .child(dynamic(move || {
                    system_material_hint.get().then(|| {
                        view()
                            .px_3()
                            .py_2()
                            .rounded(px(RADIUS_SUBCARD))
                            .app_class(cls("border border-border bg-muted"))
                            .child(
                                text("当前使用「系统材质」，状态背景色仅在「纯色卡片」模式下生效；文字配色可在关闭「文字自动适配深浅色」后生效。")
                                    .app_class(cls("text-xs text-muted-foreground")),
                            )
                            .into_element()
                    })
                }))
                .child(view().flex_col().gap_2p5().children(rows))
                .into_element(),
        ),
    )
}
