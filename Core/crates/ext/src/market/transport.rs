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
/// unreachable rather than a bad one. The variant is what a caller tells apart;
/// a payload is a bounded diagnostic and never a classification source.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TransportFailure {
    /// The request URL does not parse, so the client composed a bad request.
    #[error("market transport: the request URL does not parse")]
    BadUrl,
    /// The URL names something other than the pinned registry origin.
    #[error("market transport: {0} is not the registry origin")]
    NotRegistry(String),
    /// The dial could not be built from what the caller bound, so no market read
    /// is possible until its TLS roots or proxy settings are fixed.
    #[error("market transport: dial unavailable: {0}")]
    Dial(String),
    /// No channel opened to the registry: the name did not resolve, the proxy
    /// refused the hop, the handshake was cut, or the connection broke. The
    /// producer flattens those stages into one I/O error, so this side does not
    /// guess which one it was.
    #[error("market transport: no channel to the registry: {0}")]
    Connect(String),
    /// The answer did not complete inside the request's own bound.
    #[error("market transport: no answer within the request bound")]
    Timeout,
    /// The answer's stream ended before its body was complete.
    #[error("market transport: the answer ended early: {0}")]
    Incomplete(String),
    /// The answer carried more bytes than the largest budget any market read
    /// declares, so reading stopped; the status travels because Go's answer
    /// status is what decides how the client classifies it.
    #[error("market transport: answer exceeds {limit} bytes")]
    TooLarge { status: u16, limit: u64 },
    /// The transport is shut down, so no request can be handed to it.
    #[error("market transport: {0}")]
    Closed(String),
}
