use super::*;
use crate::test_support::tempdir;
use axum::body::Body;
use axum::http::HeaderMap;
use axum::routing::{any, get};
use serde_json::Value;
use tower::ServiceExt as _;

const ORIGIN: &str = "http://192.168.1.20:41234";
const AUTHORITY: &str = "192.168.1.20:41234";

thread_local! {
    static CLOCK: std::cell::Cell<SystemTime> = const { std::cell::Cell::new(SystemTime::UNIX_EPOCH) };
}

fn fixed_clock() -> SystemTime {
    CLOCK.with(std::cell::Cell::get)
}

fn set_clock(at: SystemTime) {
    CLOCK.with(|clock| clock.set(at));
}

fn kernel() -> Router {
    Router::new()
        .route("/status", get(|| async { "kernel" }))
        .route("/terminals", any(|| async { "terminals" }))
        .fallback(get(|| async { "default" }))
}

fn gated(page: Option<PathBuf>) -> (Arc<DeviceRegistry>, Router) {
    let registry = Arc::new(DeviceRegistry::new());
    let router = device_gate(
        kernel(),
        DeviceGateOptions {
            registry: registry.clone(),
            origin: ORIGIN.to_owned(),
            page_dir: page,
            machine: "studio-box".to_owned(),
        },
    );
    (registry, router)
}

/// One request as it reaches the gate. `host`, `origin` and `cookie` are what
/// the gate judges; the two header fields exist because `/pair` reads them.
struct Sent<'a> {
    method: Method,
    path: &'a str,
    host: &'a str,
    origin: &'a str,
    cookie: &'a str,
    content_type: &'a str,
    user_agent: &'a str,
    body: &'a [u8],
}

/// A state change names `application/json`, the way Go's rig sets it: `/pair`
/// refuses any other content type, so a helper that sent none would never reach
/// the body rules it is there to exercise.
async fn drive(
    router: &Router,
    method: Method,
    path: &str,
    host: &str,
    origin: &str,
    cookie: &str,
    body: &[u8],
) -> (StatusCode, Value, HeaderMap) {
    let read = method == Method::GET || method == Method::HEAD;
    send(
        router,
        Sent {
            method,
            path,
            host,
            origin,
            cookie,
            content_type: if read { "" } else { "application/json" },
            user_agent: "",
            body,
        },
    )
    .await
}

async fn send(router: &Router, sent: Sent<'_>) -> (StatusCode, Value, HeaderMap) {
    let mut builder = axum::extract::Request::builder()
        .method(sent.method)
        .uri(sent.path)
        .header(HOST, sent.host);
    if !sent.content_type.is_empty() {
        builder = builder.header(CONTENT_TYPE, sent.content_type);
    }
    if !sent.user_agent.is_empty() {
        builder = builder.header(USER_AGENT, sent.user_agent);
    }
    if !sent.origin.is_empty() {
        builder = builder.header(axum::http::header::ORIGIN, sent.origin);
    }
    if !sent.cookie.is_empty() {
        builder = builder.header(axum::http::header::COOKIE, sent.cookie);
    }
    let response = router
        .clone()
        .oneshot(
            builder
                .body(Body::from(sent.body.to_vec()))
                .expect("test request builds"),
        )
        .await
        .expect("gate router cannot fail");
    let status = response.status();
    let headers = response.headers().clone();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&raw).unwrap_or(Value::Null),
        headers,
    )
}

/// The `POST /pair` every pairing case starts from: this listener's own host and
/// origin, and the JSON body a phone sends. A case varies only what it judges.
fn pair_request(body: &[u8]) -> Sent<'_> {
    Sent {
        method: Method::POST,
        path: PAIR_PATH,
        host: AUTHORITY,
        origin: ORIGIN,
        cookie: "",
        content_type: "application/json",
        user_agent: "",
        body,
    }
}

