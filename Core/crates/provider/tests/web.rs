//! The bounded outbound read surface (`web_fetch`/`web_search` transport)
//! against the scripted relay: one attempt, caller headers, a hard byte cap,
//! no redirect following (Go `openai.NewWebSearchClient` /
//! `NewWebFetchClient`: fixed timeout, `MaxBytesReader`, `CheckRedirect:
//! ErrUseLastResponse`).

use std::sync::atomic::Ordering;
use std::time::Duration;

use reasonix_provider::error::{ProviderError, STREAM_INTERRUPT_PREMATURE_EOF};
use reasonix_provider::web::WebClient;
use reasonix_testkit::relay;

fn ok_with_body(body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

#[test]
fn a_fetch_that_overspills_the_cap_reports_the_spill_not_a_truncation() {
    // Connection one serves 64 KiB; connection two promises 5 KiB and stops
    // after 7 bytes. The cap is a deliberate stop (Ok, spilled); a body cut
    // short of its own promise is a transport failure (Err, typed).
    let relay = relay::threaded(vec![
        ok_with_body(&[b'x'; 64 * 1024]),
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5120\r\n\r\nshort!!"
            .to_vec(),
    ]);
    let client = WebClient::new(None);

    let reply = client
        .get(&relay.base, &[], 4096, Duration::from_secs(10))
        .expect("a capped read answers");
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body.len(), 4096);
    assert!(reply.spilled, "the cap was crossed, so the read spilled");

    let err = client
        .get(&relay.base, &[], 64 * 1024, Duration::from_secs(10))
        .expect_err("a body shorter than its Content-Length is not an answer");
    assert!(
        matches!(&err, ProviderError::StreamInterrupted { reason, .. }
            if reason == STREAM_INTERRUPT_PREMATURE_EOF),
        "{err:?}"
    );
    assert_eq!(relay.count.load(Ordering::SeqCst), 2);
}

#[test]
fn a_redirect_is_answered_as_a_status_not_followed() {
    let relay = relay::threaded(vec![
        b"HTTP/1.1 302 Found\r\nLocation: http://elsewhere.test/page\r\nContent-Length: 0\r\n\r\n"
            .to_vec(),
    ]);
    let client = WebClient::new(None);
    let reply = client
        .get(&relay.base, &[], 1 << 16, Duration::from_secs(10))
        .expect("a 3xx is an answer, not a transport failure");
    assert_eq!(reply.status, 302);
    assert_eq!(reply.reason, "Found");
    assert_eq!(reply.header("location"), Some("http://elsewhere.test/page"));
    assert_eq!(
        relay.count.load(Ordering::SeqCst),
        1,
        "the client never follows a redirect itself"
    );
}

#[test]
fn a_post_carries_the_body_and_caller_headers_to_the_target_path() {
    let relay = relay::threaded(vec![ok_with_body(b"{\"ok\":true}")]);
    let client = WebClient::new(None);
    let body = br#"{"query":"deep work","count":10}"#;
    let reply = client
        .post(
            &format!("{}/v1/tools/search", relay.base),
            &[
                ("authorization", "Bearer key-1"),
                ("content-type", "application/json"),
            ],
            body,
            1 << 20,
            Duration::from_secs(10),
        )
        .expect("the relay answers");
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, br#"{"ok":true}"#);
    let raws = relay.raws.lock().expect("relay raws");
    let head = String::from_utf8_lossy(&raws[0]).into_owned();
    let (head, echoed) = head.split_once("\r\n\r\n").expect("one framed request");
    assert!(head.starts_with("POST /v1/tools/search"), "{head}");
    let lowered = head.to_lowercase();
    assert!(lowered.contains("authorization: bearer key-1"), "{head}");
    assert!(lowered.contains("content-type: application/json"), "{head}");
    assert_eq!(echoed, String::from_utf8_lossy(body));
}
