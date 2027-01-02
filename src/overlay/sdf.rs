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

/// Reusable scratch buffers for separable 2D Gaussian shadow rendering (zero per-render heap allocs).
#[derive(Default)]
pub(super) struct ShadowScratch {
    mask: Vec<f32>,
    horiz: Vec<f32>,
    kernel: Vec<f32>,
    row_acc: Vec<f32>,
}

/// Premultiplied BGRA SrcOver pixel blend directly into a 32-bit top-down DIB.
#[inline]
pub(super) fn blend_over(dst: &mut u32, r: u8, g: u8, b: u8, a: f32) {
    if a <= 0.0005 {
        return;
    }
    let src_a = a.min(1.0);
    if src_a >= 0.9995 {
        *dst = (255u32 << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        return;
    }

    let cur = *dst;
    if cur == 0 {
        let oa = (src_a * 255.0).round() as u32;
        let or = ((r as f32) * src_a).round() as u32;
        let og = ((g as f32) * src_a).round() as u32;
        let ob = ((b as f32) * src_a).round() as u32;
        *dst = (oa << 24) | (or.min(oa) << 16) | (og.min(oa) << 8) | ob.min(oa);
        return;
    }

    let da = ((cur >> 24) & 0xFF) as f32;
    let dr = ((cur >> 16) & 0xFF) as f32;
    let dg = ((cur >> 8) & 0xFF) as f32;
    let db = (cur & 0xFF) as f32;

    let inv = 1.0 - src_a;
    let oa = (src_a * 255.0 + da * inv).clamp(0.0, 255.0);
    let or = ((r as f32) * src_a + dr * inv).clamp(0.0, oa);
    let og = ((g as f32) * src_a + dg * inv).clamp(0.0, oa);
    let ob = ((b as f32) * src_a + db * inv).clamp(0.0, oa);

    *dst = ((oa.round() as u32) << 24)
        | ((or.round() as u32) << 16)
        | ((og.round() as u32) << 8)
        | (ob.round() as u32);
}

/// Signed distance to an axis-aligned rounded rectangle centered at `(cx, cy)` with
/// half-extents `(hx, hy)` and corner radius `r`. Negative inside, positive outside.
#[inline]
fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let r = r.min(hx).min(hy).max(0.0);
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - r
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

    // Strictly interior band where stroke coverage is guaranteed 0.0 (skips ~70% of pixels).
    let eff_r = if radius <= 0.5 { 0.0 } else { radius };
    let mid_y_min = rect.top + eff_r.max(stroke) + 1.0;
    let mid_y_max = rect.bottom - eff_r.max(stroke) - 1.0;
    let skip_x0 = (rect.left + stroke + 1.0).ceil() as i32;
    let skip_x1 = (rect.right - stroke - 1.0).floor() as i32;

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let row = (y * surf.w) as usize;
        let can_skip_mid = py >= mid_y_min && py <= mid_y_max && skip_x0 < skip_x1;
        let mut x = x0;
        while x < x1 {
            if can_skip_mid && x == skip_x0 {
                x = skip_x1;
                continue;
            }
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
            x += 1;
        }
    }
}

