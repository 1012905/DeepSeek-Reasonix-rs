//! The live-probe machine Go answers `POST /network/diagnose` with (Go:
//! `base/netclient/diagnose.go`: `Diagnose` and its `Probe` row).
//!
//! It walks proxy → dns → connect → tls toward one endpoint and stops at the
//! first layer that fails, because every later layer would fail for the same
//! reason and three red rows hide which one is the cause. The point of naming
//! the layers is that a misconfigured proxy otherwise surfaces as a timeout in
//! the middle of a chat turn, which says nothing about where the path broke.
//!
//! The `auth` row Go's controller appends is split the way Go splits it
//! (`control/network.go:112-160`): [`auth_status`] asks the endpoint here,
//! because only this crate owns the dialer and its trust set, and the row is
//! built by the caller, because it asks a question only a selected model entry
//! and its key can answer and this crate holds neither. The two refusals ahead
//! of it (`:95,:100`) are, as [`Diagnosis`] — they need no fact this crate
//! could not be handed.
//!
//! Every OS fact sits behind [`ProbePath`] so a unit test drives the machine
//! without opening a socket, and every duration sits behind [`ProbeClock`].

use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::io::AsyncWriteExt as _;

use crate::proxy::{BoxedIo, Dialer, Endpoint, connect_tcp, read_head};

/// How long one layer may take before it is called a hang (Go: the
/// `net.Dialer{Timeout: 8 * time.Second}` and `TLSHandshakeTimeout: 8s` at
/// `diagnose.go:83,:104`).
pub const LAYER_DEADLINE: Duration = Duration::from_secs(8);

/// Which layer a row describes. Go spells these at `diagnose.go:20`; the shell
/// maps each to its own label (`data-network-proxy.vue:18`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProbeStep {
    Proxy,
    Dns,
    Connect,
    Tls,
    /// Go's `Step: "auth"` (`control/network.go:115`): the credential, asked
    /// only after every layer above it answered.
    Auth,
}

/// What the failure says, by identity (Go: the `Code` literals in
/// `diagnose.go`). A window words these in its own language; `detail` stays for
/// logs and the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ProbeCode {
    #[serde(rename = "net.dns.unreadable")]
    DnsUnreadable,
    #[serde(rename = "net.dns.failed")]
    DnsFailed,
    #[serde(rename = "net.proxy.off")]
    ProxyOff,
    #[serde(rename = "net.proxy.direct")]
    ProxyDirect,
    #[serde(rename = "net.proxy.via")]
    ProxyVia,
    #[serde(rename = "net.connect.failed")]
    ConnectFailed,
    #[serde(rename = "net.connect.ok")]
    ConnectOk,
    #[serde(rename = "net.tls.ok")]
    TlsOk,
    #[serde(rename = "net.config.unreadable")]
    ConfigUnreadable,
    #[serde(rename = "net.no_provider")]
    NoProvider,
    #[serde(rename = "net.auth.no_model")]
    AuthNoModel,
    #[serde(rename = "net.auth.no_key")]
    AuthNoKey,
    #[serde(rename = "net.auth.rejected")]
    AuthRejected,
    #[serde(rename = "net.auth.server_error")]
    AuthServerError,
    #[serde(rename = "net.auth.ok")]
    AuthOk,
}

/// What the advice says, by identity (Go: the `AdviceCode` literals).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ProbeAdviceCode {
    #[serde(rename = "net.proxy.invalid")]
    ProxyInvalid,
    #[serde(rename = "net.dns.advice")]
    DnsAdvice,
    #[serde(rename = "net.connect.proxy_down")]
    ConnectProxyDown,
    #[serde(rename = "net.connect.blocked")]
    ConnectBlocked,
    #[serde(rename = "net.tls.untrusted")]
    TlsUntrusted,
    #[serde(rename = "net.tls.not_https")]
    TlsNotHttps,
    #[serde(rename = "net.auth.no_key_advice")]
    AuthNoKeyAdvice,
    #[serde(rename = "net.auth.rejected_advice")]
    AuthRejectedAdvice,
    #[serde(rename = "net.auth.server_error_advice")]
    AuthServerErrorAdvice,
}

