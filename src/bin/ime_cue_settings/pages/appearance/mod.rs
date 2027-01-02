mod color_palette;
mod font_picker;
mod preview;

#[cfg(test)]
pub(crate) use color_palette::COLOR_SWATCHES;
pub(crate) use color_palette::{ColorSlot, build_color_palette_card};
use font_picker::build_font_picker_card;
pub(crate) use preview::{
    build_live_badge_preview, build_live_preview_card, preview_state_title,
};

use crate::widgets::{
    ConfigStore, ICON_LAYERS_SVG, SegmentedOption, SubtitleTone, cls, fluent_chip, fluent_section,
    fluent_stack, format_px, format_ratio, page_title, rgb_col, rgba_col, segmented_setting_card,
    slider_setting_card, svg_icon, switch_setting_card,
};
use ime_cue::config::{
    AppConfig, BackdropMaterial, BadgeTheme, SystemBackdropSupport, system_backdrop_support,
};
use nsh_core::prelude::*;

pub(crate) fn build_appearance_page(
    store: ConfigStore,
    preview_idx: Signal<usize>,
    preview_text: Signal<String>,
) -> AnyElement {
    view()
        .flex_col()
        .gap_6()
        .child(page_title("外观"))
        .child(build_live_preview_card(store.cfg, preview_idx, preview_text))
        .child(build_presets_and_material_section(store))
        .child(build_geometry_section(store))
        .child(build_color_palette_card(store))
        .into_element()
}

