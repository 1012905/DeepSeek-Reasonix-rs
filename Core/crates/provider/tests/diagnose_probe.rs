//! The diagnose walk driven through its own seam: one case per arm Go has, with
//! no socket open and the clock pinned, plus the wire shape the shell reads.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

use reasonix_provider::ProxyEndpoint;
use reasonix_provider::diagnose::{
    Diagnosis, LAYER_DEADLINE, Probe, ProbeAdviceCode, ProbeClock, ProbeCode, ProbeFailure,
    ProbeParam, ProbePath, ProbeRequest, ProbeStep, ProxyDecision, SystemClock, SystemPath, Target,
    diagnose, diagnose_network, diagnose_report,
};

/// Answers every layer the scripted way and records the order it was asked in.
struct Script {
    resolve: Result<Vec<IpAddr>, ProbeFailure>,
    connect: Result<(), ProbeFailure>,
    head: Result<u16, ProbeFailure>,
    calls: Mutex<Vec<String>>,
    deadlines: Mutex<Vec<Duration>>,
}

impl Script {
    fn new() -> Script {
        Script {
            resolve: Ok(vec![ip("93.184.216.34")]),
            connect: Ok(()),
            head: Ok(200),
            calls: Mutex::new(Vec::new()),
            deadlines: Mutex::new(Vec::new()),
        }
    }

    fn resolved(mut self, addrs: &[&str]) -> Script {
        self.resolve = Ok(addrs.iter().map(|a| ip(a)).collect());
        self
    }

    fn resolve_fails(mut self, at: &str) -> Script {
        self.resolve = Err(failure(at));
        self
    }

    fn connect_fails(mut self, at: &str) -> Script {
        self.connect = Err(failure(at));
        self
    }

    fn head_fails(mut self, at: &str) -> Script {
        self.head = Err(failure(at));
        self
    }

    fn asked(&self) -> Vec<String> {
        self.calls.lock().expect("calls").clone()
    }

    fn noted(&self) -> Vec<Duration> {
        self.deadlines.lock().expect("deadlines").clone()
    }

    fn note(&self, call: String, deadline: Duration) {
        self.calls.lock().expect("calls").push(call);
        self.deadlines.lock().expect("deadlines").push(deadline);
    }
}

impl ProbePath for Script {
    async fn resolve(
        &self,
        host: &str,
        port: u16,
        deadline: Duration,
    ) -> Result<Vec<IpAddr>, ProbeFailure> {
        self.note(format!("resolve {host}:{port}"), deadline);
        self.resolve.clone()
    }

    async fn connect(&self, host: &str, port: u16, deadline: Duration) -> Result<(), ProbeFailure> {
        self.note(format!("connect {host}:{port}"), deadline);
        self.connect.clone()
    }

    async fn head(
        &self,
        target: &Target,
        proxy: Option<&ProxyEndpoint>,
        deadline: Duration,
    ) -> Result<u16, ProbeFailure> {
        let via = proxy.map_or_else(|| "-".to_owned(), |hop| hop.host.clone());
        self.note(
            format!(
                "head {}://{}:{} via {via}",
                target.scheme, target.host, target.port
            ),
            deadline,
        );
        self.head.clone()
    }
}

fn ip(text: &str) -> IpAddr {
    text.parse().expect("an address literal")
}

fn failure(kind: &str) -> ProbeFailure {
    let detail = format!("{kind} at the seam");
    match kind {
        "resolve" => ProbeFailure::Resolve { detail },
        "refused" => ProbeFailure::Refused { detail },
        "deadline" => ProbeFailure::Deadline { detail },
        "untrusted" => ProbeFailure::Untrusted { detail },
        "not-https" => ProbeFailure::NotHttps { detail },
        "trust" => ProbeFailure::TrustUnavailable { detail },
        _ => ProbeFailure::Unnamed { detail },
    }
}

/// A clock that advances a fixed amount per read, so `durationMs` is a literal.
struct Ticks {
    step: i64,
    now: std::cell::Cell<i64>,
}

