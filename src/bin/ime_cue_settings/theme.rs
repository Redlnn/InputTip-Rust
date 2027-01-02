use crate::widgets::format_hex;
use ime_cue::config::{SystemBackdropSupport, system_backdrop_support};
use nsh_core::desktop::Backdrop;
use nsh_shadcn::theme::{self, BaseColor, Radius, ThemeColor, ThemeConfig};
use std::ffi::c_void;
use std::mem::size_of;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWMWINDOWATTRIBUTE, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RegGetValueW,
};
use windows::core::w;

/// Official Windows 11 Fluent 2 default accent shades (`SystemAccentColorDark1` / `Light2`).
const DEFAULT_LIGHT_ACCENT: [u8; 3] = [0x00, 0x67, 0xC0];
const DEFAULT_DARK_ACCENT: [u8; 3] = [0x60, 0xCD, 0xFF];

const DWMWA_SYSTEMBACKDROP_TYPE: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(38);
const DWMSBT_MAINWINDOW: i32 = 2; // Standard Win11 Mica (same material as Windows 11 Settings)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FluentAccentPalette {
    /// Accent fill for light mode (`AccentFillColorDefault`, WinUI 3 Dark1 shade).
    pub(crate) light: [u8; 3],
    /// Accent fill for dark mode (`AccentFillColorDefault`, WinUI 3 Light2 shade).
    pub(crate) dark: [u8; 3],
}

impl Default for FluentAccentPalette {
    fn default() -> Self {
        Self {
            light: DEFAULT_LIGHT_ACCENT,
            dark: DEFAULT_DARK_ACCENT,
        }
    }
}

/// Parses Windows' 32-byte `Explorer\Accent\AccentPalette` binary blob into
/// `(Dark1 for light mode, Light2 for dark mode)`.
///
/// Layout is 8 × RGBA entries: `[Light3, Light2, Light1, Base, Dark1, Dark2, Dark3, Unused]`.
fn parse_accent_palette_bytes(bytes: &[u8]) -> Option<FluentAccentPalette> {
    if bytes.len() < 20 {
        return None;
    }
    let dark = [bytes[4], bytes[5], bytes[6]];
    let light = [bytes[16], bytes[17], bytes[18]];
    if light == [0, 0, 0] && dark == [0, 0, 0] {
        return None;
    }
    Some(FluentAccentPalette { light, dark })
}

/// Derives light/dark accent shades from a single `DWM\AccentColor` (`0xAABBGGRR`) DWORD.
fn derive_palette_from_dwm_dword(abgr: u32) -> FluentAccentPalette {
    let base = [
        (abgr & 0xFF) as u8,
        ((abgr >> 8) & 0xFF) as u8,
        ((abgr >> 16) & 0xFF) as u8,
    ];
    let darken = |c: [u8; 3], f: f32| -> [u8; 3] {
        [
            (c[0] as f32 * f).round().clamp(0.0, 255.0) as u8,
            (c[1] as f32 * f).round().clamp(0.0, 255.0) as u8,
            (c[2] as f32 * f).round().clamp(0.0, 255.0) as u8,
        ]
    };
    let lighten = |c: [u8; 3], f: f32| -> [u8; 3] {
        [
            (c[0] as f32 + (255.0 - c[0] as f32) * f)
                .round()
                .clamp(0.0, 255.0) as u8,
            (c[1] as f32 + (255.0 - c[1] as f32) * f)
                .round()
                .clamp(0.0, 255.0) as u8,
            (c[2] as f32 + (255.0 - c[2] as f32) * f)
                .round()
                .clamp(0.0, 255.0) as u8,
        ]
    };
    FluentAccentPalette {
        light: darken(base, 0.85),
        dark: lighten(base, 0.42),
    }
}

/// Reads the active Windows accent palette from the user registry, falling back cleanly
/// to official Windows 11 blue (`#0067C0` / `#60CDFF`) when unavailable.
pub(crate) fn read_windows_accent_palette() -> FluentAccentPalette {
    unsafe {
        let mut buf = [0u8; 32];
        let mut size = buf.len() as u32;
        if RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        )
        .is_ok()
            && let Some(palette) = parse_accent_palette_bytes(&buf[..(size as usize).min(buf.len())])
        {
            return palette;
        }

        let mut dwm_val: u32 = 0;
        let mut dwm_size = size_of::<u32>() as u32;
        if RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\DWM"),
            w!("AccentColor"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut dwm_val as *mut _ as *mut _),
            Some(&mut dwm_size),
        )
        .is_ok()
            && (dwm_val & 0x00FF_FFFF) != 0
        {
            return derive_palette_from_dwm_dword(dwm_val);
        }
    }
    FluentAccentPalette::default()
}

