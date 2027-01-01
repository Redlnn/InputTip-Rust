/// Strategy used by built-in IME profiles to decode `(open, conv)` into `InputStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinStrategy {
    /// Conversion-mode NATIVE bit driven (`open != 0 && !NOCONVERSION && (conv & NATIVE) != 0`).
    ConversionNativeBit,
    /// Open-status first with seamless fallback to conversion-mode & per-profile differential learning.
    OpenStatusFirst,
    /// Per-TSF-profile adaptive differential learning (supports non-binary open values such as 1/3).
    AdaptiveDifferential,
    /// Japanese 5-state decoding (Hiragana / Katakana full & half / Alpha full & half).
    JapaneseMultiMode,
    /// Korean 2-state decoding (Hangul / Alpha).
    KoreanMultiMode,
}

impl BuiltinStrategy {
    pub fn label(self) -> &'static str {
        match self {
            Self::ConversionNativeBit => "转换码 NATIVE 位",
            Self::OpenStatusFirst => "状态码优先 + 兼容",
            Self::AdaptiveDifferential => "自适应差分学习",
            Self::JapaneseMultiMode => "日语五态转换码",
            Self::KoreanMultiMode => "韩语双态转换码",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BuiltinImeProfile {
    pub id: &'static str,
    pub name: &'static str,
    pub lang_tag: &'static str,
    pub clsid_list: &'static [&'static str],
    pub name_keywords: &'static [&'static str],
    pub dll_keywords: &'static [&'static str],
    pub strategy: BuiltinStrategy,
    pub typical_codes: &'static str,
    pub note: &'static str,
}

