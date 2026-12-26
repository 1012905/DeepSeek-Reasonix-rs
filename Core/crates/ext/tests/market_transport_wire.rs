//! G-MKT at its final boundary: the production market transport talking to a
//! live loopback registry through the real market client.
//!
//! Nothing here assigns a private field or calls a helper directly. Each test
//! builds [`HttpMarketTransport`], hands it to a real `Client`, and then reads
//! what the peer actually received on the socket: the request line, the header
//! set, and whether a second hop happened. The dial is the only substituted
//! part, because the dial is the seam that decides trust anchors, not the
//! framing — so a plaintext loopback channel stands where a rustls session to
//! `crash.reasonix.io:443` would, and everything above it is production code.
//!
//! The peers are left running on purpose: `HttpPeer::stop` joins an accept
//! thread that holds its own listener `Arc`, so it never returns.
//!
//! Oracle: `internal/frontend/serve/market.go`'s `marketHTTP()` hands
//! `market.NewClient` a proxy-aware client the registry code never inspects.

mod support;

use std::collections::VecDeque;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reasonix_ext::market::{
    Client, HttpMarketTransport, MarketChannel, MarketDial, MarketError, MarketStream,
    MarketTransport, Query, REGISTRY_HOST, Registry, TransportFailure, TransportRequest,
    USER_AGENT,
};
use serde_json::{Value, json};
use support::http_peer::{HttpPeer, PeerConn, PeerRequest};

/// The dial a test stands in for [`HttpMarketTransport::registry`]: the same
/// host and port are asked for, the answer is a plaintext channel, and every
/// channel this process opened is counted.
struct PeerDial {
    addr: SocketAddr,
    dials: Mutex<Vec<(String, u16)>>,
    opened: AtomicUsize,
}

impl PeerDial {
    fn new(peer: &HttpPeer) -> Arc<Self> {
        let authority = peer
            .base_url()
            .split("://")
            .nth(1)
            .expect("peer base URL carries its authority")
            .to_owned();
        let addr = authority
            .to_socket_addrs()
            .expect("test peer authority resolves")
            .next()
            .expect("test peer has an address");
        Self::at(addr)
    }

    fn at(addr: SocketAddr) -> Arc<Self> {
        Arc::new(Self {
            addr,
            dials: Mutex::new(Vec::new()),
            opened: AtomicUsize::new(0),
        })
    }

    fn requests(&self) -> Vec<(String, u16)> {
        self.dials.lock().expect("dial log").clone()
    }

    fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }
}

impl MarketDial for PeerDial {
    fn connect(&self, host: String, port: u16) -> MarketChannel<'_> {
        self.dials.lock().expect("dial log").push((host, port));
        self.opened.fetch_add(1, Ordering::SeqCst);
        let addr = self.addr;
        Box::pin(async move {
            let stream = tokio::net::TcpStream::connect(addr)
                .await
                .map_err(|err| TransportFailure::Connect(err.to_string()))?;
            Ok(MarketStream::new(stream))
        })
    }
}

fn wired(peer: &HttpPeer) -> (Arc<dyn MarketTransport>, Arc<PeerDial>) {
    let dial = PeerDial::new(peer);
    let transport = HttpMarketTransport::new(dial.clone()).into_arc();
    (transport, dial)
}

/// A registry listing row, active, so it survives the client's filter.
fn listed(slug: &str, summary: &str) -> Value {
    let (handle, name) = slug.split_once('/').expect("test slug splits");
    json!({
        "kind": "tool",
        "handle": handle,
        "name": name,
        "slug": slug,
        "summary": summary,
        "latestVersion": "1.2.0",
        "status": "active",
        "score": 3.0,
        // The listing was asked with pinned=1, so the registry's rows carry it.
        "pinned": true,
    })
}

fn page_body(slugs: &[&str]) -> Vec<u8> {
    let packages: Vec<Value> = slugs.iter().map(|slug| listed(slug, "one line")).collect();
    json!({"packages": packages, "limit": 24, "offset": 0})
        .to_string()
        .into_bytes()
}

