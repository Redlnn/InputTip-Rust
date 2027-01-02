use super::ColorSlot;
use super::font_picker::css_font_family_value;
use crate::widgets::{
    CAPS_ARROW_SVG, FLUENT_INPUT_BASE, RADIUS_SUBCARD, cls, fluent_card, fluent_section, rgb_col,
    rgba_col,
};
use ime_cue::config::{AppConfig, BadgeAnchor, BadgeVisualStyle, compute_badge_card_size};
use nsh_core::{element::ImageSrc, prelude::*};

#[derive(Debug, Clone, Copy)]
pub(crate) struct PreviewStateSpec {
    pub(crate) glyph: &'static str,
    pub(crate) is_caps_arrow: bool,
    pub(crate) rgb: [u8; 3],
}

const PREVIEW_STATES: [(&str, &str, bool, ColorSlot); 7] = [
    ("中", "中文", false, ColorSlot::Cn),
    ("a", "组合英文", false, ColorSlot::En),
    ("A", "组合大写", false, ColorSlot::Caps),
    ("EN", "纯英文", false, ColorSlot::En),
    ("⇪", "纯英大写", true, ColorSlot::Caps),
    ("あ", "日文", false, ColorSlot::Jp),
    ("가", "韩文", false, ColorSlot::Kr),
];

pub(crate) fn preview_state_title(idx: usize) -> &'static str {
    PREVIEW_STATES[idx.min(PREVIEW_STATES.len() - 1)].1
}

pub(crate) fn preview_state_info(idx: usize, cfg: &AppConfig) -> PreviewStateSpec {
    let (glyph, _title, is_caps_arrow, slot) = PREVIEW_STATES[idx.min(PREVIEW_STATES.len() - 1)];
    PreviewStateSpec {
        glyph,
        is_caps_arrow,
        rgb: slot.get(cfg),
    }
}

fn compute_badge_dims(idx: usize, cfg: &AppConfig) -> (f32, f32, f32) {
    let (glyph, _, is_caps_arrow, _) = PREVIEW_STATES[idx.min(PREVIEW_STATES.len() - 1)];
    let (w, h, font_sz) = compute_badge_card_size(
        glyph,
        is_caps_arrow,
        cfg.badge_height,
        cfg.font_size,
        cfg.aspect_ratio,
        1.0,
    );
    (w as f32, h as f32, font_sz)
}

pub(crate) fn build_live_preview_card(
    cfg_sig: Signal<AppConfig>,
    preview_idx: Signal<usize>,
    preview_text: Signal<String>,
) -> AnyElement {
    let stage_size = signal(Size::<Points>::new(px(520.0), px(136.0)));
    let input_box = signal(Bounds::<Points>::new(
        Point::new(px(20.0), px(48.0)),
        Size::new(px(480.0), px(36.0)),
    ));
    let caret_local = signal(Bounds::<Points>::new(
        Point::new(px(164.0), px(8.0)),
        Size::new(px(2.0), px(20.0)),
    ));
    let preview_input_class = SharedString::from(format!("{FLUENT_INPUT_BASE} h-9 px-3 text-[13px]"));

    let badge_pos = computed(move || {
        let idx = preview_idx.get();
        let (badge_w, badge_h, anchor, ox, oy) = cfg_sig.with(|cfg| {
            let (bw, bh, _) = compute_badge_dims(idx, cfg);
            (bw, bh, cfg.anchor, cfg.offset_x as f32, cfg.offset_y as f32)
        });
        let stage = stage_size.get();
        let ib = input_box.get();
        let cl = caret_local.get();

        let caret_left = ib.origin.x.0 + cl.origin.x.0;
        let caret_right = caret_left + cl.size.width.0.max(1.5);
        let caret_top = ib.origin.y.0 + cl.origin.y.0;
        let caret_bottom = caret_top + cl.size.height.0.max(18.0);

        let (raw_x, raw_y) = match anchor {
            BadgeAnchor::BottomRight => (caret_right + ox, caret_bottom + oy),
            BadgeAnchor::TopRight => (caret_right + ox, caret_top - badge_h - oy),
            BadgeAnchor::BottomLeft => (caret_left - badge_w - ox, caret_bottom + oy),
            BadgeAnchor::TopLeft => (caret_left - badge_w - ox, caret_top - badge_h - oy),
        };
        let max_x = (stage.width.0 - badge_w - 8.0).max(8.0);
        let max_y = (stage.height.0 - badge_h - 8.0).max(8.0);
        (raw_x.clamp(8.0, max_x), raw_y.clamp(8.0, max_y))
    });

    let state_chips: Vec<AnyElement> = PREVIEW_STATES
        .iter()
        .enumerate()
        .map(|(idx, &(glyph, title, is_caps_arrow, _))| {
            let selected = computed(move || preview_idx.get() == idx);
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(26.0))
                .px_2p5()
                .rounded_sm()
                .cursor_pointer()
                .app_class(move || {
                    if selected.get() {
                        cls("border border-primary bg-primary text-primary-foreground font-medium \
                             outline-none focus-visible:ring-2 focus-visible:ring-ring transition-colors")
                    } else {
                        cls("border border-input bg-secondary text-muted-foreground \
                             hover:bg-popover/95 hover:text-foreground outline-none \
                             focus-visible:ring-2 focus-visible:ring-ring transition-colors")
                    }
                })
                .on_press(move || preview_idx.set(idx))
                .child(if is_caps_arrow {
                    svg(ImageSrc::svg_markup(CAPS_ARROW_SVG))
                        .size(px(11.0))
                        .into_element()
                } else {
                    text(glyph)
                        .font_weight(FontWeight::SEMIBOLD)
                        .app_class(cls("text-xs"))
                        .into_element()
                })
                .child(text(title).app_class(cls("text-xs")))
                .into_element()
        })
        .collect();

    let stage = view()
        .w_full()
        .h(px(136.0))
        .rounded(px(RADIUS_SUBCARD))
        .relative()
        .px_5()
        .items_center()
        .justify_center()
        .app_class(cls("border border-border bg-muted overflow-hidden"))
        .on_layout(move |b: &Bounds<Points>| stage_size.set(b.size))
        .child(
            view()
                .w_full()
                .on_layout(move |b: &Bounds<Points>| input_box.set(*b))
                .child(
                    nsh_core::element::input()
                        .app_class(Some(preview_input_class))
                        .value(move || preview_text.get())
                        .placeholder("在这里输入文字或点击移动光标...")
                        .on_change(move |val: &str| preview_text.set(val.to_string()))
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
                .child(build_live_badge_preview(cfg_sig, preview_idx)),
        );

    fluent_section(
        "交互预览",
        Some("在下方真实输入框内点击、输入或按方向键移动光标，浮窗将常驻并实时跟随；点击下方状态标签切换语言样式。"),
        None,
        fluent_card(
            "p-4",
            view()
                .flex_col()
                .gap_3()
                .child(stage)
                .child(view().flex_row().flex_wrap().gap_1p5().children(state_chips))
                .into_element(),
        ),
    )
}

