//! The one raw GET the market client issues, as a seam (Go's caller-supplied
//! `*http.Client`, whose transport the registry code never inspects).

use std::time::Duration;

use thiserror::Error;

/// One GET the transport must issue verbatim. Implementations follow no
/// redirect: a 3xx is an unusable answer, and the client never learns a host
/// the caller did not name.
pub trait MarketTransport: Send + Sync + 'static {
    fn get(&self, request: &TransportRequest) -> Result<TransportResponse, TransportFailure>;
}

/// One GET request, with the conditional headers a stored copy may need.
#[derive(Debug, Clone)]
pub struct TransportRequest {
    pub url: String,
    pub user_agent: &'static str,
    pub accept: &'static str,
    pub if_none_match: Option<String>,
    pub if_modified_since: Option<String>,
    pub timeout: Duration,
}

/// One raw answer. `headers` carries `ETag`, `Last-Modified` and
/// `Cache-Control` as the registry wrote them.
#[derive(Debug, Clone)]
pub struct TransportResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl TransportResponse {
    /// The first value of a header, case-insensitively, as the registry sent it.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A request that never produced an answer, so the client can call it
/// unreachable rather than a bad one.
#[derive(Debug, Clone, Error)]
#[error("market transport: {0}")]
pub struct TransportFailure(pub String);
