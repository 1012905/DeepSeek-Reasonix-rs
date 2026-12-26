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
    Client, HttpMarketTransport, MarketProxy, MarketTransport, TransportFailure,
};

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