impl Ticks {
    fn every(step: i64) -> Ticks {
        Ticks {
            step,
            now: std::cell::Cell::new(0),
        }
    }
}

impl ProbeClock for Ticks {
    fn now_ms(&self) -> i64 {
        let at = self.now.get();
        self.now.set(at + self.step);
        at
    }
}

fn direct(endpoint: &str) -> ProbeRequest<'_> {
    ProbeRequest::new(endpoint, ProxyDecision::Direct)
}

fn via(endpoint: &str) -> ProbeRequest<'_> {
    ProbeRequest::new(
        endpoint,
        ProxyDecision::Via {
            endpoint: ProxyEndpoint {
                scheme: reasonix_provider::ProxyScheme::Http,
                host: "proxy.corp".to_owned(),
                port: 8080,
                username: "ada".to_owned(),
                password: "hunter2".to_owned(),
            },
            redacted: "http://ada:••••@proxy.corp:8080".to_owned(),
        },
    )
}

async fn run(script: &Script, request: &ProbeRequest<'_>) -> Vec<Probe> {
    diagnose(script, &Ticks::every(7), request).await
}

fn steps(probes: &[Probe]) -> Vec<String> {
    probes.iter().map(|p| spelled(&p.step)).collect()
}

fn codes(probes: &[Probe]) -> Vec<Option<ProbeCode>> {
    probes.iter().map(|p| p.code).collect()
}

fn spelled<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .expect("a serializable identity")
        .as_str()
        .expect("an identity spelled as a string")
        .to_owned()
}

fn identities<T: serde::Serialize>(values: &[T]) -> BTreeSet<String> {
    values.iter().map(spelled).collect()
}

fn field_names(probe: &Probe) -> BTreeSet<String> {
    serde_json::to_value(probe)
        .expect("a serializable row")
        .as_object()
        .expect("an object row")
        .keys()
        .cloned()
        .collect()
}

/// The wire form of one row's `params`, so a test can tell a string from a
/// number rather than flattening the distinction away.
fn params(probe: &Probe) -> BTreeMap<String, serde_json::Value> {
    probe
        .params
        .as_ref()
        .map(|carried| {
            carried
                .iter()
                .map(|(key, value)| (key.clone(), serde_json::to_value(value).expect("a param")))
                .collect()
        })
        .unwrap_or_default()
}

fn text(value: &str) -> serde_json::Value {
    serde_json::Value::String(value.to_owned())
}

/// The declared field set of `NetworkProbe`
/// (`GUI/desktop-tauri/src/port/network.ts:20-31`).
const KNOWN: [&str; 8] = [
    "step",
    "ok",
    "detail",
    "durationMs",
    "advice",
    "code",
    "adviceCode",
    "params",
];

// Go: `diagnose.go:37-130` — the happy walk is one green row per layer, asked in
// that order. Go has no concurrent arm, so there is nothing to bound.
#[tokio::test]
async fn the_walk_visits_proxy_dns_connect_tls_in_that_order() {
    let script = Script::new().resolved(&["93.184.216.34", "2606:2800:220:1::"]);
    let probes = run(&script, &direct("https://example.com/v1")).await;

    assert_eq!(steps(&probes), ["proxy", "dns", "connect", "tls"]);
    assert!(probes.iter().all(|p| p.ok), "{probes:?}");
    assert_eq!(
        codes(&probes),
        vec![
            Some(ProbeCode::ProxyDirect),
            None,
            Some(ProbeCode::ConnectOk),
            Some(ProbeCode::TlsOk),
        ],
        "a green dns row carries no code, as Go leaves it"
    );
    assert_eq!(
        probes[1].detail,
        "example.com → 93.184.216.34, 2606:2800:220:1::"
    );
    assert_eq!(probes[2].detail, "example.com:443 通了");
    assert_eq!(probes[3].detail, "握手成功 · HTTP 200");
    assert_eq!(params(&probes[3])["status"], serde_json::json!(200));
    assert_eq!(
        script.asked(),
        [
            "resolve example.com:443",
            "connect example.com:443",
            "head https://example.com:443 via -",
        ]
    );
}

