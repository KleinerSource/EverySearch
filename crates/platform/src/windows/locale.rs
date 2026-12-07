//! Windows user UI locale detection for Simplified Chinese auto-selection.

use windows::Win32::Globalization::{
    GetUserDefaultLocaleName, GetUserDefaultUILanguage, LCIDToLocaleName,
};

/// Returns the user's preferred Windows UI BCP-47 locale tag (e.g. `"zh-CN"`, `"en-US"`).
pub fn system_locale_tag() -> Option<String> {
    let mut buf = [0u16; 85];
    // SAFETY: queries the calling user's default UI language ID.
    let lcid = u32::from(unsafe { GetUserDefaultUILanguage() });
    // SAFETY: `buf` is 85 UTF-16 code units (Windows `LOCALE_NAME_MAX_LENGTH`).
    let len = unsafe { LCIDToLocaleName(lcid, Some(&mut buf), 0) };
    if let Ok(n) = usize::try_from(len)
        && n > 1
    {
        return Some(String::from_utf16_lossy(&buf[..n - 1]));
    }
    // SAFETY: `buf` is 85 UTF-16 code units.
    let fallback_len = unsafe { GetUserDefaultLocaleName(&mut buf) };
    if let Ok(n) = usize::try_from(fallback_len)
        && n > 1
    {
        return Some(String::from_utf16_lossy(&buf[..n - 1]));
    }
    None
}

/// Returns `true` when `tag` identifies Simplified Chinese (`zh-CN`, `zh-SG`, `zh-Hans`, or bare `zh`).
pub fn is_simplified_chinese_tag(tag: &str) -> bool {
    let norm = tag.trim().to_ascii_lowercase().replace('_', "-");
    if norm.is_empty() {
        return false;
    }
    if matches!(
        norm.as_str(),
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant"
    ) || norm.starts_with("zh-hant-")
        || norm.starts_with("zh-tw-")
        || norm.starts_with("zh-hk-")
        || norm.starts_with("zh-mo-")
    {
        return false;
    }
    matches!(norm.as_str(), "zh" | "zh-cn" | "zh-sg" | "zh-hans")
        || norm.starts_with("zh-hans-")
        || norm.starts_with("zh-cn-")
        || norm.starts_with("zh-sg-")
}

/// Returns `true` if the active Windows UI language is Simplified Chinese.
pub fn system_is_simplified_chinese() -> bool {
    system_locale_tag().is_some_and(|tag| is_simplified_chinese_tag(&tag))
}

#[cfg(test)]
mod tests {
    use super::is_simplified_chinese_tag;

    #[test]
    fn detects_simplified_chinese_tags_only() {
        assert!(is_simplified_chinese_tag("zh-CN"));
        assert!(is_simplified_chinese_tag("zh_cn"));
        assert!(is_simplified_chinese_tag("zh-Hans"));
        assert!(is_simplified_chinese_tag("zh-Hans-CN"));
        assert!(is_simplified_chinese_tag("zh-SG"));
        assert!(is_simplified_chinese_tag("zh"));

        assert!(!is_simplified_chinese_tag("zh-TW"));
        assert!(!is_simplified_chinese_tag("zh-HK"));
        assert!(!is_simplified_chinese_tag("zh-MO"));
        assert!(!is_simplified_chinese_tag("zh-Hant"));
        assert!(!is_simplified_chinese_tag("zh-Hant-TW"));
        assert!(!is_simplified_chinese_tag("en-US"));
        assert!(!is_simplified_chinese_tag(""));
    }
}