fn request(url: String, timeout: Duration) -> TransportRequest {
    TransportRequest {
        url,
        user_agent: USER_AGENT,
        accept: "application/json",
        if_none_match: None,
        if_modified_since: None,
        timeout,
    }
}

#[test]
fn a_listing_get_reaches_the_wire_as_one_pinned_request_and_comes_back_parsed() {
    let peer = HttpPeer::new(|_req: &PeerRequest, conn: &mut PeerConn| {
        conn.respond(
            200,
            &[("ETag", "\"v1\""), ("Cache-Control", "public")],
            &page_body(&["acme/tools", "acme/skills"]),
        );
    });
    let (transport, dial) = wired(&peer);
    let client = Client::registry(transport);

    let page = client
        .list(
            &Query {
                kind: "tool".to_owned(),
                q: "pdf reader".to_owned(),
                sort: "new".to_owned(),
                offset: 24,
                pinned: true,
            },
            false,
        )
        .expect("listing decodes");
    assert_eq!(
        page.packages
            .iter()
            .map(|p| p.slug.clone())
            .collect::<Vec<_>>(),
        vec!["acme/tools", "acme/skills"],
        "the registry's own rows, in the registry's own order"
    );
    assert_eq!(page.limit, 24);
    assert!(
        page.cache.is_none(),
        "a live answer is never marked as a stored copy"
    );

    let seen = peer.requests();
    assert_eq!(seen.len(), 1, "one read is one request");
    assert_eq!(seen[0].method, "GET");
    assert_eq!(
        seen[0].path, "/v1/packages?kind=tool&limit=24&offset=24&pinned=1&q=pdf+reader&sort=new",
        "the origin-form target Go writes: url.Values.Encode sorts the keys"
    );
    assert_eq!(seen[0].header("host"), Some(REGISTRY_HOST));
    assert_eq!(seen[0].header("user-agent"), Some(USER_AGENT));
    assert_eq!(seen[0].header("accept"), Some("application/json"));
    assert_eq!(
        seen[0].header("content-length"),
        None,
        "a GET carries no body and so no length"
    );
    assert_eq!(
        dial.requests(),
        vec![(REGISTRY_HOST.to_owned(), 443)],
        "the authority dialed is the pinned origin, whatever the peer answers"
    );
}

#[test]
fn a_stored_validator_rides_the_next_request_and_a_304_serves_the_copy_unmarked() {
    let asked = Arc::new(AtomicUsize::new(0));
    let peer = HttpPeer::new(move |req: &PeerRequest, conn: &mut PeerConn| {
        if asked.fetch_add(1, Ordering::SeqCst) == 0 {
            conn.respond(200, &[("ETag", "\"v7\"")], &page_body(&["acme/tools"]));
        } else {
            assert_eq!(req.header("if-none-match"), Some("\"v7\""));
            conn.respond_status_only(304);
        }
    });
    let root = tempfile::tempdir().expect("cache root");
    let (transport, _dial) = wired(&peer);
    let browser = Client::browser(transport, root.path());

    let first = browser.list(&Query::default(), false).expect("first read");
    assert_eq!(first.packages.len(), 1);
    let second = browser
        .list(&Query::default(), true)
        .expect("revalidated read");
    assert_eq!(
        second.packages, first.packages,
        "the stored copy answers a 304, not an empty page"
    );
    assert_eq!(
        second.cache, None,
        "Go marks an unreachable fallback, not a revalidated answer"
    );

    let seen = peer.requests();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[1].header("if-modified-since"),
        None,
        "only the validator the registry actually sent is echoed back"
    );
}