// Go: `clip` at `diagnose.go:184` — two addresses named, the rest counted.
#[tokio::test]
async fn a_wide_answer_names_two_addresses_and_counts_the_rest() {
    let script = Script::new().resolved(&["1.1.1.1", "2.2.2.2", "3.3.3.3", "4.4.4.4"]);
    let probes = run(&script, &direct("https://example.com")).await;
    assert_eq!(probes[1].detail, "example.com → 1.1.1.1, 2.2.2.2, +2");

    let script = Script::new().resolved(&["1.1.1.1"]);
    let probes = run(&script, &direct("https://example.com")).await;
    assert_eq!(probes[1].detail, "example.com → 1.1.1.1");
}

// Go: `diagnose.go:39-42` — nothing else is worth asking about a name this side
// cannot read, so the answer is one row at the dns layer.
#[tokio::test]
async fn an_unreadable_address_is_one_dns_row_and_stops_there() {
    let script = Script::new();
    let probes = run(&script, &direct("not a url")).await;

    assert_eq!(steps(&probes), ["dns"]);
    assert_eq!(probes[0].code, Some(ProbeCode::DnsUnreadable));
    assert!(!probes[0].ok);
    assert_eq!(probes[0].detail, "读不懂这个地址：not a url");
    assert_eq!(
        probes[0].duration_ms, 0,
        "Go never starts a timer for this row"
    );
    assert_eq!(params(&probes[0])["endpoint"], text("not a url"));
    assert_eq!(script.asked(), Vec::<String>::new());
}

// Go: `diagnose.go:44-47` — a broken proxy setting outranks every later answer,
// and it carries an advice identity but no code of its own.
#[tokio::test]
async fn an_unusable_proxy_setting_stops_the_walk_at_the_proxy_row() {
    let script = Script::new();
    let request = ProbeRequest::new(
        "https://example.com",
        ProxyDecision::Invalid {
            detail: "network proxy port must be 1..65535".to_owned(),
        },
    );
    let probes = run(&script, &request).await;

    assert_eq!(steps(&probes), ["proxy"]);
    assert!(!probes[0].ok);
    assert_eq!(probes[0].code, None);
    assert_eq!(
        probes[0].advice_code,
        Some(ProbeAdviceCode::ProxyInvalid),
        "the advice identity is what the shell localises"
    );
    assert_eq!(
        probes[0].advice.as_deref(),
        Some("代理配置本身不合法，先改这里")
    );
    assert_eq!(probes[0].detail, "network proxy port must be 1..65535");
    assert_eq!(script.asked(), Vec::<String>::new());
}

// Go: `proxyProbe` at `diagnose.go:133-142` — three usable settings, three
// codes, and only the `via` one carries a parameter.
#[tokio::test]
async fn each_proxy_setting_gets_its_own_identity() {
    let off = run(
        &Script::new(),
        &ProbeRequest::new("https://example.com", ProxyDecision::Off),
    )
    .await;
    assert_eq!(off[0].code, Some(ProbeCode::ProxyOff));
    assert_eq!(off[0].detail, "不走代理（已关闭）");
    assert_eq!(off[0].params, None);

    let straight = run(&Script::new(), &direct("https://example.com")).await;
    assert_eq!(straight[0].code, Some(ProbeCode::ProxyDirect));
    assert_eq!(straight[0].detail, "这个地址直连，不走代理");
    assert_eq!(straight[0].params, None);
}

