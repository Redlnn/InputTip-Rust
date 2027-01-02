use std::collections::HashSet;
use std::mem::size_of;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection,
    IDWriteLocalizedStrings,
};
use windows::Win32::UI::WindowsAndMessaging::{
    NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SystemParametersInfoW,
};
use windows::core::{PCWSTR, w};

/// UI label for the empty-string `"system default"` font placeholder stored in `AppConfig::font_family`.
pub const SYSTEM_FONT_PLACEHOLDER_LABEL: &str = "系统字体";

/// One installed font family discovered from DirectWrite's system font collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledFont {
    /// Canonical family name stored in `config.toml` (typically `en-us`, e.g. `"Microsoft YaHei UI"`).
    pub family: String,
    /// Localized display name shown in the UI (e.g. `"微软雅黑 UI"`, falling back to `family`).
    pub display: String,
    family_lower: String,
    display_lower: String,
}

impl InstalledFont {
    pub fn new(family: String, display: String) -> Self {
        let family_lower = family.to_lowercase();
        let display_lower = if display == family {
            family_lower.clone()
        } else {
            display.to_lowercase()
        };
        Self {
            family,
            display,
            family_lower,
            display_lower,
        }
    }
}

/// Sanitizes a configured font family name.
///
/// Empty string means "follow current Windows system UI font" (`SYSTEM_FONT_PLACEHOLDER_LABEL`).
pub fn sanitize_font_family(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed.chars().take(128).collect()
}

/// Dynamically resolves the active Windows UI font from `SPI_GETNONCLIENTMETRICS`
/// (`NONCLIENTMETRICSW::lfMessageFont`), without hardcoding a specific locale font.
///
/// Falls back to `"Segoe UI"` only if the Win32 call itself fails or returns an empty face name.
pub fn resolve_system_ui_font() -> String {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some(&mut metrics as *mut NONCLIENTMETRICSW as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    if ok {
        let face = &metrics.lfMessageFont.lfFaceName;
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        let name = String::from_utf16_lossy(&face[..len]);
        let sanitized = sanitize_font_family(&name);
        if !sanitized.is_empty() {
            return sanitized;
        }
    }
    "Segoe UI".to_owned()
}

fn read_localized_string(names: &IDWriteLocalizedStrings, index: u32) -> Option<String> {
    unsafe {
        let len = names.GetStringLength(index).ok()? as usize;
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len + 1];
        names.GetString(index, &mut buf).ok()?;
        let actual = buf.iter().position(|&c| c == 0).unwrap_or(len);
        let s = String::from_utf16_lossy(&buf[..actual]);
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }
}

fn find_locale_name(
    names: &IDWriteLocalizedStrings,
    locales: &[PCWSTR],
    fallback_first: bool,
) -> Option<String> {
    for &locale in locales {
        let mut idx: u32 = 0;
        let mut exists = windows::core::BOOL(0);
        if unsafe { names.FindLocaleName(locale, &mut idx, &mut exists) }.is_ok()
            && exists.as_bool()
            && let Some(val) = read_localized_string(names, idx)
        {
            return Some(val);
        }
    }
    if fallback_first && unsafe { names.GetCount() } > 0 {
        read_localized_string(names, 0)
    } else {
        None
    }
}