#[derive(Clone, PartialEq)]
struct BadgePreviewMetrics {
    glyph: &'static str,
    is_caps_arrow: bool,
    card_w: f32,
    card_h: f32,
    radius: f32,
    font_family: SharedString,
    font_sz: f32,
    bg_color: AdaptiveColor,
    fg_color: AdaptiveColor,
    border_col: AdaptiveColor,
    inner_border: bool,
    inner_inset: f32,
    inner_border_col: AdaptiveColor,
    inner_radius: f32,
    bold: bool,
}

/// Renders a live badge preview derived from the exact shared `BadgeVisualStyle` used by
/// the daemon overlay renderer.
pub(crate) fn build_live_badge_preview(
    cfg_sig: Signal<AppConfig>,
    preview_idx: Signal<usize>,
) -> AnyElement {
    let badge_metrics = computed(move || {
        let idx = preview_idx.get();
        let is_dark = dark();
        cfg_sig.with(|cfg| {
            let spec = preview_state_info(idx, cfg);
            let style = BadgeVisualStyle::compute(
                spec.glyph,
                spec.is_caps_arrow,
                spec.rgb,
                cfg,
                cfg.effective_backdrop().is_system_material(),
                is_dark,
                1.0,
            );
            BadgePreviewMetrics {
                glyph: spec.glyph,
                is_caps_arrow: spec.is_caps_arrow,
                card_w: style.card_w as f32,
                card_h: style.card_h as f32,
                radius: style.outer_radius,
                font_family: css_font_family_value(&cfg.font_family),
                font_sz: style.font_size,
                bg_color: rgba_col(style.preview_bg_rgb, style.preview_bg_alpha),
                fg_color: rgb_col(style.effective_fg),
                border_col: rgba_col(style.outer_border_rgb, style.outer_border_alpha),
                inner_border: style.inner_border,
                inner_inset: style.inner_inset,
                inner_border_col: rgba_col(style.inner_border_rgb, style.inner_border_alpha),
                inner_radius: style.inner_radius,
                bold: style.bold,
            }
        })
    });

    let is_caps_arrow = computed(move || badge_metrics.with(|m| m.is_caps_arrow));
    let has_inner_border = computed(move || badge_metrics.with(|m| m.inner_border));

    view()
        .relative()
        .items_center()
        .justify_center()
        .border_1()
        .app_class(cls("shadow-sm"))
        .w(move || px(badge_metrics.with(|m| m.card_w)))
        .h(move || px(badge_metrics.with(|m| m.card_h)))
        .rounded(move || px(badge_metrics.with(|m| m.radius)))
        .bg(move || badge_metrics.with(|m| m.bg_color))
        .border_color(move || badge_metrics.with(|m| m.border_col))
        .child(dynamic(move || {
            has_inner_border.get().then(|| {
                view()
                    .absolute()
                    .inset(move || px(badge_metrics.with(|m| m.inner_inset)))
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
                    .font_family(move || badge_metrics.with(|m| m.font_family.clone()))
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
