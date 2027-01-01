use super::{AppConfig, BadgeTheme};

#[inline]
pub fn relative_luminance(rgb: [u8; 3]) -> f32 {
    0.299 * (rgb[0] as f32 / 255.0)
        + 0.587 * (rgb[1] as f32 / 255.0)
        + 0.114 * (rgb[2] as f32 / 255.0)
}

/// Computes shared badge card dimensions `(card_w, card_h, font_size)` for both the live
/// overlay and settings preview. Preserves 1:1 squares for compact ASCII labels like `"EN"`
/// at default sizes while expanding automatically when large font sizes would otherwise clip.
pub fn compute_badge_card_size(
    text: &str,
    is_caps_arrow: bool,
    badge_height: f32,
    font_size_logical: f32,
    aspect_ratio: f32,
    dpi_scale: f32,
) -> (i32, i32, f32) {
    let char_count = if is_caps_arrow {
        1
    } else {
        text.chars().count()
    };
    let card_h = (badge_height.clamp(18.0, 64.0) * dpi_scale)
        .round()
        .max(16.0);
    let font_size = if char_count <= 1 {
        font_size_logical * dpi_scale
    } else {
        font_size_logical * dpi_scale * 0.85
    };
    let desired_w = (card_h * aspect_ratio.clamp(0.75, 2.20)).round().max(16.0);
    let card_w = if char_count <= 1 {
        desired_w as i32
    } else {
        let text_advance: f32 = text
            .chars()
            .map(|c| {
                if c.is_ascii() {
                    font_size * 0.65
                } else {
                    font_size * 1.02
                }
            })
            .sum();
        let min_text_w = (text_advance + (6.0 * dpi_scale).max(font_size * 0.55)).round();
        desired_w.max(min_text_w) as i32
    };
    (card_w, card_h as i32, font_size)
}

/// Shared visual model computed once and consumed by both the live CPU overlay renderer
/// (`src/overlay/mod.rs`) and the settings UI preview (`src/bin/input_tip_settings/`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BadgeVisualStyle {
    pub card_w: i32,
    pub card_h: i32,
    pub font_size: f32,
    pub effective_fg: [u8; 3],
    pub outer_radius: f32,
    pub inner_border: bool,
    pub inner_inset: f32,
    pub inner_radius: f32,
    pub inner_border_rgb: [u8; 3],
    pub inner_border_alpha: f32,
    pub outer_border_rgb: [u8; 3],
    pub outer_border_alpha: f32,
    pub preview_bg_rgb: [u8; 3],
    pub preview_bg_alpha: f32,
    pub bold: bool,
}

impl BadgeVisualStyle {
    pub fn compute(
        text: &str,
        is_caps_arrow: bool,
        bg_rgb: [u8; 3],
        cfg: &AppConfig,
        system_material_active: bool,
        is_dark: bool,
        dpi_scale: f32,
    ) -> Self {
        let corner_ratio = cfg.corner_radius.clamp(0.0, 1.0);
        let (card_w, card_h, font_size) = compute_badge_card_size(
            text,
            is_caps_arrow,
            cfg.badge_height,
            cfg.font_size,
            cfg.aspect_ratio,
            dpi_scale,
        );

        let effective_fg =
            if system_material_active && cfg.auto_text_color && cfg.material_tint < 0.45 {
                if is_dark {
                    [246, 248, 252]
                } else {
                    [24, 28, 36]
                }
            } else {
                cfg.color_text
            };

        let max_r = (card_w.min(card_h) as f32) * 0.5;
        let outer_radius = if system_material_active {
            if corner_ratio > 0.05 {
                4.0 * dpi_scale
            } else {
                0.0
            }
        } else {
            (card_h as f32 * 0.5 * corner_ratio).min(max_r)
        };

        let (outer_border_rgb, outer_border_alpha) = if system_material_active {
            if is_dark {
                ([255, 255, 255], 0.18)
            } else {
                ([0, 0, 0], 0.16)
            }
        } else if outer_radius <= 0.5 {
            if relative_luminance(bg_rgb) > 0.72 {
                ([0, 0, 0], 0.35)
            } else {
                ([255, 255, 255], 0.28)
            }
        } else if cfg.theme == BadgeTheme::MacOsPill {
            ([255, 255, 255], 0.10)
        } else {
            ([255, 255, 255], 0.22)
        };

        let inner_inset = (2.5 * dpi_scale).round().max(2.0);
        let inner_radius = if outer_radius <= 0.5 {
            0.0
        } else {
            (outer_radius - inner_inset).max(1.0)
        };

        let (inner_border_rgb, inner_border_alpha) = if system_material_active {
            if is_dark {
                ([255, 255, 255], 0.28)
            } else {
                ([0, 0, 0], 0.24)
            }
        } else if relative_luminance(bg_rgb) > 0.72 {
            ([0, 0, 0], 0.30)
        } else {
            ([255, 255, 255], 0.36)
        };

        let (preview_bg_rgb, preview_bg_alpha) = if system_material_active {
            let base = if is_dark { [38, 41, 49] } else { [244, 246, 250] };
            let t = cfg.material_tint.clamp(0.0, 0.65);
            let mix = |a: u8, b: u8| ((a as f32) * (1.0 - t) + (b as f32) * t).round() as u8;
            (
                [
                    mix(base[0], bg_rgb[0]),
                    mix(base[1], bg_rgb[1]),
                    mix(base[2], bg_rgb[2]),
                ],
                0.88,
            )
        } else {
            (bg_rgb, cfg.opacity)
        };

        Self {
            card_w,
            card_h,
            font_size,
            effective_fg,
            outer_radius,
            inner_border: cfg.inner_border,
            inner_inset,
            inner_radius,
            inner_border_rgb,
            inner_border_alpha,
            outer_border_rgb,
            outer_border_alpha,
            preview_bg_rgb,
            preview_bg_alpha,
            bold: matches!(cfg.theme, BadgeTheme::Win8Classic | BadgeTheme::MacOsPill),
        }
    }
}
