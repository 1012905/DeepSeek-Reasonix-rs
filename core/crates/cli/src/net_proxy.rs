//! One adapter from the config's proxy decision to the dialer's endpoint, so
//! the model transport and the account client read the same ruling. A proxy
//! the graph cannot build is an error, never a silent direct connection.

use reasonix_config::{ProxySpec, ProxyTarget, ProxyUrl};
use reasonix_provider::ProxyEndpoint;

/// The endpoint to dial through, or `None` for a direct connection.
pub(crate) fn endpoint(
    spec: &ProxySpec,
    target: ProxyTarget<'_>,
) -> Result<Option<ProxyEndpoint>, String> {
    let getenv = |name: &str| std::env::var(name).unwrap_or_default();
    let proxy = spec
        .endpoint(target, &getenv)
        .map_err(|err| err.to_string())?;
    Ok(proxy.map(endpoint_of))
}

fn endpoint_of(url: ProxyUrl) -> ProxyEndpoint {
    ProxyEndpoint {
        scheme: match url.scheme {
            reasonix_config::ProxyScheme::Http => reasonix_provider::ProxyScheme::Http,
            reasonix_config::ProxyScheme::Https => reasonix_provider::ProxyScheme::Https,
            reasonix_config::ProxyScheme::Socks5 => reasonix_provider::ProxyScheme::Socks5,
            reasonix_config::ProxyScheme::Socks5h => reasonix_provider::ProxyScheme::Socks5h,
        },
        host: url.host,
        port: url.port,
        username: url.username,
        password: url.password,
    }
}