// Go: `diagnose.go:140-141` — the proxy line is redacted by the settings owner
// before it is shown, so the machine never receives a credential to hide.
#[tokio::test]
async fn a_via_row_carries_the_redacted_proxy_and_dials_through_it() {
    let script = Script::new();
    let probes = run(&script, &via("https://example.com/v1")).await;

    assert_eq!(probes[0].code, Some(ProbeCode::ProxyVia));
    assert_eq!(
        probes[0].detail, "经由 http://ada:••••@proxy.corp:8080",
        "the row shows the masked line, never the stored one"
    );
    assert_eq!(
        params(&probes[0])["proxy"],
        text("http://ada:••••@proxy.corp:8080")
    );
    assert_eq!(probes[0].duration_ms, 0);
    let rendered = serde_json::to_string(&probes).expect("a body");
    assert!(!rendered.contains("hunter2"), "a password reached the wire");
    // The endpoint's own name is the proxy's problem to resolve (`diagnose.go:63-68`).
    assert_eq!(
        script.asked(),
        [
            "resolve proxy.corp:8080",
            "connect proxy.corp:8080",
            "head https://example.com:443 via proxy.corp",
        ]
    );
}

// Go: `diagnose.go:71-78` — a resolution failure short-circuits, because a later
// row would fail for the same reason and hide which one is the cause.
#[tokio::test]
async fn a_resolver_failure_is_the_last_row_the_walk_produces() {
    let script = Script::new().resolve_fails("resolve");
    let probes = run(&script, &direct("https://example.com")).await;

    assert_eq!(steps(&probes), ["proxy", "dns"]);
    assert!(!probes[1].ok);
    assert_eq!(probes[1].code, Some(ProbeCode::DnsFailed));
    assert_eq!(probes[1].advice_code, Some(ProbeAdviceCode::DnsAdvice));
    assert_eq!(
        probes[1].advice.as_deref(),
        Some("域名解析就失败了，通常是 DNS 或者根本没有网")
    );
    assert_eq!(
        probes[1].detail,
        "解析不了 example.com：resolve at the seam"
    );
    assert_eq!(
        probes[1].duration_ms, 7,
        "the pinned clock is the only ruler"
    );
    assert_eq!(
        params(&probes[1]),
        BTreeMap::from([
            ("host".to_owned(), text("example.com")),
            ("error".to_owned(), text("resolve at the seam")),
        ])
    );
    assert_eq!(
        field_names(&probes[1]),
        BTreeSet::from_iter(KNOWN.map(str::to_owned))
    );
    assert_eq!(script.asked(), ["resolve example.com:443"]);
}

// Go: `diagnose.go:85-93` — the same refusal means two different things, and the
// only thing that decides which is whether a proxy carried the traffic.
#[tokio::test]
async fn a_refusal_blames_the_proxy_when_one_carried_the_traffic() {
    let script = Script::new().connect_fails("refused");
    let probes = run(&script, &via("https://example.com")).await;
    assert_eq!(probes[2].code, Some(ProbeCode::ConnectFailed));
    assert_eq!(
        probes[2].advice_code,
        Some(ProbeAdviceCode::ConnectProxyDown)
    );
    assert_eq!(
        probes[2].detail,
        "连不上 proxy.corp:8080：refused at the seam"
    );
    assert_eq!(
        params(&probes[2]),
        BTreeMap::from([
            ("host".to_owned(), text("proxy.corp")),
            ("port".to_owned(), text("8080")),
            ("error".to_owned(), text("refused at the seam")),
        ]),
        "Go spells the port as a string on both connect rows"
    );
    assert_eq!(
        script.asked(),
        ["resolve proxy.corp:8080", "connect proxy.corp:8080"]
    );

    let script = Script::new().connect_fails("refused");
    let probes = run(&script, &direct("https://example.com")).await;
    assert_eq!(probes[2].advice_code, Some(ProbeAdviceCode::ConnectBlocked));
    assert_eq!(
        probes[2].advice.as_deref(),
        Some("解析得到地址但连不上，可能被防火墙挡了，或者需要走代理")
    );

    // A green connect row names the port it reached, as Go's does at `:96-97`.
    let script = Script::new();
    let probes = run(&script, &direct("https://example.com")).await;
    assert_eq!(probes[2].code, Some(ProbeCode::ConnectOk));
    assert_eq!(probes[2].advice, None);
    assert_eq!(
        params(&probes[2]),
        BTreeMap::from([
            ("host".to_owned(), text("example.com")),
            ("port".to_owned(), text("443")),
        ])
    );
}

