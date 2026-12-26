//! The community registry's market read side (Go `internal/ext/market`): browse
//! the catalog, read one entry, and join what this machine already holds of it.
//!
//! What the registry says is shown; what gets installed is decided by the
//! approved version's pinned digest, never by these bytes. Two clients read the
//! one host — the detail read and the browse read — and only the browse read may
//! serve a last good copy, which an install must never do.
//!
//! The transport is a seam (Go's caller-supplied `*http.Client`): the
//! proxy-aware client belongs to whoever holds the config, and this crate may
//! not reach it. Nothing about the host comes from configuration.

mod cache;
mod client;
mod http_transport;
mod ledger;
mod transport;

pub use cache::{CACHE_CAUSE_BAD_RESPONSE, CACHE_CAUSE_UNREACHABLE, CacheNote};
pub use client::{
    Client, Detail, Package, Page, Query, REGISTRY_HOST, REGISTRY_SCHEME, Registry, Version,
};
pub use http_transport::{
    HttpMarketTransport, MarketChannel, MarketDial, MarketProxy, MarketProxyScheme, MarketStream,
    RustlsMarketDial,
};
pub use ledger::{Installed, PluginProbe, Record, installed_records, ledger_path};
pub use transport::{MarketTransport, TransportFailure, TransportRequest, TransportResponse};

/// The clock a read judges freshness against (Go replaces `cacheNow`). Production
/// passes the wall clock; a test passes a fixed one so the fresh window and the
/// age window are checked without waiting for either.
pub type MarketClock = std::sync::Arc<dyn Fn() -> chrono::DateTime<chrono::Utc> + Send + Sync>;

/// The wall clock every production read uses.
pub fn system_clock() -> MarketClock {
    std::sync::Arc::new(chrono::Utc::now)
}

use thiserror::Error;

/// One listing's page size (Go `defaultPageSize`). The registry bounds it too;
/// this side asks for one width so a page is never half-filled by the client.
pub const DEFAULT_PAGE_SIZE: i64 = 24;

/// The most bytes a listing answer may carry (Go `maxListBody`).
pub const MAX_LIST_BODY: u64 = 1 << 20;

/// The most bytes a detail answer may carry (Go `maxDetailBody`).
pub const MAX_DETAIL_BODY: u64 = 512 << 10;

/// One request's bound, including its handshake (Go `requestTimeout`).
pub const REQUEST_TIMEOUT_SECONDS: u64 = 15;

/// The fixed outbound user agent (Go `reasonix-market/1.0`). A security
/// boundary, not a configurable client identity.
pub const USER_AGENT: &str = "reasonix-market/1.0";

/// Why a market read did not answer. Each variant is a different next step, so
/// the class travels as a variant and the dotted code, never as prose a caller
/// has to match. `code()` is the identity the HTTP refusal layer projects.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MarketError {
    /// The registry could not be reached at all (Go `ErrUnreachable`).
    #[error("market: registry unreachable: {0}")]
    Unreachable(String),
    /// The registry answered with something other than the documented JSON: a
    /// non-2xx status, a redirect, an oversized body, or undecodable bytes
    /// (Go `ErrBadResponse`).
    #[error("market: registry answered unexpectedly: {0}")]
    BadResponse(String),
    /// No package the caller may read has that slug (Go `ErrNotFound`).
    #[error("market: no such package: {0}")]
    NotFound(String),
    /// The slug is not `<handle>/<name>` (Go `ErrBadSlug`).
    #[error("market: not a package slug: {0}")]
    BadSlug(String),
    /// An installable-only listing was asked for and the registry answered
    /// without applying that filter (Go `ErrFilterUnsupported`).
    #[error("market: registry cannot filter to installable packages")]
    FilterUnsupported,
}

impl MarketError {
    /// The dotted code a caller tells this failure apart by across the wire.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unreachable(_) => "market.unreachable",
            Self::BadResponse(_) => "market.bad_response",
            Self::NotFound(_) => "market.not_found",
            Self::BadSlug(_) => "market.bad_slug",
            Self::FilterUnsupported => "market.filter_unsupported",
        }
    }
}

/// Reads a list the writer may leave `nil`: Go marshals an empty slice as
/// `null`, which is the same answer and must not fail the decode.
pub(crate) fn null_to_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Ok(<Option<Vec<T>> as serde::Deserialize>::deserialize(deserializer)?.unwrap_or_default())
}
