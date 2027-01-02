use super::sdf::{RectF, SurfaceMut, blend_over};
use ime_cue::config::{BadgeTheme, relative_luminance, resolve_system_ui_font};
use std::ffi::c_void;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_GLYPH_RUN, DWRITE_GLYPH_RUN_DESCRIPTION, DWRITE_MATRIX,
    DWRITE_MEASURING_MODE, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_STRIKETHROUGH, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXTURE_ALIASED_1x1, DWRITE_TEXTURE_CLEARTYPE_3x1, DWRITE_UNDERLINE,
    DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory, IDWriteInlineObject, IDWritePixelSnapping_Impl,
    IDWriteTextFormat, IDWriteTextRenderer, IDWriteTextRenderer_Impl,
};
use windows::core::{BOOL, IUnknown, PCWSTR, Ref, implement, w};

struct CpuTextTarget<'a> {
    buf: &'a mut [u32],
    sw: i32,
    clip_x0: i32,
    clip_y0: i32,
    clip_x1: i32,
    clip_y1: i32,
    fg: [u8; 3],
    gamma_exp: f32,
    alpha_scratch: &'a mut Vec<u8>,
}

#[implement(IDWriteTextRenderer)]
struct CpuGlyphRenderer {
    factory: IDWriteFactory,
}

impl IDWritePixelSnapping_Impl for CpuGlyphRenderer_Impl {
    fn IsPixelSnappingDisabled(&self, _ctx: *const c_void) -> windows::core::Result<BOOL> {
        Ok(BOOL(0))
    }

    fn GetCurrentTransform(
        &self,
        _ctx: *const c_void,
        transform: *mut DWRITE_MATRIX,
    ) -> windows::core::Result<()> {
        if !transform.is_null() {
            unsafe {
                *transform = DWRITE_MATRIX {
                    m11: 1.0,
                    m12: 0.0,
                    m21: 0.0,
                    m22: 1.0,
                    dx: 0.0,
                    dy: 0.0,
                };
            }
        }
        Ok(())
    }

    fn GetPixelsPerDip(&self, _ctx: *const c_void) -> windows::core::Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for CpuGlyphRenderer_Impl {
    fn DrawGlyphRun(
        &self,
        clientdrawingcontext: *const c_void,
        baselineoriginx: f32,
        baselineoriginy: f32,
        _measuringmode: DWRITE_MEASURING_MODE,
        glyphrun: *const DWRITE_GLYPH_RUN,
        _glyphrundescription: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _clientdrawingeffect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        if clientdrawingcontext.is_null() || glyphrun.is_null() {
            return Ok(());
        }
        unsafe {
            let analysis = self.factory.CreateGlyphRunAnalysis(
                glyphrun,
                1.0,
                None,
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                DWRITE_MEASURING_MODE_NATURAL,
                baselineoriginx,
                baselineoriginy,
            )?;

            // Fall back to Aliased 1x1 if ClearType 3x1 either returns empty bounds OR fails.
            let (tex_type, bounds, channels) =
                match analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1) {
                    Ok(ct) if ct.right > ct.left && ct.bottom > ct.top => {
                        (DWRITE_TEXTURE_CLEARTYPE_3x1, ct, 3usize)
                    }
                    _ => {
                        let al = analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1)?;
                        (DWRITE_TEXTURE_ALIASED_1x1, al, 1usize)
                    }
                };
            let bw = bounds.right.saturating_sub(bounds.left);
            let bh = bounds.bottom.saturating_sub(bounds.top);
            if bw <= 0 || bh <= 0 {
                return Ok(());
            }

            let Some(needed) = (bw as usize)
                .checked_mul(bh as usize)
                .and_then(|n| n.checked_mul(channels))
            else {
                return Ok(());
            };
            let target = &mut *(clientdrawingcontext as *mut CpuTextTarget<'_>);
            if target.alpha_scratch.len() < needed {
                target.alpha_scratch.resize(needed, 0);
            }
            let alpha_tex = &mut target.alpha_scratch[..needed];
            analysis.CreateAlphaTexture(tex_type, &bounds, alpha_tex)?;

            for ty in 0..bh {
                let dst_y = bounds.top.saturating_add(ty);
                if dst_y < target.clip_y0 || dst_y >= target.clip_y1 {
                    continue;
                }
                let dst_row = (dst_y * target.sw) as usize;
                let src_row = (ty as usize) * (bw as usize) * channels;
                for tx in 0..bw {
                    let dst_x = bounds.left.saturating_add(tx);
                    if dst_x < target.clip_x0 || dst_x >= target.clip_x1 {
                        continue;
                    }
                    let idx = src_row + (tx as usize) * channels;
                    let raw = if channels == 3 {
                        let r_cov = alpha_tex[idx] as u32;
                        let g_cov = alpha_tex[idx + 1] as u32;
                        let b_cov = alpha_tex[idx + 2] as u32;
                        if (r_cov | g_cov | b_cov) == 0 {
                            continue;
                        }
                        (r_cov + g_cov + b_cov) as f32 / (3.0 * 255.0)
                    } else {
                        let a_cov = alpha_tex[idx];
                        if a_cov == 0 {
                            continue;
                        }
                        a_cov as f32 / 255.0
                    };
                    let cov = raw.powf(target.gamma_exp);
                    blend_over(
                        &mut target.buf[dst_row + dst_x as usize],
                        target.fg[0],
                        target.fg[1],
                        target.fg[2],
                        cov,
                    );
                }
            }
        }
        Ok(())
    }

