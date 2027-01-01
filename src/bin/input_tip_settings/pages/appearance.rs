use crate::widgets::{
    CAPS_ARROW_SVG, ConfigStore, cls, format_hex, format_px, format_ratio, hsla_to_rgb, rgb_col,
    rgb_to_hsla, rgba_col, slider_setting_row, switch_setting_row,
};
use input_tip::config::{
    AppConfig, BackdropMaterial, BadgeAnchor, BadgeTheme, compute_badge_card_size,
};
use nsh_base::{ColorChannel, ColorFormat, ColorPickerEvent, ColorSpace};
use nsh_core::{element::ImageSrc, prelude::*};
use nsh_shadcn::{self as ui, IconName};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorSlot {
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

    fn get(self, cfg: &AppConfig) -> [u8; 3] {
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
    [0, 122, 255],   // macOS Blue
    [0, 120, 212],   // Fluent Azure
    [58, 58, 60],    // macOS Charcoal
    [42, 46, 54],    // Fluent Slate
    [52, 199, 89],   // macOS Green
    [16, 137, 62],   // Emerald
    [175, 82, 222],  // macOS Purple
    [122, 56, 178],  // Royal Violet
    [255, 149, 0],   // macOS Orange
    [255, 59, 48],   // macOS Red
    [255, 255, 255], // Pure White
    [24, 28, 36],    // Deep Ink
];

#[derive(Debug, Clone, Copy)]
pub(crate) struct PreviewStateSpec {
    pub(crate) glyph: &'static str,
    pub(crate) title: &'static str,
    pub(crate) is_caps_arrow: bool,
    pub(crate) rgb: [u8; 3],
}

const PREVIEW_STATE_COUNT: usize = 7;

pub(crate) fn preview_state_info(idx: usize, cfg: &AppConfig) -> PreviewStateSpec {
    match idx {
        0 => PreviewStateSpec {
            glyph: "中",
            title: "中文",
            is_caps_arrow: false,
            rgb: cfg.color_cn,
        },
        1 => PreviewStateSpec {
            glyph: "a",
            title: "组合英文",
            is_caps_arrow: false,
            rgb: cfg.color_en,
        },
        2 => PreviewStateSpec {
            glyph: "A",
            title: "组合大写",
            is_caps_arrow: false,
            rgb: cfg.color_caps,
        },
        3 => PreviewStateSpec {
            glyph: "EN",
            title: "纯英文",
            is_caps_arrow: false,
            rgb: cfg.color_en,
        },
        4 => PreviewStateSpec {
            glyph: "⇪",
            title: "纯英大写",
            is_caps_arrow: true,
            rgb: cfg.color_caps,
        },
        5 => PreviewStateSpec {
            glyph: "あ",
            title: "日文",
            is_caps_arrow: false,
            rgb: cfg.color_jp,
        },
        _ => PreviewStateSpec {
            glyph: "가",
            title: "韩文",
            is_caps_arrow: false,
            rgb: cfg.color_kr,
        },
    }
}

/// Computes visual dimensions `(card_w, card_h, font_sz)` via the shared config formula.
fn compute_badge_dims(idx: usize, cfg: &AppConfig) -> (f32, f32, f32) {
    let spec = preview_state_info(idx, cfg);
    let (w, h, font_sz) = compute_badge_card_size(
        spec.glyph,
        spec.is_caps_arrow,
        cfg.badge_height,
        cfg.font_size,
        cfg.aspect_ratio,
        1.0,
    );
    (w as f32, h as f32, font_sz)
}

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

pub(crate) fn build_live_preview_card(
    cfg_sig: Signal<AppConfig>,
    preview_idx: Signal<usize>,
    preview_text: Signal<String>,
    is_dark_sig: Signal<bool>,
) -> AnyElement {
    let stage_size = signal(Size::<Points>::new(px(520.0), px(152.0)));
    let input_box = signal(Bounds::<Points>::new(
        Point::new(px(20.0), px(56.0)),
        Size::new(px(480.0), px(38.0)),
    ));
    let caret_local = signal(Bounds::<Points>::new(
        Point::new(px(164.0), px(9.0)),
        Size::new(px(2.0), px(20.0)),
    ));
    let preview_input_class = SharedString::from(format!(
        "{} bg-background text-foreground h-10 px-3.5 text-sm",
        ui::input_classes()
    ));

    let badge_pos = computed(move || {
        let cfg = cfg_sig.get();
        let idx = preview_idx.get();
        let (badge_w, badge_h, _) = compute_badge_dims(idx, &cfg);
        let stage = stage_size.get();
        let ib = input_box.get();
        let cl = caret_local.get();

        let caret_left = ib.origin.x.0 + cl.origin.x.0;
        let caret_right = caret_left + cl.size.width.0.max(1.5);
        let caret_top = ib.origin.y.0 + cl.origin.y.0;
        let caret_bottom = caret_top + cl.size.height.0.max(18.0);

        let ox = cfg.offset_x as f32;
        let oy = cfg.offset_y as f32;

        let (raw_x, raw_y) = match cfg.anchor {
            BadgeAnchor::BottomRight => (caret_right + ox, caret_bottom + oy),
            BadgeAnchor::TopRight => (caret_right + ox, caret_top - badge_h - oy),
            BadgeAnchor::BottomLeft => (caret_left - badge_w - ox, caret_bottom + oy),
            BadgeAnchor::TopLeft => (caret_left - badge_w - ox, caret_top - badge_h - oy),
        };

        let max_x = (stage.width.0 - badge_w - 8.0).max(8.0);
        let max_y = (stage.height.0 - badge_h - 8.0).max(8.0);
        (raw_x.clamp(8.0, max_x), raw_y.clamp(8.0, max_y))
    });

    let state_pills: Vec<AnyElement> = (0..PREVIEW_STATE_COUNT)
        .map(|idx| {
            let selected = computed(move || preview_idx.get() == idx);
            let spec_static = preview_state_info(idx, &AppConfig::default());
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_2p5()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .app_class(move || {
                    if selected.get() {
                        cls("bg-primary text-primary-foreground shadow-xs")
                    } else {
                        cls("border border-border bg-card text-foreground hover:bg-accent")
                    }
                })
                .on_press(move || preview_idx.set(idx))
                .child(if spec_static.is_caps_arrow {
                    svg(ImageSrc::svg_markup(CAPS_ARROW_SVG))
                        .size(px(12.0))
                        .into_element()
                } else {
                    text(spec_static.glyph)
                        .font_weight(FontWeight::SEMIBOLD)
                        .app_class(cls("text-xs"))
                        .into_element()
                })
                .child(
                    text(spec_static.title).app_class(move || {
                        if selected.get() {
                            cls("text-xs text-primary-foreground/90")
                        } else {
                            cls("text-xs text-muted-foreground")
                        }
                    }),
                )
                .into_element()
        })
        .collect();

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .child(ui::card_title("交互预览"))
                .child(ui::card_description(
                    "在下方真实输入框内点击、输入或按方向键移动光标，浮窗将常驻并实时跟随；点击下方状态标签切换语言样式。",
                )),
        )
        .child(
            ui::card_content().child(
                view()
                    .flex_col()
                    .gap_3()
                    .child(
                        view()
                            .w_full()
                            .h(px(152.0))
                            .rounded_lg()
                            .relative()
                            .px_5()
                            .items_center()
                            .justify_center()
                            .app_class(cls("border border-border overflow-hidden"))
                            .bg(move || {
                                if is_dark_sig.get() {
                                    rgb_col([24, 26, 33])
                                } else {
                                    rgb_col([244, 246, 250])
                                }
                            })
                            .on_layout(move |b: &Bounds<Points>| {
                                stage_size.set(b.size);
                            })
                            .child(
                                view()
                                    .w_full()
                                    .on_layout(move |b: &Bounds<Points>| {
                                        input_box.set(*b);
                                    })
                                    .child(
                                        nsh_core::element::input()
                                            .app_class(Some(preview_input_class))
                                            .value(move || preview_text.get())
                                            .placeholder("在这里输入文字或点击移动光标...")
                                            .on_change(move |val: &str| {
                                                preview_text.set(val.to_string());
                                            })
                                            .on_caret_move(move |e: &CaretEvent| {
                                                if e.bounds.size.height.0 > 0.5 {
                                                    caret_local.set(e.bounds);
                                                }
                                            }),
                                    ),
                            )
                            .child(
                                view()
                                    .absolute()
                                    .pointer_events(PointerEvents::None)
                                    .left(move || px(badge_pos.with(|p| p.0)))
                                    .top(move || px(badge_pos.with(|p| p.1)))
                                    .child(build_live_badge_preview(
                                        cfg_sig,
                                        preview_idx,
                                        is_dark_sig,
                                    )),
                            ),
                    )
                    .child(view().flex_row().flex_wrap().gap_1p5().children(state_pills)),
            ),
        )
        .into_element()
}

