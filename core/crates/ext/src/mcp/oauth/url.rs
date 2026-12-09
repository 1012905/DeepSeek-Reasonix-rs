//! URL handling for the OAuth flow (MCP-018, MCP-019).
//!
//! Oracle: `internal/ext/plugin/oauth.go` (`parseSecureOAuthURL`,
//! `sameCanonicalResource`, `isHTTPMCPTransport`). The workspace owns no
//! general URL crate, and the flow needs a narrower set of facts than a full
//! parser offers: scheme, host, path, query, fragment, and whether the URL
//! carries userinfo.

use std::fmt;

/// The pieces of a URL the OAuth flow reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuthUrl {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
    /// The escaped path, without the leading slash removed.
    pub path: String,
    pub query: String,
    pub fragment: String,
    /// Whether the URL carries userinfo, which is credential material.
    pub has_userinfo: bool,
}

impl fmt::Display for OAuthUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://", self.scheme)?;
        if self.has_userinfo {
            f.write_str("user@")?;
        }
        f.write_str(&self.host)?;
        if let Some(port) = self.port {
            write!(f, ":{port}")?;
        }
        f.write_str(&self.path)?;
        if !self.query.is_empty() {
            write!(f, "?{}", self.query)?;
        }
        if !self.fragment.is_empty() {
            write!(f, "#{}", self.fragment)?;
        }
        Ok(())
    }
}

/// Why a URL was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OAuthUrlError {
    #[error("invalid URL")]
    Invalid,
    #[error("URL must use HTTPS")]
    NotSecure,
}

/// Parses a URL for the OAuth flow.
pub fn parse_oauth_url(raw: &str) -> Result<OAuthUrl, OAuthUrlError> {
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://").ok_or(OAuthUrlError::Invalid)?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return Err(OAuthUrlError::Invalid);
    }
    let (authority, remainder) = match rest.find(['/', '?', '#']) {
        Some(index) => rest.split_at(index),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(OAuthUrlError::Invalid);
    }
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((userinfo, hostport)) => (userinfo.to_owned(), hostport.to_owned()),
        None => (String::new(), authority.to_owned()),
    };
    let (host, port) = split_host_port(&hostport)?;
    if host.is_empty() {
        return Err(OAuthUrlError::Invalid);
    }
    let (rest, fragment) = match remainder.split_once('#') {
        Some((rest, fragment)) => (rest, fragment.to_owned()),
        None => (remainder, String::new()),
    };
    let (path, query) = match rest.split_once('?') {
        Some((path, query)) => (path.to_owned(), query.to_owned()),
        None => (rest.to_owned(), String::new()),
    };
    Ok(OAuthUrl {
        scheme,
        host,
        port,
        path,
        query,
        fragment,
        has_userinfo: !userinfo.is_empty(),
    })
}

/// Parses a URL that must be secure: HTTPS, or loopback HTTP when the flow
/// allows it.
pub fn parse_secure_oauth_url(
    raw: &str,
    allow_loopback_http: bool,
) -> Result<OAuthUrl, OAuthUrlError> {
    let url = parse_oauth_url(raw)?;
    if url.has_userinfo || !url.fragment.is_empty() {
        return Err(OAuthUrlError::Invalid);
    }
    match url.scheme.as_str() {
        "https" => Ok(url),
        "http" if allow_loopback_http && is_loopback_host(&url.host) => Ok(url),
        _ => Err(OAuthUrlError::NotSecure),
    }
}

/// Reports whether two URLs name the same resource.
///
/// Userinfo on either side is credential material and never resource
/// identity, so two URLs that differ only there are not the same resource.
pub fn same_canonical_resource(left: &str, right: &str) -> bool {
    let (Ok(left), Ok(right)) = (parse_oauth_url(left), parse_oauth_url(right)) else {
        return false;
    };
    if left.has_userinfo || right.has_userinfo {
        return false;
    }
    let strip = |url: &OAuthUrl| {
        (
            url.scheme.to_ascii_lowercase(),
            url.host.to_ascii_lowercase(),
            url.port,
            url.path.clone(),
            url.query.clone(),
        )
    };
    strip(&left) == strip(&right)
}

/// Reports whether the transport speaks HTTP, the only one OAuth can own.
pub fn is_http_mcp_transport(transport: &str) -> bool {
    matches!(
        transport.trim().to_ascii_lowercase().as_str(),
        "http" | "streamable-http" | "streamable_http"
    )
}

/// Whether the host names the loopback interface.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(addr) => addr.is_loopback(),
        Err(_) => false,
    }
}

fn split_host_port(hostport: &str) -> Result<(String, Option<u16>), OAuthUrlError> {
    if let Some(rest) = hostport.strip_prefix('[') {
        let (host, tail) = rest.split_once(']').ok_or(OAuthUrlError::Invalid)?;
        let port = match tail.strip_prefix(':') {
            Some(port) => Some(port.parse::<u16>().map_err(|_| OAuthUrlError::Invalid)?),
            None => None,
        };
        return Ok((host.to_ascii_lowercase(), port));
    }
    match hostport.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => Ok((
            host.to_ascii_lowercase(),
            Some(port.parse::<u16>().map_err(|_| OAuthUrlError::Invalid)?),
        )),
        _ => Ok((hostport.to_ascii_lowercase(), None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_https_url_parses_into_its_parts() {
        let url = parse_oauth_url("https://mcp.example.test:8443/path?a=1#frag").expect("url");
        assert_eq!(url.scheme, "https");
        assert_eq!(url.host, "mcp.example.test");
        assert_eq!(url.port, Some(8443));
        assert_eq!(url.path, "/path");
        assert_eq!(url.query, "a=1");
        assert_eq!(url.fragment, "frag");
    }

    #[test]
    fn a_secure_url_refuses_plain_http_off_loopback() {
        assert_eq!(
            parse_secure_oauth_url("http://mcp.example.test/", false),
            Err(OAuthUrlError::NotSecure)
        );
        assert!(parse_secure_oauth_url("http://127.0.0.1:9000/", true).is_ok());
        assert!(parse_secure_oauth_url("http://localhost:9000/", true).is_ok());
    }

    #[test]
    fn a_secure_url_refuses_userinfo_and_a_fragment() {
        assert_eq!(
            parse_secure_oauth_url("https://user:pass@mcp.example.test/", true),
            Err(OAuthUrlError::Invalid)
        );
        assert_eq!(
            parse_secure_oauth_url("https://mcp.example.test/#f", true),
            Err(OAuthUrlError::Invalid)
        );
    }

    #[test]
    fn the_resource_identity_ignores_case_but_not_the_path_or_query() {
        assert!(same_canonical_resource(
            "https://MCP.example.test/path",
            "https://mcp.example.test/path"
        ));
        assert!(!same_canonical_resource(
            "https://mcp.example.test/path",
            "https://mcp.example.test/other"
        ));
        assert!(!same_canonical_resource(
            "https://mcp.example.test/path?a=1",
            "https://mcp.example.test/path?a=2"
        ));
    }

    #[test]
    fn userinfo_never_is_part_of_the_resource_identity() {
        assert!(!same_canonical_resource(
            "https://user:pass@mcp.example.test/path",
            "https://mcp.example.test/path"
        ));
    }

    #[test]
    fn only_the_http_transports_are_oauth_candidates() {
        assert!(is_http_mcp_transport("http"));
        assert!(is_http_mcp_transport("streamable-http"));
        assert!(is_http_mcp_transport(" STREAMABLE_HTTP "));
        assert!(!is_http_mcp_transport("stdio"));
        assert!(!is_http_mcp_transport("sse"));
    }
}