/// One interpolation value a sentence needs. An unsent placeholder renders as
/// literal braces in the shell, so a row carries every key its code names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ProbeParam {
    Text(String),
    Number(i64),
}

/// One diagnosed step (Go: `netclient.Probe`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Probe {
    pub step: ProbeStep,
    pub ok: bool,
    pub detail: String,
    #[serde(rename = "durationMs")]
    pub duration_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<ProbeCode>,
    #[serde(rename = "adviceCode", skip_serializing_if = "Option::is_none")]
    pub advice_code: Option<ProbeAdviceCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<BTreeMap<String, ProbeParam>>,
}

impl Probe {
    fn reached(step: ProbeStep, detail: String, duration_ms: i64) -> Probe {
        Probe {
            step,
            ok: true,
            detail,
            duration_ms,
            advice: None,
            code: None,
            advice_code: None,
            params: None,
        }
    }

    fn failed(step: ProbeStep, detail: String, duration_ms: i64) -> Probe {
        Probe {
            ok: false,
            ..Probe::reached(step, detail, duration_ms)
        }
    }
}

/// Why one probed layer did not answer, owned by the layer that first knew
/// (Go: the `x509` and `tls.RecordHeaderError` switch at `diagnose.go:118-123`,
/// the resolver error at `:71` and the dial error at `:83`). The variants are
/// the identity; `detail` is the producer's own sentence, carried to the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeFailure {
    /// No address came back for the name.
    Resolve { detail: String },
    /// An address was reached and the port refused it.
    Refused { detail: String },
    /// The layer was still working when its deadline expired.
    Deadline { detail: String },
    /// TLS ran, and the chain handed back is not trusted.
    Untrusted { detail: String },
    /// The first bytes back were not a TLS record: not an HTTPS endpoint.
    NotHttps { detail: String },
    /// The trust set could not be built, so no handshake was attempted.
    TrustUnavailable { detail: String },
    /// The layer failed for a reason this seam cannot name from its type.
    Unnamed { detail: String },
}

impl ProbeFailure {
    pub fn detail(&self) -> &str {
        match self {
            ProbeFailure::Resolve { detail }
            | ProbeFailure::Refused { detail }
            | ProbeFailure::Deadline { detail }
            | ProbeFailure::Untrusted { detail }
            | ProbeFailure::NotHttps { detail }
            | ProbeFailure::TrustUnavailable { detail }
            | ProbeFailure::Unnamed { detail } => detail,
        }
    }
}

/// What the caller's proxy resolution decided (Go: `ProxyFunc(spec)` and
/// `NormalizeMode(spec.Mode)` at `diagnose.go:44,:135`). Masking lives with the
/// settings owner, so `Via` carries the redacted form instead of this crate
/// growing a second redactor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyDecision {
    /// `[network] proxy_mode = off`: no proxy is ever tried.
    Off,
    /// The endpoint bypasses the proxy, or none is configured.
    Direct,
    /// A proxy applies to this endpoint.
    Via {
        endpoint: Endpoint,
        redacted: String,
    },
    /// The proxy settings themselves are unusable, so nothing else is worth asking.
    Invalid { detail: String },
}

impl ProxyDecision {
    /// Whether a proxy carries the traffic, which decides the connect row's
    /// advice (Go: `proxyURL != nil` at `diagnose.go:88`).
    fn proxied(&self) -> bool {
        matches!(self, ProxyDecision::Via { .. })
    }

    /// The address the walk must resolve and reach: the proxy's when one applies,
    /// because the endpoint's own name is then the proxy's problem to resolve
    /// (Go: `diagnose.go:63-68`).
    fn hop(&self) -> Option<&Endpoint> {
        match self {
            ProxyDecision::Via { endpoint, .. } => Some(endpoint),
            _ => None,
        }
    }
}

/// One diagnosis: the endpoint to reach and what the proxy decision said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRequest<'a> {
    pub endpoint: &'a str,
    pub proxy: ProxyDecision,
    pub deadline: Duration,
}