#[test]
fn an_anonymous_answer_is_stored_under_the_market_directory_of_the_cache_root() {
    let peer = HttpPeer::new(|_req: &PeerRequest, conn: &mut PeerConn| {
        conn.respond(200, &[], &page_body(&["acme/tools"]));
    });
    let root = tempfile::tempdir().expect("cache root");
    let (transport, _dial) = wired(&peer);
    let browser = Client::browser(transport.clone(), root.path());
    browser
        .list(&Query::default(), false)
        .expect("browse read answers");

    let stored = root.path().join("market");
    let written: Vec<_> = std::fs::read_dir(&stored)
        .expect("the browse read writes its directory")
        .filter_map(|e| e.ok())
        .collect();
    assert!(
        !written.is_empty(),
        "the browse read stores under <cache root>/market, as Go's CacheDir join does"
    );
    assert!(
        !browser
            .list(&Query::default(), false)
            .expect("the stored copy answers inside the fresh window")
            .packages
            .is_empty(),
        "a second read inside the fresh window comes off disk, not the wire"
    );
    assert_eq!(
        peer.requests().len(),
        1,
        "the fresh window is what kept the second read off the socket"
    );

    // The detail read (Go `marketRegistry`) caches nothing: an install must not
    // apply a copy the registry stopped standing behind.
    let registry = Client::registry(transport);
    registry
        .detail("acme/tools", false)
        .expect_err("a listing body is not a detail answer");
    assert_eq!(
        peer.requests().len(),
        2,
        "the detail read still went to the registry"
    );
}

#[test]
fn a_moved_registry_is_answered_and_never_followed() {
    let peer = HttpPeer::new(|_req: &PeerRequest, conn: &mut PeerConn| {
        conn.respond(
            302,
            &[("Location", "https://elsewhere.example/v1/packages")],
            b"",
        );
    });
    let (transport, _dial) = wired(&peer);
    let client = Client::registry(transport);

    let err = client
        .list(&Query::default(), false)
        .expect_err("a redirect is not an answer");
    assert!(
        matches!(err, MarketError::BadResponse(_)),
        "Go's ErrBadResponse for a non-2xx: {err:?}"
    );
    assert_eq!(err.code(), "market.bad_response");
    assert_eq!(
        peer.requests().len(),
        1,
        "the Location header is read and refused, never requested"
    );
}

#[test]
fn a_status_is_mapped_to_the_failure_the_caller_has_to_act_on() {
    let answers = Arc::new(Mutex::new(VecDeque::from([
        (404u16, json!({"error": "not found"}).to_string()),
        (500, json!({"error": "boom"}).to_string()),
        (200, "not json at all".to_owned()),
    ])));
    let peer = HttpPeer::new(move |_req: &PeerRequest, conn: &mut PeerConn| {
        let (status, body) = answers
            .lock()
            .expect("answer queue")
            .pop_front()
            .expect("three canned answers");
        conn.respond(
            status,
            &[("Content-Type", "application/json")],
            body.as_bytes(),
        );
    });
    let (transport, _dial) = wired(&peer);
    let client = Client::registry(transport);

    let gone = client
        .list(&Query::default(), false)
        .expect_err("404 is not an empty page");
    assert_eq!(gone.code(), "market.not_found");
    let broken = client
        .list(&Query::default(), false)
        .expect_err("500 is not an empty page");
    assert_eq!(broken.code(), "market.bad_response");
    assert_eq!(
        broken.to_string(),
        "market: registry answered unexpectedly: HTTP 500",
        "the status itself is what Go reports"
    );
    let garbled = client
        .list(&Query::default(), false)
        .expect_err("a 200 of undecodable bytes is not a page");
    assert_eq!(garbled.code(), "market.bad_response");
    assert_eq!(peer.requests().len(), 3);
}

#[test]
fn an_over_budget_listing_is_cut_at_the_transport_ceiling() {
    let body = vec![b'x'; (1 << 20) + 1];
    let peer = HttpPeer::new(move |_req: &PeerRequest, conn: &mut PeerConn| {
        conn.respond(200, &[("ETag", "\"big\"")], &body);
    });
    let (transport, dial) = wired(&peer);
    let client = Client::registry(transport);

    let err = client
        .list(&Query::default(), false)
        .expect_err("an oversized answer is refused, not parsed");
    assert_eq!(err.code(), "market.bad_response");
    assert!(
        err.to_string().contains("1048576"),
        "the refusal names the listing budget: {err}"
    );
    assert_eq!(dial.opened(), 1, "one read opens one channel");
}

