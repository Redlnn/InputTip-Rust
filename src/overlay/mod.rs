mod sdf;
mod text;

use ime_cue::config::{
    AppConfig, BackdropMaterial, BadgeAnchor, BadgeTheme, BadgeVisualStyle, SystemBackdropSupport,
    detect_system_dark_mode, resolve_system_ui_font, system_backdrop_support,
};
use ime_cue::state_machine::{InputStatus, ScreenRect};
use sdf::{
    RectF, ShadowScratch, SurfaceMut, draw_caps_lock_arrow, draw_filled_rrect, draw_soft_shadow,
    draw_stroked_rrect,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::time::Instant;
use text::{TextDrawStyle, TextFormatCache, create_cpu_text_renderer, draw_badge_text};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory, IDWriteTextRenderer,
};
use windows::Win32::Graphics::Dwm::{
    DWMWINDOWATTRIBUTE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW,
    HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, CreateWindowExW, DefWindowProcW, DeferWindowPos, DestroyWindow,
    EndDeferWindowPos, HWND_TOPMOST, KillTimer, MA_NOACTIVATE, RegisterClassW, SW_HIDE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SetTimer, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_MOUSEACTIVATE,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};
use windows::core::{PCWSTR, w};

const OVERLAY_CLASS_NAME: PCWSTR = w!("ImeCueOverlayWnd");
pub const TIMER_ID_ANIM: usize = 0x2001;
pub const TIMER_ID_HOLD: usize = 0x2002;

/// RAII 32-bit top-down premultiplied BGRA DIB surface backed by a GDI memory DC.
struct DibSurface {
    dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl DibSurface {
    fn new() -> Option<Self> {
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return None;
        }
        Some(Self {
            dc,
            dib: HBITMAP::default(),
            old_obj: HGDIOBJ::default(),
            bits: null_mut(),
            w: 0,
            h: 0,
        })
    }

    fn release_dib(&mut self) {
        if !self.dib.is_invalid() {
            unsafe {
                let _ = SelectObject(self.dc, self.old_obj);
                let _ = DeleteObject(self.dib.into());
            }
            self.dib = HBITMAP::default();
            self.old_obj = HGDIOBJ::default();
            self.bits = null_mut();
            self.w = 0;
            self.h = 0;
        }
    }

    fn ensure(&mut self, w: i32, h: i32) -> Option<SurfaceMut<'_>> {
        if w <= 0 || h <= 0 {
            return None;
        }
        let pixel_count = (w as usize).checked_mul(h as usize)?;

        if self.w != w || self.h != h || self.dib.is_invalid() || self.bits.is_null() {
            self.release_dib();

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
            let dib = unsafe {
                CreateDIBSection(Some(self.dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            }
            .ok()?;
            if bits.is_null() {
                unsafe {
                    let _ = DeleteObject(dib.into());
                }
                return None;
            }

            let old_obj = unsafe { SelectObject(self.dc, dib.into()) };
            if old_obj.is_invalid() || old_obj.0 == (-1isize as *mut c_void) {
                unsafe {
                    let _ = DeleteObject(dib.into());
                }
                return None;
            }

            self.old_obj = old_obj;
            self.dib = dib;
            self.bits = bits as *mut u32;
            self.w = w;
            self.h = h;
        }
        let buf = unsafe { std::slice::from_raw_parts_mut(self.bits, pixel_count) };
        Some(SurfaceMut { buf, w, h })
    }

    fn is_ready(&self) -> bool {
        !self.dib.is_invalid() && !self.bits.is_null() && self.w > 0 && self.h > 0
    }

    fn size(&self) -> SIZE {
        SIZE {
            cx: self.w,
            cy: self.h,
        }
    }

    fn as_slice(&self) -> &[u32] {
        unsafe { std::slice::from_raw_parts(self.bits, (self.w as usize) * (self.h as usize)) }
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        self.release_dib();
        if !self.dc.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.dc);
            }
        }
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
    dpi: u32,
    badge_height_deci: u32,
    font_family: String,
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

#[derive(Debug, Clone, Copy)]
struct CachedMonitorMetrics {
    rc_monitor: RECT,
    rc_work: RECT,
    dpi: u32,
}

impl CachedMonitorMetrics {
    #[inline]
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.rc_monitor.left
            && x < self.rc_monitor.right
            && y >= self.rc_monitor.top
            && y < self.rc_monitor.bottom
    }

    #[inline]
    fn clamp_bounds(&self, cx: i32, cy: i32, full_monitor: bool) -> RECT {
        let center_outside_work = cx < self.rc_work.left
            || cx >= self.rc_work.right
            || cy < self.rc_work.top
            || cy >= self.rc_work.bottom;
        if full_monitor || center_outside_work {
            self.rc_monitor
        } else {
            self.rc_work
        }
    }
}

const BADGE_CACHE_SLOTS: usize = 6;

struct CachedBadgeBitmap {
    key: RenderKey,
    surf_w: i32,
    surf_h: i32,
    card_w: i32,
    card_h: i32,
    shadow_pad: i32,
    pixels: Vec<u32>,
}

pub struct BadgeOverlay {
    hwnd: HWND,
    // Lazily created ONLY for sharp (non-rounded) system-material badges (Win8 preset),
    // saving a Win32 HWND + GDI DC permanently on Fluent/macOS presets.
    shadow_hwnd: Option<HWND>,
    dwrite_factory: IDWriteFactory,
    text_renderer: IDWriteTextRenderer,
    text_format_cache: TextFormatCache,
    alpha_scratch: Vec<u8>,
    shadow_scratch: ShadowScratch,

