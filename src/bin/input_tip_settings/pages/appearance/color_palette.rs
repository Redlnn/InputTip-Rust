use crate::widgets::{
    ConfigStore, cls, format_hex, hsla_to_rgb, rgb_col, rgb_to_hsla, section_card,
};
use input_tip::config::AppConfig;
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
    const ALL: [Self; 6] = [
        Self::Cn,
        Self::En,
        Self::Jp,
        Self::Kr,
        Self::Caps,
        Self::Text,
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

/// Floating popover color picker using NSH's built-in `ui::popover()` + `nsh_base::color_picker()`.
pub(crate) fn build_color_palette_card(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let tint_inactive_hint = computed(move || {
        cfg_sig.with(|c| c.backdrop.is_system_material() && c.material_tint < 0.01)
    });

    let chips: Vec<AnyElement> = ColorSlot::ALL
        .into_iter()
        .map(|slot| {
            let slot_rgb = computed(move || cfg_sig.with(|c| slot.get(c)));
            let trigger = view()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_lg()
                .cursor_pointer()
                .app_class(cls(
                    "border border-border bg-card hover:bg-accent/60 outline-none \
                     focus-visible:ring-2 focus-visible:ring-ring",
                ))
                .child(
                    view()
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded(px(5.0))
                        .border_1()
                        .app_class(cls("border-border"))
                        .bg(move || rgb_col(slot_rgb.get())),
                )
                .child(
                    view()
                        .flex_col()
                        .child(
                            text(slot.label())
                                .font_weight(FontWeight::MEDIUM)
                                .app_class(cls("text-xs text-foreground")),
                        )
                        .child(
                            text(move || format_hex(slot_rgb.get()))
                                .app_class(cls("text-xs font-mono text-muted-foreground")),
                        ),
                );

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
                        .child(
                            text("HEX").app_class(cls("text-xs text-muted-foreground shrink-0")),
                        )
                        .child(
                            nsh_base::color_field()
                                .format(ColorFormat::Hex)
                                .app_class(cls(
                                    "h-8 flex-1 rounded-md border border-input \
                                     bg-transparent px-2.5 text-xs font-mono text-foreground",
                                )),
                        ),
                );

            ui::popover()
                .side(Placement::Top)
                .align(Align::Start)
                .trigger(trigger)
                .child(
                    ui::popover_content().app_class(cls("w-64 p-3")).child(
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
                    ),
                )
                .into_element()
        })
        .collect();

    section_card(
        "状态配色",
        Some("点击任意状态色块即可弹出浮层取色器，支持色域拖拽、色相条与 HEX 输入。"),
        None,
        view()
            .flex_col()
            .gap_3()
            .child(dynamic(move || {
                tint_inactive_hint.get().then(|| {
                    view()
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .app_class(cls("border border-border bg-muted/40"))
                        .child(
                            text("当前使用「系统材质」且材质染色为 0%，状态背景色暂不显现；调高上方「材质染色」或切换为「纯色卡片」后即可看到配色变化。")
                                .app_class(cls("text-xs text-muted-foreground")),
                        )
                        .into_element()
                })
            }))
            .child(view().flex_row().flex_wrap().gap_2().children(chips))
            .into_element(),
    )
}
