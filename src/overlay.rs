use crate::config::{
    AppConfig, BackdropMaterial, BadgeAnchor, BadgeTheme, detect_system_dark_mode,
};
use crate::state_machine::{InputStatus, ScreenRect};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::Instant;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Dwm::{
    DWMWINDOWATTRIBUTE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetMonitorInfoW,
    HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, SelectObject,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_TOPMOST, KillTimer, MA_NOACTIVATE, RegisterClassW,
    SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetTimer, SetWindowPos,
    ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_MOUSEACTIVATE, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, s, w};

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

#[derive(Debug, Clone, PartialEq)]
struct RenderKey {
    text: &'static str,
    bg: [u8; 3],
    fg: [u8; 3],
    theme: BadgeTheme,
    system_material_active: bool,
    dwm_native_border: bool,
    is_dark: bool,
    tint_milli: u32,
    dpi: u32,
    scale_milli: u32,
    font_size_deci: u32,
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
    d2d_factory: ID2D1Factory,
    dwrite_factory: IDWriteFactory,
    dc_target: ID2D1DCRenderTarget,

    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    surf_w: i32,
    surf_h: i32,
    shadow_pad: i32,
    card_w: i32,
    card_h: i32,
    cached_key: Option<RenderKey>,
    applied_backdrop: Option<(BackdropMaterial, BadgeTheme, bool)>,
    system_material_active: bool,
    dwm_native_border: bool,

    target_x: i32,
    target_y: i32,
    float_px: i32,
    max_opacity: f32,
    current_alpha: f32,
    hold_ms: u32,
    theme: BadgeTheme,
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

impl BadgeOverlay {
    pub fn new(_owner_for_timers: HWND) -> Result<(Self, HWND), String> {
        unsafe {
            let hinstance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: OVERLAY_CLASS_NAME,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let ex_style = WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(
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
            .map_err(|e| e.to_string())?;

            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| e.to_string())?;

            let dwrite_factory: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| e.to_string())?;

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: Default::default(),
            };
            let dc_target = d2d_factory
                .CreateDCRenderTarget(&props)
                .map_err(|e| e.to_string())?;

            let mem_dc = CreateCompatibleDC(None);
            if mem_dc.is_invalid() {
                return Err("CreateCompatibleDC failed".into());
            }