#[test]
fn a_narrower_endpoint_reports_its_own_budget_before_the_ceiling() {
    let summary = "x".repeat(600 * 1024);
    let body = json!({"package": listed("acme/tools", &summary), "versions": []})
        .to_string()
        .into_bytes();
    assert!(
        body.len() < (1 << 20),
        "this answer fits the transport ceiling, so only the detail budget can refuse it"
    );
    let peer = HttpPeer::new(move |_req: &PeerRequest, conn: &mut PeerConn| {
        conn.respond(200, &[], &body);
    });
    let (transport, _dial) = wired(&peer);
    let client = Client::registry(transport);

    let err = client
        .detail("acme/tools", false)
        .expect_err("600 KiB is over the detail budget");
    assert_eq!(err.code(), "market.bad_response");
    assert!(
        err.to_string().contains("524288"),
        "Go's per-endpoint LimitReader number, not the transport's: {err}"
    );
}

#[test]
fn a_closed_port_is_unreachable_with_the_transports_own_identity() {
    let dead = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a port");
        listener.local_addr().expect("dead port")
    };
    let transport = HttpMarketTransport::new(PeerDial::at(dead));
    let err = transport
        .get(&request(
            format!("https://{REGISTRY_HOST}/v1/packages"),
            Duration::from_secs(5),
        ))
        .expect_err("nothing listens on that port");
    assert!(
        matches!(err, TransportFailure::Connect(_)),
        "the dial's identity survives to the caller: {err:?}"
    );
    let client = Client::registry(transport.into_arc());
    assert_eq!(
        client
            .list(&Query::default(), false)
            .expect_err("the client keeps that as an outage")
            .code(),
        "market.unreachable"
    );
}

#[test]
fn a_hung_registry_meets_the_request_deadline_and_says_so_by_type() {
    let peer = HttpPeer::new(|_req: &PeerRequest, _conn: &mut PeerConn| {
        std::thread::sleep(Duration::from_secs(3));
    });
    let (transport, _dial) = wired(&peer);
    let started = Instant::now();
    let err = transport
        .get(&request(
            format!("https://{REGISTRY_HOST}/v1/packages"),
            Duration::from_millis(250),
        ))
        .expect_err("a silent peer must not block forever");
    assert!(matches!(err, TransportFailure::Timeout), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the caller's bound is the deadline, not the peer's"
    );
}

#[test]
fn only_the_pinned_https_origin_ever_gets_a_channel() {
    let peer = HttpPeer::new(|_req: &PeerRequest, conn: &mut PeerConn| {
        conn.respond(200, &[], b"{}");
    });
    let (transport, dial) = wired(&peer);
    let refused = [
        "not a url".to_owned(),
        format!("http://{REGISTRY_HOST}/v1/packages"),
        "https://elsewhere.example/v1/packages".to_owned(),
        format!("https://{REGISTRY_HOST}.evil.example/v1/packages"),
        format!("https://{REGISTRY_HOST}:8443/v1/packages"),
    ];
    for url in refused {
        let err = transport
            .get(&request(url.clone(), Duration::from_secs(5)))
            .expect_err("no off-origin read is served");
        if url == "not a url" {
            assert!(matches!(err, TransportFailure::BadUrl), "{url}: {err:?}");
        } else {
            assert!(
                matches!(err, TransportFailure::NotRegistry(_)),
                "{url}: {err:?}"
            );
        }
    }
    assert_eq!(
        dial.opened(),
        0,
        "a refused URL opens no channel and writes no byte"
    );
    assert!(peer.requests().is_empty());
}