impl<'a> ProbeRequest<'a> {
    pub fn new(endpoint: &'a str, proxy: ProxyDecision) -> ProbeRequest<'a> {
        ProbeRequest {
            endpoint,
            proxy,
            deadline: LAYER_DEADLINE,
        }
    }
}

/// The OS facts one diagnosis needs. A test drives this; nothing here opens a
/// socket unless the caller chose [`SystemPath`].
pub trait ProbePath {
    /// Go: `net.DefaultResolver.LookupHost(ctx, host)` at `diagnose.go:71`.
    fn resolve(
        &self,
        host: &str,
        port: u16,
        deadline: Duration,
    ) -> impl Future<Output = Result<Vec<IpAddr>, ProbeFailure>> + Send;

    /// Go: `(&net.Dialer{Timeout: 8s}).DialContext(ctx, "tcp", …)` at
    /// `diagnose.go:83` — reachability of the address that must answer, which is
    /// the proxy's when one applies.
    fn connect(
        &self,
        host: &str,
        port: u16,
        deadline: Duration,
    ) -> impl Future<Output = Result<(), ProbeFailure>> + Send;

    /// Go: the HEAD through `NewHTTPClient(spec, …)` at `diagnose.go:104-110`;
    /// the answer is the status, and a TLS failure is a [`ProbeFailure`].
    fn head(
        &self,
        target: &Target,
        proxy: Option<&Endpoint>,
        deadline: Duration,
    ) -> impl Future<Output = Result<u16, ProbeFailure>> + Send;
}

/// The monotonic clock `durationMs` is measured on (Go: `since` at
/// `diagnose.go:191`).
pub trait ProbeClock {
    fn now_ms(&self) -> i64;
}

/// The wall clock a real diagnosis runs on.
pub struct SystemClock(Instant);

impl Default for SystemClock {
    fn default() -> Self {
        SystemClock(Instant::now())
    }
}

impl ProbeClock for SystemClock {
    fn now_ms(&self) -> i64 {
        self.0.elapsed().as_millis() as i64
    }
}

/// The endpoint a diagnosis walks toward, split out of the URL (Go:
/// `url.Parse` at `diagnose.go:39`, `Hostname()`/`Port()` at `:58-62`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl Target {
    /// `https://api.example.com/v1` → (`https`, `api.example.com`, 443).
    /// `None` is the answer Go reports as `net.dns.unreadable`.
    pub fn parse(endpoint: &str) -> Option<Target> {
        let uri: hyper::Uri = endpoint.trim().parse().ok()?;
        // An absent or empty scheme is what Go's `url.Parse` refuses as
        // "missing protocol scheme"; `http::Uri` accepts the spelling.
        let scheme = uri
            .scheme_str()
            .filter(|found| !found.is_empty())?
            .to_owned();
        // `Uri::host` keeps an IPv6 literal bracketed; Go's `Hostname()` does
        // not, and a bracket here would double up where the address is rejoined.
        let host = uri
            .host()?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        if host.is_empty() {
            return None;
        }
        let port = uri.port_u16().unwrap_or(default_port(&scheme));
        Some(Target { scheme, host, port })
    }

    /// Go: `target.Scheme != "https"` at `diagnose.go:100` — a plain endpoint
    /// has no handshake to diagnose, so the walk ends after the connect row.
    fn is_https(&self) -> bool {
        self.scheme.eq_ignore_ascii_case("https")
    }
}

/// Go: `schemePort` at `diagnose.go:157`. A proxy address already carries a
/// concrete port by the time it reaches this crate, so only the endpoint's own
/// scheme needs a default here.
fn default_port(scheme: &str) -> u16 {
    if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    }
}

