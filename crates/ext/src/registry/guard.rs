//! Release-host allowlist and redirect target check.
//!
//! Parity target: `internal/safety/redirectguard.Follow` as the registry
//! installs it over `releaseHosts`. The ext layer cannot depend on
//! reasonix-safety under the crate dependency graph, so the release-host
//! half of the guard lives here with the same semantics: HTTPS only, no
//! credentials, no port, exact host or `.suffix` match, 10-hop cap.

/// Hosts a signed registry asset may be served from: the index and its
/// signature are release assets, and GitHub answers them with a redirect.
pub const RELEASE_HOSTS: [&str; 2] = ["github.com", ".githubusercontent.com"];

/// Go's own redirect default, restated because the redirect loop replaces
/// that default outright: without a limit a chain never stops.
pub const MAX_HOPS: usize = 10;

/// Why a redirect was not followed. The identity a caller tells apart from a
/// transport failure: the same request goes to the same place, so no retry
/// can fix one (Go `redirectguard.ErrRefused`, which every refusal wraps).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RedirectRefusal {
    #[error("redirect refused: stopped after {hops} hops")]
    TooManyHops { hops: usize },
    #[error("redirect refused: no target URL")]
    NoTargetUrl,
    #[error("redirect refused: not HTTPS: {0:?}")]
    NotHttps(String),
    #[error("redirect refused: carries credentials: {0:?}")]
    CarriesCredentials(String),
    #[error("redirect refused: no hostname: {0:?}")]
    NoHostname(String),
    #[error("redirect refused: untrusted host {0:?}")]
    UntrustedHost(String),
}

/// Parsed authority fields the guard and the content-origin resolver read
/// from an absolute URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedUrl {
    pub(crate) scheme: String,
    pub(crate) userinfo: Option<String>,
    pub(crate) host: String,
    pub(crate) port: String,
    pub(crate) path: String,
}

impl ParsedUrl {
    /// Parses the way `url.Parse` does at the point the guards run. None is
    /// a refusal, never an admission.
    pub(crate) fn parse(raw: &str) -> Option<ParsedUrl> {
        let rest = raw.trim();
        let (scheme, rest) = rest.split_once("://")?;
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, format!("/{path}")),
            None => (rest, "/".to_string()),
        };
        let (userinfo, hostport) = match authority.rsplit_once('@') {
            Some((user, hostport)) => (Some(user.to_string()), hostport),
            None => (None, authority),
        };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((host, port)) => (host, port),
            None => (hostport, ""),
        };
        Some(ParsedUrl {
            scheme: scheme.to_string(),
            userinfo,
            host: host.to_string(),
            port: port.to_string(),
            path,
        })
    }
}

/// Compares the way DNS does: case-insensitively, and with the root label a
/// resolver accepts but a string comparison would not.
fn permitted(host: &str, hosts: &[&str]) -> bool {
    let lowered = host.trim().to_ascii_lowercase();
    let host = lowered.strip_suffix('.').unwrap_or(&lowered);
    if host.is_empty() {
        return false;
    }
    for allowed in hosts {
        let allowed = allowed.to_ascii_lowercase();
        if let Some(suffix) = allowed.strip_prefix('.') {
            if host.ends_with(suffix) {
                return true;
            }
            continue;
        }
        if host == allowed {
            return true;
        }
    }
    false
}

/// Checks one redirect target against the release-host allowlist. `hops` is
/// the length of the chain followed so far (Go `via`).
pub fn check_redirect_target(raw: Option<&str>, hops: usize) -> Result<(), RedirectRefusal> {
    if hops >= MAX_HOPS {
        return Err(RedirectRefusal::TooManyHops { hops: MAX_HOPS });
    }
    let Some(raw) = raw else {
        return Err(RedirectRefusal::NoTargetUrl);
    };
    let Some(parts) = ParsedUrl::parse(raw) else {
        return Err(RedirectRefusal::NoHostname(raw.to_string()));
    };
    if !parts.scheme.eq_ignore_ascii_case("https") {
        return Err(RedirectRefusal::NotHttps(raw.to_string()));
    }
    if parts.userinfo.is_some() {
        return Err(RedirectRefusal::CarriesCredentials(raw.to_string()));
    }
    let hostname = parts.host.trim_matches(|c| c == '[' || c == ']');
    if hostname.is_empty() {
        return Err(RedirectRefusal::NoHostname(raw.to_string()));
    }
    if !parts.port.is_empty() || !permitted(hostname, &RELEASE_HOSTS) {
        return Err(RedirectRefusal::UntrustedHost(parts.host.clone()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(raw: &str, hops: usize) -> Result<(), RedirectRefusal> {
        check_redirect_target(Some(raw), hops)
    }

    #[test]
    fn follow_passes_the_hosts_releases_come_from() {
        for raw in [
            "https://github.com/1012905/reasonix-registry/releases/latest/download/index.json",
            "https://raw.githubusercontent.com/1012905/reasonix-registry/main/skills/x/plugin.json",
            "https://objects.githubusercontent.com/blob/x",
        ] {
            assert!(
                check(raw, 1).is_ok(),
                "Follow({raw}) = err, want it followed"
            );
        }
    }

    #[test]
    fn follow_compares_hosts_the_way_dns_does() {
        for raw in [
            "https://RAW.GITHUBUSERCONTENT.COM/x",
            "https://github.com./x",
        ] {
            assert!(
                check(raw, 1).is_ok(),
                "Follow({raw}) = err, want the same name matched"
            );
        }
    }

    #[test]
    fn follow_refuses_each_unsafe_shape() {
        for (name, raw, want) in [
            ("a plain-HTTP downgrade", "http://github.com/x", "NotHttps"),
            (
                "credentials in the authority",
                "https://user:pw@github.com/x",
                "CarriesCredentials",
            ),
            (
                "a port, which no release host answers on",
                "https://github.com:8443/x",
                "UntrustedHost",
            ),
            (
                "a host that merely ends in ours",
                "https://github.com.evil.test/x",
                "UntrustedHost",
            ),
            ("an unrelated host", "https://evil.test/x", "UntrustedHost"),
        ] {
            let err = check(raw, 1).expect_err(name);
            match want {
                "NotHttps" => assert!(matches!(err, RedirectRefusal::NotHttps { .. }), "{err:?}"),
                "CarriesCredentials" => {
                    assert!(
                        matches!(err, RedirectRefusal::CarriesCredentials { .. }),
                        "{err:?}"
                    )
                }
                _ => assert!(
                    matches!(err, RedirectRefusal::UntrustedHost { .. }),
                    "{err:?}"
                ),
            }
        }
    }

    #[test]
    fn follow_stops_a_chain() {
        assert!(check("https://github.com/x", MAX_HOPS).is_err());
    }

    #[test]
    fn follow_refuses_a_request_with_no_target() {
        assert_eq!(
            check_redirect_target(None, 0),
            Err(RedirectRefusal::NoTargetUrl)
        );
    }

    #[test]
    fn follow_with_no_hosts_trusts_nothing() {
        assert!(
            !permitted("github.com", &[]),
            "empty host list admits nothing"
        );
        assert!(!permitted("", &RELEASE_HOSTS));
        assert!(!permitted(" . ", &RELEASE_HOSTS));
    }
}