fn build_presets_and_material_section(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let backdrop_support = system_backdrop_support();
    let system_supported = backdrop_support.is_supported();

    let preset_cards: Vec<AnyElement> = [
        (
            BadgeTheme::FluentCapsule,
            if system_supported {
                "圆角系统材质 · 自适应深浅"
            } else {
                "圆角纯色卡片 · 经典蓝"
            },
        ),
        (BadgeTheme::MacOsPill, "1.3:1 彩色胶囊 · 全圆角"),
        (
            BadgeTheme::Win8Classic,
            if system_supported {
                "直角系统材质 · 经典内边框"
            } else {
                "直角纯色卡片 · 经典内边框"
            },
        ),
    ]
    .into_iter()
    .map(|(preset, desc)| {
        let selected = computed(move || cfg_sig.with(|c| c.theme == preset));
        let thumb = match preset {
            BadgeTheme::FluentCapsule if system_supported => view()
                .w(px(34.0))
                .h(px(26.0))
                .rounded(px(6.0))
                .items_center()
                .justify_center()
                .app_class(cls("bg-popover text-foreground border border-input shadow-xs"))
                .child(
                    text("中")
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD),
                ),
            BadgeTheme::FluentCapsule => view()
                .w(px(34.0))
                .h(px(26.0))
                .rounded(px(6.0))
                .bg(rgb_col([0, 120, 212]))
                .border_1()
                .border_color(rgba_col([255, 255, 255], 0.22))
                .items_center()
                .justify_center()
                .app_class(cls("shadow-xs"))
                .child(
                    text("中")
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb_col([255, 255, 255])),
                ),
            BadgeTheme::MacOsPill => view()
                .w(px(36.0))
                .h(px(26.0))
                .rounded_full()
                .bg(rgb_col([0, 122, 255]))
                .items_center()
                .justify_center()
                .app_class(cls("shadow-xs"))
                .child(
                    text("中")
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb_col([255, 255, 255])),
                ),
            BadgeTheme::Win8Classic if system_supported => view()
                .relative()
                .w(px(26.0))
                .h(px(26.0))
                .items_center()
                .justify_center()
                .app_class(cls("bg-popover text-foreground border border-foreground/25"))
                .child(
                    view()
                        .absolute()
                        .inset(px(2.5))
                        .border_1()
                        .pointer_events(PointerEvents::None)
                        .app_class(cls("border-foreground/20")),
                )
                .child(
                    text("中")
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD),
                ),
            BadgeTheme::Win8Classic => view()
                .relative()
                .w(px(26.0))
                .h(px(26.0))
                .bg(rgb_col([0, 120, 212]))
                .border_1()
                .border_color(rgba_col([255, 255, 255], 0.28))
                .items_center()
                .justify_center()
                .child(
                    view()
                        .absolute()
                        .inset(px(2.5))
                        .border_1()
                        .border_color(rgba_col([255, 255, 255], 0.36))
                        .pointer_events(PointerEvents::None),
                )
                .child(
                    text("中")
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb_col([255, 255, 255])),
                ),
        };

        // De-nested standalone preset card floating directly on Mica (no outer wrapper card).
        view()
            .flex_1()
            .min_w_0()
            .flex_col()
            .justify_start()
            .p_3()
            .rounded_lg()
            .cursor_pointer()
            .app_class(move || {
                if selected.get() {
                    cls("border border-primary ring-1 ring-inset ring-primary bg-primary/8 \
                         outline-none focus-visible:ring-2 focus-visible:ring-ring transition-colors")
                } else {
                    cls("border border-border bg-card hover:bg-popover/90 outline-none \
                         focus-visible:ring-2 focus-visible:ring-ring transition-colors")
                }
            })
            .on_press(move || {
                store.commit(|c| {
                    c.apply_theme_preset(preset);
                    if !system_supported {
                        c.backdrop = BackdropMaterial::Solid;
                    }
                });
            })
            .child(
                view()
                    .w_full()
                    .h(px(58.0))
                    .rounded_md()
                    .mb_2p5()
                    .items_center()
                    .justify_center()
                    .app_class(cls("bg-sidebar-accent"))
                    .child(thumb),
            )
            .child(
                text(preset.label())
                    .font_weight(FontWeight::SEMIBOLD)
                    .app_class(cls("text-sm leading-snug text-foreground")),
            )
            .child(
                text(desc).app_class(cls("text-xs leading-snug text-muted-foreground mt-0.5")),
            )
            .into_element()
    })
    .collect();

    let preset_gallery = view()
        .flex_row()
        .items_stretch()
        .gap_2p5()
        .children(preset_cards);

    let material_card = segmented_setting_card(
        svg_icon(ICON_LAYERS_SVG, 20.0, "text-muted-foreground shrink-0"),
        "背景材质",
        move || {
            let eff = cfg_sig.with(|c| c.effective_backdrop());
            let msg = match (eff, backdrop_support) {
                (BackdropMaterial::System, SystemBackdropSupport::MicaAlt) => {
                    "Win11 原生 Mica Alt 材质，自动跟随系统深浅色"
                }
                (BackdropMaterial::System, SystemBackdropSupport::MicaOnly) => {
                    "Win11 原生 Mica 材质（当前系统版本不支持 Mica Alt），跟随系统深浅色"
                }
                (_, SystemBackdropSupport::Unsupported) => {
                    "纯色卡片，支持任意圆角、透明度与柔和投影（系统材质仅支持 Win11）"
                }
                (BackdropMaterial::Solid, _) => "纯色卡片，支持任意圆角、透明度与柔和投影",
            };
            (msg, SubtitleTone::Normal)
        },
        vec![
            SegmentedOption::with_disabled(
                BackdropMaterial::System,
                if system_supported {
                    "系统材质"
                } else {
                    "系统材质 (仅Win11)"
                },
                !system_supported,
            ),
            SegmentedOption::new(BackdropMaterial::Solid, "纯色卡片"),
        ],
        move || cfg_sig.with(|c| c.effective_backdrop()),
        move |mat| {
            store.commit(|c| c.backdrop = mat);
        },
    );

    fluent_section(
        "视觉预设与背景材质",
        None,
        None,
        view()
            .flex_col()
            .gap_2p5()
            .child(preset_gallery)
            .child(material_card)
            .into_element(),
    )
}

