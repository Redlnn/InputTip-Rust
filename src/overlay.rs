use input_tip::config::{
    AppConfig, BackdropMaterial, BadgeAnchor, BadgeTheme, compute_badge_card_size,
    detect_system_dark_mode,
};
use input_tip::state_machine::{InputStatus, ScreenRect};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::time::Instant;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_GLYPH_RUN,
    DWRITE_GLYPH_RUN_DESCRIPTION, DWRITE_MATRIX, DWRITE_MEASURING_MODE,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_STRIKETHROUGH, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXTURE_ALIASED_1x1, DWRITE_TEXTURE_CLEARTYPE_3x1, DWRITE_UNDERLINE,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteInlineObject,
    IDWritePixelSnapping_Impl, IDWriteTextRenderer, IDWriteTextRenderer_Impl,
};
use windows::Win32::Graphics::Dwm::{
    DWMWINDOWATTRIBUTE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW,
    HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, SelectObject,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_TOPMOST, KillTimer, MA_NOACTIVATE,
    RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetTimer,
    SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_MOUSEACTIVATE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, IUnknown, PCWSTR, Ref, implement, s, w};

const OVERLAY_CLASS_NAME: PCWSTR = w!("InputTipRsOverlayWnd");
pub const TIMER_ID_ANIM: usize = 0x2001;
pub const TIMER_ID_HOLD: usize = 0x2002;

#[repr(C)]
struct AccentPolicy {
    accent_state: i32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: i32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: i32,
    pv_data: *mut c_void,
    cb_data: usize,
}

type SetWinCompAttrFn = unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

pub(crate) fn set_window_composition_accent(
    hwnd: HWND,
    state: i32,
    flags: u32,
    abgr_color: u32,
) -> bool {
    static FN_CACHE: OnceLock<Option<SetWinCompAttrFn>> = OnceLock::new();
    let func_opt = FN_CACHE.get_or_init(|| unsafe {
        let hmod = GetModuleHandleW(w!("user32.dll")).ok()?;
        let proc = GetProcAddress(hmod, s!("SetWindowCompositionAttribute"))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            SetWinCompAttrFn,
        >(proc))
    });
    let Some(func) = func_opt else {
        return false;
    };
    let mut policy = AccentPolicy {
        accent_state: state,
        accent_flags: flags,
        gradient_color: abgr_color,
        animation_id: 0,
    };
    let mut data = WindowCompositionAttribData {
        attrib: 19, // WCA_ACCENT_POLICY
        pv_data: &mut policy as *mut _ as *mut c_void,
        cb_data: size_of::<AccentPolicy>(),
    };
    unsafe { func(hwnd, &mut data) != 0 }
}

/// Premultiplied BGRA SrcOver pixel blend directly into a 32-bit top-down DIB.
#[inline]
fn blend_over(dst: &mut u32, r: u8, g: u8, b: u8, a: f32) {
    if a <= 0.0005 {
        return;
    }
    let src_a = a.min(1.0);
    let sr = (r as f32 / 255.0) * src_a;
    let sg = (g as f32 / 255.0) * src_a;
    let sb = (b as f32 / 255.0) * src_a;

    if src_a >= 0.9995 {
        *dst = (255u32 << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        return;
    }

    let cur = *dst;
    let da = ((cur >> 24) & 0xFF) as f32 / 255.0;
    let dr = ((cur >> 16) & 0xFF) as f32 / 255.0;
    let dg = ((cur >> 8) & 0xFF) as f32 / 255.0;
    let db = (cur & 0xFF) as f32 / 255.0;

    let inv = 1.0 - src_a;
    let oa = (src_a + da * inv).clamp(0.0, 1.0);
    let or = (sr + dr * inv).clamp(0.0, oa);
    let og = (sg + dg * inv).clamp(0.0, oa);
    let ob = (sb + db * inv).clamp(0.0, oa);

    *dst = (((oa * 255.0).round() as u32) << 24)
        | (((or * 255.0).round() as u32) << 16)
        | (((og * 255.0).round() as u32) << 8)
        | ((ob * 255.0).round() as u32);
}

/// Signed distance to an axis-aligned rounded rectangle centered at `(cx, cy)` with
/// half-extents `(hx, hy)` and corner radius `r`. Negative inside, positive outside.
#[inline]
fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let r = r.min(hx).min(hy).max(0.0);
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// Signed distance to a closed triangle `(a, b, c)`. Negative inside, positive outside.
#[inline]
fn sd_triangle(px: f32, py: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    let e0 = (b.0 - a.0, b.1 - a.1);
    let e1 = (c.0 - b.0, c.1 - b.1);
    let e2 = (a.0 - c.0, a.1 - c.1);

    let v0 = (px - a.0, py - a.1);
    let v1 = (px - b.0, py - b.1);
    let v2 = (px - c.0, py - c.1);

    let clamp01 = |t: f32| t.clamp(0.0, 1.0);
    let dot = |u: (f32, f32), v: (f32, f32)| u.0 * v.0 + u.1 * v.1;
    let cross = |u: (f32, f32), v: (f32, f32)| u.0 * v.1 - u.1 * v.0;

    let t0 = clamp01(dot(v0, e0) / dot(e0, e0).max(1e-6));
    let t1 = clamp01(dot(v1, e1) / dot(e1, e1).max(1e-6));
    let t2 = clamp01(dot(v2, e2) / dot(e2, e2).max(1e-6));

    let pq0 = (v0.0 - e0.0 * t0, v0.1 - e0.1 * t0);
    let pq1 = (v1.0 - e1.0 * t1, v1.1 - e1.1 * t1);
    let pq2 = (v2.0 - e2.0 * t2, v2.1 - e2.1 * t2);

    let s = cross(e0, e2).signum();
    let d0 = (dot(pq0, pq0), s * cross(v0, e0));
    let d1 = (dot(pq1, pq1), s * cross(v1, e1));
    let d2 = (dot(pq2, pq2), s * cross(v2, e2));

    let min_d2 = d0.0.min(d1.0).min(d2.0);
    let min_side = d0.1.min(d1.1).min(d2.1);
    -min_d2.sqrt() * min_side.signum()
}

/// Renders an anti-aliased filled rounded rectangle into a top-down premultiplied BGRA surface.
#[allow(clippy::too_many_arguments)]
fn draw_filled_rrect(
    buf: &mut [u32],
    sw: i32,
    sh: i32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    radius: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    let cx = (left + right) * 0.5;
    let cy = (top + bottom) * 0.5;
    let hx = ((right - left) * 0.5).max(0.0);
    let hy = ((bottom - top) * 0.5).max(0.0);

    let x0 = (left.floor() as i32 - 1).max(0);
    let y0 = (top.floor() as i32 - 1).max(0);
    let x1 = (right.ceil() as i32 + 1).min(sw);
    let y1 = (bottom.ceil() as i32 + 1).min(sh);

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = (y * sw) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let dist = sd_rounded_box(px, py, cx, cy, hx, hy, radius);
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_over(&mut buf[row + x as usize], rgb[0], rgb[1], rgb[2], cov * alpha);
            }
        }
    }
}