/// Walks the path to `request.endpoint` and returns one row per layer reached,
/// ending at the first failure (Go: `Diagnose`).
pub async fn diagnose<P: ProbePath + ?Sized, C: ProbeClock + ?Sized>(
    path: &P,
    clock: &C,
    request: &ProbeRequest<'_>,
) -> Vec<Probe> {
    let mut out = Vec::new();
    let proxy = &request.proxy;
    let Some(target) = Target::parse(request.endpoint) else {
        return vec![unreadable_row(request.endpoint)];
    };
    let (row, walked) = proxy_row(proxy);
    out.push(row);
    if !walked {
        return out;
    }

    let (host, port) = match proxy.hop() {
        Some(hop) => (hop.host.clone(), hop.port),
        None => (target.host.clone(), target.port),
    };

    let started = clock.now_ms();
    let addrs = match path.resolve(&host, port, request.deadline).await {
        Ok(addrs) => addrs,
        Err(failure) => {
            out.push(dns_failure_row(&host, &failure, clock.now_ms() - started));
            return out;
        }
    };
    out.push(Probe::reached(
        ProbeStep::Dns,
        format!("{host} → {}", clip(&addrs, 2).join(", ")),
        clock.now_ms() - started,
    ));

    let started = clock.now_ms();
    if let Err(failure) = path.connect(&host, port, request.deadline).await {
        out.push(connect_failure_row(
            &host,
            port,
            proxy.proxied(),
            &failure,
            clock.now_ms() - started,
        ));
        return out;
    }
    let mut connect = Probe::reached(
        ProbeStep::Connect,
        format!("{host}:{port} 通了"),
        clock.now_ms() - started,
    );
    connect.code = Some(ProbeCode::ConnectOk);
    connect.params = Some(connect_params(&host, port, None));
    out.push(connect);

    if !target.is_https() {
        return out;
    }
    let started = clock.now_ms();
    let duration = || clock.now_ms() - started;
    match path.head(&target, proxy.hop(), request.deadline).await {
        Ok(status) => out.push(tls_ok_row(status, duration())),
        Err(failure) => out.push(tls_failure_row(&failure, duration())),
    }
    out
}

/// What the caller knew before anything was probed (Go: `control/network.go:95,:100`).
/// The first two arms end the answer where the proxy row sits, because the pane
/// shows what it read there and a walk under a setting it could not read proves
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diagnosis<'a> {
    /// The stored settings could not be read; `detail` is that read's failure.
    ConfigUnreadable { detail: &'a str },
    /// No endpoint is configured, so there is nothing to reach.
    NoProvider,
    /// Walk `endpoint` under the proxy decision the settings owner resolved.
    Walk {
        endpoint: &'a str,
        proxy: ProxyDecision,
    },
}

/// The answer the network pane parses (Go: `serve/network.go:42`): the envelope key
/// is part of the shape, so it is declared here rather than built at a route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiagnoseReport {
    pub probes: Vec<Probe>,
}

/// Projects one [`Diagnosis`] onto the pane's answer through the seam the caller
/// hands it, so a test drives every arm without an OS fact.
pub async fn diagnose_report<P: ProbePath + ?Sized, C: ProbeClock + ?Sized>(
    plan: &Diagnosis<'_>,
    path: &P,
    clock: &C,
) -> DiagnoseReport {
    let probes = match plan {
        Diagnosis::ConfigUnreadable { detail } => vec![unreadable_config_row(detail)],
        Diagnosis::NoProvider => vec![no_provider_row()],
        Diagnosis::Walk { endpoint, proxy } => {
            diagnose(path, clock, &ProbeRequest::new(endpoint, proxy.clone())).await
        }
    };
    DiagnoseReport { probes }
}

/// The production entry, on the resolver, dialer and clock a real diagnosis needs.
/// [`ProbePath`] cannot be held as `dyn` — its methods return opaque futures — so
/// this is the one place the seam pair is fixed.
pub async fn diagnose_network(plan: &Diagnosis<'_>) -> DiagnoseReport {
    diagnose_report(plan, &SystemPath, &SystemClock::default()).await
}