fn credential_of(headers: &HeaderMap) -> String {
    headers
        .get(SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("a credential cookie")
        .trim_start_matches(&format!("{DEVICE_COOKIE}="))
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

/// Test-only pairing, so the registry's own API is exercised the way the gate
/// drives it.
fn pair(registry: &DeviceRegistry) -> (String, DeviceView) {
    let (code, _) = registry.offer();
    registry.redeem(&code, "phone").expect("a live code pairs")
}

#[test]
fn the_origin_shape_a_device_gate_may_answer_for() {
    assert_eq!(
        device_origin(ORIGIN),
        Some((ORIGIN.to_owned(), AUTHORITY.to_owned(), false))
    );
    assert_eq!(
        device_origin("https://lan.home:8443/"),
        Some((
            "https://lan.home:8443".to_owned(),
            "lan.home:8443".to_owned(),
            true
        ))
    );
    // No port, no scheme, a path beyond the authority, userinfo, or a non-HTTP
    // scheme each leave the gate without a boundary to hold.
    for bad in [
        "",
        "http://192.168.1.20",
        "192.168.1.20:41234",
        "ftp://192.168.1.20:21",
        "http://192.168.1.20:41234/pair",
        "http://user@192.168.1.20:41234",
        "http://:41234",
        "http://192.168.1.20:http80",
    ] {
        assert_eq!(device_origin(bad), None, "{bad} is not an origin");
    }
}

#[tokio::test]
async fn a_gate_built_without_an_origin_refuses_everything() {
    let registry = Arc::new(DeviceRegistry::new());
    let router = device_gate(
        kernel(),
        DeviceGateOptions {
            registry,
            origin: "not-an-origin".to_owned(),
            page_dir: None,
            machine: "m".to_owned(),
        },
    );
    let (status, json, _) = drive(&router, Method::GET, "/status", AUTHORITY, "", "", b"").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(json["code"], DEVICE_MISCONFIGURED);
}

#[tokio::test]
async fn host_and_origin_are_judged_before_any_credential() {
    let (_, router) = gated(None);
    let (status, json, _) = drive(
        &router,
        Method::GET,
        "/status",
        "evil.example:41234",
        "",
        "",
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json["code"], DEVICE_HOST_REJECTED);
    assert_eq!(json["error"], "this listener does not answer for that host");
    // A rebinding page POSTs with its own origin.
    let (status, json, _) = drive(
        &router,
        Method::POST,
        "/status",
        AUTHORITY,
        "http://evil.example",
        "",
        b"{}",
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json["code"], DEVICE_ORIGIN_REJECTED);
    // A state change naming no origin is refused; a read may arrive without one
    // and reach the pairing check instead.
    let (status, json, _) = drive(&router, Method::POST, "/status", AUTHORITY, "", "", b"{}").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json["code"], DEVICE_ORIGIN_REJECTED);
    let (status, json, _) = drive(&router, Method::GET, "/status", AUTHORITY, "", "", b"").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(json["code"], DEVICE_UNAUTHORIZED);
}

#[tokio::test]
async fn an_unpaired_device_loads_the_shell_and_is_refused_the_kernel() {
    let dir = tempdir();
    std::fs::write(dir.path().join("index.html"), b"<html>").unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    std::fs::write(dir.path().join("assets/app.js"), b"1").unwrap();
    let (_, router) = gated(Some(dir.path().to_path_buf()));
    let (status, _, _) = drive(
        &router,
        Method::GET,
        "/assets/app.js",
        AUTHORITY,
        "",
        "",
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "a real page file is public");
    let (status, json, _) = drive(&router, Method::GET, "/status", AUTHORITY, "", "", b"").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(json["code"], DEVICE_UNAUTHORIZED);
    assert_eq!(json["error"], "this device is not paired");
    // The shell entry points token mode leaves public stay public here.
    for path in ["/", "/sessions/abc123"] {
        let (status, _, _) = drive(&router, Method::GET, path, AUTHORITY, "", "", b"").await;
        assert_eq!(status, StatusCode::OK, "{path} bootstraps");
    }
    // A path naming nothing, a directory, and an escaped page name are each
    // refused rather than served.
    for path in [
        "/nope.js",
        "/assets",
        "/assets/app.js/../secret",
        "/..%2Fsecret",
    ] {
        let (status, _, _) = drive(&router, Method::GET, path, AUTHORITY, "", "", b"").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} is not public");
    }
    // A POST is never a public read, whatever it names.
    let (status, json, _) = drive(
        &router,
        Method::POST,
        "/assets/app.js",
        AUTHORITY,
        ORIGIN,
        "",
        b"{}",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(json["code"], DEVICE_UNAUTHORIZED);
}

#[tokio::test]
async fn pairing_spends_the_code_once_and_sets_the_credential() {
    let (registry, router) = gated(None);
    let (code, _) = registry.offer();
    let (status, json, _) = drive(&router, Method::GET, PAIR_PATH, AUTHORITY, "", "", b"").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
    let (status, json, headers) = send(
        &router,
        Sent {
            content_type: "application/x-www-form-urlencoded",
            ..pair_request(b"code=x")
        },
    )
    .await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(json["code"], crate::refuse::BAD_CONTENT_TYPE);
    assert_eq!(headers.get(CACHE_CONTROL).unwrap(), "no-store");
    let (status, json, _) = drive(
        &router,
        Method::POST,
        PAIR_PATH,
        AUTHORITY,
        ORIGIN,
        "",
        br#"{"code":"a"} trailing"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "one JSON value");
    assert_eq!(json["code"], crate::refuse::BAD_BODY);
    // A wrong code is refused with one answer for every way to fail.
    let (status, json, headers) = drive(
        &router,
        Method::POST,
        PAIR_PATH,
        AUTHORITY,
        ORIGIN,
        "",
        br#"{"code":"nope"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json["code"], DEVICE_PAIRING_INVALID);
    assert_eq!(
        json["error"],
        "that pairing code is not valid; show a new one and scan again"
    );
    assert_eq!(headers.get(CACHE_CONTROL).unwrap(), "no-store");
    assert!(headers.get(SET_COOKIE).is_none(), "nothing was paired");
    // The live code pairs: the label is the User-Agent Go reads (display text,
    // whitespace collapsed), the credential rides the cookie, and body fields
    // the gate never reads pass as Go's plain decoder does.
    let body = format!(r#"{{"code":"{code}","name":"ignored","extra":1}}"#);
    let (status, view, headers) = send(
        &router,
        Sent {
            user_agent: "Mozilla/5.0  (Pixel 9) ",
            body: body.as_bytes(),
            ..pair_request(b"")
        },
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["name"], "Mozilla/5.0 (Pixel 9)");
    assert_eq!(view["online"].as_bool(), Some(false));
    assert_eq!(view["id"].as_str().map(str::len), Some(12));
    assert!(
        view["pairedAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z'))
    );
    let cookies: Vec<&str> = headers
        .get_all(SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(cookies.len(), 1);
    assert!(
        cookies[0].ends_with("; Path=/; Max-Age=2592000; HttpOnly; SameSite=Strict"),
        "{}",
        cookies[0]
    );
    let credential = credential_of(&headers);
    let (status, _, _) = drive(
        &router,
        Method::POST,
        PAIR_PATH,
        AUTHORITY,
        ORIGIN,
        "",
        format!(r#"{{"code":"{code}"}}"#).as_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a code pairs once");
    assert_eq!(
        registry.authenticate(&credential),
        Some(view["id"].as_str().unwrap().to_owned())
    );
    assert_eq!(registry.authenticate("other"), None);
    assert_eq!(registry.authenticate(""), None);
}

#[tokio::test]
async fn pairing_is_origin_guarded_before_the_code_is_read() {
    // The gate checks the caller's identity before it reads anything the caller
    // sent, so a page on another origin cannot spend the code on screen.
    let (registry, router) = gated(None);
    let (code, _) = registry.offer();
    let (status, json, headers) = drive(
        &router,
        Method::POST,
        PAIR_PATH,
        AUTHORITY,
        "http://evil.example",
        "",
        format!(r#"{{"code":"{code}"}}"#).as_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json["code"], DEVICE_ORIGIN_REJECTED);
    assert!(headers.get(SET_COOKIE).is_none());
    assert!(
        registry.offer_expires().is_some(),
        "a refused pair spends nothing"
    );
    // Host is judged first: the listener does not answer for another name.
    let (status, json, _) = drive(
        &router,
        Method::POST,
        PAIR_PATH,
        "evil.example:41234",
        ORIGIN,
        "",
        br#"{"code":"x"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(json["code"], DEVICE_HOST_REJECTED);
}

#[tokio::test]
async fn a_paired_device_gets_its_own_routes_and_device_reach() {
    let (registry, router) = gated(None);
    let (credential, view) = pair(&registry);
    let cookie = format!("{DEVICE_COOKIE}={credential}");
    let (status, self_view, headers) = drive(
        &router,
        Method::GET,
        DEVICE_PATH,
        AUTHORITY,
        ORIGIN,
        &cookie,
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(self_view["id"], view.id);
    assert_eq!(self_view["ordinal"], 1);
    assert_eq!(self_view["machine"], "studio-box");
    assert_eq!(
        self_view.as_object().map(|map| map.len()),
        Some(3),
        "the self answer names the device, its place, and the machine"
    );
    assert_eq!(headers.get(CACHE_CONTROL).unwrap(), "no-store");
    // An ordinary kernel route answers for a paired device.
    let (status, _, _) = drive(
        &router,
        Method::GET,
        "/status",
        AUTHORITY,
        ORIGIN,
        &cookie,
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // A window-only route is a 404 carrying the frozen code, before the handler.
    let (status, json, _) = drive(
        &router,
        Method::POST,
        "/terminals",
        AUTHORITY,
        ORIGIN,
        &cookie,
        b"{}",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], crate::refuse::DEVICE_HOST_ONLY);
    assert_eq!(json["error"], "a paired device cannot use this");
    // `/rt/{id}/` carries the same judgement as the unprefixed route.
    let (status, json, _) = drive(
        &router,
        Method::GET,
        "/rt/r1/terminals/t1/stream",
        AUTHORITY,
        ORIGIN,
        &cookie,
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], crate::refuse::DEVICE_HOST_ONLY);
    // Leaving unpairs: the credential is cleared and the next read refuses.
    let (status, _, headers) = drive(
        &router,
        Method::POST,
        DEVICE_LEAVE_PATH,
        AUTHORITY,
        ORIGIN,
        &cookie,
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        headers.get(SET_COOKIE).and_then(|v| v.to_str().ok()),
        Some("reasonix_device=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict")
    );
    let (status, json, _) = drive(
        &router,
        Method::GET,
        DEVICE_PATH,
        AUTHORITY,
        ORIGIN,
        &cookie,
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(json["code"], DEVICE_UNAUTHORIZED);
}

/// What a downstream handler was told about who reached it: no pairing, or a
/// device's id and the ordinal the gate read off the registry for it.
type ReachLog = Arc<Mutex<Vec<Option<(String, i64)>>>>;

#[tokio::test]
async fn a_request_through_the_gate_carries_the_pairing_it_was_authenticated_with() {
    // The mark the split downstream reads is set by the gate alone, so a device
    // and the window cannot be confused by anything a body or header carries.
    let registry = Arc::new(DeviceRegistry::new());
    let (credential, view) = pair(&registry);
    let cookie = format!("{DEVICE_COOKIE}={credential}");
    let seen: ReachLog = Arc::new(Mutex::new(Vec::new()));
    let recorder = {
        let seen = seen.clone();
        axum::middleware::from_fn(move |request: Request, next: axum::middleware::Next| {
            let seen = seen.clone();
            async move {
                let reach = crate::reach::device_of(&request).cloned();
                seen.lock()
                    .unwrap()
                    .push(reach.map(|reach| (reach.id, reach.ordinal)));
                next.run(request).await
            }
        })
    };
    let router = device_gate(
        kernel().layer(recorder),
        DeviceGateOptions {
            registry,
            origin: ORIGIN.to_owned(),
            page_dir: None,
            machine: "studio-box".to_owned(),
        },
    );
    let (status, _, _) = drive(
        &router,
        Method::GET,
        "/status",
        AUTHORITY,
        ORIGIN,
        &cookie,
        b"",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = drive(&router, Method::GET, "/", AUTHORITY, "", "", b"").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the shell is public, still device reach"
    );
    let (status, _, _) = drive(&router, Method::GET, "/nope", AUTHORITY, "", "", b"").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        seen.lock().unwrap().clone(),
        vec![Some((view.id.clone(), 1)), Some((String::new(), 0))],
        "an unpaired request reaches no handler at all"
    );
}

/// An unpaired device loading the shell is marked, so the split downstream sees
/// device reach; that mark must not read as the host's operator, or a stranger
/// who fetched one public file would hold the mutation gate's exemption.
#[test]
fn the_strangers_mark_is_reach_but_never_operator_authority() {
    let mut stranger = axum::extract::Request::builder()
        .method(Method::GET)
        .uri("/")
        .body(Body::empty())
        .expect("static request");
    mark_device_reach(&mut stranger, "", 0);
    assert!(!crate::auth::proven_operator(&stranger));
    assert!(!crate::reach::host_reach(&stranger));

    let mut paired = axum::extract::Request::builder()
        .method(Method::GET)
        .uri("/tree")
        .body(Body::empty())
        .expect("static request");
    mark_device_reach(&mut paired, "d1", 1);
    assert!(crate::auth::proven_operator(&paired));

    // The window and the in-process transport are the other two authorities.
    let window = axum::extract::Request::builder()
        .method(Method::GET)
        .uri("/tree")
        .body(Body::empty())
        .expect("static request");
    assert!(!crate::auth::proven_operator(&window));
    let mut host = window;
    host.extensions_mut().insert(crate::auth::HostGated);
    assert!(crate::auth::proven_operator(&host));
    let mut local = axum::extract::Request::builder()
        .method(Method::GET)
        .uri("/tree")
        .body(Body::empty())
        .expect("static request");
    local.extensions_mut().insert(crate::inprocess::InProcess);
    assert!(crate::auth::proven_operator(&local));
}

#[tokio::test]
async fn https_origin_marks_the_credential_secure() {
    let registry = Arc::new(DeviceRegistry::new());
    let router = device_gate(
        kernel(),
        DeviceGateOptions {
            registry: registry.clone(),
            origin: "https://lan.home:8443".to_owned(),
            page_dir: None,
            machine: "m".to_owned(),
        },
    );
    let (code, _) = registry.offer();
    let (_, _, headers) = drive(
        &router,
        Method::POST,
        PAIR_PATH,
        "lan.home:8443",
        "https://lan.home:8443",
        "",
        format!(r#"{{"code":"{code}"}}"#).as_bytes(),
    )
    .await;
    assert!(
        headers
            .get(SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .ends_with("; Path=/; Max-Age=2592000; HttpOnly; Secure; SameSite=Strict")
    );
}

#[test]
fn a_code_expires_and_the_host_withdraws_it() {
    let base = SystemTime::now();
    set_clock(base);
    let registry = DeviceRegistry::at(fixed_clock);
    let (code, expires) = registry.offer();
    assert_eq!(registry.offer_expires(), Some(expires));
    registry.withdraw();
    assert_eq!(registry.offer_expires(), None);
    assert_eq!(
        registry.redeem(&code, "phone").err(),
        Some(PairingInvalid),
        "a withdrawn code is spent"
    );
    let (code, _) = registry.offer();
    set_clock(base + PAIRING_TTL + Duration::from_secs(1));
    assert_eq!(registry.offer_expires(), None);
    assert_eq!(
        registry.redeem(&code, "phone").err(),
        Some(PairingInvalid),
        "a photo of a stale code pairs nobody"
    );
    // The last instant inside the TTL still pairs; one past it does not.
    set_clock(base + PAIRING_TTL - Duration::from_secs(1));
    let (fresh, _) = registry.offer();
    set_clock(base + PAIRING_TTL - Duration::from_secs(1));
    assert!(registry.redeem(&fresh, "phone").is_ok());
}

#[test]
fn revoking_a_device_cuts_the_streams_it_holds() {
    let registry = DeviceRegistry::new();
    let (credential, view) = pair(&registry);
    let id = view.id.clone();
    let hold = registry.hold_stream(&id).expect("a paired device holds");
    assert!(!hold.cancelled());
    assert_eq!(hold.device(), id);
    assert!(
        registry.devices()[0].online,
        "a page on screen, not one last opened"
    );
    assert!(registry.revoke(&id));
    assert!(hold.cancelled(), "the stream learns it is no longer owed");
    assert!(!registry.revoke(&id), "revoking twice is one answer");
    // A device already unpaired gets a hold that is born cancelled.
    let late = registry.hold_stream(&id).expect("still a hold shape");
    assert!(late.cancelled());
    assert_eq!(registry.self_view(&id), None);
    assert_eq!(registry.authenticate(&credential), None);
}

#[test]
fn the_ordinal_the_host_draws_and_the_self_answer_agree() {
    let registry = DeviceRegistry::new();
    for _ in 0..3 {
        pair(&registry);
    }
    let listed = registry.devices();
    assert_eq!(listed.len(), 3);
    for (index, view) in listed.iter().enumerate() {
        let (self_view, ordinal) = registry.self_view(&view.id).expect("listed");
        assert_eq!(ordinal, (index + 1) as i64);
        assert_eq!(self_view.id, view.id);
    }
    assert_eq!(registry.self_view("nope"), None);
    registry.revoke_all();
    assert!(registry.devices().is_empty());
    assert_eq!(
        registry.offer_expires(),
        None,
        "revoke_all withdraws the code"
    );
}

#[test]
fn a_label_is_display_text_capped_and_nothing_decides_on_it() {
    assert_eq!(device_label("  Pixel   9 \n"), "Pixel 9");
    assert_eq!(
        device_label(&"日".repeat(100)).chars().count(),
        DEVICE_NAME_MAX
    );
    assert_eq!(device_label(""), "");
}