// Go: `diagnose.go:100-102` — a plain endpoint has no handshake to diagnose, so
// the walk ends and no row claims one.
#[tokio::test]
async fn a_plain_endpoint_walk_ends_before_the_handshake() {
    let script = Script::new();
    let probes = run(&script, &direct("http://example.com")).await;
    assert_eq!(steps(&probes), ["proxy", "dns", "connect"]);
    assert_eq!(
        script.asked(),
        ["resolve example.com:80", "connect example.com:80"]
    );
}

// Go: `diagnose.go:118-123` — an untrusted chain and bytes that are not a TLS
// record are the only two handshake answers that carry advice, and no failed
// handshake carries a code.
#[tokio::test]
async fn only_a_certificate_or_a_plain_listener_explains_the_handshake() {
    for (kind, expected) in [
        ("untrusted", Some(ProbeAdviceCode::TlsUntrusted)),
        ("not-https", Some(ProbeAdviceCode::TlsNotHttps)),
        ("trust", None),
        ("refused", None),
        ("deadline", None),
        ("resolve", None),
    ] {
        let script = Script::new().head_fails(kind);
        let probes = run(&script, &direct("https://example.com")).await;
        let tls = probes.last().expect("a tls row");
        assert_eq!(tls.step, ProbeStep::Tls, "{kind}");
        assert_eq!(steps(&probes).len(), 4, "{kind}");
        assert!(!tls.ok, "{kind}");
        assert_eq!(tls.code, None, "{kind}");
        assert_eq!(tls.advice_code, expected, "{kind}");
        assert_eq!(tls.detail, format!("{kind} at the seam"), "{kind}");
        assert_eq!(tls.duration_ms, 7, "{kind}");
        assert_eq!(tls.params, None, "{kind}");
        let advice = match expected {
            Some(ProbeAdviceCode::TlsUntrusted) => {
                "证书不被信任 —— 公司网络里的解密代理常有这种情况，需要把它的根证书装进系统信任"
            }
            Some(ProbeAdviceCode::TlsNotHttps) => {
                "对面不像是一个 HTTPS 端点，检查地址或者代理协议是不是填错了"
            }
            _ => "",
        };
        assert_eq!(
            tls.advice.as_deref(),
            (!advice.is_empty()).then_some(advice),
            "{kind}"
        );
    }
}

// Go: `diagnose.go:104-107` — a trust set that could not be built is still a
// handshake row with a duration, not a missing layer.
#[tokio::test]
async fn an_unbuildable_trust_set_still_lands_a_measured_handshake_row() {
    let script = Script::new().head_fails("trust");
    let probes = run(&script, &direct("https://example.com")).await;
    let tls = probes.last().expect("a tls row");
    assert_eq!(tls.advice, None);
    assert_eq!(tls.advice_code, None);
    assert_eq!(tls.duration_ms, 7);
    assert_eq!(
        field_names(tls),
        BTreeSet::from_iter(["step", "ok", "detail", "durationMs"].map(str::to_owned))
    );
}

// Go: the `net.Dialer{Timeout: 8 * time.Second}` at `diagnose.go:83` and the
// `TLSHandshakeTimeout` at `:104`.
#[tokio::test]
async fn every_layer_is_handed_the_same_deadline_it_gets_in_go() {
    let request = direct("https://example.com");
    assert_eq!(request.deadline, LAYER_DEADLINE);
    assert_eq!(LAYER_DEADLINE, Duration::from_secs(8));

    let script = Script::new();
    run(&script, &request).await;
    assert_eq!(
        script.noted(),
        vec![LAYER_DEADLINE; 3],
        "no layer may hang until the route deadline expires"
    );

    let script = Script::new();
    let tight = ProbeRequest {
        endpoint: "https://example.com",
        proxy: ProxyDecision::Direct,
        deadline: Duration::from_millis(250),
    };
    run(&script, &tight).await;
    assert_eq!(script.noted(), vec![Duration::from_millis(250); 3]);
}