/// Renders an anti-aliased inset stroke border of width `stroke` along the inner edge of `(left..right, top..bottom)`.
#[allow(clippy::too_many_arguments)]
fn draw_stroked_rrect(
    buf: &mut [u32],
    sw: i32,
    sh: i32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    radius: f32,
    stroke: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    let hs = stroke * 0.5;
    let cx = (left + right) * 0.5;
    let cy = (top + bottom) * 0.5;
    let hx = ((right - left) * 0.5 - hs).max(0.0);
    let hy = ((bottom - top) * 0.5 - hs).max(0.0);
    let mid_r = if radius <= 0.5 {
        0.0
    } else {
        (radius - hs).max(0.5)
    };

    let x0 = (left.floor() as i32 - 1).max(0);
    let y0 = (top.floor() as i32 - 1).max(0);
    let x1 = (right.ceil() as i32 + 1).min(sw);
    let y1 = (bottom.ceil() as i32 + 1).min(sh);

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = (y * sw) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = sd_rounded_box(px, py, cx, cy, hx, hy, mid_r).abs() - hs;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_over(&mut buf[row + x as usize], rgb[0], rgb[1], rgb[2], cov * alpha);
            }
        }
    }
}

/// Renders a smooth Gaussian-like analytic SDF drop shadow around `(left..right, top..bottom)`.
#[allow(clippy::too_many_arguments)]
fn draw_soft_shadow(
    buf: &mut [u32],
    sw: i32,
    sh: i32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    radius: f32,
    spread: f32,
    y_offset: f32,
    max_alpha: f32,
    skip_interior: bool,
) {
    let cx = (left + right) * 0.5;
    let cy = (top + bottom) * 0.5 + y_offset;
    let hx = ((right - left) * 0.5).max(0.0);
    let hy = ((bottom - top) * 0.5).max(0.0);

    let x0 = ((left - spread).floor() as i32).max(0);
    let y0 = ((top + y_offset - spread).floor() as i32).max(0);
    let x1 = ((right + spread).ceil() as i32).min(sw);
    let y1 = ((bottom + y_offset + spread).ceil() as i32).min(sh);

    let card_x0 = left.round() as i32;
    let card_y0 = top.round() as i32;
    let card_x1 = right.round() as i32;
    let card_y1 = bottom.round() as i32;

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = (y * sw) as usize;
        let in_card_y = skip_interior && y >= card_y0 && y < card_y1;
        for x in x0..x1 {
            if in_card_y && x >= card_x0 && x < card_x1 {
                continue;
            }
            let px = x as f32 + 0.5;
            let dist = sd_rounded_box(px, py, cx, cy, hx, hy, radius);
            if dist >= spread {
                continue;
            }
            // Smooth cubic falloff from card edge outward (no visible stepped bands)
            let t = if dist <= 0.0 {
                1.0
            } else {
                let u = 1.0 - (dist / spread).clamp(0.0, 1.0);
                u * u * (3.0 - 2.0 * u)
            };
            let a = max_alpha * t * t;
            if a > 0.001 {
                blend_over(&mut buf[row + x as usize], 0, 0, 0, a);
            }
        }
    }
}

/// Renders a crisp analytic SDF macOS-style CapsLock up-arrow + base bar.
#[allow(clippy::too_many_arguments)]
fn draw_caps_lock_arrow(
    buf: &mut [u32],
    sw: i32,
    sh: i32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    font_size: f32,
    dpi_scale: f32,
    fg: [u8; 3],
) {
    let cx = (left + right) * 0.5;
    let cy = (top + bottom) * 0.5;
    let s = (font_size * 0.96).min((bottom - top) * 0.62);
    let half_h = s * 0.50;
    let arrow_top = cy - half_h;
    let head_base = arrow_top + s * 0.44;
    let stem_bottom = arrow_top + s * 0.74;
    let bar_top = arrow_top + s * 0.85;
    let bar_bottom = arrow_top + s;
    let head_half_w = s * 0.43;
    let stem_half_w = s * 0.19;

    let tri_a = (cx, arrow_top);
    let tri_b = (cx + head_half_w, head_base);
    let tri_c = (cx - head_half_w, head_base);

    let stem_cy = (head_base - 0.5 + stem_bottom) * 0.5;
    let stem_hy = ((stem_bottom - (head_base - 0.5)) * 0.5).max(0.5);

    let bar_cy = (bar_top + bar_bottom) * 0.5;
    let bar_hy = ((bar_bottom - bar_top) * 0.5).max(0.5);
    let bar_r = (0.35 * dpi_scale).min(bar_hy);

    let x0 = ((cx - head_half_w).floor() as i32 - 2).max(0);
    let y0 = (arrow_top.floor() as i32 - 2).max(0);
    let x1 = ((cx + head_half_w).ceil() as i32 + 2).min(sw);
    let y1 = (bar_bottom.ceil() as i32 + 2).min(sh);

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = (y * sw) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d_tri = sd_triangle(px, py, tri_a, tri_b, tri_c);
            let d_stem = sd_rounded_box(px, py, cx, stem_cy, stem_half_w, stem_hy, 0.0);
            let d_bar = sd_rounded_box(px, py, cx, bar_cy, stem_half_w, bar_hy, bar_r);
            let d = d_tri.min(d_stem).min(d_bar);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_over(&mut buf[row + x as usize], fg[0], fg[1], fg[2], cov);
            }
        }
    }
}