/// Renders a true 2D separable Gaussian-blurred drop shadow from the anti-aliased SDF
/// silhouette of `rect`, reusing caller-provided scratch buffers to avoid per-render allocations.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_soft_shadow(
    surf: &mut SurfaceMut<'_>,
    scratch: &mut ShadowScratch,
    rect: RectF,
    radius: f32,
    sigma: f32,
    y_offset: f32,
    max_alpha: f32,
    skip_interior: bool,
) {
    let w = surf.w as usize;
    let h = surf.h as usize;
    let Some(total) = w.checked_mul(h) else {
        return;
    };
    if total == 0 || sigma <= 0.1 || max_alpha <= 0.001 {
        return;
    }

    let raw_hx = ((rect.right - rect.left) * 0.5).max(0.0);
    let raw_hy = ((rect.bottom - rect.top) * 0.5).max(0.0);
    let inset = if skip_interior {
        0.0
    } else {
        (sigma * 0.10).min(raw_hx * 0.25).min(raw_hy * 0.25)
    };
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5 + y_offset;
    let hx = (raw_hx - inset).max(0.0);
    let hy = (raw_hy - inset).max(0.0);
    let eff_r = (radius - inset).max(0.0);

    // 1. Rasterize anti-aliased SDF silhouette of the shadow caster into a flat f32 mask.
    scratch.mask.clear();
    scratch.mask.resize(total, 0.0);
    let mx0 = ((cx - hx).floor() as i32 - 1).max(0) as usize;
    let my0 = ((cy - hy).floor() as i32 - 1).max(0) as usize;
    let mx1 = ((cx + hx).ceil() as i32 + 1).min(surf.w) as usize;
    let my1 = ((cy + hy).ceil() as i32 + 1).min(surf.h) as usize;

    for y in my0..my1 {
        let py = y as f32 + 0.5;
        let row = y * w;
        for x in mx0..mx1 {
            let px = x as f32 + 0.5;
            let dist = sd_rounded_box(px, py, cx, cy, hx, hy, eff_r);
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                scratch.mask[row + x] = cov;
            }
        }
    }

    // 2. Normalized 1D Gaussian kernel (radius = 2.8 * sigma, up to 128px for high-DPI large badges).
    let kr = (sigma * 2.8).ceil().clamp(1.0, 128.0) as usize;
    let inv_two_sigma2 = 0.5 / (sigma * sigma);
    scratch.kernel.clear();
    scratch.kernel.resize(kr + 1, 0.0);
    scratch.kernel[0] = 1.0;
    let mut ksum = 1.0f32;
    for (d, slot) in scratch.kernel.iter_mut().enumerate().skip(1) {
        let v = (-(d as f32 * d as f32) * inv_two_sigma2).exp();
        *slot = v;
        ksum += 2.0 * v;
    }
    let inv_ksum = 1.0 / ksum;
    for v in &mut scratch.kernel {
        *v *= inv_ksum;
    }

    // 3. Horizontal 1D Gaussian pass (only over rows and non-zero mask columns).
    scratch.horiz.clear();
    scratch.horiz.resize(total, 0.0);
    let hx0 = mx0.saturating_sub(kr);
    let hx1 = (mx1 + kr).min(w);
    let kernel = &scratch.kernel;
    for y in my0..my1 {
        let row = y * w;
        let src_row = &scratch.mask[row..row + w];
        let dst_row = &mut scratch.horiz[row..row + w];
        for (x, out_px) in dst_row.iter_mut().enumerate().take(hx1).skip(hx0) {
            let sx0 = x.saturating_sub(kr).max(mx0);
            let sx1 = (x + kr + 1).min(mx1);
            let mut acc = 0.0f32;
            for (sx, &sv) in src_row.iter().enumerate().take(sx1).skip(sx0) {
                acc += sv * kernel[x.abs_diff(sx)];
            }
            *out_px = acc;
        }
    }

    // 4. Vertical 1D Gaussian pass inverted to `y -> sy -> contiguous x` for linear L1/SIMD access.
    let vy0 = my0.saturating_sub(kr);
    let vy1 = (my1 + kr).min(h);
    let span = hx1.saturating_sub(hx0);
    if span == 0 {
        return;
    }
    let card_x0 = rect.left.round() as i32;
    let card_y0 = rect.top.round() as i32;
    let card_x1 = rect.right.round() as i32;
    let card_y1 = rect.bottom.round() as i32;
    let horiz = &scratch.horiz;
    if scratch.row_acc.len() < span {
        scratch.row_acc.resize(span, 0.0);
    }
    let row_acc = &mut scratch.row_acc[..span];

    for y in vy0..vy1 {
        row_acc.fill(0.0);
        let sy0 = y.saturating_sub(kr).max(my0);
        let sy1 = (y + kr + 1).min(my1);
        for sy in sy0..sy1 {
            let kw = kernel[y.abs_diff(sy)];
            let src = &horiz[sy * w + hx0..sy * w + hx1];
            for (acc, &v) in row_acc.iter_mut().zip(src.iter()) {
                *acc += v * kw;
            }
        }

        let row = y * w;
        let in_card_y = skip_interior && (y as i32) >= card_y0 && (y as i32) < card_y1;
        for (i, &acc) in row_acc.iter().enumerate() {
            let x = hx0 + i;
            if in_card_y && (x as i32) >= card_x0 && (x as i32) < card_x1 {
                continue;
            }
            let a = max_alpha * acc;
            if a > 0.001 {
                blend_over(&mut surf.buf[row + x], 15, 20, 30, a);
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

    let clip_x0 = (rect.left.floor() as i32).max(0);
    let clip_y0 = (rect.top.floor() as i32).max(0);
    let clip_x1 = (rect.right.ceil() as i32).min(surf.w);
    let clip_y1 = (rect.bottom.ceil() as i32).min(surf.h);

    let x0 = ((cx - head_half_w).floor() as i32 - 2).max(clip_x0);
    let y0 = (arrow_top.floor() as i32 - 2).max(clip_y0);
    let x1 = ((cx + head_half_w).ceil() as i32 + 2).min(clip_x1);
    let y1 = (bar_bottom.ceil() as i32 + 2).min(clip_y1);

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