fn srgb_to_linear(ch: u8) -> f32 {
    let v = ch as f32 / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Picks `#000000` or `#FFFFFF` for text rendered over `bg` using WCAG relative luminance.
pub(crate) fn contrast_fg_hex(bg: [u8; 3]) -> &'static str {
    let lum = 0.2126 * srgb_to_linear(bg[0])
        + 0.7152 * srgb_to_linear(bg[1])
        + 0.0722 * srgb_to_linear(bg[2]);
    if lum > 0.28 { "#000000" } else { "#FFFFFF" }
}

/// Builds a complete Windows 11 Fluent 2 (WinUI 3) CSS token sheet for `nsh_shadcn::theme::apply_css`.
///
/// Every interactive control reads these semantic tokens at base rank (no bare `dark:` overrides),
/// preventing NSH's `DARK > ARIA_INVALID > FOCUS_VISIBLE > HOVER` rank precedence from masking
/// hover, focus, or validation states in dark mode.
pub(crate) fn build_fluent_theme_css(palette: FluentAccentPalette) -> String {
    let light_accent = format_hex(palette.light);
    let light_fg = contrast_fg_hex(palette.light);
    let dark_accent = format_hex(palette.dark);
    let dark_fg = contrast_fg_hex(palette.dark);

    format!(
        r#"
@theme inline {{
  --radius-sm: 4px;
  --radius-md: 4px;
  --radius-lg: 8px;
  --radius-xl: 8px;
}}

:root {{
  --radius: 0.5rem;
  --background: #F3F3F3;
  --foreground: rgba(0, 0, 0, 0.895);
  --card: rgba(255, 255, 255, 0.72);
  --card-foreground: rgba(0, 0, 0, 0.895);
  --popover: #FFFFFF;
  --popover-foreground: rgba(0, 0, 0, 0.895);
  --primary: {light_accent};
  --primary-foreground: {light_fg};
  --secondary: rgba(255, 255, 255, 0.78);
  --secondary-foreground: rgba(0, 0, 0, 0.895);
  --muted: rgba(0, 0, 0, 0.026);
  --muted-foreground: rgba(0, 0, 0, 0.606);
  --accent: rgba(0, 0, 0, 0.045);
  --accent-foreground: rgba(0, 0, 0, 0.895);
  --destructive: #C42B1C;
  --border: rgba(0, 0, 0, 0.062);
  --input: rgba(0, 0, 0, 0.085);
  --ring: {light_accent};
  --sidebar: #F3F3F3;
  --sidebar-foreground: rgba(0, 0, 0, 0.895);
  --sidebar-primary: {light_accent};
  --sidebar-primary-foreground: {light_fg};
  --sidebar-accent: rgba(0, 0, 0, 0.052);
  --sidebar-accent-foreground: rgba(0, 0, 0, 0.895);
  --sidebar-border: rgba(0, 0, 0, 0.06);
  --sidebar-ring: {light_accent};
}}

.dark {{
  --background: #202020;
  --foreground: rgba(255, 255, 255, 0.95);
  --card: rgba(255, 255, 255, 0.051);
  --card-foreground: rgba(255, 255, 255, 0.95);
  --popover: #323236;
  --popover-foreground: rgba(255, 255, 255, 0.95);
  --primary: {dark_accent};
  --primary-foreground: {dark_fg};
  --secondary: rgba(255, 255, 255, 0.06);
  --secondary-foreground: rgba(255, 255, 255, 0.95);
  --muted: rgba(255, 255, 255, 0.032);
  --muted-foreground: rgba(255, 255, 255, 0.68);
  --accent: rgba(255, 255, 255, 0.068);
  --accent-foreground: rgba(255, 255, 255, 0.95);
  --destructive: #FF99A4;
  --border: rgba(255, 255, 255, 0.075);
  --input: rgba(255, 255, 255, 0.09);
  --ring: {dark_accent};
  --sidebar: #202020;
  --sidebar-foreground: rgba(255, 255, 255, 0.95);
  --sidebar-primary: {dark_accent};
  --sidebar-primary-foreground: {dark_fg};
  --sidebar-accent: rgba(0, 0, 0, 0.24);
  --sidebar-accent-foreground: rgba(255, 255, 255, 0.95);
  --sidebar-border: rgba(255, 255, 255, 0.075);
  --sidebar-ring: {dark_accent};
}}
"#
    )
}