    main_surface: DibSurface,
    shadow_surface: Option<DibSurface>,
    ext_shadow_pad: i32,
    ext_shadow_active: bool,
    ext_shadow_key: Option<(i32, i32, u32)>,

    shadow_pad: i32,
    card_w: i32,
    card_h: i32,
    active_key: Option<RenderKey>,
    badge_cache: Vec<CachedBadgeBitmap>,
    cached_dark_mode: Option<bool>,
    cached_system_font: Option<String>,
    cached_monitor: Option<CachedMonitorMetrics>,
    applied_backdrop: Option<(BackdropMaterial, bool, bool)>,
    system_material_active: bool,
    dwm_native_border: bool,
    last_status: Option<InputStatus>,
    last_dpi: u32,
    last_committed: Option<(i32, i32, u8)>,

    target_x: i32,
    target_y: i32,
    current_y_offset: i32,
    no_float: bool,
    float_px: i32,
    max_opacity: f32,
    current_alpha: f32,
    hold_ms: u32,
    is_shown: bool,
    shadow_shown: bool,
    vsync_driven: bool,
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

fn create_overlay_hwnd() -> Option<HWND> {
    unsafe {
        let hinstance = GetModuleHandleW(None).ok()?;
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
        .ok()
    }
}

fn reset_dwm_to_solid(hwnd: HWND) {
    unsafe {
        let sbt_none: i32 = 1; // DWMSBT_NONE
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(38),
            &sbt_none as *const _ as *const c_void,
            size_of::<i32>() as u32,
        );
        let mica_off: i32 = 0; // DWMWA_MICA_EFFECT (Win11 21H2)
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(1029),
            &mica_off as *const _ as *const c_void,
            size_of::<i32>() as u32,
        );
        let corner_none: i32 = 1; // DWMWCP_DONOTROUND (CPU SDF draws shadow pad)
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(33),
            &corner_none as *const _ as *const c_void,
            size_of::<i32>() as u32,
        );
        let zero_margins = MARGINS::default();
        let _ = DwmExtendFrameIntoClientArea(hwnd, &zero_margins);
    }
}

impl BadgeOverlay {
    pub fn new() -> Option<Self> {
        let hinstance = unsafe { GetModuleHandleW(None) }.ok()?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: OVERLAY_CLASS_NAME,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }

        let hwnd = create_overlay_hwnd()?;
        let init_cpu_gfx = || -> Option<(IDWriteFactory, IDWriteTextRenderer, DibSurface)> {
            // Pure-CPU DirectWrite only (ZERO d2d1.dll / d3d11.dll / dxgi.dll / GPU driver!)
            let dwrite_factory: IDWriteFactory =
                unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok()?;
            let text_renderer = create_cpu_text_renderer(&dwrite_factory);
            let main_surface = DibSurface::new()?;
            Some((dwrite_factory, text_renderer, main_surface))
        };

        let Some((dwrite_factory, text_renderer, main_surface)) = init_cpu_gfx() else {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return None;
        };

