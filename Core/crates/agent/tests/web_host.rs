//! The production web ports over the scripted relay (Go oracles:
//! `internal/tools/websearch/{searxng,deepseek}.go`,
//! `internal/tools/fetchchain/deepseek.go`, `internal/tools/builtin/webfetch.go`):
//! the search chain answers through the backend the launch resolved, the fetch
//! host reduces a page, and a redirect that leaves the permitted scope is
//! refused before it dials.

use std::sync::atomic::Ordering;

use reasonix_agent::web::{InvalidSearxngAddress, WebInputs, build, probe_searxng};
use reasonix_safety::redirectguard::RedirectRefusal;
use reasonix_testkit::relay;
use reasonix_tools::abi::CallContext;
use reasonix_tools::builtin::conditional::{ERR_WEB_UNAVAILABLE, WEB_SEARCH_TOOL_NAME};
use reasonix_tools::refusal::Refusal;

fn http_response(status: &str, content_type: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// One searxng JSON answer (`format=json`, `GET /search`).
fn searxng_answer() -> Vec<u8> {
    http_response(
        "200 OK",
        "application/json",
        r#"{"results":[{"title":"Deep Work","url":"https://example.test/deep","snippet":"Focused effort."},{"title":"Other","url":"https://elsewhere.test/x","snippet":"Ignored."}]}"#,
    )
}

#[test]
fn a_web_search_answer_names_the_backend_that_served_it() {
    let relay = relay::threaded(vec![searxng_answer()]);
    let ports = build(WebInputs {
        search_backends: vec!["searxng".to_owned()],
        searxng_url: Some(relay.base.clone()),
        ..WebInputs::default()
    });
    let chain = ports
        .search
        .expect("a configured searxng instance is a backend");
    let answer = chain.search("deep work").expect("the relay answers");
    assert!(
        answer.summary.contains("searxng"),
        "the answer must name its backend: {}",
        answer.summary
    );
    assert!(answer.summary.contains("Deep Work"), "{}", answer.summary);
    assert!(
        answer.sources.contains("https://example.test/deep"),
        "{}",
        answer.sources
    );

    let raws = relay.raws.lock().expect("relay raws");
    let head = String::from_utf8_lossy(&raws[0]).into_owned();
    let head = head.split("\r\n\r\n").next().unwrap_or(&head).to_owned();
    assert!(head.starts_with("GET /search?"), "{head}");
    let lowered = head.to_lowercase();
    assert!(lowered.contains("q=deep"), "{head}");
    assert!(lowered.contains("format=json"), "{head}");
    assert!(lowered.contains("accept: application/json"), "{head}");
}

#[test]
fn a_redirect_that_leaves_the_permitted_scope_is_refused() {
    // The origin is a loopback instance (Go webfetch allows it at the dial);
    // the redirect points at a foreign host. `stay_on_origin` — the kernel's
    // existing redirect decision — must refuse the hop without dialing: the
    // second scripted answer never gets a connection.
    let relay = relay::threaded(vec![
        b"HTTP/1.1 302 Found\r\nLocation: http://elsewhere.invalid/page\r\nContent-Length: 0\r\n\r\n"
            .to_vec(),
        http_response("200 OK", "text/html", "<html><body>landed</body></html>"),
    ]);
    let ports = build(WebInputs {
        fetch_backends: vec!["local".to_owned()],
        workspace_root: "C:/scope-test".to_owned(),
        ..WebInputs::default()
    });
    let host = ports
        .host
        .expect("a non-offline launch builds the fetch host");
    let err = host
        .fetch_page(&relay.base)
        .expect_err("a redirect out of scope must not land");
    let refusal = err
        .downcast_ref::<RedirectRefusal>()
        .expect("the guard's typed identity survives the seam");
    assert!(
        matches!(refusal, RedirectRefusal::OriginLeft { .. }),
        "{refusal:?}"
    );
    assert_eq!(
        relay.count.load(Ordering::SeqCst),
        1,
        "a refused hop never dials"
    );
}

#[test]
fn a_local_fetch_reduces_html_and_lists_image_candidates() {
    let page = "<html><head><title>T</title></head><body><h1>Head</h1><p>Body \
                text &amp; more.</p><img src=\"/a.png\" alt=\"A\"><script>x()</script>\
                </body></html>";
    let relay = relay::threaded(vec![http_response(
        "200 OK",
        "text/html; charset=utf-8",
        page,
    )]);
    let ports = build(WebInputs {
        fetch_backends: vec!["local".to_owned()],
        workspace_root: "C:/scope-test".to_owned(),
        ..WebInputs::default()
    });
    let found = ports
        .host
        .expect("host built")
        .fetch_page(&relay.base)
        .expect("the relay serves the page");
    assert_eq!(found.status, 200);
    assert_eq!(found.status_text, "200 OK");
    assert_eq!(found.content_type, "text/html; charset=utf-8");
    assert!(found.text.contains("Head"), "{}", found.text);
    assert!(found.text.contains("Body text & more."), "{}", found.text);
    assert!(
        !found.text.contains("x()"),
        "script bodies drop: {}",
        found.text
    );
    assert!(
        found.text.contains("Image candidates") && found.text.contains("/a.png"),
        "the import_web_image candidate list must ride the page: {}",
        found.text
    );
}

#[test]
fn an_unconfigured_search_backend_still_answers_the_seam_refusal() {
    // A default launch binds no web ports, and the default assembly answers
    // exactly today's refusal identities — this lane must not move them.
    let ports = build(WebInputs::default());
    assert!(
        ports.search.is_none() && ports.fetch.is_none(),
        "nothing configured builds nothing"
    );
    let offline = build(WebInputs {
        offline: true,
        search_backends: vec!["searxng".to_owned()],
        searxng_url: Some("https://search.example.test".to_owned()),
        fetch_backends: vec!["local".to_owned()],
        ..WebInputs::default()
    });
    assert!(
        offline.search.is_none() && offline.host.is_none(),
        "an offline launch answers the seam refusals"
    );

    let assembled = reasonix_tools::wiring::assemble_tools_with_env(
        &reasonix_tools::wiring::WireEnv::default(),
    );
    let registry = assembled.registry();

    let search = registry
        .get(WEB_SEARCH_TOOL_NAME)
        .expect("web_search registers");
    let err = search
        .execute(&CallContext::new(), &serde_json::json!({"query": "x"}))
        .expect_err("an unbound search provider refuses");
    let refusal = err.downcast_ref::<Refusal>().expect("refusal identity");
    assert_eq!(refusal.code, "web.provider_unavailable");
    assert_eq!(refusal.message, ERR_WEB_UNAVAILABLE);

    let fetch = registry.get("web_fetch").expect("web_fetch registers");
    let err = fetch
        .execute(
            &CallContext::new(),
            &serde_json::json!({"url": "https://example.test/"}),
        )
        .expect_err("no web host is bound in the default assembly");
    let refusal = err.downcast_ref::<Refusal>().expect("refusal identity");
    assert_eq!(refusal.code, "web.host_unavailable");
    assert_eq!(
        refusal.message,
        "web tools need a network fetch backend; none is installed in this runtime"
    );
}

// --- the searxng probe (Go `websearch.ProbeSearxng`) ---------------------------

#[test]
fn an_instance_that_answers_a_json_search_probes_ok_even_without_hits() {
    // Go's `FailEmpty` arm: a well-formed SearXNG answer with no results still
    // proves the instance — the pane must not tell the user to re-save.
    let relay = relay::threaded(vec![http_response(
        "200 OK",
        "application/json",
        r#"{"results":[]}"#,
    )]);
    let probe = probe_searxng(&relay.base).expect("the saved address validates");
    assert!(probe.ok, "{probe:?}");
    assert_eq!(probe.code, "", "an answering instance carries no code");
    assert_eq!(probe.status, 0);
}

#[test]
fn a_probe_reports_the_instance_status_by_its_code() {
    let relay = relay::threaded(vec![http_response("403 Forbidden", "text/html", "")]);
    let probe = probe_searxng(&relay.base).expect("the saved address validates");
    assert!(!probe.ok);
    assert_eq!(probe.code, "search.searxng_json_disabled");
    assert_eq!(probe.status, 403);
}

#[test]
fn a_200_that_is_not_a_searxng_answer_is_named_as_one() {
    let relay = relay::threaded(vec![http_response(
        "200 OK",
        "application/json",
        r#"{"answer":"not searxng"}"#,
    )]);
    let probe = probe_searxng(&relay.base).expect("the saved address validates");
    assert!(!probe.ok);
    assert_eq!(probe.code, "search.searxng_not_searxng");
    assert_eq!(probe.status, 0);
}

#[test]
fn a_probe_that_cannot_dial_names_the_reach_failure() {
    // Bind, read the address, drop: the port exists but nothing listens on it,
    // which is the reach failure a saved-but-stopped instance produces.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("an ephemeral port");
    let dead = listener
        .local_addr()
        .expect("the bound address")
        .to_string();
    drop(listener);
    let probe = probe_searxng(&format!("http://{dead}")).expect("the address validates");
    assert!(!probe.ok);
    assert_eq!(probe.code, "search.searxng_unreachable");
    assert_eq!(probe.status, 0);
}

#[test]
fn a_saved_address_that_does_not_validate_is_a_refusal_not_a_probe() {
    let probe = probe_searxng("not-a-url");
    assert!(matches!(probe, Err(InvalidSearxngAddress)), "{probe:?}");
}