/// The ask Go's `probeProviderAuth` makes (`control/network.go:131-146`): one
/// `GET {endpoint}/models` carrying the key in **both** header shapes, because a
/// provider accepts one or the other and the step is asking whether the
/// credential was read, not which dialect the host speaks. Only the status line
/// is kept, so the key can neither ride a log nor reach a row.
///
/// `deadline` is the caller's: Go pins the client at `DialTimeout: 8s` and the
/// request also carries the handler's own context deadline.
pub async fn auth_status(
    endpoint: &str,
    proxy: Option<&Endpoint>,
    key: &str,
    deadline: Duration,
) -> Result<u16, ProbeFailure> {
    let ask = auth_get_once(endpoint.to_owned(), proxy.cloned(), key.to_owned());
    match tokio::time::timeout(deadline, ask).await {
        Err(_) => Err(ProbeFailure::Deadline {
            detail: format!("auth ask exceeded {deadline:?}"),
        }),
        Ok(result) => result,
    }
}

/// Dials `endpoint` through the shared [`Dialer`] and reads one status line back.
async fn auth_get_once(
    endpoint: String,
    proxy: Option<Endpoint>,
    key: String,
) -> Result<u16, ProbeFailure> {
    let proxied = proxy.is_some();
    let uri: hyper::Uri = endpoint.trim().parse().map_err(|_| ProbeFailure::Unnamed {
        detail: "unreadable provider endpoint".to_owned(),
    })?;
    let host = uri
        .host()
        .filter(|found| !found.is_empty())
        .map(|found| {
            found
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned()
        })
        .ok_or_else(|| ProbeFailure::Unnamed {
            detail: "unreadable provider endpoint".to_owned(),
        })?;
    let port = uri
        .port_u16()
        .unwrap_or_else(|| default_port(uri.scheme_str().unwrap_or("https")));
    let tls = uri
        .scheme_str()
        .is_none_or(|scheme| scheme.eq_ignore_ascii_case("https"));
    // Go: `strings.TrimRight(endpoint, "/") + "/models"`, so a base URL carrying
    // an API prefix keeps it and the ask lands where `/chat/completions` would.
    let base = uri.path().trim_end_matches('/');
    let path = format!("{base}/models");
    let dialer = match Dialer::new(&["http/1.1"], proxy.clone()) {
        Ok(dialer) => dialer,
        Err(detail) => return Err(ProbeFailure::TrustUnavailable { detail }),
    };
    let dialed = match dialer.connect(&host, port, tls).await {
        Ok(dialed) => dialed,
        Err(err) => return Err(classify(&err, proxied)),
    };
    let mut stream: BoxedIo = dialed.io;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {key}\r\nx-api-key: {key}\r\nConnection: close\r\n\r\n",
        crate::proxy::authority(&host, port)
    );
    if let Err(err) = stream.write_all(request.as_bytes()).await {
        return Err(classify(&err, proxied));
    }
    if let Err(err) = stream.flush().await {
        return Err(classify(&err, proxied));
    }
    let head = match read_head(&mut stream, 8 * 1024).await {
        Ok(head) => head,
        Err(err) => return Err(classify(&err, proxied)),
    };
    status_of(&head)
}

/// The numeric status from a response head; anything unparsable is the layer
/// failing to answer, never a status of zero.
fn status_of(head: &str) -> Result<u16, ProbeFailure> {
    head.lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .map_or_else(
            || {
                Err(ProbeFailure::Unnamed {
                    detail: "no HTTP status line".to_owned(),
                })
            },
            Ok,
        )
}

/// Go: `control/network.go:95` — the read failure is carried as a param so the
/// window can name what it could not read without showing a path it should not guess.
fn unreadable_config_row(detail: &str) -> Probe {
    let mut row = Probe::failed(ProbeStep::Proxy, format!("读不到配置：{detail}"), 0);
    row.code = Some(ProbeCode::ConfigUnreadable);
    row.params = Some(BTreeMap::from([(
        "error".to_owned(),
        ProbeParam::Text(detail.to_owned()),
    )]));
    row
}