/// Selects the initial NSH `Backdrop` for the settings window.
///
/// Uses standard Windows 11 Mica (`Backdrop::Window` -> `DWMSBT_MAINWINDOW = 2`), matching the
/// bright, airy backdrop of Windows 11 Settings rather than the heavier/darker Mica Alt chrome.
/// `nsh-platform-windows` activates DWM system backdrops only on Win11 22H2+ (build >= 22621).
pub(crate) fn preferred_settings_backdrop(support: SystemBackdropSupport) -> Backdrop {
    match support {
        SystemBackdropSupport::MicaAlt => Backdrop::Window,
        SystemBackdropSupport::MicaOnly | SystemBackdropSupport::Unsupported => Backdrop::None,
    }
}

pub(crate) fn initial_settings_backdrop() -> Backdrop {
    preferred_settings_backdrop(system_backdrop_support())
}

/// Verifies that standard Mica (`DWMSBT_MAINWINDOW = 2`) actually activated on `hwnd`; if DWM
/// rejects it at runtime, falls back cleanly to `Backdrop::None` (solid Fluent 2 canvas).
pub(crate) fn verify_or_fallback_backdrop(hwnd: HWND) -> Backdrop {
    unsafe {
        let mut current: i32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &mut current as *mut i32 as *mut c_void,
            size_of::<i32>() as u32,
        )
        .is_ok()
            && current == DWMSBT_MAINWINDOW
        {
            return Backdrop::Window;
        }

        if DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &DWMSBT_MAINWINDOW as *const i32 as *const c_void,
            size_of::<i32>() as u32,
        )
        .is_ok()
        {
            return Backdrop::Window;
        }
    }
    Backdrop::None
}

/// Applies the Windows 11 Fluent 2 design token sheet synced with the user's Windows accent color.
pub(crate) fn apply_fluent_theme() {
    let palette = read_windows_accent_palette();
    let css = build_fluent_theme_css(palette);
    if theme::apply_css(&css).is_err() {
        ThemeConfig::new(BaseColor::Neutral)
            .color(ThemeColor::Blue)
            .radius(Radius::Small)
            .apply();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_backdrop_selects_mica_on_win11_22h2_and_solid_otherwise() {
        assert_eq!(
            preferred_settings_backdrop(SystemBackdropSupport::MicaAlt),
            Backdrop::Window
        );
        assert_eq!(
            preferred_settings_backdrop(SystemBackdropSupport::MicaOnly),
            Backdrop::None
        );
        assert_eq!(
            preferred_settings_backdrop(SystemBackdropSupport::Unsupported),
            Backdrop::None
        );
    }

    #[test]
    fn fluent_theme_css_parses_cleanly_for_default_and_custom_accents() {
        for palette in [
            FluentAccentPalette::default(),
            derive_palette_from_dwm_dword(0xFF_00_99_BC),
            FluentAccentPalette {
                light: [16, 124, 16],
                dark: [108, 203, 95],
            },
        ] {
            let css = build_fluent_theme_css(palette);
            assert!(
                theme::from_css(&css).is_ok(),
                "Fluent CSS failed to parse for {palette:?}: {:?}",
                theme::from_css(&css).err()
            );
        }
    }

    #[test]
    fn accent_palette_parsing_and_contrast_selection_match_winui3() {
        let mut raw = [0u8; 32];
        // Light2 (index 1, bytes 4..7) = #60CDFF
        raw[4] = 0x60;
        raw[5] = 0xCD;
        raw[6] = 0xFF;
        // Dark1 (index 4, bytes 16..19) = #0067C0
        raw[16] = 0x00;
        raw[17] = 0x67;
        raw[18] = 0xC0;
        let parsed = parse_accent_palette_bytes(&raw).expect("valid palette");
        assert_eq!(parsed.light, [0x00, 0x67, 0xC0]);
        assert_eq!(parsed.dark, [0x60, 0xCD, 0xFF]);

        assert_eq!(contrast_fg_hex(DEFAULT_LIGHT_ACCENT), "#FFFFFF");
        assert_eq!(contrast_fg_hex(DEFAULT_DARK_ACCENT), "#000000");
        assert_eq!(contrast_fg_hex([255, 215, 0]), "#000000");
        assert_eq!(contrast_fg_hex([20, 30, 80]), "#FFFFFF");
    }
}
