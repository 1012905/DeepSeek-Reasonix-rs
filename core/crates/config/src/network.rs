//! The `[network]` resolver subset: name-server settings
//! (network_dns_config.go:12-19), plus the DoH endpoint validation the load
//! applies (network_dns_config.go:47). The proxy mode/URL/table lives with
//! the network proxy slice; unknown proxy keys still decode untouched.

use serde::Deserialize;

use crate::model::Config;

/// `[network]`: the DNS resolvers and optional DNS-over-HTTPS endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct NetworkSection {
    /// Resolvers to use instead of the system's, most useful first; each is a
    /// `host` or `host:port`.
    pub dns: Vec<String>,
    /// DNS-over-HTTPS endpoint, e.g. "https://1.1.1.1/dns-query"; when set it
    /// takes precedence over `dns`.
    pub doh: String,
}

/// `netdns.ValidateEndpoint` rules: a DoH endpoint must speak HTTPS, name a
/// host, and carry no user credentials. Any other spelling reads as encrypted
/// DNS while sending queries in the clear.
fn validate_doh_endpoint(raw: &str) -> Result<(), String> {
    let endpoint = raw.trim();
    if endpoint.is_empty() {
        return Ok(());
    }
    let Some((scheme, rest)) = endpoint.split_once("://") else {
        return Err("doh: missing scheme".to_owned());
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(format!(
            "doh: scheme {scheme:?} is not https; a cleartext endpoint would defeat the setting"
        ));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if authority.contains('@') {
        return Err(format!(
            "doh: {endpoint:?} carries credentials; the endpoint must not"
        ));
    }
    let host = authority.split(':').next().unwrap_or(authority);
    if host.trim().is_empty() {
        return Err(format!("doh: {endpoint:?} names no host"));
    }
    Ok(())
}

/// `network_dns_config.go:47` — refuses a DoH endpoint that would not be
/// encrypted: a cleartext or credential-bearing value, or one that names no
/// host, is dropped through the load warnings rather than left to fail at the
/// first lookup. A rejected `doh` falls back to `dns`. Returns whether
/// anything changed.
pub fn normalize_network_resolver(cfg: &mut Config) -> bool {
    let raw = cfg.network.doh.trim().to_owned();
    if raw.is_empty() {
        return false;
    }
    let expanded = crate::paths::expand_vars(&raw);
    if let Err(error) = validate_doh_endpoint(&expanded) {
        cfg.load_warnings
            .push(format!("{error}; the DoH endpoint was ignored"));
        cfg.network.doh.clear();
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::NetworkSection;

    #[test]
    fn defaults_are_no_resolver_and_no_doh() {
        let network = NetworkSection::default();
        assert!(network.dns.is_empty());
        assert_eq!(network.doh, "");
    }

    #[test]
    fn the_resolvers_decode() {
        let network: NetworkSection = toml::from_str(
            r#"
dns = ["1.1.1.1", "8.8.8.8:53"]
doh = "https://1.1.1.1/dns-query"
"#,
        )
        .expect("network document decodes");
        assert_eq!(network.dns, vec!["1.1.1.1", "8.8.8.8:53"]);
        assert_eq!(network.doh, "https://1.1.1.1/dns-query");
    }

    use super::{normalize_network_resolver, validate_doh_endpoint};
    use crate::model::Config;

    #[test]
    fn an_https_endpoint_with_a_host_and_no_credentials_is_kept() {
        assert!(validate_doh_endpoint("https://1.1.1.1/dns-query").is_ok());
        assert!(validate_doh_endpoint("https://dns.example.net/resolve").is_ok());
        let mut cfg = Config::builtin_defaults();
        cfg.network.doh = "https://1.1.1.1/dns-query".to_owned();
        assert!(!normalize_network_resolver(&mut cfg));
        assert_eq!(cfg.network.doh, "https://1.1.1.1/dns-query");
        assert!(cfg.load_warnings.is_empty());
    }

    #[test]
    fn a_cleartext_endpoint_is_dropped_with_a_load_warning() {
        let mut cfg = Config::builtin_defaults();
        cfg.network.doh = "http://1.1.1.1/dns-query".to_owned();
        assert!(normalize_network_resolver(&mut cfg));
        assert!(cfg.network.doh.is_empty());
        assert!(
            cfg.load_warnings
                .iter()
                .any(|warning| warning.contains("https") && warning.contains("ignored")),
            "warnings = {:?}",
            cfg.load_warnings
        );
    }

    #[test]
    fn a_credential_bearing_or_hostless_endpoint_is_refused() {
        assert!(validate_doh_endpoint("https://user:pass@1.1.1.1/dns-query").is_err());
        assert!(validate_doh_endpoint("https:///dns-query").is_err());
        assert!(validate_doh_endpoint("not-a-url").is_err());
        let mut cfg = Config::builtin_defaults();
        cfg.network.doh = "https://user:pass@dns.example/dns-query".to_owned();
        normalize_network_resolver(&mut cfg);
        assert!(cfg.network.doh.is_empty());
        assert!(!cfg.load_warnings.is_empty());
    }

    #[test]
    fn an_empty_resolver_changes_nothing() {
        let mut cfg = Config::builtin_defaults();
        assert!(!normalize_network_resolver(&mut cfg));
        assert!(cfg.load_warnings.is_empty());
    }
}
