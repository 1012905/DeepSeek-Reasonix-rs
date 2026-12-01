//! The `[network]` resolver subset: name-server settings
//! (network_dns_config.go:12-19). The proxy mode/URL/table lives with the
//! network proxy slice; unknown proxy keys still decode untouched.

use serde::Deserialize;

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
}
