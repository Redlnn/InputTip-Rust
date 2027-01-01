use super::{
    IME_CMODE_FULLSHAPE, IME_CMODE_KATAKANA, IME_CMODE_NATIVE, IME_CMODE_NOCONVERSION,
    IME_CMODE_ROMAN, IME_CMODE_SYMBOL, ResolvedImeIdentity, tsf::format_hkl_u32,
};

/// Validates a custom code rule expression (`""`, `"odd"`, `"even"`, `"1/1025"`, `"&1"`, `"!&0x100"`).
pub fn validate_code_rule(expr: &str) -> Result<(), &'static str> {
    let s = expr.trim();
    if s.is_empty() {
        return Ok(());
    }
    let lower = s.to_ascii_lowercase();
    if matches!(lower.as_str(), "odd" | "even") || s == "奇数" || s == "偶数" {
        return Ok(());
    }
    if let Some(rest) = lower.strip_prefix("!&").or_else(|| lower.strip_prefix('&')) {
        return parse_usize_literal(rest.trim())
            .map(|_| ())
            .ok_or("位掩码格式无效，示例: &1 或 &0x400");
    }
    let mut saw_any = false;
    for part in s.split(['/', ',']) {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        saw_any = true;
        if parse_usize_literal(p).is_none() {
            return Err("仅支持数字、/ 分隔多值、odd/even 或 &掩码");
        }
    }
    if saw_any {
        Ok(())
    } else {
        Err("规则格式无效")
    }
}

/// Evaluates whether a numeric IME status/conversion code matches a user rule expression.
pub fn match_code_rule(value: usize, expr: &str) -> bool {
    let s = expr.trim();
    if s.is_empty() {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    if lower == "odd" || s == "奇数" {
        return (value & 1) == 1;
    }
    if lower == "even" || s == "偶数" {
        return (value & 1) == 0;
    }
    if let Some(rest) = lower.strip_prefix("!&") {
        return parse_usize_literal(rest.trim())
            .map(|mask| (value & mask) == 0)
            .unwrap_or(false);
    }
    if let Some(rest) = lower.strip_prefix('&') {
        return parse_usize_literal(rest.trim())
            .map(|mask| (value & mask) != 0)
            .unwrap_or(false);
    }
    s.split(['/', ','])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .any(|p| parse_usize_literal(p).map(|n| n == value).unwrap_or(false))
}

/// Formats a rule expression into concise human-readable Chinese text for display in UI lists.
pub fn describe_code_rule(expr: &str) -> String {
    let s = expr.trim();
    if s.is_empty() {
        return "不限制".to_string();
    }
    let lower = s.to_ascii_lowercase();
    if lower == "odd" || s == "奇数" {
        return "奇数".to_string();
    }
    if lower == "even" || s == "偶数" {
        return "偶数".to_string();
    }
    s.to_string()
}

/// Checks whether a rule's optional `ime_filter` matches a resolved TSF/HKL identity.
pub fn match_ime_filter(identity: &ResolvedImeIdentity, filter: &str) -> bool {
    let needle = filter.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    let hkl32 = format_hkl_u32(identity.hkl).to_ascii_lowercase();
    if identity.display_name.to_ascii_lowercase().contains(&needle)
        || identity.clsid.to_ascii_lowercase().contains(&needle)
        || identity.profile_guid.to_ascii_lowercase().contains(&needle)
        || identity.dll_name.to_ascii_lowercase().contains(&needle)
        || hkl32.contains(&needle)
    {
        return true;
    }
    if let Some(bp) = identity.builtin_profile()
        && (bp.id.to_ascii_lowercase().contains(&needle)
            || bp.name.to_ascii_lowercase().contains(&needle))
    {
        return true;
    }
    false
}

/// Formats bit flags of an `IMC_GETCONVERSIONMODE` value for the live diagnostics UI.
pub fn format_conv_flags(conv: usize) -> String {
    if conv == 0 {
        return "ALPHANUMERIC".to_string();
    }
    let mut parts = Vec::new();
    if (conv & IME_CMODE_NATIVE) != 0 {
        parts.push("NATIVE");
    }
    if (conv & IME_CMODE_KATAKANA) != 0 {
        parts.push("KATAKANA");
    }
    if (conv & IME_CMODE_FULLSHAPE) != 0 {
        parts.push("FULLSHAPE");
    }
    if (conv & IME_CMODE_ROMAN) != 0 {
        parts.push("ROMAN");
    }
    if (conv & IME_CMODE_NOCONVERSION) != 0 {
        parts.push("NOCONV");
    }
    if (conv & IME_CMODE_SYMBOL) != 0 {
        parts.push("SYMBOL");
    }
    if parts.is_empty() {
        format!("0x{conv:X}")
    } else {
        parts.join(" | ")
    }
}

pub fn lang_id_short_tag(lang_id: u16) -> &'static str {
    match lang_id {
        0x0804 => "zh-CN",
        0x0404 => "zh-TW",
        0x0C04 => "zh-HK",
        0x1004 => "zh-SG",
        0x0411 => "ja-JP",
        0x0412 => "ko-KR",
        0x0409 => "en-US",
        0x0809 => "en-GB",
        _ => match lang_id & 0x03FF {
            0x04 => "zh",
            0x11 => "ja",
            0x12 => "ko",
            0x09 => "en",
            _ => "other",
        },
    }
}

fn parse_usize_literal(s: &str) -> Option<usize> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<usize>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ime::ImeIdentityKey;

    #[test]
    fn match_ime_filter_matches_sign_extended_64bit_hkl_and_profile_fields() {
        let sign_extended_hkl = 0xFFFF_FFFF_E020_0804u64 as usize;
        let id = ResolvedImeIdentity {
            key: ImeIdentityKey::Hkl(sign_extended_hkl),
            is_tsf: false,
            lang_id: 0x0804,
            hkl: sign_extended_hkl,
            clsid: String::new(),
            profile_guid: String::new(),
            display_name: "经典五笔".into(),
            dll_name: "wb86.ime".into(),
            builtin_id: None,
        };
        assert!(match_ime_filter(&id, "0xe0200804"));
        assert!(match_ime_filter(&id, "E0200804"));
        assert!(match_ime_filter(&id, "wb86"));
        assert!(match_ime_filter(&id, "五笔"));
        assert!(!match_ime_filter(&id, "sogou"));
    }

    #[test]
    fn code_rule_validation_description_and_conv_flag_formatting() {
        assert!(validate_code_rule("").is_ok());
        assert!(validate_code_rule("奇数").is_ok());
        assert!(validate_code_rule("偶数").is_ok());
        assert!(validate_code_rule("!&0x100").is_ok());
        assert!(validate_code_rule("///").is_err());
        assert!(validate_code_rule("&zzz").is_err());

        assert_eq!(describe_code_rule(""), "不限制");
        assert_eq!(describe_code_rule("odd"), "奇数");
        assert_eq!(describe_code_rule("even"), "偶数");
        assert_eq!(describe_code_rule("1/1025"), "1/1025");

        assert_eq!(format_conv_flags(0), "ALPHANUMERIC");
        assert_eq!(
            format_conv_flags(IME_CMODE_NATIVE | IME_CMODE_SYMBOL),
            "NATIVE | SYMBOL"
        );
        assert_eq!(lang_id_short_tag(0x0804), "zh-CN");
        assert_eq!(lang_id_short_tag(0x0411), "ja-JP");
    }
}