        Some(Self {
            hwnd,
            shadow_hwnd: None,
            dwrite_factory,
            text_renderer,
            text_format_cache: TextFormatCache::default(),
            alpha_scratch: Vec::new(),
            shadow_scratch: ShadowScratch::default(),
            main_surface,
            shadow_surface: None,
            ext_shadow_pad: 0,
            ext_shadow_active: false,
            ext_shadow_key: None,
            shadow_pad: 8,
            card_w: 32,
            card_h: 32,
            active_key: None,
            badge_cache: Vec::with_capacity(BADGE_CACHE_SLOTS),
            cached_dark_mode: None,
            cached_system_font: None,
            cached_monitor: None,
            applied_backdrop: None,
            system_material_active: false,
            dwm_native_border: false,
            last_status: None,
            last_dpi: 96,
            last_committed: None,
            target_x: 0,
            target_y: 0,
            current_y_offset: 0,
            no_float: false,
            float_px: 0,
            max_opacity: 1.0,
            current_alpha: 0.0,
            hold_ms: 1200,
            is_shown: false,
            shadow_shown: false,
            vsync_driven: false,
            phase: AnimPhase::Hidden,
        })
    }

    /// Coordinates animation ownership with `MouseFollowPacer`: while VSync drives mouse-follow
    /// frames, suppress `TIMER_ID_ANIM` to avoid competing double `UpdateLayeredWindow` calls.
    pub fn set_vsync_driven(&mut self, timer_owner: HWND, driven: bool) {
        if self.vsync_driven == driven {
            return;
        }
        self.vsync_driven = driven;
        unsafe {
            if driven {
                let _ = KillTimer(Some(timer_owner), TIMER_ID_ANIM);
            } else if self.is_animating() {
                let _ = SetTimer(Some(timer_owner), TIMER_ID_ANIM, 8, None);
            }
        }
    }

    #[inline]
    fn arm_anim_timer(&self, timer_owner: HWND, interval_ms: u32) {
        if !self.vsync_driven {
            unsafe {
                let _ = SetTimer(Some(timer_owner), TIMER_ID_ANIM, interval_ms, None);
            }
        }
    }

    /// Invalidates cached Windows light/dark theme and monitor geometry/DPI detection so the
    /// next popup re-reads live OS metrics (called on `WM_SETTINGCHANGE`, `WM_DISPLAYCHANGE`,
    /// and power resume).
    pub fn invalidate_theme_cache(&mut self) {
        self.cached_dark_mode = None;
        self.cached_system_font = None;
        self.cached_monitor = None;
    }

    fn effective_font_family<'a>(&'a mut self, cfg: &'a AppConfig) -> &'a str {
        if !cfg.font_family.is_empty() {
            cfg.font_family.as_str()
        } else {
            self.cached_system_font
                .get_or_insert_with(resolve_system_ui_font)
                .as_str()
        }
    }

    fn system_dark_mode(&mut self) -> bool {
        *self
            .cached_dark_mode
            .get_or_insert_with(detect_system_dark_mode)
    }

    /// Renders a soft outer-only SDF drop shadow for sharp (non-rounded) system-material badges
    /// (Win8 preset), cached by `(card_w, card_h, dpi)` so switching glyphs skips re-blurring.
    fn sync_external_shadow(&mut self, key: &RenderKey, card_w: i32, card_h: i32) -> bool {
        let corner_ratio = (key.corner_radius_milli as f32 / 1000.0).clamp(0.0, 1.0);
        let needs_ext_shadow =
            key.system_material_active && (corner_ratio <= 0.05 || !key.dwm_native_border);
        if !needs_ext_shadow {
            if self.shadow_shown
                && let Some(sh_hwnd) = self.shadow_hwnd
            {
                unsafe {
                    let _ = ShowWindow(sh_hwnd, SW_HIDE);
                }
                self.shadow_shown = false;
            }
            self.ext_shadow_active = false;
            return true;
        }

        let sh_key = (card_w, card_h, key.dpi);
        if self.ext_shadow_key == Some(sh_key)
            && self.shadow_hwnd.is_some()
            && self.shadow_surface.as_ref().is_some_and(DibSurface::is_ready)
        {
            self.ext_shadow_active = true;
            return true;
        }

        let dpi_scale = key.dpi as f32 / 96.0;
        let sigma = 5.6 * dpi_scale;
        let y_off = 1.8 * dpi_scale;
        let pad = (sigma * 2.8 + y_off + 1.0).ceil() as i32;
        let sw = card_w + pad * 2;
        let sh = card_h + pad * 2;
        if self.shadow_hwnd.is_none() {
            let Some(hwnd) = create_overlay_hwnd() else {
                return false;
            };
            self.shadow_hwnd = Some(hwnd);
        }
        let shadow_surface = match self.shadow_surface {
            Some(ref mut s) => s,
            None => {
                let Some(s) = DibSurface::new() else {
                    return false;
                };
                self.shadow_surface.insert(s)
            }
        };
        let Some(mut surf) = shadow_surface.ensure(sw, sh) else {
            return false;
        };
        self.ext_shadow_pad = pad;
        surf.buf.fill(0);

        let card = RectF::new(
            pad as f32,
            pad as f32,
            (pad + card_w) as f32,
            (pad + card_h) as f32,
        );
        draw_soft_shadow(
            &mut surf,
            &mut self.shadow_scratch,
            card,
            0.0,
            sigma,
            y_off,
            0.10,
            true,
        );
        self.ext_shadow_key = Some(sh_key);
        self.ext_shadow_active = true;
        true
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

        let support = system_backdrop_support();
        let effective = desired.effective_for(support);

        unsafe {
            let dark_val: i32 = if is_dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWINDOWATTRIBUTE(20), // DWMWA_USE_IMMERSIVE_DARK_MODE
                &dark_val as *const _ as *const c_void,
                size_of::<i32>() as u32,
            );

            if effective == BackdropMaterial::Solid {
                reset_dwm_to_solid(self.hwnd);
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

            let full_sheet = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            let _ = DwmExtendFrameIntoClientArea(self.hwnd, &full_sheet);

            let sbt_mica_alt: i32 = 4; // DWMSBT_TABBEDWINDOW (Mica Alt, Win11 22H2+)
            let sbt_mica: i32 = 2; // DWMSBT_MAINWINDOW (Mica)
            let mica_21h2_on: i32 = 1; // DWMWA_MICA_EFFECT (Win11 21H2)

            self.system_material_active = match support {
                SystemBackdropSupport::MicaAlt => {
                    DwmSetWindowAttribute(
                        self.hwnd,
                        DWMWINDOWATTRIBUTE(38),
                        &sbt_mica_alt as *const _ as *const c_void,
                        size_of::<i32>() as u32,
                    )
                    .is_ok()
                        || DwmSetWindowAttribute(
                            self.hwnd,
                            DWMWINDOWATTRIBUTE(38),
                            &sbt_mica as *const _ as *const c_void,
                            size_of::<i32>() as u32,
                        )
                        .is_ok()
                }
                SystemBackdropSupport::MicaOnly => {
                    // Win11 21H2 (22000..22620) only supports attribute 1029 (attribute 38 arrived in 22H2).
                    DwmSetWindowAttribute(
                        self.hwnd,
                        DWMWINDOWATTRIBUTE(1029),
                        &mica_21h2_on as *const _ as *const c_void,
                        size_of::<i32>() as u32,
                    )
                    .is_ok()
                }
                SystemBackdropSupport::Unsupported => false,
            };

            // If DWM backdrop activation failed, fall back cleanly to Solid CPU rendering
            // + soft Gaussian shadow without leaving a ghost DWM border or corner clip.
            if !self.system_material_active {
                reset_dwm_to_solid(self.hwnd);
                self.dwm_native_border = false;
            }
        }
    }

    fn render_surface(&mut self, key: &RenderKey, visual: &BadgeVisualStyle) -> bool {
        let dpi_scale = key.dpi as f32 / 96.0;
        let badge_h_logical = (key.badge_height_deci as f32 / 10.0).clamp(18.0, 64.0);
        let box_factor = dpi_scale * (badge_h_logical / 32.0);
        let corner_ratio = (key.corner_radius_milli as f32 / 1000.0).clamp(0.0, 1.0);

        let shadow_scale = dpi_scale.max(box_factor);
        let pad_px = if key.system_material_active {
            0
        } else {
            (18.0 * shadow_scale).ceil() as i32
        };

        let card_w = visual.card_w;
        let card_h = visual.card_h;
        let font_size = visual.font_size;

        let surf_w = card_w + pad_px * 2;
        let surf_h = card_h + pad_px * 2;
        self.shadow_pad = pad_px;
        self.card_w = card_w;
        self.card_h = card_h;

        {
            let Some(mut surf) = self.main_surface.ensure(surf_w, surf_h) else {
                return false;
            };
            surf.buf.fill(0);

            let card = RectF::new(
                pad_px as f32,
                pad_px as f32,
                (pad_px + card_w) as f32,
                (pad_px + card_h) as f32,
            );

            if key.system_material_active {
                // Draw crisp 1px outer rim for sharp Win8 badges or surfaces without a native DWM border.
                if !key.dwm_native_border || corner_ratio <= 0.05 {
                    let stroke = (1.0 * dpi_scale).max(1.0);
                    draw_stroked_rrect(
                        &mut surf,
                        card,
                        0.0,
                        stroke,
                        visual.outer_border_rgb,
                        visual.outer_border_alpha,
                    );
                }
            } else {
                let radius = visual.outer_radius;
                let is_macos = key.theme == BadgeTheme::MacOsPill;

                if radius <= 0.5 {
                    draw_soft_shadow(
                        &mut surf,
                        &mut self.shadow_scratch,
                        card,
                        0.0,
                        5.2 * shadow_scale,
                        1.8 * shadow_scale,
                        0.10,
                        false,
                    );
                    draw_filled_rrect(&mut surf, card, 0.0, key.bg, 1.0);
                    let stroke = (1.1 * box_factor).max(1.0);
                    draw_stroked_rrect(
                        &mut surf,
                        card,
                        0.0,
                        stroke,
                        visual.outer_border_rgb,
                        visual.outer_border_alpha,
                    );
                } else {
                    let sigma = (if is_macos { 5.4 } else { 5.6 }) * shadow_scale;
                    let y_off = (if is_macos { 2.4 } else { 2.0 }) * shadow_scale;
                    let max_a = if is_macos { 0.14 } else { 0.10 };
                    draw_soft_shadow(
                        &mut surf,
                        &mut self.shadow_scratch,
                        card,
                        radius,
                        sigma,
                        y_off,
                        max_a,
                        false,
                    );
                    draw_filled_rrect(&mut surf, card, radius, key.bg, 1.0);
                    let stroke = (1.0 * box_factor).max(1.0);
                    draw_stroked_rrect(
                        &mut surf,
                        card,
                        radius,
                        stroke,
                        visual.outer_border_rgb,
                        visual.outer_border_alpha,
                    );
                }
            }

            if key.inner_border {
                let stroke = (1.0 * dpi_scale).max(1.0);
                if let Some(inner_rect) = card.inset(visual.inner_inset) {
                    let inner_r = if key.system_material_active && !key.dwm_native_border {
                        0.0
                    } else {
                        visual.inner_radius
                    };
                    draw_stroked_rrect(
                        &mut surf,
                        inner_rect,
                        inner_r,
                        stroke,
                        visual.inner_border_rgb,
                        visual.inner_border_alpha,
                    );
                }
            }

            if key.is_caps_arrow {
                draw_caps_lock_arrow(&mut surf, card, font_size, dpi_scale, key.fg);
            } else {
                let text_style = TextDrawStyle {
                    text: key.text,
                    font_family: &key.font_family,
                    theme: key.theme,
                    font_size,
                    dpi_scale,
                    fg: key.fg,
                };
                if !draw_badge_text(
                    &self.dwrite_factory,
                    &self.text_renderer,
                    &mut self.text_format_cache,
                    &mut self.alpha_scratch,
                    &mut surf,
                    card,
                    &text_style,
                ) {
                    return false;
                }
            }
        }

        self.sync_external_shadow(key, card_w, card_h)
    }

    fn query_monitor_metrics(cx: i32, cy: i32) -> Option<CachedMonitorMetrics> {
        let probe_pt = POINT { x: cx, y: cy };
        unsafe {
            let hmon = MonitorFromPoint(probe_pt, MONITOR_DEFAULTTONEAREST);
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
                return None;
            }

            Some(CachedMonitorMetrics {
                rc_monitor: mi.rcMonitor,
                rc_work: mi.rcWork,
                dpi: dpi_x.max(96),
            })
        }
    }

    fn resolve_monitor_dpi_and_bounds(
        &mut self,
        caret: ScreenRect,
        full_monitor: bool,
    ) -> (u32, RECT) {
        let cx = ((i64::from(caret.left) + i64::from(caret.right)) / 2) as i32;
        let cy = ((i64::from(caret.top) + i64::from(caret.bottom)) / 2) as i32;
        if let Some(m) = self.cached_monitor
            && m.contains(cx, cy)
        {
            return (m.dpi, m.clamp_bounds(cx, cy, full_monitor));
        }
        if let Some(m) = Self::query_monitor_metrics(cx, cy) {
            self.cached_monitor = Some(m);
            return (m.dpi, m.clamp_bounds(cx, cy, full_monitor));
        }
        (
            96,
            RECT {
                left: -32000,
                top: -32000,
                right: 32000,
                bottom: 32000,
            },
        )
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
        let edge_pad = (4.0 * dpi_scale).round() as i32;

        let (mut card_x, mut card_y) = match cfg.anchor {
            BadgeAnchor::BottomRight => (caret.right + ox, caret.bottom + oy),
            BadgeAnchor::TopRight => (caret.right + ox, caret.top - self.card_h - oy),
            BadgeAnchor::BottomLeft => (caret.left - self.card_w - ox, caret.bottom + oy),
            BadgeAnchor::TopLeft => (caret.left - self.card_w - ox, caret.top - self.card_h - oy),
        };

        // Four-way symmetric edge flipping so badges never overlap the caret or clip off-screen.
        if card_x + self.card_w > work_rect.right - edge_pad {
            card_x = caret.left - self.card_w - ox.abs();
        } else if card_x < work_rect.left + edge_pad {
            card_x = caret.right + ox.abs();
        }

        if card_y + self.card_h > work_rect.bottom - edge_pad {
            card_y = caret.top - self.card_h - oy.abs();
        } else if card_y < work_rect.top + edge_pad {
            card_y = caret.bottom + oy.abs();
        }

        // Final DPI-scaled work-area clamp after flipping.
        let min_x = work_rect.left + edge_pad;
        let max_x = (work_rect.right - self.card_w - edge_pad).max(min_x);
        let min_y = work_rect.top + edge_pad;
        let max_y = (work_rect.bottom - self.card_h - edge_pad).max(min_y);
        card_x = card_x.clamp(min_x, max_x);
        card_y = card_y.clamp(min_y, max_y);

        (card_x - self.shadow_pad, card_y - self.shadow_pad)
    }

    fn ensure_rendered_for(&mut self, status: InputStatus, dpi: u32, cfg: &AppConfig) -> bool {
        let is_dark = self.system_dark_mode();
        self.sync_dwm_backdrop(cfg.effective_backdrop(), cfg.corner_radius > 0.05, is_dark);

        let dpi_scale = dpi as f32 / 96.0;
        let text = status.display_text(cfg);
        let is_caps_arrow = status.is_caps_arrow();
        let bg = status.badge_color(cfg);
        let visual = BadgeVisualStyle::compute(
            text,
            is_caps_arrow,
            bg,
            cfg,
            self.system_material_active,
            is_dark,
            dpi_scale,
        );

        let badge_height_deci = (cfg.badge_height * 10.0).round() as u32;
        let font_size_deci = (cfg.font_size * 10.0).round() as u32;
        let aspect_ratio_milli = (cfg.aspect_ratio * 1000.0).round() as u32;
        let corner_radius_milli = (cfg.corner_radius * 1000.0).round() as u32;
        let system_material_active = self.system_material_active;
        let dwm_native_border = self.dwm_native_border;
        let inner_border = cfg.inner_border;
        let theme = cfg.theme;

        let font_family_matches = |k: &RenderKey, font_family: &str| {
            k.text == text
                && k.is_caps_arrow == is_caps_arrow
                && k.bg == bg
                && k.fg == visual.effective_fg
                && k.theme == theme
                && k.system_material_active == system_material_active
                && k.dwm_native_border == dwm_native_border
                && k.inner_border == inner_border
                && k.is_dark == is_dark
                && k.dpi == dpi
                && k.badge_height_deci == badge_height_deci
                && k.font_size_deci == font_size_deci
                && k.aspect_ratio_milli == aspect_ratio_milli
                && k.corner_radius_milli == corner_radius_milli
                && k.font_family == font_family
        };

        // Ensure system font cache is populated before borrowing `self.active_key` / `badge_cache`.
        if cfg.font_family.is_empty() && self.cached_system_font.is_none() {
            let _ = self.effective_font_family(cfg);
        }
        let font_family_ref = if !cfg.font_family.is_empty() {
            cfg.font_family.as_str()
        } else {
            self.cached_system_font.as_deref().unwrap_or("Segoe UI")
        };

        if self
            .active_key
            .as_ref()
            .is_none_or(|k| !font_family_matches(k, font_family_ref))
        {
            if let Some(hit_idx) = self
                .badge_cache
                .iter()
                .position(|c| font_family_matches(&c.key, font_family_ref))
            {
                if hit_idx != 0 {
                    let entry = self.badge_cache.remove(hit_idx);
                    self.badge_cache.insert(0, entry);
                }
                let (surf_w, surf_h, card_w, card_h, shadow_pad) = {
                    let e = &self.badge_cache[0];
                    (e.surf_w, e.surf_h, e.card_w, e.card_h, e.shadow_pad)
                };
                self.shadow_pad = shadow_pad;
                self.card_w = card_w;
                self.card_h = card_h;
                let Some(surf) = self.main_surface.ensure(surf_w, surf_h) else {
                    self.active_key = None;
                    return false;
                };
                surf.buf.copy_from_slice(&self.badge_cache[0].pixels);
                let hit_key = self.badge_cache[0].key.clone();
                if !self.sync_external_shadow(&hit_key, card_w, card_h) {
                    self.active_key = None;
                    return false;
                }
                self.active_key = Some(hit_key);
            } else {
                let key = RenderKey {
                    text,
                    is_caps_arrow,
                    bg,
                    fg: visual.effective_fg,
                    theme,
                    system_material_active,
                    dwm_native_border,
                    inner_border,
                    is_dark,
                    dpi,
                    badge_height_deci,
                    font_family: font_family_ref.to_owned(),
                    font_size_deci,
                    aspect_ratio_milli,
                    corner_radius_milli,
                };
                if !self.render_surface(&key, &visual) {
                    self.active_key = None;
                    return false;
                }
                let mut recycled = if self.badge_cache.len() >= BADGE_CACHE_SLOTS {
                    self.badge_cache.pop().map(|e| e.pixels).unwrap_or_default()
                } else {
                    Vec::new()
                };
                recycled.clear();
                recycled.extend_from_slice(self.main_surface.as_slice());
                self.badge_cache.insert(
                    0,
                    CachedBadgeBitmap {
                        key: key.clone(),
                        surf_w: self.main_surface.w,
                        surf_h: self.main_surface.h,
                        card_w: self.card_w,
                        card_h: self.card_h,
                        shadow_pad: self.shadow_pad,
                        pixels: recycled,
                    },
                );
                self.active_key = Some(key);
            }
            self.last_committed = None;
        }
        self.last_status = Some(status);
        self.last_dpi = dpi;
        true
    }

    pub fn show_at(
        &mut self,
        timer_owner: HWND,
        status: InputStatus,
        caret: ScreenRect,
        cfg: &AppConfig,
        full_monitor_clamp: bool,
        no_float: bool,
    ) {
        let (dpi, work_rect) = self.resolve_monitor_dpi_and_bounds(caret, full_monitor_clamp);
        if !self.ensure_rendered_for(status, dpi, cfg) {
            return;
        }

        let (tx, ty) = self.compute_target_origin(caret, dpi, work_rect, cfg);
        self.target_x = tx;
        self.target_y = ty;
        self.no_float = no_float;
        let dpi_scale = dpi as f32 / 96.0;
        self.float_px = if no_float {
            0
        } else {
            match cfg.theme {
                BadgeTheme::FluentCapsule | BadgeTheme::MacOsPill => {
                    (4.0 * dpi_scale).round() as i32
                }
                BadgeTheme::Win8Classic => 0,
            }
        };
        self.max_opacity = if self.system_material_active {
            1.0
        } else {
            cfg.opacity
        };
        self.hold_ms = cfg.duration_ms;

        let already_visible = matches!(self.phase, AnimPhase::Hold)
            || (matches!(self.phase, AnimPhase::FadeIn { .. })
                && self.current_alpha > 0.7 * self.max_opacity);

        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            if already_visible {
                self.current_alpha = self.max_opacity;
                self.phase = AnimPhase::Hold;
                let _ = KillTimer(Some(timer_owner), TIMER_ID_ANIM);
                self.commit_layered_frame(self.current_alpha, 0, true);
                let _ = SetTimer(Some(timer_owner), TIMER_ID_HOLD, self.hold_ms, None);
            } else {
                let start_alpha = 0.15 * self.max_opacity;
                self.current_alpha = start_alpha;
                self.phase = AnimPhase::FadeIn {
                    start: Instant::now(),
                    duration_ms: 80.0,
                };
                self.commit_layered_frame(start_alpha, self.float_px, true);
                self.arm_anim_timer(timer_owner, if no_float { 16 } else { 8 });
            }
        }
    }

    pub fn is_active_for_follow(&self) -> bool {
        matches!(self.phase, AnimPhase::FadeIn { .. } | AnimPhase::Hold)
    }

    pub fn is_animating(&self) -> bool {
        matches!(self.phase, AnimPhase::FadeIn { .. } | AnimPhase::FadeOut { .. })
    }

    pub fn is_hidden(&self) -> bool {
        self.phase == AnimPhase::Hidden
    }

    /// VSync-paced mouse follow update: updates position and (if fading in/out) advances
    /// opacity in one atomic frame, or issues a pure-coordinate `SetWindowPos` during `Hold`.
    pub fn sync_mouse_vsync_frame(
        &mut self,
        timer_owner: HWND,
        caret: ScreenRect,
        cfg: &AppConfig,
        full_monitor_clamp: bool,
    ) {
        if self.is_hidden() {
            return;
        }
        let (dpi, work_rect) = self.resolve_monitor_dpi_and_bounds(caret, full_monitor_clamp);
        let mut rerendered = false;
        if dpi != self.last_dpi
            && let Some(status) = self.last_status
            && self.ensure_rendered_for(status, dpi, cfg)
        {
            rerendered = true;
        }
        let (new_tx, new_ty) = self.compute_target_origin(caret, dpi, work_rect, cfg);
        let pos_changed = new_tx != self.target_x || new_ty != self.target_y;
        self.target_x = new_tx;
        self.target_y = new_ty;

        if self.is_animating() {
            self.on_anim_tick(timer_owner);
        } else if rerendered {
            self.commit_layered_frame(self.current_alpha, self.current_y_offset, false);
        } else if pos_changed {
            self.move_window_only(self.current_y_offset);
        }
    }

    pub fn relocate_to(&mut self, caret: ScreenRect, cfg: &AppConfig, full_monitor_clamp: bool) {
        if self.is_hidden() {
            return;
        }
        let (dpi, work_rect) = self.resolve_monitor_dpi_and_bounds(caret, full_monitor_clamp);
        let mut rerendered = false;
        if dpi != self.last_dpi
            && let Some(status) = self.last_status
            && self.ensure_rendered_for(status, dpi, cfg)
        {
            let dpi_scale = dpi as f32 / 96.0;
            self.float_px = if self.no_float {
                0
            } else {
                match cfg.theme {
                    BadgeTheme::FluentCapsule | BadgeTheme::MacOsPill => {
                        (4.0 * dpi_scale).round() as i32
                    }
                    BadgeTheme::Win8Classic => 0,
                }
            };
            rerendered = true;
        }
        let (new_tx, new_ty) = self.compute_target_origin(caret, dpi, work_rect, cfg);
        if rerendered {
            self.target_x = new_tx;
            self.target_y = new_ty;
            self.commit_layered_frame(self.current_alpha, self.current_y_offset, false);
        } else if new_tx != self.target_x || new_ty != self.target_y {
            self.target_x = new_tx;
            self.target_y = new_ty;
            self.move_window_only(self.current_y_offset);
        }
    }

    /// Lightweight pure-coordinate translation that lets DWM shift the already-uploaded
    /// layered surface directly without re-uploading the 32-bit DIB bitmap.
    fn move_window_only(&mut self, y_offset: i32) {
        if !self.is_shown {
            return;
        }
        let x = self.target_x;
        let y = self.target_y + y_offset;
        if let Some((_, _, a)) = self.last_committed {
            self.last_committed = Some((x, y, a));
        }
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSENDCHANGING;
        unsafe {
            if self.ext_shadow_active
                && self.shadow_shown
                && let Some(sh_hwnd) = self.shadow_hwnd
            {
                let sh_x = x - self.ext_shadow_pad;
                let sh_y = y - self.ext_shadow_pad;
                if let Ok(hdwp) = BeginDeferWindowPos(2) {
                    let hdwp = DeferWindowPos(hdwp, self.hwnd, None, x, y, 0, 0, flags)
                        .unwrap_or(hdwp);
                    let hdwp = DeferWindowPos(hdwp, sh_hwnd, None, sh_x, sh_y, 0, 0, flags)
                        .unwrap_or(hdwp);
                    if EndDeferWindowPos(hdwp).is_ok() {
                        return;
                    }
                }
                let _ = SetWindowPos(sh_hwnd, None, sh_x, sh_y, 0, 0, flags);
            }
            let _ = SetWindowPos(self.hwnd, None, x, y, 0, 0, flags);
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
        }
        self.arm_anim_timer(timer_owner, 8);
    }

    pub fn fade_out_normal(&mut self, timer_owner: HWND) {
        if matches!(self.phase, AnimPhase::Hidden | AnimPhase::FadeOut { .. }) {
            return;
        }
        let drift_px = if self.float_px > 0 {
            (self.float_px / 2).max(1)
        } else {
            0
        };
        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            self.phase = AnimPhase::FadeOut {
                start: Instant::now(),
                duration_ms: 135.0,
                from_alpha: self.current_alpha.max(0.06),
                drift_px,
            };
        }
        self.arm_anim_timer(timer_owner, 8);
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
            if self.shadow_shown
                && let Some(sh_hwnd) = self.shadow_hwnd
            {
                let _ = ShowWindow(sh_hwnd, SW_HIDE);
            }
        }
        self.is_shown = false;
        self.shadow_shown = false;
        self.current_alpha = 0.0;
        self.last_committed = None;
        self.phase = AnimPhase::Hidden;
    }

    pub fn on_hold_timeout(&mut self, timer_owner: HWND) {
        let drift_px = if self.float_px > 0 {
            (self.float_px / 2).max(1)
        } else {
            0
        };
        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            if self.phase == AnimPhase::Hold {
                self.phase = AnimPhase::FadeOut {
                    start: Instant::now(),
                    duration_ms: 145.0,
                    from_alpha: self.current_alpha.max(0.1),
                    drift_px,
                };
                self.arm_anim_timer(timer_owner, 8);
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
        if !self.main_surface.is_ready() {
            return;
        }
        self.current_y_offset = y_offset;
        let byte_alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        let dst_pt = POINT {
            x: self.target_x,
            y: self.target_y + y_offset,
        };
        let frame_sig = (dst_pt.x, dst_pt.y, byte_alpha);
        if !ensure_topmost && self.is_shown && self.last_committed == Some(frame_sig) {
            return;
        }
        self.last_committed = Some(frame_sig);
        let size = self.main_surface.size();
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: byte_alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let shadow_pair = if self.ext_shadow_active {
            self.shadow_hwnd
                .zip(self.shadow_surface.as_ref().filter(|s| s.is_ready()))
        } else {
            None
        };

        unsafe {
            if let Some((sh_hwnd, sh_surf)) = shadow_pair {
                let sh_dst = POINT {
                    x: self.target_x - self.ext_shadow_pad,
                    y: self.target_y + y_offset - self.ext_shadow_pad,
                };
                let sh_size = sh_surf.size();
                let _ = UpdateLayeredWindow(
                    sh_hwnd,
                    None,
                    Some(&sh_dst),
                    Some(&sh_size),
                    Some(sh_surf.dc),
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
                Some(self.main_surface.dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            if ensure_topmost || !self.is_shown || (shadow_pair.is_some() && !self.shadow_shown) {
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
                if let Some((sh_hwnd, _)) = shadow_pair {
                    let _ = SetWindowPos(
                        sh_hwnd,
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
            if let Some(sh_hwnd) = self.shadow_hwnd
                && !sh_hwnd.is_invalid()
            {
                let _ = ShowWindow(sh_hwnd, SW_HIDE);
                let _ = DestroyWindow(sh_hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_surface_rejects_non_positive_dimensions() {
        let mut dib = DibSurface::new().expect("DibSurface::new");
        assert!(dib.ensure(0, 10).is_none());
        assert!(dib.ensure(10, 0).is_none());
        assert!(dib.ensure(-8, 16).is_none());
        assert!(dib.ensure(16, -8).is_none());
        assert!(!dib.is_ready());
    }

    #[test]
    fn target_origin_flips_symmetrically_on_all_four_edges_and_clamps_to_work_rect() {
        let mut overlay = BadgeOverlay::new().expect("BadgeOverlay::new");
        overlay.card_w = 40;
        overlay.card_h = 26;
        overlay.shadow_pad = 10;
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };

        // TopLeft anchor near left & top edge flips symmetrically to right & bottom of caret!
        let mut cfg = AppConfig {
            anchor: BadgeAnchor::TopLeft,
            offset_x: 6,
            offset_y: 4,
            ..Default::default()
        };
        let top_left_caret = ScreenRect {
            left: 10,
            top: 8,
            right: 12,
            bottom: 28,
        };
        let (x, y) = overlay.compute_target_origin(top_left_caret, 96, work, &cfg);
        assert_eq!(x + overlay.shadow_pad, 12 + 6);
        assert_eq!(y + overlay.shadow_pad, 28 + 4);

        // BottomRight anchor near right & bottom edge flips to left & top and stays clamped
        cfg.anchor = BadgeAnchor::BottomRight;
        let bot_right_caret = ScreenRect {
            left: 1910,
            top: 1015,
            right: 1912,
            bottom: 1035,
        };
        let (rx, ry) = overlay.compute_target_origin(bot_right_caret, 96, work, &cfg);
        let card_rx = rx + overlay.shadow_pad;
        let card_ry = ry + overlay.shadow_pad;
        assert!(card_rx + overlay.card_w <= work.right - 4);
        assert!(card_ry + overlay.card_h <= work.bottom - 4);
        assert!(card_rx >= work.left + 4 && card_ry >= work.top + 4);
    }

    #[test]
    fn cpu_sdf_and_directwrite_render_win8_shadow_caps_arrow_and_cjk_text() {
        let mut overlay = BadgeOverlay::new().expect("BadgeOverlay::new");

        // 1. Sharp Win8 system-material key with inner border and CapsLock SDF arrow
        let mut win8_cfg = AppConfig::default();
        win8_cfg.apply_theme_preset(BadgeTheme::Win8Classic);
        let win8_visual = BadgeVisualStyle::compute(
            "⇪",
            true,
            [212, 107, 8],
            &win8_cfg,
            true,
            false,
            1.0,
        );
        let win8_key = RenderKey {
            text: "⇪",
            is_caps_arrow: true,
            bg: [212, 107, 8],
            fg: win8_visual.effective_fg,
            theme: BadgeTheme::Win8Classic,
            system_material_active: true,
            dwm_native_border: true,
            inner_border: true,
            is_dark: false,
            dpi: 96,
            badge_height_deci: 260,
            font_family: resolve_system_ui_font(),
            font_size_deci: 120,
            aspect_ratio_milli: 1000,
            corner_radius_milli: 0,
        };
        assert!(
            overlay.render_surface(&win8_key, &win8_visual),
            "render Win8 sharp system material + CapsLock arrow"
        );
        assert!(overlay.ext_shadow_active);
        assert!(overlay.ext_shadow_pad >= 8);
        let sh_surf = overlay
            .shadow_surface
            .as_ref()
            .expect("lazy Win8 shadow surface created");
        assert!(sh_surf.is_ready());
        assert!(overlay.main_surface.is_ready());

        let sw = sh_surf.w as usize;
        let pad = overlay.ext_shadow_pad as usize;
        let cw = overlay.card_w as usize;
        let ch = overlay.card_h as usize;
        let sbuf = sh_surf.as_slice();

        // Interior behind Mica card must remain 100% transparent (0x00000000)
        for y in pad..(pad + ch) {
            for x in pad..(pad + cw) {
                assert_eq!(
                    sbuf[y * sw + x],
                    0,
                    "interior pixel ({x},{y}) must be transparent"
                );
            }
        }
        // Exterior rim directly below the card must contain smooth non-zero drop shadow pixels
        let below_y = pad + ch + 1;
        let mid_x = pad + cw / 2;
        assert_ne!(sbuf[below_y * sw + mid_x], 0);

        // CapsLock SDF arrow center pixel must be drawn
        let main_buf = overlay.main_surface.as_slice();
        assert_ne!(main_buf[(ch / 2) * cw + (cw / 2)], 0);

        // 2. macOS solid rounded pill with CJK DirectWrite glyph ("中")
        let mut mac_cfg = AppConfig::default();
        mac_cfg.apply_theme_preset(BadgeTheme::MacOsPill);
        let mac_visual = BadgeVisualStyle::compute(
            "中",
            false,
            [0, 122, 255],
            &mac_cfg,
            false,
            false,
            1.5,
        );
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
            dpi: 144, // 150% DPI
            badge_height_deci: 260,
            font_family: resolve_system_ui_font(),
            font_size_deci: 120,
            aspect_ratio_milli: 1300,
            corner_radius_milli: 1000,
        };
        assert!(
            overlay.render_surface(&mac_key, &mac_visual),
            "render macOS solid pill + DirectWrite CJK glyph"
        );
        assert!(!overlay.ext_shadow_active);

        let mbuf = overlay.main_surface.as_slice();
        let mw = overlay.main_surface.w as usize;
        let mh = overlay.main_surface.h as usize;
        let mpad = overlay.shadow_pad as usize;
        let mch = overlay.card_h as usize;
        let mid_mx = mw / 2;

        // Shadow under the macOS pill should be airy/soft (<= 30/255), monotonically fading,
        // and completely decayed to 0 before the outer DIB edge.
        let near_bottom_a = (mbuf[(mpad + mch + 2) * mw + mid_mx] >> 24) & 0xFF;
        let mid_bottom_a = (mbuf[(mpad + mch + 8) * mw + mid_mx] >> 24) & 0xFF;
        let outer_edge_a = (mbuf[(mh - 1) * mw + mid_mx] >> 24) & 0xFF;
        assert!(
            (6..=30).contains(&near_bottom_a),
            "expected airy macOS Gaussian shadow alpha near bottom edge, got {near_bottom_a}/255"
        );
        assert!(
            mid_bottom_a < near_bottom_a,
            "expected smooth monotonic shadow decay ({near_bottom_a} -> {mid_bottom_a})"
        );
        assert_eq!(
            outer_edge_a, 0,
            "shadow must fade cleanly to 0 before the outer surface edge"
        );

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