/// Go: `control/network.go:100` — no endpoint, so no layer was asked and no
/// params are set: there is nothing measured to interpolate.
fn no_provider_row() -> Probe {
    let mut row = Probe::failed(
        ProbeStep::Proxy,
        "没有配置 provider，没有可以测的目标".to_owned(),
        0,
    );
    row.code = Some(ProbeCode::NoProvider);
    row
}

/// Go: `diagnose.go:41` — an address this side cannot read is reported as the
/// dns layer failing, because that is where the user's eye expects it.
fn unreadable_row(endpoint: &str) -> Probe {
    let mut row = Probe::failed(ProbeStep::Dns, format!("读不懂这个地址：{endpoint}"), 0);
    row.code = Some(ProbeCode::DnsUnreadable);
    row.params = Some(BTreeMap::from([(
        "endpoint".to_owned(),
        ProbeParam::Text(endpoint.to_owned()),
    )]));
    row
}

/// Go: `proxyProbe` at `diagnose.go:133` — a proxy that merely exists is not a
/// failure, so the row is green whenever the setting is usable. The flag says
/// whether the walk continues; only an unusable setting stops it
/// (`diagnose.go:44-47`).
fn proxy_row(proxy: &ProxyDecision) -> (Probe, bool) {
    match proxy {
        ProxyDecision::Via { redacted, .. } => {
            let mut row = Probe::reached(ProbeStep::Proxy, format!("经由 {redacted}"), 0);
            row.code = Some(ProbeCode::ProxyVia);
            row.params = Some(BTreeMap::from([(
                "proxy".to_owned(),
                ProbeParam::Text(redacted.clone()),
            )]));
            (row, true)
        }
        ProxyDecision::Off => {
            let mut row = Probe::reached(ProbeStep::Proxy, "不走代理（已关闭）".to_owned(), 0);
            row.code = Some(ProbeCode::ProxyOff);
            (row, true)
        }
        ProxyDecision::Direct => {
            let mut row = Probe::reached(ProbeStep::Proxy, "这个地址直连，不走代理".to_owned(), 0);
            row.code = Some(ProbeCode::ProxyDirect);
            (row, true)
        }
        ProxyDecision::Invalid { detail } => {
            let mut row = Probe::failed(ProbeStep::Proxy, detail.clone(), 0);
            row.advice = Some("代理配置本身不合法，先改这里".to_owned());
            row.advice_code = Some(ProbeAdviceCode::ProxyInvalid);
            (row, false)
        }
    }
}

/// Go: `diagnose.go:72-77`.
fn dns_failure_row(host: &str, failure: &ProbeFailure, duration_ms: i64) -> Probe {
    let detail = failure.detail();
    let mut row = Probe::failed(
        ProbeStep::Dns,
        format!("解析不了 {host}：{detail}"),
        duration_ms,
    );
    row.advice = Some("域名解析就失败了，通常是 DNS 或者根本没有网".to_owned());
    row.code = Some(ProbeCode::DnsFailed);
    row.advice_code = Some(ProbeAdviceCode::DnsAdvice);
    row.params = Some(BTreeMap::from([
        ("host".to_owned(), ProbeParam::Text(host.to_owned())),
        ("error".to_owned(), ProbeParam::Text(detail.to_owned())),
    ]));
    row
}

/// Go: `diagnose.go:84-93`.
fn connect_failure_row(
    host: &str,
    port: u16,
    proxied: bool,
    failure: &ProbeFailure,
    duration_ms: i64,
) -> Probe {
    let detail = failure.detail();
    let mut row = Probe::failed(
        ProbeStep::Connect,
        format!("连不上 {host}:{port}：{detail}"),
        duration_ms,
    );
    row.code = Some(ProbeCode::ConnectFailed);
    let (advice, advice_code) = if proxied {
        (
            "解析得到地址但连不上代理，检查代理是不是没开、端口对不对",
            ProbeAdviceCode::ConnectProxyDown,
        )
    } else {
        (
            "解析得到地址但连不上，可能被防火墙挡了，或者需要走代理",
            ProbeAdviceCode::ConnectBlocked,
        )
    };
    row.advice = Some(advice.to_owned());
    row.advice_code = Some(advice_code);
    row.params = Some(connect_params(host, port, Some(detail)));
    row
}

