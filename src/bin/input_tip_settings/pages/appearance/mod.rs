mod color_palette;
mod preview;

#[cfg(test)]
pub(crate) use color_palette::COLOR_SWATCHES;
pub(crate) use color_palette::{ColorSlot, build_color_palette_card};
pub(crate) use preview::{build_live_badge_preview, build_live_preview_card, preview_state_info};

use crate::widgets::{
    ConfigStore, cls, divided_stack, format_px, format_ratio, rgb_col, rgba_col, section_card,
    selectable_option_card, slider_setting_row, switch_setting_row,
};
use input_tip::config::{AppConfig, BackdropMaterial, BadgeTheme};
use nsh_core::prelude::*;
use nsh_shadcn::{self as ui, IconName};

pub(crate) fn build_appearance_page(
    store: ConfigStore,
    preview_idx: Signal<usize>,
    preview_text: Signal<String>,
    is_dark_sig: Signal<bool>,
) -> AnyElement {
    view()
        .flex_col()
        .gap_5()
        .child(build_live_preview_card(
            store.cfg,
            preview_idx,
            preview_text,
            is_dark_sig,
        ))
        .child(build_presets_and_material_card(store))
        .child(build_geometry_card(store))
        .child(build_color_palette_card(store))
        .into_element()
}

fn build_presets_and_material_card(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let preset_cards: Vec<AnyElement> = [
        (BadgeTheme::FluentCapsule, "圆角系统材质 · 自适应深浅"),
        (BadgeTheme::MacOsPill, "1.3:1 彩色胶囊 · 全圆角"),
        (BadgeTheme::Win8Classic, "直角系统材质 · 经典内边框"),
    ]
    .into_iter()
    .map(|(preset, desc)| {
        let selected = computed(move || cfg_sig.with(|c| c.theme == preset));
        let (tw, th, tr, bg, fg, bdr, has_inner) = match preset {
            BadgeTheme::FluentCapsule => (
                26.0,
                26.0,
                6.0,
                rgba_col([236, 240, 247], 0.92),
                rgb_col([28, 32, 40]),
                rgba_col([0, 0, 0], 0.14),
                false,
            ),
            BadgeTheme::MacOsPill => (
                34.0,
                26.0,
                13.0,
                rgb_col([0, 122, 255]),
                rgb_col([255, 255, 255]),
                rgba_col([255, 255, 255], 0.12),
                false,
            ),
            BadgeTheme::Win8Classic => (
                26.0,
                26.0,
                0.0,
                rgba_col([236, 240, 247], 0.92),
                rgb_col([28, 32, 40]),
                rgba_col([0, 0, 0], 0.18),
                true,
            ),
        };

        let mut thumb = view()
            .relative()
            .w(px(tw))
            .h(px(th))
            .rounded(px(tr))
            .bg(bg)
            .border_1()
            .border_color(bdr)
            .items_center()
            .justify_center()
            .app_class(cls("shadow-sm"));
        if has_inner {
            thumb = thumb.child(
                view()
                    .absolute()
                    .inset(px(2.5))
                    .border_1()
                    .border_color(rgba_col([0, 0, 0], 0.24))
                    .pointer_events(PointerEvents::None),
            );
        }
        thumb = thumb.child(
            text("中")
                .text_size(px(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(fg),
        );

        view()
            .flex_1()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .cursor_pointer()
            .app_class(move || {
                if selected.get() {
                    cls("border-2 border-primary bg-primary/5 outline-none focus-visible:ring-2 focus-visible:ring-ring")
                } else {
                    cls("border border-border bg-card hover:bg-accent/50 outline-none focus-visible:ring-2 focus-visible:ring-ring")
                }
            })
            .on_press(move || store.commit(|c| c.apply_theme_preset(preset)))
            .child(
                view()
                    .w_full()
                    .h(px(48.0))
                    .rounded_md()
                    .items_center()
                    .justify_center()
                    .app_class(cls("bg-muted/60"))
                    .child(thumb),
            )
            .child(
                view()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                text(preset.label())
                                    .font_weight(FontWeight::MEDIUM)
                                    .app_class(cls("text-sm text-foreground")),
                            )
                            .child(dynamic(move || {
                                selected.get().then(|| {
                                    ui::icon(IconName::CircleCheck)
                                        .app_class(cls("size-4 text-primary"))
                                        .into_element()
                                })
                            })),
                    )
                    .child(text(desc).app_class(cls("text-xs text-muted-foreground"))),
            )
            .into_element()
    })
    .collect();

    let mat_buttons: Vec<AnyElement> = [
        (
            BackdropMaterial::System,
            "Win11 原生云母 / Win10 亚克力，自动跟随系统深浅色",
        ),
        (BackdropMaterial::Solid, "纯色卡片，支持任意圆角与柔和投影"),
    ]
    .into_iter()
    .map(|(mat, desc)| {
        let selected = computed(move || cfg_sig.with(|c| c.backdrop == mat));
        selectable_option_card(mat.label(), Some(desc), selected, move || {
            store.commit(|c| c.backdrop = mat);
        })
    })
    .collect();

    section_card(
        "预设与材质",
        Some("选择视觉预设快速应用，或自由切换背景材质。"),
        None,
        divided_stack(
            "gap-4",
            vec![
                view()
                    .flex_row()
                    .gap_3()
                    .children(preset_cards)
                    .into_element(),
                view()
                    .flex_col()
                    .gap_2()
                    .child(
                        text("背景材质")
                            .font_weight(FontWeight::MEDIUM)
                            .app_class(cls("text-sm text-foreground")),
                    )
                    .child(view().flex_row().gap_3().children(mat_buttons))
                    .into_element(),
            ],
        ),
    )
}