// Go: `diagnose.go:84` — an expired dial is a red connect row, and the walk stops
// there rather than asking the handshake the same question.
#[tokio::test]
async fn an_expired_dial_is_reported_and_stops_the_walk() {
    let script = Script::new().connect_fails("deadline");
    let probes = run(&script, &direct("https://example.com")).await;
    assert_eq!(steps(&probes), ["proxy", "dns", "connect"]);
    assert_eq!(probes[2].code, Some(ProbeCode::ConnectFailed));
    assert_eq!(probes[2].advice_code, Some(ProbeAdviceCode::ConnectBlocked));
    assert_eq!(script.asked().len(), 2, "the handshake never ran");
}

/// Go emits every row with the same eight keys; the shell reads all eight and
/// types them at `src/port/network.ts:20-31`.
#[tokio::test]
async fn every_row_is_shaped_like_the_port_declares_it() {
    let walks = vec![
        run(&Script::new(), &direct("https://example.com")).await,
        run(&Script::new(), &direct("not a url")).await,
        run(
            &Script::new().resolve_fails("resolve"),
            &direct("https://example.com"),
        )
        .await,
        run(
            &Script::new().head_fails("untrusted"),
            &via("https://example.com"),
        )
        .await,
    ];
    for probes in walks {
        for probe in probes {
            let object = serde_json::to_value(&probe)
                .expect("a serializable row")
                .as_object()
                .expect("an object row")
                .clone();
            for required in ["step", "ok", "detail", "durationMs"] {
                assert!(
                    object.contains_key(required),
                    "{required} is not optional on the wire: {object:?}"
                );
            }
            for key in object.keys() {
                assert!(
                    KNOWN.iter().any(|known| known == key),
                    "a key the shell cannot read: {key}"
                );
            }
            assert!(object["step"].is_string());
            assert!(object["ok"].is_boolean());
            assert!(object["detail"].is_string());
            assert!(
                object["durationMs"].is_number(),
                "durationMs is an int64 in Go"
            );
            if let Some(carried) = object.get("params") {
                for value in carried.as_object().expect("params is an object").values() {
                    assert!(
                        value.is_string() || value.is_number(),
                        "the port types params as string|number: {value}"
                    );
                }
            }
        }
    }
}

/// Go: every `Code`, `AdviceCode` and `Step` literal in `diagnose.go`, spelled
/// exactly. A renamed identity silently strands its wording in the key table.
#[test]
fn the_identities_are_the_strings_the_shell_already_keys() {
    assert_eq!(
        identities(&[
            ProbeCode::DnsUnreadable,
            ProbeCode::DnsFailed,
            ProbeCode::ProxyOff,
            ProbeCode::ProxyDirect,
            ProbeCode::ProxyVia,
            ProbeCode::ConnectFailed,
            ProbeCode::ConnectOk,
            ProbeCode::TlsOk,
            ProbeCode::ConfigUnreadable,
            ProbeCode::NoProvider,
        ]),
        BTreeSet::from_iter(
            [
                "net.dns.unreadable",
                "net.dns.failed",
                "net.proxy.off",
                "net.proxy.direct",
                "net.proxy.via",
                "net.connect.failed",
                "net.connect.ok",
                "net.tls.ok",
                "net.config.unreadable",
                "net.no_provider",
            ]
            .map(str::to_owned)
        )
    );
    assert_eq!(
        identities(&[
            ProbeAdviceCode::ProxyInvalid,
            ProbeAdviceCode::DnsAdvice,
            ProbeAdviceCode::ConnectProxyDown,
            ProbeAdviceCode::ConnectBlocked,
            ProbeAdviceCode::TlsUntrusted,
            ProbeAdviceCode::TlsNotHttps,
        ]),
        BTreeSet::from_iter(
            [
                "net.proxy.invalid",
                "net.dns.advice",
                "net.connect.proxy_down",
                "net.connect.blocked",
                "net.tls.untrusted",
                "net.tls.not_https",
            ]
            .map(str::to_owned)
        )
    );
    assert_eq!(
        identities(&[
            ProbeStep::Proxy,
            ProbeStep::Dns,
            ProbeStep::Connect,
            ProbeStep::Tls,
        ]),
        BTreeSet::from_iter(["proxy", "dns", "connect", "tls"].map(str::to_owned))
    );
    // A param value keeps the JSON type Go's `map[string]any` gave it.
    assert_eq!(
        serde_json::to_value(ProbeParam::Number(200)).expect("a number"),
        serde_json::json!(200)
    );
    assert_eq!(
        serde_json::to_value(ProbeParam::Text("443".to_owned())).expect("a string"),
        serde_json::json!("443")
    );
}