#[derive(Clone, PartialEq)]
struct BadgePreviewMetrics {
    glyph: &'static str,
    is_caps_arrow: bool,
    card_w: f32,
    card_h: f32,
    radius: f32,
    font_sz: f32,
    bg_color: AdaptiveColor,
    fg_color: AdaptiveColor,
    border_col: AdaptiveColor,
    inner_border: bool,
    inner_border_col: AdaptiveColor,
    inner_radius: f32,
    bold: bool,
}

pub(crate) fn build_live_badge_preview(
    cfg_sig: Signal<AppConfig>,
    preview_idx: Signal<usize>,
    is_dark_sig: Signal<bool>,
) -> AnyElement {
    let badge_metrics = computed(move || {
        let cfg = cfg_sig.get();
        let idx = preview_idx.get();
        let is_dark = is_dark_sig.get();
        let spec = preview_state_info(idx, &cfg);
        let bg_rgb = spec.rgb;
        let (card_w, card_h, font_sz) = compute_badge_dims(idx, &cfg);

        let is_sys = cfg.backdrop.is_system_material();
        let radius = if is_sys {
            if cfg.corner_radius > 0.05 { 4.0 } else { 0.0 }
        } else {
            (card_h * 0.5 * cfg.corner_radius).min(card_w.min(card_h) * 0.5)
        };

        let bg_color = if is_sys {
            let base = if is_dark {
                [38, 41, 49]
            } else {
                [244, 246, 250]
            };
            let t = cfg.material_tint.clamp(0.0, 0.65);
            let mix = |a: u8, b: u8| ((a as f32) * (1.0 - t) + (b as f32) * t).round() as u8;
            rgba_col(
                [
                    mix(base[0], bg_rgb[0]),
                    mix(base[1], bg_rgb[1]),
                    mix(base[2], bg_rgb[2]),
                ],
                0.88,
            )
        } else {
            rgba_col(bg_rgb, cfg.opacity)
        };

        let fg_rgb = if is_sys && cfg.auto_text_color && cfg.material_tint < 0.45 {
            if is_dark {
                [246, 248, 252]
            } else {
                [24, 28, 36]
            }
        } else {
            cfg.color_text
        };

        let border_col = if is_sys {
            if is_dark {
                rgba_col([255, 255, 255], 0.16)
            } else {
                rgba_col([0, 0, 0], 0.14)
            }
        } else if cfg.theme == BadgeTheme::MacOsPill {
            rgba_col([255, 255, 255], 0.10)
        } else {
            rgba_col([255, 255, 255], 0.24)
        };

        let inner_border_col = if is_sys {
            if is_dark {
                rgba_col([255, 255, 255], 0.28)
            } else {
                rgba_col([0, 0, 0], 0.24)
            }
        } else {
            let lum = 0.299 * (bg_rgb[0] as f32 / 255.0)
                + 0.587 * (bg_rgb[1] as f32 / 255.0)
                + 0.114 * (bg_rgb[2] as f32 / 255.0);
            if lum > 0.72 {
                rgba_col([0, 0, 0], 0.30)
            } else {
                rgba_col([255, 255, 255], 0.36)
            }
        };

        let inner_radius = if radius <= 0.5 {
            0.0
        } else {
            (radius - 2.5).max(1.0)
        };

        let bold = matches!(cfg.theme, BadgeTheme::Win8Classic | BadgeTheme::MacOsPill);
        BadgePreviewMetrics {
            glyph: spec.glyph,
            is_caps_arrow: spec.is_caps_arrow,
            card_w,
            card_h,
            radius,
            font_sz,
            bg_color,
            fg_color: rgb_col(fg_rgb),
            border_col,
            inner_border: cfg.inner_border,
            inner_border_col,
            inner_radius,
            bold,
        }
    });

    // Borrowed `.with(...)` reads avoid cloning BadgePreviewMetrics 11x per tick
    let is_caps_arrow = computed(move || badge_metrics.with(|m| m.is_caps_arrow));
    let has_inner_border = computed(move || badge_metrics.with(|m| m.inner_border));

    view()
        .relative()
        .items_center()
        .justify_center()
        .border_1()
        .app_class(cls("shadow-md"))
        .w(move || px(badge_metrics.with(|m| m.card_w)))
        .h(move || px(badge_metrics.with(|m| m.card_h)))
        .rounded(move || px(badge_metrics.with(|m| m.radius)))
        .bg(move || badge_metrics.with(|m| m.bg_color))
        .border_color(move || badge_metrics.with(|m| m.border_col))
        .child(dynamic(move || {
            has_inner_border.get().then(|| {
                view()
                    .absolute()
                    .inset(px(2.5))
                    .border_1()
                    .pointer_events(PointerEvents::None)
                    .rounded(move || px(badge_metrics.with(|m| m.inner_radius)))
                    .border_color(move || badge_metrics.with(|m| m.inner_border_col))
                    .into_element()
            })
        }))
        .child(dynamic(move || {
            if is_caps_arrow.get() {
                svg(ImageSrc::svg_markup(CAPS_ARROW_SVG))
                    .size(move || {
                        badge_metrics.with(|m| px((m.font_sz * 0.96).min(m.card_h * 0.62)))
                    })
                    .text_color(move || badge_metrics.with(|m| m.fg_color))
                    .into_element()
            } else {
                text(move || badge_metrics.with(|m| m.glyph))
                    .text_size(move || px(badge_metrics.with(|m| m.font_sz)))
                    .text_color(move || badge_metrics.with(|m| m.fg_color))
                    .font_weight(FontWeight::SEMIBOLD)
                    .style_when(
                        move || badge_metrics.with(|m| m.bold),
                        |s| s.font_weight(FontWeight::BOLD),
                    )
                    .into_element()
            }
        }))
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
        let (thumb_w, thumb_h, thumb_r, thumb_bg, thumb_fg, thumb_border, has_inner) =
            match preset {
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
            .w(px(thumb_w))
            .h(px(thumb_h))
            .rounded(px(thumb_r))
            .bg(thumb_bg)
            .border_1()
            .border_color(thumb_border)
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
                .text_color(thumb_fg),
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
                    cls("border-2 border-primary bg-primary/5")
                } else {
                    cls("border border-border bg-card hover:bg-accent/50")
                }
            })
            .on_press(move || {
                store.commit(|c| c.apply_theme_preset(preset));
            })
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
        (
            BackdropMaterial::Solid,
            "纯色卡片，支持任意圆角与柔和投影",
        ),
    ]
    .into_iter()
    .map(|(mat, desc)| {
        let selected = computed(move || cfg_sig.with(|c| c.backdrop == mat));
        view()
            .flex_1()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2p5()
            .rounded_lg()
            .cursor_pointer()
            .app_class(move || {
                if selected.get() {
                    cls("border-2 border-primary bg-primary/5")
                } else {
                    cls("border border-border bg-card hover:bg-accent/50")
                }
            })
            .on_press(move || {
                store.commit(|c| c.backdrop = mat);
            })
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        text(mat.label())
                            .font_weight(FontWeight::MEDIUM)
                            .app_class(cls("text-sm text-foreground")),
                    )
                    .child(dynamic(move || {
                        selected.get().then(|| {
                            ui::icon(IconName::Check)
                                .app_class(cls("size-4 text-primary"))
                                .into_element()
                        })
                    })),
            )
            .child(text(desc).app_class(cls("text-xs text-muted-foreground")))
            .into_element()
    })
    .collect();

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .child(ui::card_title("预设与材质"))
                .child(ui::card_description("选择视觉预设快速应用，或自由切换背景材质。")),
        )
        .child(
            ui::card_content().child(
                view()
                    .flex_col()
                    .gap_4()
                    .child(view().flex_row().gap_3().children(preset_cards))
                    .child(ui::separator())
                    .child(
                        view()
                            .flex_col()
                            .gap_2()
                            .child(
                                text("背景材质")
                                    .font_weight(FontWeight::MEDIUM)
                                    .app_class(cls("text-sm text-foreground")),
                            )
                            .child(view().flex_row().gap_3().children(mat_buttons)),
                    ),
            ),
        )
        .into_element()
}