fn build_geometry_section(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let system_supported = system_backdrop_support().is_supported();
    let is_sys = computed(move || cfg_sig.with(|c| c.effective_backdrop().is_system_material()));

    let ratio_chips = view()
        .flex_row()
        .gap_1p5()
        .children(
            [("1:1", 1.0), ("1.3:1", 1.3), ("1.5:1", 1.5), ("1.8:1", 1.8)]
                .into_iter()
                .map(|(lbl, val)| {
                    quick_f32_chip(
                        lbl,
                        val,
                        store,
                        |c| c.aspect_ratio,
                        |c, v| c.aspect_ratio = v,
                    )
                }),
        )
        .into_element();

    let radius_chips = view()
        .flex_row()
        .gap_1p5()
        .children([("0%", 0.0), ("58%", 0.58), ("100%", 1.0)].into_iter().map(
            |(lbl, val)| {
                quick_f32_chip(
                    lbl,
                    val,
                    store,
                    |c| c.corner_radius,
                    |c, v| c.corner_radius = v,
                )
            },
        ))
        .into_element();

    let material_tail = dynamic(move || {
        if is_sys.get() {
            switch_setting_card(
                None,
                "文字自动适配深浅色",
                Some("系统材质下自动选择高对比度文字颜色，关闭后固定使用下方文字配色"),
                move || cfg_sig.with(|c| c.auto_text_color),
                move |v| {
                    store.commit(|c| c.auto_text_color = v);
                },
            )
        } else {
            slider_setting_card(
                "不透明度",
                Some("控制纯色卡片的整体透明度"),
                |v| format!("{}%", v.round() as i32),
                move || (cfg_sig.with(|c| c.opacity) * 100.0).round() as f64,
                40.0,
                100.0,
                1.0,
                move |v| store.preview(|c| c.opacity = (v as f32) / 100.0),
                move |v| {
                    store.commit(|c| c.opacity = (v as f32) / 100.0);
                },
                None,
            )
        }
    })
    .into_element();

    fluent_section(
        "字体与尺寸",
        None,
        None,
        fluent_stack(vec![
            build_font_picker_card(store),
            slider_setting_card(
                "文字大小",
                None,
                |v| format_px(v as f32),
                move || cfg_sig.with(|c| c.font_size) as f64,
                8.0,
                28.0,
                0.5,
                move |v| store.preview(|c| c.font_size = v as f32),
                move |v| {
                    store.commit(|c| c.font_size = v as f32);
                },
                None,
            ),
            slider_setting_card(
                "外框高度",
                None,
                |v| format_px(v as f32),
                move || cfg_sig.with(|c| c.badge_height) as f64,
                18.0,
                56.0,
                1.0,
                move |v| store.preview(|c| c.badge_height = v as f32),
                move |v| {
                    store.commit(|c| c.badge_height = v as f32);
                },
                None,
            ),
            slider_setting_card(
                "宽高比",
                None,
                |v| format_ratio((v as f32) / 100.0),
                move || (cfg_sig.with(|c| c.aspect_ratio) * 100.0).round() as f64,
                75.0,
                220.0,
                5.0,
                move |v| store.preview(|c| c.aspect_ratio = (v as f32) / 100.0),
                move |v| {
                    store.commit(|c| c.aspect_ratio = (v as f32) / 100.0);
                },
                Some(ratio_chips),
            ),
            slider_setting_card(
                "圆角",
                Some(if system_supported {
                    "系统材质下 0% 为 Win8 直角，大于 5% 启用 Windows 原生小圆角"
                } else {
                    "控制浮窗圆角弧度，0% 为直角，100% 为胶囊圆角"
                }),
                |v| format!("{}%", v.round() as i32),
                move || (cfg_sig.with(|c| c.corner_radius) * 100.0).round() as f64,
                0.0,
                100.0,
                2.0,
                move |v| store.preview(|c| c.corner_radius = (v as f32) / 100.0),
                move |v| {
                    store.commit(|c| c.corner_radius = (v as f32) / 100.0);
                },
                Some(radius_chips),
            ),
            switch_setting_card(
                None,
                "内边框",
                Some("在浮窗内侧绘制经典 Win8 风格内嵌细边框"),
                move || cfg_sig.with(|c| c.inner_border),
                move |v| {
                    store.commit(|c| c.inner_border = v);
                },
            ),
            material_tail,
        ]),
    )
}

fn quick_f32_chip(
    label: &'static str,
    target: f32,
    store: ConfigStore,
    get: fn(&AppConfig) -> f32,
    set: fn(&mut AppConfig, f32),
) -> AnyElement {
    let cfg_sig = store.cfg;
    fluent_chip(
        label,
        move || (cfg_sig.with(get) - target).abs() < 0.03,
        move || {
            store.commit(|c| set(c, target));
        },
    )
}
