use super::sdf::{RectF, SurfaceMut, blend_over, relative_luminance};
use input_tip::config::BadgeTheme;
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
use windows::core::{BOOL, IUnknown, Ref, implement, w};

struct CpuTextTarget<'a> {
    buf: &'a mut [u32],
    sw: i32,
    sh: i32,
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

            let ct_bounds = analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1)?;
            let ct_w = ct_bounds.right - ct_bounds.left;
            let ct_h = ct_bounds.bottom - ct_bounds.top;
            let (tex_type, bounds, channels) = if ct_w > 0 && ct_h > 0 {
                (DWRITE_TEXTURE_CLEARTYPE_3x1, ct_bounds, 3usize)
            } else {
                let al_bounds = analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1)?;
                (DWRITE_TEXTURE_ALIASED_1x1, al_bounds, 1usize)
            };
            let bw = bounds.right - bounds.left;
            let bh = bounds.bottom - bounds.top;
            if bw <= 0 || bh <= 0 {
                return Ok(());
            }

            let target = &mut *(clientdrawingcontext as *mut CpuTextTarget<'_>);
            let needed = (bw as usize) * (bh as usize) * channels;
            target.alpha_scratch.resize(needed, 0);
            let alpha_tex = &mut target.alpha_scratch[..needed];
            analysis.CreateAlphaTexture(tex_type, &bounds, alpha_tex)?;

            for ty in 0..bh {
                let dst_y = bounds.top + ty;
                if dst_y < 0 || dst_y >= target.sh {
                    continue;
                }
                let dst_row = (dst_y * target.sw) as usize;
                let src_row = (ty as usize) * (bw as usize) * channels;
                for tx in 0..bw {
                    let dst_x = bounds.left + tx;
                    if dst_x < 0 || dst_x >= target.sw {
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
    pub(super) theme: BadgeTheme,
    pub(super) font_size: f32,
    pub(super) dpi_scale: f32,
    pub(super) fg: [u8; 3],
}

pub(super) struct CachedTextFormat {
    key: (i32, u32),
    format: IDWriteTextFormat,
}

pub(super) fn draw_badge_text(
    factory: &IDWriteFactory,
    renderer: &IDWriteTextRenderer,
    cached_fmt: &mut Option<CachedTextFormat>,
    alpha_scratch: &mut Vec<u8>,
    surf: &mut SurfaceMut<'_>,
    card: RectF,
    style: &TextDrawStyle<'_>,
) -> Result<(), String> {
    let weight = match style.theme {
        BadgeTheme::Win8Classic | BadgeTheme::MacOsPill => DWRITE_FONT_WEIGHT_BOLD,
        BadgeTheme::FluentCapsule => DWRITE_FONT_WEIGHT_SEMI_BOLD,
    };
    let fmt_key = (weight.0, (style.font_size * 10.0).round() as u32);
    let text_format = match cached_fmt {
        Some(c) if c.key == fmt_key => &c.format,
        slot => {
            let fmt = unsafe {
                let f = factory
                    .CreateTextFormat(
                        w!("Microsoft YaHei UI"),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        style.font_size,
                        w!("zh-CN"),
                    )
                    .map_err(|e| e.to_string())?;
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                f
            };
            &slot
                .insert(CachedTextFormat {
                    key: fmt_key,
                    format: fmt,
                })
                .format
        }
    };

    let wide_text: Vec<u16> = style.text.encode_utf16().collect();
    let optical_y = -0.5 * style.dpi_scale;
    let gamma_exp = if relative_luminance(style.fg) > 0.5 {
        0.84
    } else {
        0.88
    };

    let mut target = CpuTextTarget {
        buf: surf.buf,
        sw: surf.w,
        sh: surf.h,
        fg: style.fg,
        gamma_exp,
        alpha_scratch,
    };

    unsafe {
        let layout = factory
            .CreateTextLayout(
                &wide_text,
                text_format,
                card.right - card.left,
                card.bottom - card.top,
            )
            .map_err(|e| e.to_string())?;

        layout
            .Draw(
                Some(&mut target as *mut CpuTextTarget<'_> as *const c_void),
                renderer,
                card.left,
                card.top + optical_y,
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