/// Go: `url.Parse` with `target.Host == ""` rejected, then `Hostname()` and
/// `Port()` at `diagnose.go:39,:58-62`, and `schemePort` at `:157`.
#[test]
fn an_endpoint_literal_splits_into_the_host_that_gets_probed() {
    let parsed = Target::parse("https://api.example.com/v1").expect("an endpoint");
    assert_eq!(
        (parsed.scheme.as_str(), parsed.host.as_str(), parsed.port),
        ("https", "api.example.com", 443)
    );
    let plain = Target::parse("http://example.com").expect("a plain endpoint");
    assert_eq!((plain.host.as_str(), plain.port), ("example.com", 80));
    let explicit = Target::parse("http://127.0.0.1:11434").expect("a ported endpoint");
    assert_eq!(
        (explicit.host.as_str(), explicit.port),
        ("127.0.0.1", 11434)
    );
    let bracketed = Target::parse("https://[::1]:8443").expect("a bracketed v6");
    assert_eq!((bracketed.host.as_str(), bracketed.port), ("::1", 8443));
    assert_eq!(
        Target::parse("  https://example.com  ").map(|found| found.host),
        Some("example.com".to_owned())
    );
    for bad in [
        "",
        "not a url",
        "http://",
        "://example.com",
        "/v1",
        "example.com",
    ] {
        assert_eq!(Target::parse(bad), None, "{bad} must read as unreadable");
    }
}

// The one case a fake cannot answer: that the real seam reaches a real endpoint
// through the shared dialer and trust set. It opens a socket, so no gate runs it.
#[tokio::test]
#[ignore = "opens a live socket; proves SystemPath's dial and classify arms are reachable"]
async fn the_real_seam_hands_shakes_and_reports_a_status() {
    let probes = diagnose(
        &SystemPath,
        &SystemClock::default(),
        &direct("https://www.githubstatus.com"),
    )
    .await;
    assert!(
        probes.iter().any(|p| p.code == Some(ProbeCode::TlsOk)),
        "a live handshake produced no status row: {probes:?}"
    );
}

fn probing(endpoint: &str, proxy: ProxyDecision) -> Diagnosis<'_> {
    Diagnosis::Walk { endpoint, proxy }
}

/// Go: `serve/network.go:42` writes `{"probes": …}` and `sse_network.ts:14` reads
/// only that key, so the envelope is part of the shape, not the route's business.
#[tokio::test]
async fn the_answer_is_the_object_the_shell_parses() {
    let answer = diagnose_report(
        &probing("https://example.com", ProxyDecision::Direct),
        &Script::new(),
        &Ticks::every(7),
    )
    .await;
    let object = serde_json::to_value(&answer)
        .expect("a serializable answer")
        .as_object()
        .expect("an object answer")
        .clone();
    let keys: BTreeSet<String> = object.keys().cloned().collect();
    assert_eq!(keys, BTreeSet::from(["probes".to_owned()]));
    let rows = object["probes"].as_array().expect("probes is an array");
    assert_eq!(rows.len(), 4, "one row per layer reached");
    for row in rows {
        for key in row.as_object().expect("a row object").keys() {
            assert!(
                KNOWN.iter().any(|known| known == key),
                "a key the shell cannot read: {key}"
            );
        }
    }
}