fn build_geometry_card(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
    let is_sys = computed(move || cfg_sig.with(|c| c.backdrop.is_system_material()));

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .child(ui::card_title("尺寸与边框"))
                .child(ui::card_description(
                    "外框尺寸、文字大小与圆角均可独立微调，左侧边栏可实时对照效果。",
                )),
        )
        .child(
            ui::card_content().child(
                view()
                    .flex_col()
                    .gap_4()
                    .child(slider_setting_row(
                        "外框高度",
                        None,
                        move || format_px(cfg_sig.with(|c| c.badge_height)),
                        move || cfg_sig.with(|c| c.badge_height) as f64,
                        18.0,
                        56.0,
                        1.0,
                        move |v| store.preview(|c| c.badge_height = v as f32),
                        move |v| store.commit(|c| c.badge_height = v as f32),
                    ))
                    .child(ui::separator())
                    .child(slider_setting_row(
                        "文字大小",
                        None,
                        move || format_px(cfg_sig.with(|c| c.font_size)),
                        move || cfg_sig.with(|c| c.font_size) as f64,
                        8.0,
                        28.0,
                        0.5,
                        move |v| store.preview(|c| c.font_size = v as f32),
                        move |v| store.commit(|c| c.font_size = v as f32),
                    ))
                    .child(ui::separator())
                    .child(
                        view()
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
                                move |v| {
                                    store.preview(|c| {
                                        c.aspect_ratio = (v as f32) / 100.0;
                                    });
                                },
                                move |v| {
                                    store.commit(|c| {
                                        c.aspect_ratio = (v as f32) / 100.0;
                                    });
                                },
                            ))
                            .child(
                                view()
                                    .flex_row()
                                    .gap_2()
                                    .child(quick_f32_btn(
                                        "1:1",
                                        1.0,
                                        store,
                                        |c| c.aspect_ratio,
                                        |c, v| c.aspect_ratio = v,
                                    ))
                                    .child(quick_f32_btn(
                                        "1.3:1",
                                        1.3,
                                        store,
                                        |c| c.aspect_ratio,
                                        |c, v| c.aspect_ratio = v,
                                    ))
                                    .child(quick_f32_btn(
                                        "1.5:1",
                                        1.5,
                                        store,
                                        |c| c.aspect_ratio,
                                        |c, v| c.aspect_ratio = v,
                                    ))
                                    .child(quick_f32_btn(
                                        "1.8:1",
                                        1.8,
                                        store,
                                        |c| c.aspect_ratio,
                                        |c, v| c.aspect_ratio = v,
                                    )),
                            ),
                    )
                    .child(ui::separator())
                    .child(
                        view()
                            .flex_col()
                            .gap_2()
                            .child(slider_setting_row(
                                "圆角",
                                Some("系统材质下 0% 为 Win8 直角，大于 5% 启用 Windows 原生小圆角"),
                                move || {
                                    format!(
                                        "{}%",
                                        (cfg_sig.with(|c| c.corner_radius) * 100.0).round() as i32
                                    )
                                },
                                move || (cfg_sig.with(|c| c.corner_radius) * 100.0).round() as f64,
                                0.0,
                                100.0,
                                2.0,
                                move |v| {
                                    store.preview(|c| {
                                        c.corner_radius = (v as f32) / 100.0;
                                    });
                                },
                                move |v| {
                                    store.commit(|c| {
                                        c.corner_radius = (v as f32) / 100.0;
                                    });
                                },
                            ))
                            .child(
                                view()
                                    .flex_row()
                                    .gap_2()
                                    .child(quick_f32_btn(
                                        "0%",
                                        0.0,
                                        store,
                                        |c| c.corner_radius,
                                        |c, v| c.corner_radius = v,
                                    ))
                                    .child(quick_f32_btn(
                                        "58%",
                                        0.58,
                                        store,
                                        |c| c.corner_radius,
                                        |c, v| c.corner_radius = v,
                                    ))
                                    .child(quick_f32_btn(
                                        "100%",
                                        1.0,
                                        store,
                                        |c| c.corner_radius,
                                        |c, v| c.corner_radius = v,
                                    )),
                            ),
                    )
                    .child(ui::separator())
                    .child(switch_setting_row(
                        "内边框",
                        Some("在浮窗内侧绘制经典 Win8 风格内嵌细边框"),
                        move || cfg_sig.with(|c| c.inner_border),
                        move |v| store.commit(|c| c.inner_border = v),
                    ))
                    .child(ui::separator())
                    .child(dynamic(move || {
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
                                            (cfg_sig.with(|c| c.material_tint) * 100.0).round()
                                                as i32
                                        )
                                    },
                                    move || {
                                        (cfg_sig.with(|c| c.material_tint) * 100.0).round() as f64
                                    },
                                    0.0,
                                    60.0,
                                    1.0,
                                    move |v| {
                                        store.preview(|c| {
                                            c.material_tint = (v as f32) / 100.0;
                                        });
                                    },
                                    move |v| {
                                        store.commit(|c| {
                                            c.material_tint = (v as f32) / 100.0;
                                        });
                                    },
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
                                move || {
                                    format!(
                                        "{}%",
                                        (cfg_sig.with(|c| c.opacity) * 100.0).round() as i32
                                    )
                                },
                                move || (cfg_sig.with(|c| c.opacity) * 100.0).round() as f64,
                                40.0,
                                100.0,
                                1.0,
                                move |v| {
                                    store.preview(|c| {
                                        c.opacity = (v as f32) / 100.0;
                                    });
                                },
                                move |v| {
                                    store.commit(|c| {
                                        c.opacity = (v as f32) / 100.0;
                                    });
                                },
                            )
                        }
                    })),
            ),
        )
        .into_element()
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
            let cur = cfg_sig.with(get);
            if (cur - target).abs() < 0.03 {
                ui::ButtonVariant::Secondary
            } else {
                ui::ButtonVariant::Outline
            }
        })
        .on_press(move || {
            store.commit(|c| set(c, target));
        })
        .into_element()
}

