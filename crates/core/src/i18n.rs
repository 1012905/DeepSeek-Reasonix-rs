//! Language detection: the candidate chain and the locale normalization
//! (reference: internal/base/i18n/detect.go).
//!
//! An explicit setting wins over the locale variables, and the locale
//! variables win over what the machine was installed as. A locale that names
//! no language this kernel speaks falls through to the next candidate.

/// The environment variables the chain consults, in order.
///
/// REASONIX_SYSTEM_LANG is deliberately last among the variables: it is what
/// the machine was installed as, and an explicit variable still wins.
pub const ENV_CANDIDATES: [&str; 5] = [
    "REASONIX_LANG",
    "LC_ALL",
    "LC_MESSAGES",
    "LANG",
    "REASONIX_SYSTEM_LANG",
];

/// The language tags this kernel speaks.
pub const LANGUAGES: [&str; 3] = ["en", "zh", "zh-TW"];

/// Detects the language, preferring an explicit setting over the environment.
pub fn detect_language(override_tag: &str) -> String {
    detect_language_with(
        override_tag,
        |key| std::env::var(key).unwrap_or_default(),
        os_language,
    )
}

/// Detects the language with injected environment and operating-system probes.
///
/// The machine probe is the last candidate before English, so a machine that
/// reports its own language can supply it without displacing any variable.
pub fn detect_language_with(
    override_tag: &str,
    env: impl Fn(&str) -> String,
    os_probe: impl FnOnce() -> String,
) -> String {
    if let Some(tag) = normalize_locale(override_tag) {
        return tag.to_string();
    }
    for key in ENV_CANDIDATES {
        if let Some(tag) = normalize_locale(&env(key)) {
            return tag.to_string();
        }
    }
    if let Some(tag) = normalize_locale(&os_probe()) {
        return tag.to_string();
    }
    "en".to_string()
}

/// The machine's own language.
///
/// The Windows probe needs a platform binding this crate cannot hold (its
/// foreign-function surface is unsafe, and the crate forbids unsafe code), so
/// the slot is empty until a platform crate supplies it.
pub fn os_language() -> String {
    String::new()
}

/// Maps a locale string to a short tag this kernel knows about.
///
/// An empty or unrecognised locale yields an empty tag, so the chain falls
/// through to the next candidate.
pub fn normalize_locale(value: &str) -> Option<&'static str> {
    let lowered = value.trim().to_lowercase().replace('_', "-");
    if lowered.is_empty() {
        return None;
    }
    if lowered == "c"
        || lowered == "posix"
        || lowered.starts_with("c.")
        || lowered.starts_with("posix.")
    {
        return Some("en");
    }
    if lowered.starts_with("zh-tw")
        || lowered.starts_with("zh-hant")
        || lowered.contains("chinese traditional")
        || lowered.contains("繁體")
    {
        return Some("zh-TW");
    }
    if lowered.starts_with("zh") || lowered.contains("chinese") || lowered.contains("中文") {
        return Some("zh");
    }
    if lowered.starts_with("en") || lowered.contains("english") {
        return Some("en");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_locales_are_english() {
        assert_eq!(normalize_locale("C"), Some("en"));
        assert_eq!(normalize_locale("POSIX"), Some("en"));
        assert_eq!(normalize_locale("c.UTF-8"), Some("en"));
        assert_eq!(normalize_locale("posix.utf8"), Some("en"));
    }

    #[test]
    fn traditional_chinese_locales_are_recognised() {
        assert_eq!(normalize_locale("zh_TW.UTF-8"), Some("zh-TW"));
        assert_eq!(normalize_locale("zh-TW"), Some("zh-TW"));
        assert_eq!(normalize_locale("zh-Hant-HK"), Some("zh-TW"));
        assert_eq!(normalize_locale("繁體"), Some("zh-TW"));
    }

    #[test]
    fn simplified_chinese_locales_are_recognised() {
        assert_eq!(normalize_locale("zh_CN.UTF-8"), Some("zh"));
        assert_eq!(normalize_locale("zh-Hans-CN"), Some("zh"));
        assert_eq!(normalize_locale("Chinese"), Some("zh"));
        assert_eq!(normalize_locale("中文"), Some("zh"));
    }

    #[test]
    fn english_locales_are_recognised() {
        assert_eq!(normalize_locale("en_US.UTF-8"), Some("en"));
        assert_eq!(normalize_locale("English"), Some("en"));
    }

    #[test]
    fn unknown_locales_fall_through() {
        assert_eq!(normalize_locale(""), None);
        assert_eq!(normalize_locale("   "), None);
        assert_eq!(normalize_locale("fr_FR.UTF-8"), None);
        assert_eq!(normalize_locale("de"), None);
    }

    #[test]
    fn an_explicit_setting_beats_the_environment() {
        let tag = detect_language_with("zh-TW", |_| "en".to_string(), || "en".to_string());
        assert_eq!(tag, "zh-TW");
    }

    #[test]
    fn the_os_probe_is_the_last_candidate() {
        let tag = detect_language_with("", |_| String::new(), || "zh-TW".to_string());
        assert_eq!(tag, "zh-TW");
    }

    #[test]
    fn a_locale_variable_beats_the_machine_probe() {
        let tag = detect_language_with(
            "",
            |key| {
                if key == "REASONIX_LANG" {
                    "zh".to_string()
                } else {
                    String::new()
                }
            },
            || "en".to_string(),
        );
        assert_eq!(tag, "zh");
    }

    #[test]
    fn the_machine_language_is_read_after_every_variable() {
        let tag = detect_language_with("", |key| key.to_string(), || "en".to_string());
        assert_eq!(tag, "en");
        assert_eq!(ENV_CANDIDATES.last(), Some(&"REASONIX_SYSTEM_LANG"));
        assert_eq!(ENV_CANDIDATES[0], "REASONIX_LANG");
    }

    #[test]
    fn an_unusable_probe_falls_back_to_english() {
        let tag = detect_language_with("", |_| String::new(), || "fr_FR".to_string());
        assert_eq!(tag, "en");
    }
}