/// Built-in feature table of mainstream CJK IMEs identified via Windows TSF CLSID / profile metadata.
pub const BUILTIN_IME_PROFILES: &[BuiltinImeProfile] = &[
    BuiltinImeProfile {
        id: "ms_pinyin",
        name: "微软拼音",
        lang_tag: "zh-CN",
        clsid_list: &["{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}"],
        name_keywords: &["microsoft pinyin", "微软拼音", "微軟拼音"],
        dll_keywords: &["chsime", "imsc"],
        strategy: BuiltinStrategy::ConversionNativeBit,
        typical_codes: "中: open=1, conv=1025/1 · 英: open=1, conv=1024/0",
        note: "系统原生 TSF 拼音，按转换码 NATIVE 位直判，零冷启动误判",
    },
    BuiltinImeProfile {
        id: "ms_wubi",
        name: "微软五笔",
        lang_tag: "zh-CN",
        clsid_list: &["{6A498709-E00B-4C45-A018-8F9E4081AE40}"],
        name_keywords: &["microsoft wubi", "微软五笔", "微軟五筆"],
        dll_keywords: &["chswb"],
        strategy: BuiltinStrategy::ConversionNativeBit,
        typical_codes: "中: open=1, conv=1025/1 · 英: open=1, conv=1024/0",
        note: "系统原生 TSF 五笔，与微软拼音共用转换码规范",
    },
    BuiltinImeProfile {
        id: "ms_trad",
        name: "微软繁体 (注音/仓颉/速成)",
        lang_tag: "zh-TW",
        clsid_list: &[
            "{B115690A-EA02-48D5-A231-E3578D2FDF80}",
            "{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}",
            "{E429B25A-E5D3-4D1F-9BE3-0C608477E3A1}",
        ],
        name_keywords: &[
            "bopomofo",
            "注音",
            "changjie",
            "仓颉",
            "倉頡",
            "microsoft quick",
            "速成",
            "dayi",
            "大易",
            "traditional array",
            "行列",
        ],
        dll_keywords: &["chtime", "imtc"],
        strategy: BuiltinStrategy::ConversionNativeBit,
        typical_codes: "中: open=1, conv=1025/1 · 英: open=1, conv=0",
        note: "Windows 繁体中文 TSF 输入法族，遵循转换码 NATIVE 位",
    },
    BuiltinImeProfile {
        id: "rime_weasel",
        name: "小狼毫 (Rime / Weasel)",
        lang_tag: "zh-CN",
        clsid_list: &["{A3F4CDED-B1E9-41EE-9CA6-7B4D0DE6CB0A}"],
        name_keywords: &["小狼毫", "weasel", "rime"],
        dll_keywords: &["weasel"],
        strategy: BuiltinStrategy::ConversionNativeBit,
        typical_codes: "中: open=1, conv=1/1025 · 英: open=1, conv=0/1024",
        note: "开源 Rime Windows 前端，TSF 转换码同步汉字/西文模式",
    },
    BuiltinImeProfile {
        id: "wetype",
        name: "微信输入法 (WeType)",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["微信输入法", "微信键盘", "微信", "wetype", "wechat"],
        dll_keywords: &["wetype"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1025 · 英: open=0",
        note: "状态码开关驱动为主，同时兼容新版转换码模式",
    },
    BuiltinImeProfile {
        id: "sogou",
        name: "搜狗输入法 (拼音/五笔)",
        lang_tag: "zh-CN",
        clsid_list: &[
            "{E7EA138E-69F8-11D7-A6EA-00065B844310}",
            "{E7EA138F-69F8-11D7-A6EA-00065B844310}",
            "{E459B4A8-1D5A-4A2E-A92A-3FC3F9F1F5C1}",
        ],
        name_keywords: &["搜狗", "sogou"],
        dll_keywords: &["sogou"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1025 · 英: open=0 或 conv=1024",
        note: "兼容传统状态码与 TSF 转换码两种版本实现",
    },
    BuiltinImeProfile {
        id: "baidu",
        name: "百度输入法",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["百度", "baidu"],
        dll_keywords: &["baidu"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1025 · 英: open=0",
        note: "状态码优先识别，兼容标准转换码",
    },
    BuiltinImeProfile {
        id: "qq_ime",
        name: "QQ 输入法 (拼音/五笔)",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["qq拼音", "qq五笔", "qq输入法", "qqpy", "qqwb"],
        dll_keywords: &["qqpy", "qqwb", "qqwubi"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1025 · 英: open=0",
        note: "状态码优先识别，兼容标准转换码",
    },
    BuiltinImeProfile {
        id: "shouxin",
        name: "手心输入法 (PalmInput)",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["手心", "palminput"],
        dll_keywords: &["palminput", "palmime"],
        strategy: BuiltinStrategy::AdaptiveDifferential,
        typical_codes: "状态码 0/1 或 1/3 跳变",
        note: "按独立 TSF Profile 学习实际跳变轴，原生兼容 1/3 等非二值状态码",
    },
    BuiltinImeProfile {
        id: "iflytek",
        name: "讯飞输入法 (iFlyIME)",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["讯飞", "訊飛", "ifly"],
        dll_keywords: &["ifly"],
        strategy: BuiltinStrategy::AdaptiveDifferential,
        typical_codes: "状态码 0/1 或 1/3 跳变",
        note: "按独立 TSF Profile 学习状态码/转换码跳变特征",
    },
    BuiltinImeProfile {
        id: "classic_cn",
        name: "冰凌 / 极点 / 谷歌拼音",
        lang_tag: "zh-CN",
        clsid_list: &[],
        name_keywords: &["冰凌", "bingling", "极点", "freewb", "谷歌拼音", "google pinyin"],
        dll_keywords: &["bingling", "freewb", "googlepinyin"],
        strategy: BuiltinStrategy::OpenStatusFirst,
        typical_codes: "中: open=1, conv=0/1 · 英: open=0",
        note: "经典码表与轻量中文输入法，按状态码优先识别",
    },
    BuiltinImeProfile {
        id: "jp_ime",
        name: "日文 IME (微软 / Google / ATOK)",
        lang_tag: "ja-JP",
        clsid_list: &["{03B5835F-F03C-411B-9CE2-AA23E1171E36}"],
        name_keywords: &["japanese", "hiragana", "atok", "日本語"],
        dll_keywords: &["imjp", "googleimeja"],
        strategy: BuiltinStrategy::JapaneseMultiMode,
        typical_codes: "あ(9) / カ(11) / ｶ(3) / Ａ(8) / a(0)",
        note: "完整区分平假名、全/半角片假名、全/半角字母五种状态",
    },
    BuiltinImeProfile {
        id: "kr_ime",
        name: "韩文 IME (微软 / Hancom)",
        lang_tag: "ko-KR",
        clsid_list: &[
            "{A028AE76-01B1-46C2-99C4-ACD9858AE02F}",
            "{A1E2B86B-924A-4D43-80F6-8A820DF7190F}",
        ],
        name_keywords: &["korean", "hangul", "hancom", "한국어"],
        dll_keywords: &["imkr"],
        strategy: BuiltinStrategy::KoreanMultiMode,
        typical_codes: "가: open=1, conv&1!=0 · a: open=0 或 conv&1==0",
        note: "原生区分韩文谚文与拉丁字母状态",
    },
];

pub fn find_builtin_profile_by_id(id: &str) -> Option<&'static BuiltinImeProfile> {
    BUILTIN_IME_PROFILES.iter().find(|p| p.id == id)
}

pub(crate) fn match_builtin_profile(
    clsid: &str,
    display_name: &str,
    dll_name: &str,
    primary_lang: u16,
) -> Option<&'static BuiltinImeProfile> {
    if !clsid.is_empty() {
        for p in BUILTIN_IME_PROFILES {
            if p.clsid_list.iter().any(|c| c.eq_ignore_ascii_case(clsid)) {
                return Some(p);
            }
        }
    }

    let name_lower = display_name.to_ascii_lowercase();
    let dll_lower = dll_name.to_ascii_lowercase();

    for p in BUILTIN_IME_PROFILES {
        if !name_lower.is_empty()
            && p.name_keywords
                .iter()
                .any(|kw| name_lower.contains(&kw.to_ascii_lowercase()))
        {
            return Some(p);
        }
        if !dll_lower.is_empty()
            && p.dll_keywords
                .iter()
                .any(|kw| dll_lower.contains(&kw.to_ascii_lowercase()))
        {
            return Some(p);
        }
    }

    match primary_lang {
        0x11 => find_builtin_profile_by_id("jp_ime"),
        0x12 => find_builtin_profile_by_id("kr_ime"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_profile_matching_covers_clsid_keywords_dll_and_lang_fallback() {
        let p = match_builtin_profile(
            "{81d4e9c9-1d3b-41bc-9e6c-4b40bf79e35e}",
            "",
            "",
            0x04,
        )
        .expect("case-insensitive CLSID match");
        assert_eq!(p.id, "ms_pinyin");

        let wt = match_builtin_profile("", "WeType 微信输入法", "", 0x04).expect("name keyword");
        assert_eq!(wt.id, "wetype");

        let sg = match_builtin_profile("", "Custom", "SogouTSF.dll", 0x04).expect("dll keyword");
        assert_eq!(sg.id, "sogou");

        let jp = match_builtin_profile("", "Unknown JP", "", 0x11).expect("jp fallback");
        assert_eq!(jp.id, "jp_ime");

        let kr = match_builtin_profile("", "Unknown KR", "", 0x12).expect("kr fallback");
        assert_eq!(kr.id, "kr_ime");

        assert!(find_builtin_profile_by_id("rime_weasel").is_some());
        assert!(find_builtin_profile_by_id("nonexistent").is_none());
    }
}