fn connect_params(host: &str, port: u16, error: Option<&str>) -> BTreeMap<String, ProbeParam> {
    let mut params = BTreeMap::from([
        ("host".to_owned(), ProbeParam::Text(host.to_owned())),
        ("port".to_owned(), ProbeParam::Text(port.to_string())),
    ]);
    if let Some(error) = error {
        params.insert("error".to_owned(), ProbeParam::Text(error.to_owned()));
    }
    params
}

/// Go: `diagnose.go:127-128`.
fn tls_ok_row(status: u16, duration_ms: i64) -> Probe {
    let mut row = Probe::reached(
        ProbeStep::Tls,
        format!("握手成功 · HTTP {status}"),
        duration_ms,
    );
    row.code = Some(ProbeCode::TlsOk);
    row.params = Some(BTreeMap::from([(
        "status".to_owned(),
        ProbeParam::Number(i64::from(status)),
    )]));
    row
}

/// Go: `diagnose.go:110-124`. A row with no `code` is faithful, not a gap: Go
/// sets none here, so the shell falls back to `detail`.
fn tls_failure_row(failure: &ProbeFailure, duration_ms: i64) -> Probe {
    let mut row = Probe::failed(ProbeStep::Tls, failure.detail().to_owned(), duration_ms);
    if let Some((text, code)) = tls_advice(failure) {
        row.advice = Some(text.to_owned());
        row.advice_code = Some(code);
    }
    row
}

/// Go: the certificate and record-header switch at `diagnose.go:118-123`. A
/// corporate decryption proxy is the common cause and reads as "the network is
/// broken" unless it is named; it is a certificate problem, not a block.
fn tls_advice(failure: &ProbeFailure) -> Option<(&'static str, ProbeAdviceCode)> {
    match failure {
        ProbeFailure::Untrusted { .. } => Some((
            "证书不被信任 —— 公司网络里的解密代理常有这种情况，需要把它的根证书装进系统信任",
            ProbeAdviceCode::TlsUntrusted,
        )),
        ProbeFailure::NotHttps { .. } => Some((
            "对面不像是一个 HTTPS 端点，检查地址或者代理协议是不是填错了",
            ProbeAdviceCode::TlsNotHttps,
        )),
        _ => None,
    }
}

/// Go: `clip` at `diagnose.go:184` — the row lists two addresses and counts the
/// rest, so a dual-stack endpoint does not push the line off the pane.
fn clip(values: &[IpAddr], n: usize) -> Vec<String> {
    let mut shown: Vec<String> = values.iter().take(n).map(|ip| ip.to_string()).collect();
    if values.len() > n {
        shown.push(format!("+{}", values.len() - n));
    }
    shown
}

/// The real seam: the resolver, the shared dialer and trust set, and one HEAD
/// written on the dialer's own stream so the status is read where the handshake
/// ended rather than through a second client.
pub struct SystemPath;

impl ProbePath for SystemPath {
    async fn resolve(
        &self,
        host: &str,
        port: u16,
        deadline: Duration,
    ) -> Result<Vec<IpAddr>, ProbeFailure> {
        let dialed = tokio::time::timeout(deadline, tokio::net::lookup_host((host, port))).await;
        match dialed {
            Err(_) => Err(ProbeFailure::Deadline {
                detail: format!("resolver exceeded {deadline:?}"),
            }),
            Ok(Err(err)) => Err(classify(&err, false)),
            Ok(Ok(addresses)) => {
                let mut seen: Vec<IpAddr> = Vec::new();
                for addr in addresses {
                    if !seen.contains(&addr.ip()) {
                        seen.push(addr.ip());
                    }
                }
                if seen.is_empty() {
                    return Err(ProbeFailure::Resolve {
                        detail: "no addresses".to_owned(),
                    });
                }
                Ok(seen)
            }
        }
    }

