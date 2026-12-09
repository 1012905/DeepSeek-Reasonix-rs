//! The closed set of shapes a provider's balance endpoint can answer in
//! (`internal/contract/walletformat/walletformat.go`).
//!
//! A format is declared on an entry (`balance_format`) or implied by a vendor's
//! own hostname, never inferred from a name. The configuration and the balance
//! reader both need the set, and neither owns it, so it lives here.

/// Every declarable format, in the order a client lists them.
pub const FORMATS: &[&str] = &["deepseek", "moonshot", "openrouter"];

/// The hostname a vendor's own API answers on, mapped to its format.
const VENDOR_HOSTS: &[(&str, &str)] = &[
    ("api.deepseek.com", "deepseek"),
    ("api.moonshot.cn", "moonshot"),
    ("api.moonshot.ai", "moonshot"),
    ("openrouter.ai", "openrouter"),
];

/// Whether `format` is a declared format.
pub fn valid(format: &str) -> bool {
    FORMATS.contains(&format.trim())
}

/// The lower-cased hostname of an endpoint, empty when it has none.
pub fn host(endpoint: &str) -> String {
    let endpoint = endpoint.trim();
    let authority = endpoint
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(endpoint);
    let authority = authority.split(['/', '?', '#']).next().unwrap_or_default();
    // Drop userinfo, then the port; IPv6 literals have no vendor hostname.
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    host.to_ascii_lowercase()
}

/// The format a vendor's own hostname answers in, empty for any other host:
/// a relay on its own domain must declare one.
pub fn implied(endpoint: &str) -> &'static str {
    let host = host(endpoint);
    VENDOR_HOSTS
        .iter()
        .find(|(vendor, _)| *vendor == host)
        .map(|(_, format)| *format)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_vendors_own_hostnames_imply_a_format() {
        assert_eq!(implied("https://api.deepseek.com/user/balance"), "deepseek");
        assert_eq!(implied("https://API.MOONSHOT.AI/v1"), "moonshot");
        assert_eq!(implied("https://openrouter.ai/api/v1"), "openrouter");
        assert_eq!(implied("https://api.deepseek.com.evil.example/v1"), "");
        assert_eq!(implied("https://relay.example/v1"), "");
        assert_eq!(implied(""), "");
        assert!(valid("deepseek"));
        assert!(!valid("DeepSeek"));
        assert!(!valid(""));
    }
}