struct CpuTextTarget<'a> {
    buf: &'a mut [u32],
    sw: i32,
    sh: i32,
    fg: [u8; 3],
    gamma_exp: f32,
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

            let mut alpha_tex = vec![0u8; (bw as usize) * (bh as usize) * channels];
            analysis.CreateAlphaTexture(tex_type, &bounds, &mut alpha_tex)?;

            let target = &mut *(clientdrawingcontext as *mut CpuTextTarget<'_>);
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

#[derive(Debug, Clone, PartialEq)]
struct RenderKey {
    text: &'static str,
    is_caps_arrow: bool,
    bg: [u8; 3],
    fg: [u8; 3],
    theme: BadgeTheme,
    system_material_active: bool,
    dwm_native_border: bool,
    inner_border: bool,
    is_dark: bool,
    tint_milli: u32,
    dpi: u32,
    badge_height_deci: u32,
    font_size_deci: u32,
    aspect_ratio_milli: u32,
    corner_radius_milli: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum AnimPhase {
    Hidden,
    FadeIn { start: Instant, duration_ms: f32 },
    Hold,
    FadeOut {
        start: Instant,
        duration_ms: f32,
        from_alpha: f32,
        drift_px: i32,
    },
}

pub struct BadgeOverlay {
    hwnd: HWND,
    shadow_hwnd: HWND,
    dwrite_factory: IDWriteFactory,
    text_renderer: IDWriteTextRenderer,

    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    surf_bits: *mut u32,
    surf_w: i32,
    surf_h: i32,

    // Companion drop-shadow layered surface used ONLY for sharp (non-rounded) system-material
    // badges (Win8 preset), because Win11 DWMWCP_DONOTROUND drops DWM's elevation shadow on
    // borderless WS_POPUP windows and CS_DROPSHADOW is ignored on WS_EX_LAYERED windows.
    shadow_dc: HDC,
    shadow_dib: HBITMAP,
    shadow_old_obj: HGDIOBJ,
    shadow_bits: *mut u32,
    shadow_surf_w: i32,
    shadow_surf_h: i32,
    ext_shadow_pad: i32,
    ext_shadow_active: bool,

    shadow_pad: i32,
    card_w: i32,
    card_h: i32,
    cached_key: Option<RenderKey>,
    applied_backdrop: Option<(BackdropMaterial, bool, bool)>,
    system_material_active: bool,
    dwm_native_border: bool,

    target_x: i32,
    target_y: i32,
    float_px: i32,
    max_opacity: f32,
    current_alpha: f32,
    hold_ms: u32,
    is_shown: bool,
    shadow_shown: bool,
    phase: AnimPhase,
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_overlay_hwnd() -> Result<HWND, String> {
    unsafe {
        let hinstance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let ex_style = WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE;
        CreateWindowExW(
            ex_style,
            OVERLAY_CLASS_NAME,
            w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
        .map_err(|e| e.to_string())
    }
}

impl BadgeOverlay {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let hinstance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: OVERLAY_CLASS_NAME,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = create_overlay_hwnd()?;
            let shadow_hwnd = match create_overlay_hwnd() {
                Ok(h) => h,
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    return Err(e);
                }
            };

            let init_cpu_gfx = || -> Result<(IDWriteFactory, IDWriteTextRenderer, HDC, HDC), String> {
                // Pure-CPU DirectWrite only (ZERO d2d1.dll / d3d11.dll / dxgi.dll / GPU driver!)
                let dwrite_factory: IDWriteFactory =
                    DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| e.to_string())?;
                let text_renderer: IDWriteTextRenderer = CpuGlyphRenderer {
                    factory: dwrite_factory.clone(),
                }
                .into();

                let mem_dc = CreateCompatibleDC(None);
                if mem_dc.is_invalid() {
                    return Err("CreateCompatibleDC failed".into());
                }
                let shadow_dc = CreateCompatibleDC(None);
                if shadow_dc.is_invalid() {
                    let _ = DeleteDC(mem_dc);
                    return Err("CreateCompatibleDC (shadow) failed".into());
                }
                Ok((dwrite_factory, text_renderer, mem_dc, shadow_dc))
            };

            let (dwrite_factory, text_renderer, mem_dc, shadow_dc) = match init_cpu_gfx() {
                Ok(v) => v,
                Err(e) => {
                    let _ = DestroyWindow(shadow_hwnd);
                    let _ = DestroyWindow(hwnd);
                    return Err(e);
                }
            };

            Ok(Self {
                hwnd,
                shadow_hwnd,
                dwrite_factory,
                text_renderer,
                mem_dc,
                dib: HBITMAP::default(),
                old_obj: HGDIOBJ::default(),
                surf_bits: null_mut(),
                surf_w: 0,
                surf_h: 0,
                shadow_dc,
                shadow_dib: HBITMAP::default(),
                shadow_old_obj: HGDIOBJ::default(),
                shadow_bits: null_mut(),
                shadow_surf_w: 0,
                shadow_surf_h: 0,
                ext_shadow_pad: 0,
                ext_shadow_active: false,
                shadow_pad: 8,
                card_w: 32,
                card_h: 32,
                cached_key: None,
                applied_backdrop: None,
                system_material_active: false,
                dwm_native_border: false,
                target_x: 0,
                target_y: 0,
                float_px: 0,
                max_opacity: 0.96,
                current_alpha: 0.0,
                hold_ms: 1200,
                is_shown: false,
                shadow_shown: false,
                phase: AnimPhase::Hidden,
            })
        }
    }

    fn ensure_surface(&mut self, w: i32, h: i32) -> Result<(), String> {
        if self.surf_w == w
            && self.surf_h == h
            && !self.dib.is_invalid()
            && !self.surf_bits.is_null()
        {
            return Ok(());
        }
        unsafe {
            if !self.dib.is_invalid() {
                let _ = SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.dib.into());
                self.dib = HBITMAP::default();
                self.surf_bits = null_mut();
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut c_void = null_mut();
            let dib = CreateDIBSection(Some(self.mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| e.to_string())?;
            self.old_obj = SelectObject(self.mem_dc, dib.into());
            self.dib = dib;
            self.surf_bits = bits as *mut u32;
            self.surf_w = w;
            self.surf_h = h;
            Ok(())
        }
    }

    fn ensure_shadow_surface(&mut self, w: i32, h: i32) -> Result<(), String> {
        if self.shadow_surf_w == w
            && self.shadow_surf_h == h
            && !self.shadow_dib.is_invalid()
            && !self.shadow_bits.is_null()
        {
            return Ok(());
        }
        unsafe {
            if !self.shadow_dib.is_invalid() {
                let _ = SelectObject(self.shadow_dc, self.shadow_old_obj);
                let _ = DeleteObject(self.shadow_dib.into());
                self.shadow_dib = HBITMAP::default();
                self.shadow_bits = null_mut();
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut c_void = null_mut();
            let dib =
                CreateDIBSection(Some(self.shadow_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                    .map_err(|e| e.to_string())?;
            self.shadow_old_obj = SelectObject(self.shadow_dc, dib.into());
            self.shadow_dib = dib;
            self.shadow_bits = bits as *mut u32;
            self.shadow_surf_w = w;
            self.shadow_surf_h = h;
            Ok(())
        }
    }

    /// Renders a soft outer-only SDF drop shadow for sharp (non-rounded) system-material badges
    /// (Win8 preset), leaving the inner card pixels at exact 0x00000000 so Mica/Acrylic interior
    /// transparency is completely untouched.
    fn render_external_shadow(
        &mut self,
        card_w: i32,
        card_h: i32,
        dpi_scale: f32,
    ) -> Result<(), String> {
        let pad = (10.0 * dpi_scale).ceil() as i32;
        let sw = card_w + pad * 2;
        let sh = card_h + pad * 2;
        self.ensure_shadow_surface(sw, sh)?;
        self.ext_shadow_pad = pad;

        if self.shadow_bits.is_null() {
            return Err("shadow DIB pointer is null".into());
        }
        let buf = unsafe {
            std::slice::from_raw_parts_mut(self.shadow_bits, (sw as usize) * (sh as usize))
        };
        buf.fill(0);

        let left = pad as f32;
        let top = pad as f32;
        let right = (pad + card_w) as f32;
        let bottom = (pad + card_h) as f32;
        draw_soft_shadow(
            buf,
            sw,
            sh,
            left,
            top,
            right,
            bottom,
            0.0,
            7.5 * dpi_scale,
            2.2 * dpi_scale,
            0.34,
            true,
        );
        Ok(())
    }

    fn sync_dwm_backdrop(
        &mut self,
        desired: BackdropMaterial,
        rounded_corners: bool,
        is_dark: bool,
    ) {
        let state_tuple = (desired, rounded_corners, is_dark);
        if self.applied_backdrop == Some(state_tuple) {
            return;
        }
        self.applied_backdrop = Some(state_tuple);

        unsafe {
            let dark_val: i32 = if is_dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWINDOWATTRIBUTE(20), // DWMWA_USE_IMMERSIVE_DARK_MODE
                &dark_val as *const _ as *const c_void,
                size_of::<i32>() as u32,
            );

            if desired == BackdropMaterial::Solid {
                let _ = set_window_composition_accent(self.hwnd, 0, 0, 0);
                let sbt_none: i32 = 1; // DWMSBT_NONE
                let _ = DwmSetWindowAttribute(
                    self.hwnd,
                    DWMWINDOWATTRIBUTE(38),
                    &sbt_none as *const _ as *const c_void,
                    size_of::<i32>() as u32,
                );
                let corner_none: i32 = 1; // DWMWCP_DONOTROUND (CPU SDF draws shadow pad)
                let _ = DwmSetWindowAttribute(
                    self.hwnd,
                    DWMWINDOWATTRIBUTE(33),
                    &corner_none as *const _ as *const c_void,
                    size_of::<i32>() as u32,
                );
                let zero_margins = MARGINS::default();
                let _ = DwmExtendFrameIntoClientArea(self.hwnd, &zero_margins);
                self.system_material_active = false;
                self.dwm_native_border = false;
                return;
            }

            let corner_pref: i32 = if rounded_corners { 3 } else { 1 };
            self.dwm_native_border = DwmSetWindowAttribute(
                self.hwnd,
                DWMWINDOWATTRIBUTE(33), // DWMWA_WINDOW_CORNER_PREFERENCE
                &corner_pref as *const _ as *const c_void,
                size_of::<i32>() as u32,
            )
            .is_ok();

            let apply_wca_acrylic = |hwnd: HWND, dark: bool| -> bool {
                let zero_margins = MARGINS::default();
                let _ = DwmExtendFrameIntoClientArea(hwnd, &zero_margins);
                let sbt_auto: i32 = 0;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWINDOWATTRIBUTE(38),
                    &sbt_auto as *const _ as *const c_void,
                    size_of::<i32>() as u32,
                );
                let abgr = if dark { 0xAD20232A } else { 0xA8FAFCFF };
                set_window_composition_accent(hwnd, 4, 0, abgr)
                    || set_window_composition_accent(hwnd, 3, 0, 0)
            };

            let _ = set_window_composition_accent(self.hwnd, 0, 0, 0);
            let full_sheet = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            let _ = DwmExtendFrameIntoClientArea(self.hwnd, &full_sheet);
            let sbt_mica: i32 = 2; // DWMSBT_MAINWINDOW
            self.system_material_active = if DwmSetWindowAttribute(
                self.hwnd,
                DWMWINDOWATTRIBUTE(38),
                &sbt_mica as *const _ as *const c_void,
                size_of::<i32>() as u32,
            )
            .is_ok()
            {
                true
            } else {
                apply_wca_acrylic(self.hwnd, is_dark)
            };
        }
    }

    fn render_surface(&mut self, key: &RenderKey) -> Result<(), String> {
        let dpi_scale = key.dpi as f32 / 96.0;
        let badge_h_logical = (key.badge_height_deci as f32 / 10.0).clamp(18.0, 64.0);
        let box_factor = dpi_scale * (badge_h_logical / 32.0);
        let font_logical = key.font_size_deci as f32 / 10.0;
        let aspect = (key.aspect_ratio_milli as f32 / 1000.0).clamp(0.75, 2.20);
        let corner_ratio = (key.corner_radius_milli as f32 / 1000.0).clamp(0.0, 1.0);

        let pad_px = if key.system_material_active {
            0
        } else if corner_ratio <= 0.04 {
            (4.0 * box_factor).ceil() as i32
        } else {
            (8.0 * box_factor).ceil() as i32
        };

        let (card_w, card_h, font_size) = compute_badge_card_size(
            key.text,
            key.is_caps_arrow,
            badge_h_logical,
            font_logical,
            aspect,
            dpi_scale,
        );

        let surf_w = card_w + pad_px * 2;
        let surf_h = card_h + pad_px * 2;
        self.ensure_surface(surf_w, surf_h)?;
        self.shadow_pad = pad_px;
        self.card_w = card_w;
        self.card_h = card_h;

        if self.surf_bits.is_null() {
            return Err("surface DIB pointer is null".into());
        }
        let buf = unsafe {
            std::slice::from_raw_parts_mut(self.surf_bits, (surf_w as usize) * (surf_h as usize))
        };
        buf.fill(0);

        let left = pad_px as f32;
        let top = pad_px as f32;
        let right = (pad_px + card_w) as f32;
        let bottom = (pad_px + card_h) as f32;

        if key.system_material_active {
            // Unified System Material: DWM renders Mica/Acrylic backdrop; overlay optional tint
            let tint_alpha = (key.tint_milli as f32 / 1000.0).clamp(0.0, 0.85);
            if tint_alpha > 0.002 {
                draw_filled_rrect(
                    buf, surf_w, surf_h, left, top, right, bottom, 0.0, key.bg, tint_alpha,
                );
            }

            // Win11 omits its native border & shadow when DWMWCP_DONOTROUND (sharp corners)
            // is requested on a borderless WS_POPUP, so draw a crisp 1px outer rim for sharp
            // system-material badges (Win8 preset) as well as Win10 fallbacks.
            if !key.dwm_native_border || corner_ratio <= 0.05 {
                let (rim_rgb, rim_a) = if key.is_dark {
                    ([255, 255, 255], 0.18)
                } else {
                    ([0, 0, 0], 0.16)
                };
                let stroke = (1.0 * dpi_scale).max(1.0);
                draw_stroked_rrect(
                    buf, surf_w, surf_h, left, top, right, bottom, 0.0, stroke, rim_rgb, rim_a,
                );
            }
        } else {
            let max_radius = (card_w.min(card_h) as f32) * 0.5;
            let radius = (card_h as f32 * 0.5 * corner_ratio).min(max_radius);
            let is_macos = key.theme == BadgeTheme::MacOsPill;

            if radius <= 0.5 {
                // Sharp solid card shadow + fill + contrast rim
                let sh_off = (1.5 * box_factor).max(1.0);
                draw_filled_rrect(
                    buf,
                    surf_w,
                    surf_h,
                    left + sh_off,
                    top + sh_off,
                    right + sh_off,
                    bottom + sh_off,
                    0.0,
                    [0, 0, 0],
                    0.22,
                );
                draw_filled_rrect(
                    buf, surf_w, surf_h, left, top, right, bottom, 0.0, key.bg, 1.0,
                );

                let lum = 0.299 * (key.bg[0] as f32 / 255.0)
                    + 0.587 * (key.bg[1] as f32 / 255.0)
                    + 0.114 * (key.bg[2] as f32 / 255.0);
                let (rim_rgb, rim_a) = if lum > 0.72 {
                    ([0, 0, 0], 0.35)
                } else {
                    ([255, 255, 255], 0.28)
                };
                let stroke = (1.1 * box_factor).max(1.0);
                draw_stroked_rrect(
                    buf, surf_w, surf_h, left, top, right, bottom, 0.0, stroke, rim_rgb, rim_a,
                );
            } else {
                // Smooth analytic SDF elevation shadow + rounded card + subtle glass rim
                let spread = (if is_macos { 5.2 } else { 6.0 }) * box_factor;
                let y_off = (if is_macos { 2.2 } else { 1.8 }) * box_factor;
                let max_a = if is_macos { 0.28 } else { 0.32 };
                draw_soft_shadow(
                    buf, surf_w, surf_h, left, top, right, bottom, radius, spread, y_off, max_a,
                    false,
                );
                draw_filled_rrect(
                    buf, surf_w, surf_h, left, top, right, bottom, radius, key.bg, 1.0,
                );
                let rim_alpha = if is_macos { 0.10 } else { 0.22 };
                let stroke = (1.0 * box_factor).max(1.0);
                draw_stroked_rrect(
                    buf,
                    surf_w,
                    surf_h,
                    left,
                    top,
                    right,
                    bottom,
                    radius,
                    stroke,
                    [255, 255, 255],
                    rim_alpha,
                );
            }
        }

        // Optional classic Win8-style inner inset border (works on both System & Solid)
        if key.inner_border {
            let inset = (2.5 * dpi_scale).round().max(2.0);
            let stroke = (1.0 * dpi_scale).max(1.0);
            let i_left = left + inset;
            let i_top = top + inset;
            let i_right = right - inset;
            let i_bottom = bottom - inset;
            if i_right > i_left + 2.0 && i_bottom > i_top + 2.0 {
                let (inner_rgb, inner_a) = if key.system_material_active {
                    if key.is_dark {
                        ([255, 255, 255], 0.28)
                    } else {
                        ([0, 0, 0], 0.24)
                    }
                } else {
                    let lum = 0.299 * (key.bg[0] as f32 / 255.0)
                        + 0.587 * (key.bg[1] as f32 / 255.0)
                        + 0.114 * (key.bg[2] as f32 / 255.0);
                    if lum > 0.72 {
                        ([0, 0, 0], 0.30)
                    } else {
                        ([255, 255, 255], 0.36)
                    }
                };

                let inner_r = if key.system_material_active {
                    if corner_ratio > 0.05 {
                        // Match Win11 DWMWCP_ROUNDSMALL (~4px logical outer radius) concentrically
                        (4.0 * dpi_scale - inset).max(1.0)
                    } else {
                        0.0
                    }
                } else {
                    let max_r = (card_w.min(card_h) as f32) * 0.5;
                    let outer_r = (card_h as f32 * 0.5 * corner_ratio).min(max_r);
                    if outer_r <= 0.5 {
                        0.0
                    } else {
                        (outer_r - inset).max(1.0)
                    }
                };

                draw_stroked_rrect(
                    buf, surf_w, surf_h, i_left, i_top, i_right, i_bottom, inner_r, stroke,
                    inner_rgb, inner_a,
                );
            }
        }

        // Foreground glyph: crisp analytic SDF CapsLock arrow OR pure-CPU DirectWrite text
        if key.is_caps_arrow {
            draw_caps_lock_arrow(
                buf, surf_w, surf_h, left, top, right, bottom, font_size, dpi_scale, key.fg,
            );
        } else {
            let weight = match key.theme {
                BadgeTheme::Win8Classic | BadgeTheme::MacOsPill => DWRITE_FONT_WEIGHT_BOLD,
                BadgeTheme::FluentCapsule => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            };
            let wide_text: Vec<u16> = key.text.encode_utf16().collect();
            let optical_y = -0.5 * dpi_scale;
            let fg_lum = 0.299 * (key.fg[0] as f32 / 255.0)
                + 0.587 * (key.fg[1] as f32 / 255.0)
                + 0.114 * (key.fg[2] as f32 / 255.0);
            let gamma_exp = if fg_lum > 0.5 { 0.84 } else { 0.88 };

            let mut target = CpuTextTarget {
                buf,
                sw: surf_w,
                sh: surf_h,
                fg: key.fg,
                gamma_exp,
            };

            unsafe {
                let text_format = self
                    .dwrite_factory
                    .CreateTextFormat(
                        w!("Microsoft YaHei UI"),
                        None,
                        weight,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        font_size,
                        w!("zh-CN"),
                    )
                    .map_err(|e| e.to_string())?;
                let _ = text_format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = text_format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = text_format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);

                let layout = self
                    .dwrite_factory
                    .CreateTextLayout(&wide_text, &text_format, card_w as f32, card_h as f32)
                    .map_err(|e| e.to_string())?;

                layout
                    .Draw(
                        Some(&mut target as *mut CpuTextTarget<'_> as *const c_void),
                        &self.text_renderer,
                        left,
                        top + optical_y,
                    )
                    .map_err(|e| e.to_string())?;
            }
        }

        // Sharp system-material badges (Win8 preset) use our companion outer shadow window
        let needs_ext_shadow = key.system_material_active && corner_ratio <= 0.05;
        if needs_ext_shadow {
            self.render_external_shadow(card_w, card_h, dpi_scale)?;
            self.ext_shadow_active = true;
        } else {
            if self.shadow_shown {
                unsafe {
                    let _ = ShowWindow(self.shadow_hwnd, SW_HIDE);
                }
                self.shadow_shown = false;
            }
            self.ext_shadow_active = false;
        }

        Ok(())
    }

    fn query_monitor_dpi_and_bounds(caret: ScreenRect, full_monitor: bool) -> (u32, RECT) {
        let probe_pt = POINT {
            x: caret.left,
            y: caret.top,
        };
        unsafe {
            let hmon = MonitorFromPoint(probe_pt, MONITOR_DEFAULTTONEAREST);
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let bounds = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                if full_monitor {
                    mi.rcMonitor
                } else {
                    mi.rcWork
                }
            } else {
                RECT {
                    left: -32000,
                    top: -32000,
                    right: 32000,
                    bottom: 32000,
                }
            };
            (dpi_x.max(96), bounds)
        }
    }

    fn compute_target_origin(
        &self,
        caret: ScreenRect,
        dpi: u32,
        work_rect: RECT,
        cfg: &AppConfig,
    ) -> (i32, i32) {
        let dpi_scale = dpi as f32 / 96.0;
        let ox = (cfg.offset_x as f32 * dpi_scale).round() as i32;
        let oy = (cfg.offset_y as f32 * dpi_scale).round() as i32;

        let (mut card_x, mut card_y) = match cfg.anchor {
            BadgeAnchor::BottomRight => (caret.right + ox, caret.bottom + oy),
            BadgeAnchor::TopRight => (caret.right + ox, caret.top - self.card_h - oy),
            BadgeAnchor::BottomLeft => (caret.left - self.card_w - ox, caret.bottom + oy),
            BadgeAnchor::TopLeft => (caret.left - self.card_w - ox, caret.top - self.card_h - oy),
        };

        if card_x + self.card_w > work_rect.right {
            card_x = caret.left - self.card_w - ox.abs();
        }
        if card_x < work_rect.left {
            card_x = work_rect.left + 4;
        }
        if card_y + self.card_h > work_rect.bottom {
            card_y = caret.top - self.card_h - oy.abs();
        }
        if card_y < work_rect.top {
            card_y = work_rect.top + 4;
        }

        (card_x - self.shadow_pad, card_y - self.shadow_pad)
    }

    pub fn show_at(
        &mut self,
        timer_owner: HWND,
        status: InputStatus,
        caret: ScreenRect,
        cfg: &AppConfig,
        full_monitor_clamp: bool,
    ) {
        let (dpi, work_rect) = Self::query_monitor_dpi_and_bounds(caret, full_monitor_clamp);
        let is_dark = detect_system_dark_mode();
        self.sync_dwm_backdrop(cfg.backdrop, cfg.corner_radius > 0.05, is_dark);

        let effective_fg =
            if self.system_material_active && cfg.auto_text_color && cfg.material_tint < 0.45 {
                if is_dark {
                    [246, 248, 252]
                } else {
                    [24, 28, 36]
                }
            } else {
                cfg.color_text
            };

        let key = RenderKey {
            text: status.display_text(cfg),
            is_caps_arrow: status.is_caps_arrow(),
            bg: status.badge_color(cfg),
            fg: effective_fg,
            theme: cfg.theme,
            system_material_active: self.system_material_active,
            dwm_native_border: self.dwm_native_border,
            inner_border: cfg.inner_border,
            is_dark,
            tint_milli: (cfg.material_tint * 1000.0).round() as u32,
            dpi,
            badge_height_deci: (cfg.badge_height * 10.0).round() as u32,
            font_size_deci: (cfg.font_size * 10.0).round() as u32,
            aspect_ratio_milli: (cfg.aspect_ratio * 1000.0).round() as u32,
            corner_radius_milli: (cfg.corner_radius * 1000.0).round() as u32,
        };

        if self.cached_key.as_ref() != Some(&key) {
            if self.render_surface(&key).is_err() {
                return;
            }
            self.cached_key = Some(key);
        }

        let (tx, ty) = self.compute_target_origin(caret, dpi, work_rect, cfg);
        self.target_x = tx;
        self.target_y = ty;
        let dpi_scale = dpi as f32 / 96.0;
        self.float_px = match cfg.theme {
            BadgeTheme::FluentCapsule | BadgeTheme::MacOsPill => (4.0 * dpi_scale).round() as i32,
            BadgeTheme::Win8Classic => 0,
        };
        self.max_opacity = if self.system_material_active {
            1.0
        } else {
            cfg.opacity
        };
        self.hold_ms = cfg.duration_ms;

        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            match self.phase {
                AnimPhase::Hold | AnimPhase::FadeIn { .. } if self.current_alpha > 0.7 => {
                    self.current_alpha = self.max_opacity;
                    self.phase = AnimPhase::Hold;
                    let _ = KillTimer(Some(timer_owner), TIMER_ID_ANIM);
                    self.commit_layered_frame(self.current_alpha, 0, true);
                    let _ = SetTimer(Some(timer_owner), TIMER_ID_HOLD, self.hold_ms, None);
                }
                _ => {
                    self.phase = AnimPhase::FadeIn {
                        start: Instant::now(),
                        duration_ms: 80.0,
                    };
                    self.commit_layered_frame(0.15 * self.max_opacity, self.float_px, true);
                    let _ = SetTimer(Some(timer_owner), TIMER_ID_ANIM, 8, None);
                }
            }
        }
    }

    pub fn is_active_for_follow(&self) -> bool {
        matches!(self.phase, AnimPhase::FadeIn { .. } | AnimPhase::Hold)
    }

    pub fn is_hidden(&self) -> bool {
        self.phase == AnimPhase::Hidden
    }

    pub fn relocate_to(&mut self, caret: ScreenRect, cfg: &AppConfig, full_monitor_clamp: bool) {
        if self.is_hidden() {
            return;
        }
        let (dpi, work_rect) = Self::query_monitor_dpi_and_bounds(caret, full_monitor_clamp);
        let (new_tx, new_ty) = self.compute_target_origin(caret, dpi, work_rect, cfg);
        if new_tx != self.target_x || new_ty != self.target_y {
            self.target_x = new_tx;
            self.target_y = new_ty;
            // During Hold there is no active animation timer, so commit immediately;
            // during FadeIn / FadeOut the 8ms animation tick paints the updated coordinates.
            if self.phase == AnimPhase::Hold {
                self.commit_layered_frame(self.current_alpha, 0, false);
            }
        }
    }

    pub fn fade_out_fast(&mut self, timer_owner: HWND) {
        if matches!(self.phase, AnimPhase::Hidden | AnimPhase::FadeOut { .. }) {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            self.phase = AnimPhase::FadeOut {
                start: Instant::now(),
                duration_ms: 60.0,
                from_alpha: self.current_alpha.max(0.05),
                drift_px: 0,
            };
            let _ = SetTimer(Some(timer_owner), TIMER_ID_ANIM, 8, None);
        }
    }

    pub fn fade_out_normal(&mut self, timer_owner: HWND) {
        if matches!(self.phase, AnimPhase::Hidden | AnimPhase::FadeOut { .. }) {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            self.phase = AnimPhase::FadeOut {
                start: Instant::now(),
                duration_ms: 135.0,
                from_alpha: self.current_alpha.max(0.06),
                drift_px: (self.float_px / 2).max(1),
            };
            let _ = SetTimer(Some(timer_owner), TIMER_ID_ANIM, 8, None);
        }
    }

    pub fn hide_immediate(&mut self, timer_owner: HWND) {
        if self.phase == AnimPhase::Hidden && !self.is_shown && !self.shadow_shown {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_ANIM);
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            if self.is_shown {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            if self.shadow_shown {
                let _ = ShowWindow(self.shadow_hwnd, SW_HIDE);
            }
        }
        self.is_shown = false;
        self.shadow_shown = false;
        self.current_alpha = 0.0;
        self.phase = AnimPhase::Hidden;
    }

    pub fn on_hold_timeout(&mut self, timer_owner: HWND) {
        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            if self.phase == AnimPhase::Hold {
                self.phase = AnimPhase::FadeOut {
                    start: Instant::now(),
                    duration_ms: 145.0,
                    from_alpha: self.current_alpha.max(0.1),
                    drift_px: (self.float_px / 2).max(1),
                };
                let _ = SetTimer(Some(timer_owner), TIMER_ID_ANIM, 8, None);
            }
        }
    }

    pub fn on_anim_tick(&mut self, timer_owner: HWND) {
        match self.phase {
            AnimPhase::FadeIn { start, duration_ms } => {
                let t = (start.elapsed().as_secs_f32() * 1000.0 / duration_ms).clamp(0.0, 1.0);
                let ease = 1.0 - (1.0 - t).powi(3);
                let alpha = self.max_opacity * ease;
                let y_off = ((1.0 - ease) * self.float_px as f32).round() as i32;
                self.current_alpha = alpha;
                self.commit_layered_frame(alpha, y_off, false);

                if t >= 1.0 {
                    self.phase = AnimPhase::Hold;
                    self.current_alpha = self.max_opacity;
                    unsafe {
                        let _ = KillTimer(Some(timer_owner), TIMER_ID_ANIM);
                        let _ = SetTimer(Some(timer_owner), TIMER_ID_HOLD, self.hold_ms, None);
                    }
                }
            }
            AnimPhase::FadeOut {
                start,
                duration_ms,
                from_alpha,
                drift_px,
            } => {
                let t = (start.elapsed().as_secs_f32() * 1000.0 / duration_ms).clamp(0.0, 1.0);
                let ease = (1.0 - t).powi(2);
                let alpha = from_alpha * ease;
                let y_off = ((1.0 - ease) * drift_px as f32).round() as i32;
                self.current_alpha = alpha;

                if t >= 1.0 || alpha <= 0.01 {
                    self.hide_immediate(timer_owner);
                } else {
                    self.commit_layered_frame(alpha, y_off, false);
                }
            }
            AnimPhase::Hold | AnimPhase::Hidden => unsafe {
                let _ = KillTimer(Some(timer_owner), TIMER_ID_ANIM);
            },
        }
    }

    fn commit_layered_frame(&mut self, alpha: f32, y_offset: i32, ensure_topmost: bool) {
        if self.dib.is_invalid() || self.surf_w <= 0 || self.surf_h <= 0 {
            return;
        }
        let byte_alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        let dst_pt = POINT {
            x: self.target_x,
            y: self.target_y + y_offset,
        };
        let size = SIZE {
            cx: self.surf_w,
            cy: self.surf_h,
        };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: byte_alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let need_show_shadow = self.ext_shadow_active
            && !self.shadow_dib.is_invalid()
            && self.shadow_surf_w > 0
            && self.shadow_surf_h > 0;

        unsafe {
            if need_show_shadow {
                let sh_dst = POINT {
                    x: self.target_x - self.ext_shadow_pad,
                    y: self.target_y + y_offset - self.ext_shadow_pad,
                };
                let sh_size = SIZE {
                    cx: self.shadow_surf_w,
                    cy: self.shadow_surf_h,
                };
                let _ = UpdateLayeredWindow(
                    self.shadow_hwnd,
                    None,
                    Some(&sh_dst),
                    Some(&sh_size),
                    Some(self.shadow_dc),
                    Some(&src_pt),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
            }

            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&dst_pt),
                Some(&size),
                Some(self.mem_dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            if ensure_topmost || !self.is_shown || (need_show_shadow && !self.shadow_shown) {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                self.is_shown = true;
                if need_show_shadow {
                    let _ = SetWindowPos(
                        self.shadow_hwnd,
                        Some(self.hwnd),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    self.shadow_shown = true;
                }
            }
        }
    }
}

impl Drop for BadgeOverlay {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_invalid() {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = DestroyWindow(self.hwnd);
            }
            if !self.shadow_hwnd.is_invalid() {
                let _ = ShowWindow(self.shadow_hwnd, SW_HIDE);
                let _ = DestroyWindow(self.shadow_hwnd);
            }
            if !self.dib.is_invalid() {
                let _ = SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.dib.into());
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.shadow_dib.is_invalid() {
                let _ = SelectObject(self.shadow_dc, self.shadow_old_obj);
                let _ = DeleteObject(self.shadow_dib.into());
            }
            if !self.shadow_dc.is_invalid() {
                let _ = DeleteDC(self.shadow_dc);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_sdf_and_directwrite_render_win8_shadow_caps_arrow_and_cjk_text() {
        let mut overlay = BadgeOverlay::new().expect("BadgeOverlay::new");

        // 1. Sharp Win8 system-material key with inner border and CapsLock SDF arrow
        let win8_key = RenderKey {
            text: "⇪",
            is_caps_arrow: true,
            bg: [212, 107, 8],
            fg: [24, 28, 36],
            theme: BadgeTheme::Win8Classic,
            system_material_active: true,
            dwm_native_border: true,
            inner_border: true,
            is_dark: false,
            tint_milli: 0,
            dpi: 96,
            badge_height_deci: 260,
            font_size_deci: 120,
            aspect_ratio_milli: 1000,
            corner_radius_milli: 0,
        };
        overlay
            .render_surface(&win8_key)
            .expect("render Win8 sharp system material + CapsLock arrow");
        assert!(overlay.ext_shadow_active);
        assert!(overlay.ext_shadow_pad >= 8);
        assert!(!overlay.shadow_bits.is_null());
        assert!(!overlay.surf_bits.is_null());

        let sw = overlay.shadow_surf_w as usize;
        let sh = overlay.shadow_surf_h as usize;
        let pad = overlay.ext_shadow_pad as usize;
        let cw = overlay.card_w as usize;
        let ch = overlay.card_h as usize;
        let sbuf = unsafe { std::slice::from_raw_parts(overlay.shadow_bits, sw * sh) };

        // Interior behind Mica card must remain 100% transparent (0x00000000)
        for y in pad..(pad + ch) {
            for x in pad..(pad + cw) {
                assert_eq!(sbuf[y * sw + x], 0, "interior pixel ({x},{y}) must be transparent");
            }
        }
        // Exterior rim directly below the card must contain smooth non-zero drop shadow pixels
        let below_y = pad + ch + 1;
        let mid_x = pad + cw / 2;
        assert_ne!(sbuf[below_y * sw + mid_x], 0);

        // CapsLock SDF arrow center pixel must be drawn
        let main_buf = unsafe {
            std::slice::from_raw_parts(
                overlay.surf_bits,
                (overlay.surf_w as usize) * (overlay.surf_h as usize),
            )
        };
        assert_ne!(main_buf[(ch / 2) * cw + (cw / 2)], 0);

        // 2. macOS solid rounded pill with CJK DirectWrite glyph ("中")
        let mac_key = RenderKey {
            text: "中",
            is_caps_arrow: false,
            bg: [0, 122, 255],
            fg: [255, 255, 255],
            theme: BadgeTheme::MacOsPill,
            system_material_active: false,
            dwm_native_border: false,
            inner_border: false,
            is_dark: false,
            tint_milli: 0,
            dpi: 144, // 150% DPI
            badge_height_deci: 260,
            font_size_deci: 120,
            aspect_ratio_milli: 1300,
            corner_radius_milli: 1000,
        };
        let t0 = Instant::now();
        overlay
            .render_surface(&mac_key)
            .expect("render macOS solid pill + DirectWrite CJK glyph");
        let elapsed_us = t0.elapsed().as_micros();
        assert!(!overlay.ext_shadow_active);
        assert!(
            elapsed_us < 50_000,
            "CPU SDF + DirectWrite render unexpectedly slow: {elapsed_us} us"
        );

        // Verify white text pixels actually blended inside the blue macOS pill
        let mw = overlay.surf_w as usize;
        let mh = overlay.surf_h as usize;
        let mbuf = unsafe { std::slice::from_raw_parts(overlay.surf_bits, mw * mh) };
        let bright_text_pixels = mbuf
            .iter()
            .filter(|&&p| {
                let r = (p >> 16) & 0xFF;
                let g = (p >> 8) & 0xFF;
                let b = p & 0xFF;
                r > 200 && g > 200 && b > 200
            })
            .count();
        assert!(
            bright_text_pixels >= 12,
            "expected DirectWrite CJK glyph pixels, found only {bright_text_pixels}"
        );
    }
}