    async fn connect(&self, host: &str, port: u16, deadline: Duration) -> Result<(), ProbeFailure> {
        match tokio::time::timeout(deadline, connect_tcp(host, port)).await {
            Err(_) => Err(ProbeFailure::Deadline {
                detail: format!("dial exceeded {deadline:?}"),
            }),
            Ok(Err(err)) => Err(classify(&err, false)),
            Ok(Ok(_)) => Ok(()),
        }
    }

    async fn head(
        &self,
        target: &Target,
        proxy: Option<&Endpoint>,
        deadline: Duration,
    ) -> Result<u16, ProbeFailure> {
        let work = head_once(target.clone(), proxy.cloned());
        match tokio::time::timeout(deadline, work).await {
            Err(_) => Err(ProbeFailure::Deadline {
                detail: format!("handshake exceeded {deadline:?}"),
            }),
            Ok(Ok(status)) => Ok(status),
            Ok(Err(failure)) => Err(failure),
        }
    }
}

/// Dials the endpoint through the shared [`Dialer`] — which is the proxy policy,
/// the https-proxy tunnel and the trust set in one — and asks it one HEAD.
async fn head_once(target: Target, proxy: Option<Endpoint>) -> Result<u16, ProbeFailure> {
    let proxied = proxy.is_some();
    let dialer = match Dialer::new(&["http/1.1"], proxy) {
        Ok(dialer) => dialer,
        Err(detail) => {
            return Err(ProbeFailure::TrustUnavailable { detail });
        }
    };
    let dialed = match dialer
        .connect(&target.host, target.port, target.is_https())
        .await
    {
        Ok(dialed) => dialed,
        Err(err) => return Err(classify(&err, proxied)),
    };
    let mut stream: BoxedIo = dialed.io;
    let target_authority = crate::proxy::authority(&target.host, target.port);
    let head = format!("HEAD / HTTP/1.1\r\nHost: {target_authority}\r\nConnection: close\r\n\r\n");
    if let Err(err) = stream.write_all(head.as_bytes()).await {
        return Err(classify(&err, proxied));
    }
    if let Err(err) = stream.flush().await {
        return Err(classify(&err, proxied));
    }
    let response = match read_head(&mut stream, 8 * 1024).await {
        Ok(response) => response,
        Err(err) => return Err(classify(&err, proxied)),
    };
    status_of(&response)
}

/// Names why a socket-level attempt failed from its type, never its text. A
/// refusal met through a bound proxy is the proxy's failure to name, because the
/// dial never reached the endpoint to ask it anything.
fn classify(err: &io::Error, through_proxy: bool) -> ProbeFailure {
    let detail = err.to_string();
    if let Some(tls) = err
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<rustls::Error>())
    {
        return classify_tls(tls, detail);
    }
    match err.kind() {
        io::ErrorKind::ConnectionRefused | io::ErrorKind::PermissionDenied if !through_proxy => {
            ProbeFailure::Refused { detail }
        }
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock if !through_proxy => {
            ProbeFailure::Deadline { detail }
        }
        io::ErrorKind::NotFound | io::ErrorKind::AddrNotAvailable if !through_proxy => {
            ProbeFailure::Resolve { detail }
        }
        _ if through_proxy => ProbeFailure::Unnamed { detail },
        _ => ProbeFailure::Unnamed { detail },
    }
}

/// Go: the `x509` switch. An untrusted chain and a name mismatch are the same
/// next action, while bytes that are not a TLS record mean the address is not
/// HTTPS at all.
fn classify_tls(err: &rustls::Error, detail: String) -> ProbeFailure {
    match err {
        rustls::Error::InvalidCertificate(_) => ProbeFailure::Untrusted { detail },
        // Go: `tls.RecordHeaderError` — the first bytes back were not a TLS
        // record header, which is what a plain-HTTP listener answers with.
        rustls::Error::InvalidMessage(
            rustls::InvalidMessage::InvalidContentType
            | rustls::InvalidMessage::UnknownProtocolVersion,
        )
        | rustls::Error::InappropriateMessage { .. } => ProbeFailure::NotHttps { detail },
        _ => ProbeFailure::Unnamed { detail },
    }
}