            Ok((
                Self {
                    hwnd,
                    d2d_factory,
                    dwrite_factory,
                    dc_target,
                    mem_dc,
                    dib: HBITMAP::default(),
                    old_obj: HGDIOBJ::default(),
                    surf_w: 0,
                    surf_h: 0,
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
                    theme: BadgeTheme::FluentCapsule,
                    phase: AnimPhase::Hidden,
                },
                hwnd,
            ))
        }
    }

    fn ensure_surface(&mut self, w: i32, h: i32) -> Result<(), String> {
        if self.surf_w == w && self.surf_h == h && !self.dib.is_invalid() {
            return Ok(());
        }
        unsafe {
            if !self.dib.is_invalid() {
                let _ = SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.dib.into());
                self.dib = HBITMAP::default();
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
            self.surf_w = w;
            self.surf_h = h;
            Ok(())
        }
    }

    fn sync_dwm_backdrop(&mut self, desired: BackdropMaterial, theme: BadgeTheme, is_dark: bool) {
        let state_tuple = (desired, theme, is_dark);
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
                let corner_none: i32 = 1; // DWMWCP_DONOTROUND (Direct2D draws its own shadow pad)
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

            // IMPORTANT: Use DWMWCP_ROUNDSMALL (3) instead of DWMWCP_ROUND (2) for compact badges!
            // DWMWCP_ROUND (2) attaches Win11's 48px-tile 9-slice main-window elevation shadow, whose left & right
            // tiles overlap in the middle of a ~32px badge and create a dark vertical shadow streak below the box.
            // DWMWCP_ROUNDSMALL (3) uses Win11's native tooltip/flyout corner clip + compact uniform tooltip shadow
            // + native 1px DWM surface border with zero overlap artifacts!
            let corner_pref: i32 = match theme {
                BadgeTheme::FluentCapsule => 3, // DWMWCP_ROUNDSMALL
                BadgeTheme::Win8Classic => 1,   // DWMWCP_DONOTROUND
            };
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
                // CRITICAL: Must be DWMSBT_AUTO (0), NEVER DWMSBT_NONE (1), so WCA Acrylic isn't blocked!
                let sbt_auto: i32 = 0;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWINDOWATTRIBUTE(38),
                    &sbt_auto as *const _ as *const c_void,
                    size_of::<i32>() as u32,
                );
                // High-luminance Fluent 2 Pearlescent Acrylic base (prevents black text behind the caret
                // from muddying the light card into dirty dark gray smudges, while preserving soft color blur!)
                let abgr = if dark { 0xAD20232A } else { 0xA8FAFCFF };
                set_window_composition_accent(hwnd, 4, 0, abgr)
                    || set_window_composition_accent(hwnd, 3, 0, 0)
            };

            self.system_material_active = match desired {
                BackdropMaterial::Acrylic => apply_wca_acrylic(self.hwnd, is_dark),
                BackdropMaterial::Mica => {
                    let _ = set_window_composition_accent(self.hwnd, 0, 0, 0);
                    let full_sheet = MARGINS {
                        cxLeftWidth: -1,
                        cxRightWidth: -1,
                        cyTopHeight: -1,
                        cyBottomHeight: -1,
                    };
                    let _ = DwmExtendFrameIntoClientArea(self.hwnd, &full_sheet);
                    let sbt_mica: i32 = 2; // DWMSBT_MAINWINDOW (bright, clean #F3F3F3 / #202020 Mica)
                    if DwmSetWindowAttribute(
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
                    }
                }
                BackdropMaterial::MicaAlt => {
                    let _ = set_window_composition_accent(self.hwnd, 0, 0, 0);
                    let full_sheet = MARGINS {
                        cxLeftWidth: -1,
                        cxRightWidth: -1,
                        cyTopHeight: -1,
                        cyBottomHeight: -1,
                    };
                    let _ = DwmExtendFrameIntoClientArea(self.hwnd, &full_sheet);
                    let sbt_mica_alt: i32 = 4; // DWMSBT_TABBEDWINDOW
                    let sbt_mica: i32 = 2;
                    if DwmSetWindowAttribute(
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
                    {
                        true
                    } else {
                        apply_wca_acrylic(self.hwnd, is_dark)
                    }
                }
                BackdropMaterial::Solid => false,
            };
        }
    }

    fn render_surface(&mut self, key: &RenderKey) -> Result<(), String> {
        let dpi_scale = key.dpi as f32 / 96.0;
        let box_factor = dpi_scale * (key.scale_milli as f32 / 1000.0);
        let char_count = key.text.chars().count();

        let font_logical = key.font_size_deci as f32 / 10.0;
        let font_size = if char_count <= 1 {
            font_logical * dpi_scale
        } else {
            font_logical * dpi_scale * 0.85
        };

        let base_h = match key.theme {
            BadgeTheme::Win8Classic => 30.0 * box_factor,
            BadgeTheme::FluentCapsule => 32.0 * box_factor,
        };
        let pad_px = if key.system_material_active {
            0
        } else {
            match key.theme {
                BadgeTheme::Win8Classic => (4.0 * box_factor).ceil() as i32,
                BadgeTheme::FluentCapsule => (8.0 * box_factor).ceil() as i32,
            }
        };

        let card_h = base_h.round().max(18.0) as i32;
        let card_w = if char_count <= 1 {
            card_h
        } else {
            let extra_per_char = (font_size * 0.94).max(12.0 * box_factor);
            (card_h as f32 + (char_count as f32 - 1.0) * extra_per_char)
                .round()
                .max(card_h as f32) as i32
        };

        let surf_w = card_w + pad_px * 2;
        let surf_h = card_h + pad_px * 2;
        self.ensure_surface(surf_w, surf_h)?;
        self.shadow_pad = pad_px;
        self.card_w = card_w;
        self.card_h = card_h;

        unsafe {
            let sub_rect = RECT {
                left: 0,
                top: 0,
                right: surf_w,
                bottom: surf_h,
            };
            self.dc_target
                .BindDC(self.mem_dc, &sub_rect)
                .map_err(|e| e.to_string())?;

            self.dc_target.BeginDraw();
            self.dc_target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let left = pad_px as f32;
            let top = pad_px as f32;
            let right = (pad_px + card_w) as f32;
            let bottom = (pad_px + card_h) as f32;

            let card_rect = D2D_RECT_F {
                left,
                top,
                right,
                bottom,
            };

            let fg_f = D2D1_COLOR_F {
                r: key.fg[0] as f32 / 255.0,
                g: key.fg[1] as f32 / 255.0,
                b: key.fg[2] as f32 / 255.0,
                a: 1.0,
            };

            if key.system_material_active {
                // System Material (MicaAlt / Mica / Acrylic): DWM renders the backdrop, compact tooltip shadow,
                // and (on Win11) the native 1px anti-aliased surface border; we overlay only an optional light tint.
                let tint_alpha = (key.tint_milli as f32 / 1000.0).clamp(0.0, 0.85);
                if tint_alpha > 0.002 {
                    let tint_col = D2D1_COLOR_F {
                        r: key.bg[0] as f32 / 255.0,
                        g: key.bg[1] as f32 / 255.0,
                        b: key.bg[2] as f32 / 255.0,
                        a: tint_alpha,
                    };
                    let tint_brush = self
                        .dc_target
                        .CreateSolidColorBrush(&tint_col, None)
                        .map_err(|e| e.to_string())?;
                    self.dc_target.FillRectangle(&card_rect, &tint_brush);
                }

                // Only draw a manual 1px hairline border on Windows 10 where DWMWA_WINDOW_CORNER_PREFERENCE
                // does not already draw a native 1px DWM surface border.
                if !key.dwm_native_border {
                    let rim_col = if key.is_dark {
                        D2D1_COLOR_F {
                            r: 1.0,
                            g: 1.0,
                            b: 1.0,
                            a: 0.16,
                        }
                    } else {
                        D2D1_COLOR_F {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.12,
                        }
                    };
                    let rim_brush = self
                        .dc_target
                        .CreateSolidColorBrush(&rim_col, None)
                        .map_err(|e| e.to_string())?;
                    let stroke = (1.0 * dpi_scale).max(1.0);
                    let hs = stroke * 0.5;
                    self.dc_target.DrawRectangle(
                        &D2D_RECT_F {
                            left: left + hs,
                            top: top + hs,
                            right: right - hs,
                            bottom: bottom - hs,
                        },
                        &rim_brush,
                        stroke,
                        None,
                    );
                }
            } else {
                let bg_f = D2D1_COLOR_F {
                    r: key.bg[0] as f32 / 255.0,
                    g: key.bg[1] as f32 / 255.0,
                    b: key.bg[2] as f32 / 255.0,
                    a: 1.0,
                };
                match key.theme {
                    BadgeTheme::Win8Classic => {
                        let shadow_brush = self
                            .dc_target
                            .CreateSolidColorBrush(
                                &D2D1_COLOR_F {
                                    r: 0.0,
                                    g: 0.0,
                                    b: 0.0,
                                    a: 0.22,
                                },
                                None,
                            )
                            .map_err(|e| e.to_string())?;
                        let sh_off = (1.5 * box_factor).max(1.0);
                        self.dc_target.FillRectangle(
                            &D2D_RECT_F {
                                left: left + sh_off,
                                top: top + sh_off,
                                right: right + sh_off,
                                bottom: bottom + sh_off,
                            },
                            &shadow_brush,
                        );

                        let bg_brush = self
                            .dc_target
                            .CreateSolidColorBrush(&bg_f, None)
                            .map_err(|e| e.to_string())?;
                        self.dc_target.FillRectangle(&card_rect, &bg_brush);

                        let lum = 0.299 * bg_f.r + 0.587 * bg_f.g + 0.114 * bg_f.b;
                        let border_col = if lum > 0.72 {
                            D2D1_COLOR_F {
                                r: 0.0,
                                g: 0.0,
                                b: 0.0,
                                a: 0.35,
                            }
                        } else {
                            D2D1_COLOR_F {
                                r: 1.0,
                                g: 1.0,
                                b: 1.0,
                                a: 0.28,
                            }
                        };
                        let border_brush = self
                            .dc_target
                            .CreateSolidColorBrush(&border_col, None)
                            .map_err(|e| e.to_string())?;
                        let stroke = (1.1 * box_factor).max(1.0);
                        let half_s = stroke * 0.5;
                        self.dc_target.DrawRectangle(
                            &D2D_RECT_F {
                                left: left + half_s,
                                top: top + half_s,
                                right: right - half_s,
                                bottom: bottom - half_s,
                            },
                            &border_brush,
                            stroke,
                            None,
                        );
                    }
                    BadgeTheme::FluentCapsule => {
                        let radius = (card_h as f32 * 0.29).max(5.0);
                        for i in 1..=5 {
                            let spread = (i as f32) * (1.15 * box_factor);
                            let y_shift = (i as f32) * (0.45 * box_factor);
                            let alpha = 0.065 * (1.0 - (i as f32 - 1.0) / 5.2);
                            let s_brush = self
                                .dc_target
                                .CreateSolidColorBrush(
                                    &D2D1_COLOR_F {
                                        r: 0.0,
                                        g: 0.0,
                                        b: 0.0,
                                        a: alpha,
                                    },
                                    None,
                                )
                                .map_err(|e| e.to_string())?;
                            let rrect = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: left - spread,
                                    top: top - spread * 0.65 + y_shift,
                                    right: right + spread,
                                    bottom: bottom + spread + y_shift,
                                },
                                radiusX: radius + spread,
                                radiusY: radius + spread,
                            };
                            self.dc_target.FillRoundedRectangle(&rrect, &s_brush);
                        }

                        let bg_brush = self
                            .dc_target
                            .CreateSolidColorBrush(&bg_f, None)
                            .map_err(|e| e.to_string())?;
                        let main_rr = D2D1_ROUNDED_RECT {
                            rect: card_rect,
                            radiusX: radius,
                            radiusY: radius,
                        };
                        self.dc_target.FillRoundedRectangle(&main_rr, &bg_brush);

                        let rim_brush = self
                            .dc_target
                            .CreateSolidColorBrush(
                                &D2D1_COLOR_F {
                                    r: 1.0,
                                    g: 1.0,
                                    b: 1.0,
                                    a: 0.22,
                                },
                                None,
                            )
                            .map_err(|e| e.to_string())?;
                        let stroke = (1.0 * box_factor).max(1.0);
                        let hs = stroke * 0.5;
                        let rim_rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: left + hs,
                                top: top + hs,
                                right: right - hs,
                                bottom: bottom - hs,
                            },
                            radiusX: (radius - hs).max(1.0),
                            radiusY: (radius - hs).max(1.0),
                        };
                        self.dc_target
                            .DrawRoundedRectangle(&rim_rr, &rim_brush, stroke, None);
                    }
                }
            }

            // Crisp DirectWrite text (size controlled independently via cfg.font_size!)
            let weight = match key.theme {
                BadgeTheme::Win8Classic => DWRITE_FONT_WEIGHT_BOLD,
                BadgeTheme::FluentCapsule => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            };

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

            let text_brush = self
                .dc_target
                .CreateSolidColorBrush(&fg_f, None)
                .map_err(|e| e.to_string())?;

            let wide_text: Vec<u16> = key.text.encode_utf16().collect();
            let optical_y = -0.5 * dpi_scale;
            let text_rect = D2D_RECT_F {
                left,
                top: top + optical_y,
                right,
                bottom: bottom + optical_y,
            };
            self.dc_target.DrawText(
                &wide_text,
                &text_format,
                &text_rect,
                &text_brush,
                Default::default(),
                Default::default(),
            );

            self.dc_target
                .EndDraw(None, None)
                .map_err(|e| e.to_string())?;
        }

        let _ = &self.d2d_factory;
        Ok(())
    }

    pub fn show_at(
        &mut self,
        timer_owner: HWND,
        status: InputStatus,
        caret: ScreenRect,
        cfg: &AppConfig,
    ) {
        let probe_pt = POINT {
            x: caret.left,
            y: caret.top,
        };
        let (dpi, work_rect) = unsafe {
            let hmon = MonitorFromPoint(probe_pt, MONITOR_DEFAULTTONEAREST);
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let work = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                mi.rcWork
            } else {
                RECT {
                    left: -32000,
                    top: -32000,
                    right: 32000,
                    bottom: 32000,
                }
            };
            (dpi_x.max(96), work)
        };

        let is_dark = detect_system_dark_mode();
        self.sync_dwm_backdrop(cfg.backdrop, cfg.theme, is_dark);

        let effective_fg = if self.system_material_active && cfg.auto_text_color && cfg.material_tint < 0.45 {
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
            bg: status.badge_color(cfg),
            fg: effective_fg,
            theme: cfg.theme,
            system_material_active: self.system_material_active,
            dwm_native_border: self.dwm_native_border,
            is_dark,
            tint_milli: (cfg.material_tint * 1000.0).round() as u32,
            dpi,
            scale_milli: (cfg.scale * 1000.0).round() as u32,
            font_size_deci: (cfg.font_size * 10.0).round() as u32,
        };

        if self.cached_key.as_ref() != Some(&key) {
            if self.render_surface(&key).is_err() {
                return;
            }
            self.cached_key = Some(key);
        }

        let dpi_scale = dpi as f32 / 96.0;
        let ox = (cfg.offset_x as f32 * dpi_scale).round() as i32;
        let oy = (cfg.offset_y as f32 * dpi_scale).round() as i32;

        let (mut card_x, mut card_y) = match cfg.anchor {
            BadgeAnchor::BottomRight => (caret.right + ox, caret.bottom + oy),
            BadgeAnchor::TopRight => (caret.right + ox, caret.top - self.card_h - oy),
            BadgeAnchor::BottomLeft => (caret.left - self.card_w - ox, caret.bottom + oy),
            BadgeAnchor::TopLeft => (caret.left - self.card_w - ox, caret.top - self.card_h - oy),
        };

        // Smart edge flip & clamping within monitor work area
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

        self.target_x = card_x - self.shadow_pad;
        self.target_y = card_y - self.shadow_pad;
        self.float_px = match cfg.theme {
            BadgeTheme::FluentCapsule => (4.0 * dpi_scale).round() as i32,
            BadgeTheme::Win8Classic => 0,
        };
        // CRITICAL: Under DWM Acrylic blur, UpdateLayeredWindow SourceConstantAlpha MUST reach 1.0 (255)
        // during Hold! Any SourceConstantAlpha < 255 cross-fades raw UNBLURRED background text straight
        // through the window and destroys the Gaussian blur effect.
        self.max_opacity = if self.system_material_active {
            1.0
        } else {
            cfg.opacity
        };
        self.hold_ms = cfg.duration_ms;
        self.theme = cfg.theme;

        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            match self.phase {
                AnimPhase::Hold | AnimPhase::FadeIn { .. } if self.current_alpha > 0.7 => {
                    // Already visible (e.g. rapid Shift toggling): snap smoothly & reset hold timer
                    self.current_alpha = self.max_opacity;
                    self.phase = AnimPhase::Hold;
                    let _ = KillTimer(Some(timer_owner), TIMER_ID_ANIM);
                    self.commit_layered_frame(self.current_alpha, 0);
                    let _ = SetTimer(Some(timer_owner), TIMER_ID_HOLD, self.hold_ms, None);
                }
                _ => {
                    self.phase = AnimPhase::FadeIn {
                        start: Instant::now(),
                        duration_ms: 80.0,
                    };
                    self.commit_layered_frame(0.15 * self.max_opacity, self.float_px);
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    let _ = SetTimer(Some(timer_owner), TIMER_ID_ANIM, 8, None);
                }
            }
        }
    }

    pub fn is_active_for_follow(&self) -> bool {
        matches!(self.phase, AnimPhase::FadeIn { .. } | AnimPhase::Hold)
    }

    pub fn relocate_to(&mut self, caret: ScreenRect, cfg: &AppConfig) {
        if !self.is_active_for_follow() {
            return;
        }
        let probe_pt = POINT {
            x: caret.left,
            y: caret.top,
        };
        let (dpi, work_rect) = unsafe {
            let hmon = MonitorFromPoint(probe_pt, MONITOR_DEFAULTTONEAREST);
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let work = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                mi.rcWork
            } else {
                RECT {
                    left: -32000,
                    top: -32000,
                    right: 32000,
                    bottom: 32000,
                }
            };
            (dpi_x.max(96), work)
        };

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

        let new_tx = card_x - self.shadow_pad;
        let new_ty = card_y - self.shadow_pad;
        if new_tx != self.target_x || new_ty != self.target_y {
            self.target_x = new_tx;
            self.target_y = new_ty;
            self.commit_layered_frame(self.current_alpha, 0);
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
        if self.phase == AnimPhase::Hidden {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(timer_owner), TIMER_ID_ANIM);
            let _ = KillTimer(Some(timer_owner), TIMER_ID_HOLD);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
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
                self.commit_layered_frame(alpha, y_off);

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
                    self.commit_layered_frame(alpha, y_off);
                }
            }
            AnimPhase::Hold | AnimPhase::Hidden => unsafe {
                let _ = KillTimer(Some(timer_owner), TIMER_ID_ANIM);
            },
        }
    }

    fn commit_layered_frame(&self, alpha: f32, y_offset: i32) {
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
        unsafe {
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
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

impl Drop for BadgeOverlay {
    fn drop(&mut self) {
        unsafe {
            if !self.dib.is_invalid() {
                let _ = SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.dib.into());
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
            let _ = null::<c_void>();
        }
    }
}
