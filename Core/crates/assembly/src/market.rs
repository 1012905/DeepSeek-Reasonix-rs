//! The composition root's market face: one transport, the two readers Go builds.
//!
//! Go wires this once — `marketHTTP()` in `internal/frontend/serve/market.go`
//! makes a proxy-aware client the registry code never inspects, and hands it to
//! the detail reader and to a second instance holding a disk cache. This module
//! is the same single place: it decides how the kernel reaches the pinned
//! registry origin, so no frontend builds its own way out.
//!
//! Nothing here mounts a route. The bind exists so the mount has a producer to
//! register rather than one to invent.

use std::path::Path;
use std::sync::Arc;

use reasonix_ext::market::{
    Client, Detail, HttpMarketTransport, MarketError, MarketProxy, MarketProxyScheme,
    MarketTransport, Page, Query, REGISTRY_HOST, REGISTRY_SCHEME, Registry, TransportFailure,
};
use reasonix_serve as serve;
use serve::boot::reasonix_config::{Config, ProxyScheme, ProxyTarget};

/// Every market read goes through this transport: rustls to the registry origin,
/// through one proxy decision, on the worker thread the blocking seam needs.
pub fn market_transport(
    proxy: Option<MarketProxy>,
) -> Result<Arc<dyn MarketTransport>, TransportFailure> {
    Ok(HttpMarketTransport::registry(proxy)?.into_arc())
}

/// The two registry readers, sharing one transport.
pub struct MarketFace {
    registry: Client,
    browser: Client,
}

impl MarketFace {
    /// Binds the pair over a transport: the detail read caches nothing (Go
    /// `marketRegistry`), and the browse read keeps its last good copy under
    /// `cache_root` (Go `marketBrowser`), which is the config cache dir — the
    /// `market` subdirectory is the cache's own join.
    pub fn new(transport: Arc<dyn MarketTransport>, cache_root: &Path) -> Self {
        Self {
            registry: Client::registry(Arc::clone(&transport)),
            browser: Client::browser(transport, cache_root),
        }
    }

    /// The read an install applies, which never answers from a stored copy.
    pub fn registry(&self) -> &Client {
        &self.registry
    }

    /// The read a listing pages through, marked when it came off disk.
    pub fn browser(&self) -> &Client {
        &self.browser
    }
}

/// The launch's bound read, or `None` when no dial can be built at all (Go
/// `marketHTTP()` sits behind both browse routes). A stated proxy this stack cannot
/// bind dials direct instead, which is what Go's client fallback meant; the pair
/// still answers, and names which of the two happened.
pub fn market_face(
    config: &Config,
    cache_root: &Path,
    on_log: &dyn Fn(&str),
) -> Option<Arc<MarketFace>> {
    let stated = registry_proxy(config);
    let transport = match market_transport(stated.clone()) {
        Ok(transport) => transport,
        Err(failure) => {
            if stated.is_some() {
                on_log(&format!(
                    "market: the stated proxy cannot be dialed ({failure}); reaching the \
                     registry direct"
                ));
            }
            match market_transport(None) {
                Ok(transport) => transport,
                Err(failure) => {
                    on_log(&format!("market: no transport ({failure})"));
                    return None;
                }
            }
        }
    };
    Some(Arc::new(MarketFace::new(transport, cache_root)))
}

/// The one proxy decision for the registry origin (Go `cfg.NetworkProxySpec()` handed
/// to `netclient.NewHTTPClient`). The host is pinned, so the target is constant and
/// only the route is the user's.
fn registry_proxy(config: &Config) -> Option<MarketProxy> {
    let origin = format!("{REGISTRY_SCHEME}://{REGISTRY_HOST}");
    let getenv = |name: &str| std::env::var(name).unwrap_or_default();
    let url = config
        .network_proxy_spec()
        .endpoint(ProxyTarget::from_url(&origin), &getenv)
        .ok()??;
    Some(MarketProxy {
        scheme: match url.scheme {
            ProxyScheme::Http => MarketProxyScheme::Http,
            ProxyScheme::Https => MarketProxyScheme::Https,
            ProxyScheme::Socks5 => MarketProxyScheme::Socks5,
            ProxyScheme::Socks5h => MarketProxyScheme::Socks5h,
        },
        host: url.host,
        port: url.port,
        username: url.username,
        password: url.password,
    })
}

/// The browse pair's read, served through the router's port. Go answers both routes
/// from `marketBrowse()`, including the detail read an install re-reads uncached.
impl serve::market::MarketBrowse for MarketFace {
    fn list(&self, query: &Query, refresh: bool) -> Result<Page, MarketError> {
        self.browser.list(query, refresh)
    }

    fn detail(&self, slug: &str, refresh: bool) -> Result<Detail, MarketError> {
        self.browser.detail(slug, refresh)
    }
}