    fn DrawUnderline(
        &self,
        _ctx: *const c_void,
        _x: f32,
        _y: f32,
        _underline: *const DWRITE_UNDERLINE,
        _effect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn DrawStrikethrough(
        &self,
        _ctx: *const c_void,
        _x: f32,
        _y: f32,
        _strikethrough: *const DWRITE_STRIKETHROUGH,
        _effect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn DrawInlineObject(
        &self,
        _ctx: *const c_void,
        _x: f32,
        _y: f32,
        _inline: Ref<IDWriteInlineObject>,
        _sideways: BOOL,
        _rtl: BOOL,
        _effect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

pub(super) fn create_cpu_text_renderer(factory: &IDWriteFactory) -> IDWriteTextRenderer {
    CpuGlyphRenderer {
        factory: factory.clone(),
    }
    .into()
}

pub(super) struct TextDrawStyle<'a> {
    pub(super) text: &'a str,
    pub(super) font_family: &'a str,
    pub(super) theme: BadgeTheme,
    pub(super) font_size: f32,
    pub(super) dpi_scale: f32,
    pub(super) fg: [u8; 3],
}

struct CachedTextFormat {
    font_family: String,
    weight: i32,
    size_deci: u32,
    format: IDWriteTextFormat,
}

#[derive(Default)]
pub(super) struct TextFormatCache {
    slots: [Option<CachedTextFormat>; 2],
    next_evict: usize,
}

impl TextFormatCache {
    fn get_or_create(
        &mut self,
        factory: &IDWriteFactory,
        font_family: &str,
        weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
        font_size: f32,
    ) -> Option<&IDWriteTextFormat> {
        let size_deci = (font_size * 10.0).round() as u32;
        if let Some(pos) = self.slots.iter().position(|s| {
            s.as_ref().is_some_and(|c| {
                c.weight == weight.0 && c.size_deci == size_deci && c.font_family == font_family
            })
        }) {
            return self.slots[pos].as_ref().map(|c| &c.format);
        }
        let effective_family: std::borrow::Cow<'_, str> = if font_family.trim().is_empty() {
            std::borrow::Cow::Owned(resolve_system_ui_font())
        } else {
            std::borrow::Cow::Borrowed(font_family)
        };
        let wide_family: Vec<u16> = effective_family
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let fmt = unsafe {
            let f = factory
                .CreateTextFormat(
                    PCWSTR(wide_family.as_ptr()),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    font_size,
                    w!(""),
                )
                .ok()?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            f
        };
        let slot_idx = self
            .slots
            .iter()
            .position(Option::is_none)
            .unwrap_or_else(|| {
                let idx = self.next_evict;
                self.next_evict ^= 1;
                idx
            });
        Some(
            &self.slots[slot_idx]
                .insert(CachedTextFormat {
                    font_family: font_family.to_owned(),
                    weight: weight.0,
                    size_deci,
                    format: fmt,
                })
                .format,
        )
    }
}

pub(super) fn draw_badge_text(
    factory: &IDWriteFactory,
    renderer: &IDWriteTextRenderer,
    format_cache: &mut TextFormatCache,
    alpha_scratch: &mut Vec<u8>,
    surf: &mut SurfaceMut<'_>,
    card: RectF,
    style: &TextDrawStyle<'_>,
) -> bool {
    let weight = match style.theme {
        BadgeTheme::Win8Classic | BadgeTheme::MacOsPill => DWRITE_FONT_WEIGHT_BOLD,
        BadgeTheme::FluentCapsule => DWRITE_FONT_WEIGHT_SEMI_BOLD,
    };
    let Some(text_format) =
        format_cache.get_or_create(factory, style.font_family, weight, style.font_size)
    else {
        return false;
    };

    let mut wide_buf = [0u16; 8];
    let mut wide_len = 0usize;
    for u in style.text.encode_utf16() {
        if wide_len < wide_buf.len() {
            wide_buf[wide_len] = u;
            wide_len += 1;
        }
    }
    let wide_text = &wide_buf[..wide_len];

    let optical_y = -0.5 * style.dpi_scale;
    // Compensate sRGB blending polarity: light text on dark backgrounds needs < 1.0 to avoid
    // thinning, while dark text on light backgrounds needs > 1.0 to avoid heavy/blurry stems.
    let gamma_exp = if relative_luminance(style.fg) > 0.5 {
        0.84
    } else {
        1.20
    };

    let mut target = CpuTextTarget {
        buf: surf.buf,
        sw: surf.w,
        clip_x0: (card.left.floor() as i32).max(0),
        clip_y0: (card.top.floor() as i32).max(0),
        clip_x1: (card.right.ceil() as i32).min(surf.w),
        clip_y1: (card.bottom.ceil() as i32).min(surf.h),
        fg: style.fg,
        gamma_exp,
        alpha_scratch,
    };

    unsafe {
        let Ok(layout) = factory.CreateTextLayout(
            wide_text,
            text_format,
            card.right - card.left,
            card.bottom - card.top,
        ) else {
            return false;
        };

        layout
            .Draw(
                Some(&mut target as *mut CpuTextTarget<'_> as *const c_void),
                renderer,
                card.left,
                card.top + optical_y,
            )
            .is_ok()
    }
}
