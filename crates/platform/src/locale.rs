//! Machine-installed language probe (PATHS-033).
//!
//! The detection chain and locale normalization live in `reasonix-core`, which
//! forbids unsafe code; this module is the reviewed FFI boundary the core's
//! probe slot defers to. On Windows the default user locale name is read
//! through kernel32; elsewhere the probe answers empty and the environment
//! candidates already in the chain stand in.

/// Reads the machine's own language as a locale tag, empty when the OS cannot
/// name one. The returned value still goes through `core::i18n::normalize_locale`
/// before the chain can speak it.
pub fn machine_language() -> String {
    #[cfg(windows)]
    {
        windows_user_locale()
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLocaleInfoW(locale: u32, lctype: u32, buffer: *mut u16, buffer_len: i32) -> i32;
}

#[cfg(windows)]
const LOCALE_USER_DEFAULT: u32 = 0x0400;
#[cfg(windows)]
const LOCALE_SISO639LANGNAME: u32 = 0x0059;
#[cfg(windows)]
const LOCALE_SISO3166CTRYNAME: u32 = 0x005A;

/// Reads the per-user default locale as a `lang-CC` tag (for example
/// `zh-CN`) through the Windows locale APIs.
#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_user_locale() -> String {
    let mut lang = [0u16; 9];
    // SAFETY: `lang` holds 9 wide chars; the API writes at most `buffer_len`
    // and returns the count written, taking no ownership.
    let lang_len = unsafe {
        GetLocaleInfoW(
            LOCALE_USER_DEFAULT,
            LOCALE_SISO639LANGNAME,
            lang.as_mut_ptr(),
            lang.len() as i32,
        )
    };
    if lang_len <= 0 {
        return String::new();
    }
    let mut country = [0u16; 9];
    // SAFETY: `country` holds 9 wide chars; same contract as above.
    let country_len = unsafe {
        GetLocaleInfoW(
            LOCALE_USER_DEFAULT,
            LOCALE_SISO3166CTRYNAME,
            country.as_mut_ptr(),
            country.len() as i32,
        )
    };
    let lang_tag = String::from_utf16_lossy(&lang[..(lang_len as usize - 1)]);
    if country_len > 0 {
        let country = String::from_utf16_lossy(&country[..(country_len as usize - 1)]);
        format!("{lang_tag}-{country}")
    } else {
        lang_tag
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_core::i18n::normalize_locale;

    #[test]
    fn the_probe_returns_a_normalizable_locale_or_empty() {
        let raw = machine_language();
        if raw.is_empty() {
            return;
        }
        assert!(
            normalize_locale(&raw).is_some(),
            "locale {raw} normalizes to a tag the kernel speaks"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_probe_reads_the_installed_mui_locale() {
        let raw = machine_language();
        assert!(!raw.is_empty(), "Windows names a default user locale");
        let tag = normalize_locale(&raw).expect("the locale normalizes");
        assert!(["en", "zh", "zh-TW"].contains(&tag), "unexpected tag {tag}");
        eprintln!("windows locale probe: raw={raw} tag={tag}");
    }
}