/// Enumerates all installed font families via DirectWrite, deduplicated and sorted for UI display.
pub fn enumerate_installed_fonts() -> Vec<InstalledFont> {
    let factory: IDWriteFactory = match unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) } {
        Ok(f) => f,
        Err(_) => return Vec::new(),
    };
    let mut collection: Option<IDWriteFontCollection> = None;
    if unsafe { factory.GetSystemFontCollection(&mut collection, false) }.is_err() {
        return Vec::new();
    }
    let Some(collection) = collection else {
        return Vec::new();
    };

    let count = unsafe { collection.GetFontFamilyCount() };
    let mut seen = HashSet::with_capacity(count as usize);
    let mut fonts = Vec::with_capacity(count as usize);

    for i in 0..count {
        let Ok(family_obj) = (unsafe { collection.GetFontFamily(i) }) else {
            continue;
        };
        let Ok(names) = (unsafe { family_obj.GetFamilyNames() }) else {
            continue;
        };
        let Some(canonical) = find_locale_name(&names, &[w!("en-us")], true) else {
            continue;
        };
        let canonical = sanitize_font_family(&canonical);
        if canonical.is_empty() || canonical.starts_with('@') {
            continue;
        }
        let family_lower = canonical.to_lowercase();
        if !seen.insert(family_lower.clone()) {
            continue;
        }
        // Only probe CJK localized display names; avoid re-fetching `en-us` / index 0 for Latin fonts.
        let display = find_locale_name(&names, &[w!("zh-cn"), w!("zh-tw"), w!("zh-hk")], false)
            .map(|s| sanitize_font_family(&s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| canonical.clone());
        let display_lower = if display == canonical {
            family_lower.clone()
        } else {
            display.to_lowercase()
        };

        fonts.push(InstalledFont {
            family: canonical,
            display,
            family_lower,
            display_lower,
        });
    }

    fonts.sort_by(|a, b| {
        a.display_lower
            .cmp(&b.display_lower)
            .then_with(|| a.family_lower.cmp(&b.family_lower))
    });
    fonts
}

/// Filters installed fonts and determines whether the leading `"系统字体"` placeholder should show.
pub fn filter_fonts<'a>(
    fonts: &'a [InstalledFont],
    query: &str,
) -> (bool, Vec<&'a InstalledFont>) {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return (true, fonts.iter().collect());
    }
    let include_system = SYSTEM_FONT_PLACEHOLDER_LABEL.contains(&q)
        || "system".contains(&q)
        || "default".contains(&q)
        || "默认".contains(&q);
    let matches = fonts
        .iter()
        .filter(|f| f.display_lower.contains(&q) || f.family_lower.contains(&q))
        .collect();
    (include_system, matches)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_font_family_strips_controls_and_preserves_empty_placeholder() {
        assert_eq!(sanitize_font_family(""), "");
        assert_eq!(sanitize_font_family("   \t\r\n  "), "");
        assert_eq!(sanitize_font_family("  Segoe UI\n\0 "), "Segoe UI");
        let long = "A".repeat(200);
        assert_eq!(sanitize_font_family(&long).len(), 128);
    }

    #[test]
    fn resolve_and_enumerate_windows_fonts_return_non_empty_entries() {
        let sys = resolve_system_ui_font();
        assert!(!sys.is_empty(), "system UI font should resolve cleanly");

        let fonts = enumerate_installed_fonts();
        assert!(!fonts.is_empty(), "DirectWrite should enumerate installed fonts");
        assert!(
            fonts.iter().all(|f| !f.family.is_empty() && !f.family.starts_with('@')),
            "no empty or vertical @-prefixed fonts should be listed"
        );
    }

    #[test]
    fn filter_fonts_matches_system_placeholder_and_bilingual_names() {
        let sample = vec![
            InstalledFont::new("Consolas".into(), "Consolas".into()),
            InstalledFont::new("Microsoft YaHei UI".into(), "微软雅黑 UI".into()),
            InstalledFont::new("Segoe UI".into(), "Segoe UI".into()),
        ];

        let (sys, all) = filter_fonts(&sample, "");
        assert!(sys);
        assert_eq!(all.len(), 3);

        let (sys, m) = filter_fonts(&sample, "系统");
        assert!(sys);
        assert!(m.is_empty());

        let (sys, m) = filter_fonts(&sample, "默认");
        assert!(sys);
        assert!(m.is_empty());

        let (sys, m) = filter_fonts(&sample, "雅黑");
        assert!(!sys);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].family, "Microsoft YaHei UI");

        let (sys, m) = filter_fonts(&sample, "yahei");
        assert!(!sys);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].family, "Microsoft YaHei UI");

        let (sys, m) = filter_fonts(&sample, "consolas");
        assert!(!sys);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].family, "Consolas");
    }
}
