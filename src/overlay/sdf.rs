pub(super) struct SurfaceMut<'a> {
    pub(super) buf: &'a mut [u32],
    pub(super) w: i32,
    pub(super) h: i32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct RectF {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) right: f32,
    pub(super) bottom: f32,
}

impl RectF {
    pub(super) fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub(super) fn offset(self, dx: f32, dy: f32) -> Self {
        Self {
            left: self.left + dx,
            top: self.top + dy,
            right: self.right + dx,
            bottom: self.bottom + dy,
        }
    }

    pub(super) fn inset(self, d: f32) -> Option<Self> {
        let r = Self {
            left: self.left + d,
            top: self.top + d,
            right: self.right - d,
            bottom: self.bottom - d,
        };
        (r.right > r.left + 2.0 && r.bottom > r.top + 2.0).then_some(r)
    }
}

/// Premultiplied BGRA SrcOver pixel blend directly into a 32-bit top-down DIB.
#[inline]
pub(super) fn blend_over(dst: &mut u32, r: u8, g: u8, b: u8, a: f32) {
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

#[inline]
pub(super) fn relative_luminance(rgb: [u8; 3]) -> f32 {
    0.299 * (rgb[0] as f32 / 255.0)
        + 0.587 * (rgb[1] as f32 / 255.0)
        + 0.114 * (rgb[2] as f32 / 255.0)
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
pub(super) fn draw_filled_rrect(
    surf: &mut SurfaceMut<'_>,
    rect: RectF,
    radius: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let hx = ((rect.right - rect.left) * 0.5).max(0.0);
    let hy = ((rect.bottom - rect.top) * 0.5).max(0.0);

    let x0 = (rect.left.floor() as i32 - 1).max(0);
    let y0 = (rect.top.floor() as i32 - 1).max(0);
    let x1 = (rect.right.ceil() as i32 + 1).min(surf.w);
    let y1 = (rect.bottom.ceil() as i32 + 1).min(surf.h);

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = (y * surf.w) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let dist = sd_rounded_box(px, py, cx, cy, hx, hy, radius);
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_over(
                    &mut surf.buf[row + x as usize],
                    rgb[0],
                    rgb[1],
                    rgb[2],
                    cov * alpha,
                );
            }
        }
    }
}

/// Renders an anti-aliased inset stroke border of width `stroke` along the inner edge of `rect`.
pub(super) fn draw_stroked_rrect(
    surf: &mut SurfaceMut<'_>,
    rect: RectF,
    radius: f32,
    stroke: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    let hs = stroke * 0.5;
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let hx = ((rect.right - rect.left) * 0.5 - hs).max(0.0);
    let hy = ((rect.bottom - rect.top) * 0.5 - hs).max(0.0);
    let mid_r = if radius <= 0.5 {
        0.0
    } else {
        (radius - hs).max(0.5)
    };

    let x0 = (rect.left.floor() as i32 - 1).max(0);
    let y0 = (rect.top.floor() as i32 - 1).max(0);
    let x1 = (rect.right.ceil() as i32 + 1).min(surf.w);
    let y1 = (rect.bottom.ceil() as i32 + 1).min(surf.h);

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = (y * surf.w) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d = sd_rounded_box(px, py, cx, cy, hx, hy, mid_r).abs() - hs;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_over(
                    &mut surf.buf[row + x as usize],
                    rgb[0],
                    rgb[1],
                    rgb[2],
                    cov * alpha,
                );
            }
        }
    }
}

/// Renders a smooth Gaussian-like analytic SDF drop shadow around `rect`.
pub(super) fn draw_soft_shadow(
    surf: &mut SurfaceMut<'_>,
    rect: RectF,
    radius: f32,
    spread: f32,
    y_offset: f32,
    max_alpha: f32,
    skip_interior: bool,
) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5 + y_offset;
    let hx = ((rect.right - rect.left) * 0.5).max(0.0);
    let hy = ((rect.bottom - rect.top) * 0.5).max(0.0);

    let x0 = ((rect.left - spread).floor() as i32).max(0);
    let y0 = ((rect.top + y_offset - spread).floor() as i32).max(0);
    let x1 = ((rect.right + spread).ceil() as i32).min(surf.w);
    let y1 = ((rect.bottom + y_offset + spread).ceil() as i32).min(surf.h);

    let card_x0 = rect.left.round() as i32;
    let card_y0 = rect.top.round() as i32;
    let card_x1 = rect.right.round() as i32;
    let card_y1 = rect.bottom.round() as i32;

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = (y * surf.w) as usize;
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
                blend_over(&mut surf.buf[row + x as usize], 0, 0, 0, a);
            }
        }
    }
}

/// Renders a crisp analytic SDF macOS-style CapsLock up-arrow + base bar.
pub(super) fn draw_caps_lock_arrow(
    surf: &mut SurfaceMut<'_>,
    rect: RectF,
    font_size: f32,
    dpi_scale: f32,
    fg: [u8; 3],
) {
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5;
    let s = (font_size * 0.96).min((rect.bottom - rect.top) * 0.62);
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
    let x1 = ((cx + head_half_w).ceil() as i32 + 2).min(surf.w);
    let y1 = (bar_bottom.ceil() as i32 + 2).min(surf.h);

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = (y * surf.w) as usize;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let d_tri = sd_triangle(px, py, tri_a, tri_b, tri_c);
            let d_stem = sd_rounded_box(px, py, cx, stem_cy, stem_half_w, stem_hy, 0.0);
            let d_bar = sd_rounded_box(px, py, cx, bar_cy, stem_half_w, bar_hy, bar_r);
            let d = d_tri.min(d_stem).min(d_bar);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_over(&mut surf.buf[row + x as usize], fg[0], fg[1], fg[2], cov);
            }
        }
    }
}