/// Go: `control/network.go:100` — with no endpoint there is nothing to reach, and
/// that is the whole answer rather than a probe failure.
#[tokio::test]
async fn a_missing_provider_probes_nothing_and_says_so() {
    let script = Script::new();
    let answer = diagnose_report(&Diagnosis::NoProvider, &script, &Ticks::every(7)).await;
    assert_eq!(steps(&answer.probes), ["proxy"]);
    let row = &answer.probes[0];
    assert!(!row.ok, "{row:?} must not read as a passed layer");
    assert_eq!(row.code, Some(ProbeCode::NoProvider));
    assert_eq!(row.detail, "没有配置 provider，没有可以测的目标");
    assert!(
        script.asked().is_empty(),
        "a walk that never ran asked the seam"
    );
    assert!(
        !field_names(row).contains("params"),
        "Go sets no params here: {row:?}"
    );
}

/// Go: `control/network.go:95` — the settings read failed, so the row carries the
/// read error the caller knows and the shell needs to word it.
#[tokio::test]
async fn an_unreadable_config_carries_the_read_failure_as_a_param() {
    let script = Script::new();
    let answer = diagnose_report(
        &Diagnosis::ConfigUnreadable {
            detail: "permission denied on settings.toml",
        },
        &script,
        &Ticks::every(7),
    )
    .await;
    assert_eq!(steps(&answer.probes), ["proxy"]);
    let row = &answer.probes[0];
    assert_eq!(row.code, Some(ProbeCode::ConfigUnreadable));
    assert_eq!(row.detail, "读不到配置：permission denied on settings.toml");
    assert_eq!(
        params(row).get("error"),
        Some(&text("permission denied on settings.toml"))
    );
    assert!(
        script.asked().is_empty(),
        "a walk that never ran asked the seam"
    );
}

/// The pair production runs on. Each arm settles before the first OS fact, so the
/// real seam is reached and never asked — no resolver, no dial, no endpoint.
#[tokio::test]
async fn the_production_entry_answers_without_asking_the_os_anything() {
    let blocked = diagnose_network(&Diagnosis::NoProvider).await;
    let scripted = diagnose_report(&Diagnosis::NoProvider, &Script::new(), &Ticks::every(7)).await;
    assert_eq!(blocked.probes, scripted.probes);

    let invalid = diagnose_network(&probing(
        "https://example.com",
        ProxyDecision::Invalid {
            detail: "the proxy port is not a number".to_owned(),
        },
    ))
    .await;
    assert_eq!(steps(&invalid.probes), ["proxy"]);
    assert_eq!(
        invalid.probes[0].advice_code,
        Some(ProbeAdviceCode::ProxyInvalid)
    );

    let unreadable = diagnose_network(&probing("not a url", ProxyDecision::Direct)).await;
    assert_eq!(
        codes(&unreadable.probes),
        vec![Some(ProbeCode::DnsUnreadable)]
    );
    assert_eq!(unreadable.probes[0].duration_ms, 0);
}

/// What the rows lose today: `ProbeFailure` names a refusal, an expired deadline
/// and an unbuildable trust set apart, and every connect failure still reaches the
/// shell as `net.connect.failed` — the key table words no finer. Pinned so that
/// splitting them is a decision with a shell change attached, not silent drift.
#[tokio::test]
async fn a_refusal_and_an_expired_dial_share_one_connect_identity() {
    let refused = run(
        &Script::new().connect_fails("refused"),
        &direct("https://example.com"),
    )
    .await;
    let expired = run(
        &Script::new().connect_fails("deadline"),
        &direct("https://example.com"),
    )
    .await;
    assert_eq!(codes(&refused), codes(&expired));
    assert_eq!(refused[2].code, Some(ProbeCode::ConnectFailed));

    let hung = run(
        &Script::new().head_fails("deadline"),
        &direct("https://example.com"),
    )
    .await;
    assert_eq!(hung[3].code, None, "Go hands back no handshake code either");
    assert_eq!(hung[3].advice_code, None);
}