/// Floating popover color picker using NSH's built-in `ui::popover()` + `nsh_base::color_picker()`
/// with per-slot memoization so unrelated slider drags never re-format HEX labels.
pub(crate) fn build_color_palette_card(store: ConfigStore) -> AnyElement {
    let cfg_sig = store.cfg;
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
                .app_class(cls("border border-border bg-card hover:bg-accent/60"))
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
                        .app_class(cls(
                            "size-5 rounded-sm border border-border cursor-pointer",
                        ))
                        .into_element()
                })
                .collect();

            ui::popover()
                .side(Placement::Top)
                .align(Align::Start)
                .trigger(trigger)
                .child(
                    ui::popover_content()
                        .app_class(cls("w-64 p-3"))
                        .child(
                            nsh_base::color_picker()
                                .value(move || Some(rgb_to_hsla(slot_rgb.get())))
                                .on_change(move |e: &ColorPickerEvent| {
                                    if let ColorPickerEvent::Change(hsla, _) = e {
                                        let rgb = hsla_to_rgb(*hsla);
                                        store.preview(|c| slot.set(c, rgb));
                                    }
                                })
                                .on_change_end(move |e: &ColorPickerEvent| {
                                    if let ColorPickerEvent::ChangeEnd(hsla, _) = e {
                                        let rgb = hsla_to_rgb(*hsla);
                                        store.commit(|c| slot.set(c, rgb));
                                    }
                                })
                                .child(
                                    view()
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
                                                                .bg(move || {
                                                                    rgb_col(slot_rgb.get())
                                                                }),
                                                        )
                                                        .child(
                                                            text(slot.label())
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .app_class(cls(
                                                                    "text-xs text-foreground",
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    text(move || format_hex(slot_rgb.get()))
                                                        .app_class(cls(
                                                            "text-xs font-mono text-muted-foreground",
                                                        )),
                                                ),
                                        )
                                        .child(
                                            nsh_base::color_area()
                                                .app_class(cls("w-full h-36 rounded-md"))
                                                .panel_class(cls(
                                                    "rounded-md border border-border",
                                                ))
                                                .thumb_class(cls(
                                                    "size-4 rounded-full border-2 border-white shadow-md",
                                                ))
                                                .fill_thumb(true),
                                        )
                                        .child(
                                            nsh_base::color_slider()
                                                .color_space(ColorSpace::Hsb)
                                                .channel(ColorChannel::Hue)
                                                .app_class(cls("w-full h-5 flex items-center"))
                                                .track_class(cls("h-3 w-full rounded-full"))
                                                .thumb_class(cls(
                                                    "size-4 rounded-full border-2 border-white shadow-md",
                                                ))
                                                .fill_thumb(true),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .flex_wrap()
                                                .gap_1p5()
                                                .children(swatches),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    text("HEX").app_class(cls(
                                                        "text-xs text-muted-foreground shrink-0",
                                                    )),
                                                )
                                                .child(
                                                    nsh_base::color_field()
                                                        .format(ColorFormat::Hex)
                                                        .app_class(cls(
                                                            "h-8 flex-1 rounded-md border border-input \
                                                             bg-transparent px-2.5 text-xs font-mono text-foreground",
                                                        )),
                                                ),
                                        ),
                                ),
                        ),
                )
                .into_element()
        })
        .collect();

    ui::card()
        .app_class(cls("gap-4 py-5"))
        .child(
            ui::card_header()
                .child(ui::card_title("状态配色"))
                .child(ui::card_description(
                    "点击任意状态色块即可弹出浮层取色器，支持色域拖拽、色相条与 HEX 输入。",
                )),
        )
        .child(ui::card_content().child(view().flex_row().flex_wrap().gap_2().children(chips)))
        .into_element()
}