fn build_geometry_card(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let is_sys = computed(move || cfg_sig.with(|c| c.backdrop.is_system_material()));

    let ratio_block = view()
        .flex_col()
        .gap_2()
        .child(slider_setting_row(
            "宽高比",
            None,
            move || format_ratio(cfg_sig.with(|c| c.aspect_ratio)),
            move || (cfg_sig.with(|c| c.aspect_ratio) * 100.0).round() as f64,
            75.0,
            220.0,
            5.0,
            move |v| store.preview(|c| c.aspect_ratio = (v as f32) / 100.0),
            move |v| store.commit(|c| c.aspect_ratio = (v as f32) / 100.0),
        ))
        .child(
            view().flex_row().gap_2().children(
                [("1:1", 1.0), ("1.3:1", 1.3), ("1.5:1", 1.5), ("1.8:1", 1.8)]
                    .into_iter()
                    .map(|(lbl, val)| {
                        quick_f32_btn(
                            lbl,
                            val,
                            store,
                            |c| c.aspect_ratio,
                            |c, v| c.aspect_ratio = v,
                        )
                    }),
            ),
        )
        .into_element();

    let radius_block = view()
        .flex_col()
        .gap_2()
        .child(slider_setting_row(
            "圆角",
            Some("系统材质下 0% 为 Win8 直角，大于 5% 启用 Windows 原生小圆角"),
            move || format!("{}%", (cfg_sig.with(|c| c.corner_radius) * 100.0).round() as i32),
            move || (cfg_sig.with(|c| c.corner_radius) * 100.0).round() as f64,
            0.0,
            100.0,
            2.0,
            move |v| store.preview(|c| c.corner_radius = (v as f32) / 100.0),
            move |v| store.commit(|c| c.corner_radius = (v as f32) / 100.0),
        ))
        .child(
            view().flex_row().gap_2().children(
                [("0%", 0.0), ("58%", 0.58), ("100%", 1.0)]
                    .into_iter()
                    .map(|(lbl, val)| {
                        quick_f32_btn(
                            lbl,
                            val,
                            store,
                            |c| c.corner_radius,
                            |c, v| c.corner_radius = v,
                        )
                    }),
            ),
        )
        .into_element();

    let material_tail = dynamic(move || {
        if is_sys.get() {
            view()
                .flex_col()
                .gap_4()
                .child(slider_setting_row(
                    "材质染色",
                    Some("将当前输入法状态颜色以半透明色调混入系统材质表面"),
                    move || {
                        format!(
                            "{}%",
                            (cfg_sig.with(|c| c.material_tint) * 100.0).round() as i32
                        )
                    },
                    move || (cfg_sig.with(|c| c.material_tint) * 100.0).round() as f64,
                    0.0,
                    60.0,
                    1.0,
                    move |v| store.preview(|c| c.material_tint = (v as f32) / 100.0),
                    move |v| store.commit(|c| c.material_tint = (v as f32) / 100.0),
                ))
                .child(switch_setting_row(
                    "文字自动适配深浅色",
                    Some("系统材质下自动选择高对比度文字颜色，关闭后固定使用下方文字配色"),
                    move || cfg_sig.with(|c| c.auto_text_color),
                    move |v| store.commit(|c| c.auto_text_color = v),
                ))
                .into_element()
        } else {
            slider_setting_row(
                "不透明度",
                Some("控制纯色卡片的整体透明度"),
                move || format!("{}%", (cfg_sig.with(|c| c.opacity) * 100.0).round() as i32),
                move || (cfg_sig.with(|c| c.opacity) * 100.0).round() as f64,
                40.0,
                100.0,
                1.0,
                move |v| store.preview(|c| c.opacity = (v as f32) / 100.0),
                move |v| store.commit(|c| c.opacity = (v as f32) / 100.0),
            )
        }
    })
    .into_element();

    section_card(
        "尺寸与边框",
        Some("外框尺寸、文字大小与圆角均可独立微调，左侧边栏可实时对照效果。"),
        None,
        divided_stack(
            "gap-4",
            vec![
                slider_setting_row(
                    "外框高度",
                    None,
                    move || format_px(cfg_sig.with(|c| c.badge_height)),
                    move || cfg_sig.with(|c| c.badge_height) as f64,
                    18.0,
                    56.0,
                    1.0,
                    move |v| store.preview(|c| c.badge_height = v as f32),
                    move |v| store.commit(|c| c.badge_height = v as f32),
                ),
                slider_setting_row(
                    "文字大小",
                    None,
                    move || format_px(cfg_sig.with(|c| c.font_size)),
                    move || cfg_sig.with(|c| c.font_size) as f64,
                    8.0,
                    28.0,
                    0.5,
                    move |v| store.preview(|c| c.font_size = v as f32),
                    move |v| store.commit(|c| c.font_size = v as f32),
                ),
                ratio_block,
                radius_block,
                switch_setting_row(
                    "内边框",
                    Some("在浮窗内侧绘制经典 Win8 风格内嵌细边框"),
                    move || cfg_sig.with(|c| c.inner_border),
                    move |v| store.commit(|c| c.inner_border = v),
                ),
                material_tail,
            ],
        ),
    )
}

fn quick_f32_btn(
    label: &'static str,
    target: f32,
    store: ConfigStore,
    get: fn(&AppConfig) -> f32,
    set: fn(&mut AppConfig, f32),
) -> AnyElement {
    let cfg_sig = store.cfg;
    ui::button(label)
        .xs()
        .variant(move || {
            if (cfg_sig.with(get) - target).abs() < 0.03 {
                ui::ButtonVariant::Secondary
            } else {
                ui::ButtonVariant::Outline
            }
        })
        .on_press(move || store.commit(|c| set(c, target)))
        .into_element()
}
