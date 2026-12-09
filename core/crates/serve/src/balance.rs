//! `GET /balance`: the active provider's wallet (Go `serve/balance.go` +
//! `internal/model/billing`).
//!
//! The wallet is optional and strictly off the status poll's clock: 204 means
//! the provider declares no wallet, never a failure. A declared shape is
//! required on a relay host — the key is not sent to a host nothing vouches
//! for — and the reader names which failure happened (`wallet.unauthorized`,
//! `wallet.unreadable`, `wallet.format_not_declared`, `wallet.unreachable`).
//!
//! Amounts stay strings: they are the provider's own rendering, and combining
//! two currencies would mean inventing an exchange rate.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use http_body::Frame;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use serde::Serialize;

use reasonix_contract::provider::url_host;
use reasonix_session::turns::TurnController;

use crate::refuse::{self, Reason};

const FRESH_FOR: Duration = Duration::from_secs(30);
const STANDS_IN: Duration = Duration::from_secs(300);
const FETCH_TIMEOUT: Duration = Duration::from_secs(12);

/// The per-runtime wallet route (Go `routes.go`'s `GET /balance`).
pub(crate) fn balance_routes(ctrl: Option<Arc<TurnController>>) -> Router {
    Router::new()
        .route("/balance", get(runtime_balance).fallback(wrong_method))
        .with_state(ctrl)
}

async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

async fn runtime_balance(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    let Some(ctrl) = ctrl else {
        return refuse::http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "runtime state is not part of this build",
        );
    };
    let Some(wallet) = ctrl.wallet() else {
        // No declared wallet is an absence, not a failure.
        return StatusCode::NO_CONTENT.into_response();
    };
    if wallet.format.trim().is_empty() {
        return refuse::refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                "wallet.format_not_declared",
                "wallet format not declared for this endpoint",
            ),
        );
    }
    let cache = shared_cache(&wallet.url, &wallet.format, &wallet.api_key);
    let reading = cache.read(&wallet.api_key).await;
    match reading.balance {
        Some(balance) => {
            let display = display_for(&balance, &wallet.display_currency);
            crate::router::write_json(&WalletBody {
                display,
                available: balance.available,
                stale: reading
                    .got
                    .map(|at| at.elapsed() > FRESH_FOR)
                    .unwrap_or(false),
                fetched_at: reading.at_rfc3339,
                lines: balance.lines.iter().map(line_of).collect(),
            })
        }
        None => {
            let code = match reading.failure {
                Some(WalletFailure::Unauthorized) => "wallet.unauthorized",
                Some(WalletFailure::Unreadable) => "wallet.unreadable",
                Some(WalletFailure::FormatNotDeclared) => "wallet.format_not_declared",
                _ => "wallet.unreachable",
            };
            let status = if code == "wallet.format_not_declared" {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_GATEWAY
            };
            refuse::refuse_response(
                status,
                &Reason::new(code, reading.message.unwrap_or_default()),
            )
        }
    }
}

/// One wallet as a frontend lays it out (Go `walletBody`).
#[derive(Debug, Serialize)]
struct WalletBody {
    display: String,
    available: bool,
    stale: bool,
    #[serde(rename = "fetchedAt")]
    fetched_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    lines: Vec<WalletLine>,
}

/// One currency, already rendered (Go `walletLine`). Two currencies are two
/// lines, never a sum.
#[derive(Debug, Serialize)]
struct WalletLine {
    currency: String,
    total: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    granted: String,
}

fn line_of(line: &reasonix_session::wallet::WalletLine) -> WalletLine {
    WalletLine {
        currency: line.currency.clone(),
        total: format!("{}{}", symbol(&line.currency), line.total.trim()),
        granted: if positive(&line.granted) {
            format!("{}{}", symbol(&line.currency), line.granted.trim())
        } else {
            String::new()
        },
    }
}

fn symbol(currency: &str) -> String {
    match currency.trim().to_ascii_uppercase().as_str() {
        "CNY" | "RMB" => "¥".to_owned(),
        "USD" => "$".to_owned(),
        "" => String::new(),
        other => format!("{other} "),
    }
}

fn normalize_currency(currency: &str) -> String {
    match currency.trim().to_ascii_uppercase().as_str() {
        "CNY" | "RMB" | "CNH" | "¥" | "￥" => "CNY".to_owned(),
        "USD" | "$" | "US$" => "USD".to_owned(),
        _ => String::new(),
    }
}

fn positive(amount: &str) -> bool {
    amount.trim().parse::<f64>().is_ok_and(|v| v > 0.0)
}

/// Go `Balance.DisplayForCurrency`: the requested currency when the wallet has
/// it, else the legacy CNY-first pick, prefixed with its real ISO code when it
/// is not what was asked for. No implicit exchange rate, ever.
fn display_for(balance: &reasonix_session::wallet::WalletReading, requested: &str) -> String {
    let Some(first) = balance.lines.first() else {
        return String::new();
    };
    let preferred = normalize_currency(requested);
    if !preferred.is_empty()
        && let Some(line) = balance
            .lines
            .iter()
            .find(|line| normalize_currency(&line.currency) == preferred)
    {
        return format!("{}{}", symbol(&line.currency), line.total.trim());
    }
    let pick = balance
        .lines
        .iter()
        .find(|line| normalize_currency(&line.currency) == "CNY")
        .unwrap_or(first);
    let display = format!("{}{}", symbol(&pick.currency), pick.total.trim());
    let mut actual = pick.currency.trim().to_ascii_uppercase();
    let normalized = normalize_currency(&actual);
    if !normalized.is_empty() {
        actual = normalized;
    }
    if !preferred.is_empty() && !actual.is_empty() && actual != preferred {
        return format!("{actual} {display}");
    }
    display
}

// ---- the wallet cache (Go `billing.Cache` + `Store`) ----

struct Cache {
    url: String,
    format: String,
    state: Mutex<CacheState>,
    inflight: Mutex<Option<Instant>>,
}

#[derive(Default)]
struct CacheState {
    tried: Option<Instant>,
    got: Option<Instant>,
    at_rfc3339: String,
    balance: Option<reasonix_session::wallet::WalletReading>,
    failure: Option<WalletFailure>,
    message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WalletFailure {
    Unauthorized,
    Unreachable,
    Unreadable,
    FormatNotDeclared,
}

struct Reading {
    balance: Option<reasonix_session::wallet::WalletReading>,
    got: Option<Instant>,
    at_rfc3339: String,
    failure: Option<WalletFailure>,
    message: Option<String>,
}

fn shared_cache(url: &str, format: &str, key: &str) -> Arc<Cache> {
    static STORE: OnceLock<Mutex<HashMap<String, Arc<Cache>>>> = OnceLock::new();
    let store = STORE.get_or_init(|| Mutex::new(HashMap::new()));
    let id = format!("{}{}{}{}{}", url, '\0', format, '\0', key);
    let mut store = store.lock().expect("wallet store lock");
    store
        .entry(id)
        .or_insert_with(|| {
            Arc::new(Cache {
                url: url.to_owned(),
                format: format.to_owned(),
                state: Mutex::new(CacheState::default()),
                inflight: Mutex::new(None),
            })
        })
        .clone()
}

impl Cache {
    async fn read(&self, key: &str) -> Reading {
        {
            let state = self.state.lock().expect("wallet lock");
            if let Some(tried) = state.tried
                && tried.elapsed() < FRESH_FOR
            {
                return answer(&state);
            }
        }
        // Exactly one caller refreshes; the others wait for its answer.
        loop {
            let waited = {
                let mut inflight = self.inflight.lock().expect("inflight lock");
                if inflight.is_some() {
                    true
                } else {
                    *inflight = Some(Instant::now());
                    false
                }
            };
            if waited {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let outcome = tokio::time::timeout(FETCH_TIMEOUT, fetch(&self.url, &self.format, key))
                .await
                .unwrap_or_else(|_| {
                    Err((
                        WalletFailure::Unreachable,
                        "wallet endpoint timed out".to_owned(),
                    ))
                });
            let mut state = self.state.lock().expect("wallet lock");
            state.tried = Some(Instant::now());
            match outcome {
                Ok(balance) => {
                    state.at_rfc3339 = rfc3339_now();
                    state.got = Some(Instant::now());
                    state.balance = Some(balance);
                    state.failure = None;
                    state.message = None;
                }
                Err((failure, message)) => {
                    state.failure = Some(failure);
                    state.message = Some(message);
                }
            }
            *self.inflight.lock().expect("inflight lock") = None;
            return answer(&state);
        }
    }
}

fn answer(state: &CacheState) -> Reading {
    if let (Some(balance), Some(got)) = (&state.balance, state.got)
        && got.elapsed() <= STANDS_IN
    {
        return Reading {
            balance: Some(balance.clone()),
            got: Some(got),
            at_rfc3339: state.at_rfc3339.clone(),
            failure: None,
            message: None,
        };
    }
    Reading {
        balance: None,
        got: None,
        at_rfc3339: String::new(),
        failure: Some(state.failure.unwrap_or(WalletFailure::Unreachable)),
        message: Some(
            state
                .message
                .clone()
                .unwrap_or_else(|| "wallet endpoint unreachable".to_owned()),
        ),
    }
}

fn rfc3339_now() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    chrono::DateTime::from_timestamp(secs, now.subsec_nanos())
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

// ---- the transport and decoders ----

async fn fetch(
    url: &str,
    format: &str,
    key: &str,
) -> Result<reasonix_session::wallet::WalletReading, (WalletFailure, String)> {
    let uri: Uri = url
        .parse()
        .map_err(|_| (WalletFailure::Unreachable, "invalid wallet URL".to_owned()))?;
    let scheme = uri.scheme_str().unwrap_or("https");
    let host = uri
        .host()
        .ok_or_else(|| {
            (
                WalletFailure::Unreachable,
                "wallet URL has no host".to_owned(),
            )
        })?
        .to_owned();
    let port = uri
        .port_u16()
        .unwrap_or(if scheme == "https" { 443 } else { 80 });
    let authority = format!("{host}:{port}");
    let mut request = hyper::Request::builder()
        .method(hyper::Method::GET)
        .uri(uri.path_and_query().map(|p| p.as_str()).unwrap_or("/"))
        .header(hyper::header::HOST, &authority)
        .header(hyper::header::ACCEPT, "application/json");
    if !key.is_empty() {
        request = request.header(hyper::header::AUTHORIZATION, format!("Bearer {key}"));
    }
    let request = request
        .body(EmptyBody)
        .map_err(|err| (WalletFailure::Unreachable, err.to_string()))?;

    let tcp = tokio::net::TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|err| (WalletFailure::Unreachable, err.to_string()))?;
    let conn = if scheme == "https" {
        let (tls, server_name) = tls_config(&host)?;
        let stream = tokio_rustls::TlsConnector::from(tls)
            .connect(server_name, tcp)
            .await
            .map_err(|err| (WalletFailure::Unreachable, err.to_string()))?;
        Connection::Tls(Box::new(stream))
    } else {
        Connection::Plain(tcp)
    };
    let (mut sender, connection) = http1::handshake(TokioIo::new(conn))
        .await
        .map_err(|err| (WalletFailure::Unreachable, err.to_string()))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let response = sender
        .send_request(request)
        .await
        .map_err(|err| (WalletFailure::Unreachable, err.to_string()))?;
    let status = response.status();
    let body = hyper_body_bytes(response.into_body()).await;
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err((
            WalletFailure::Unauthorized,
            format!("wallet credential rejected: status {}", status.as_u16()),
        ));
    }
    if !status.is_success() {
        return Err((
            WalletFailure::Unreachable,
            format!(
                "wallet endpoint answered {}: {}",
                status.as_u16(),
                String::from_utf8_lossy(&body).trim()
            ),
        ));
    }
    decode(url, format, &body)
}

async fn hyper_body_bytes<B>(mut body: B) -> Vec<u8>
where
    B: http_body::Body<Data = Bytes> + Unpin + Send,
{
    let mut out = Vec::new();
    while let Some(frame) =
        std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx)).await
    {
        let Ok(frame) = frame else {
            break;
        };
        if let Some(data) = frame.data_ref() {
            out.extend_from_slice(data);
        }
    }
    out
}

fn tls_config(
    host: &str,
) -> Result<
    (
        Arc<rustls::ClientConfig>,
        rustls::pki_types::ServerName<'static>,
    ),
    (WalletFailure, String),
> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|err| (WalletFailure::Unreachable, err.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server_name = rustls::pki_types::ServerName::try_from(host.to_owned())
        .map_err(|err| (WalletFailure::Unreachable, err.to_string()))?;
    Ok((Arc::new(config), server_name))
}

enum Connection {
    Plain(tokio::net::TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>),
}

impl tokio::io::AsyncRead for Connection {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            Connection::Plain(s) => std::pin::Pin::new(s).poll_read(cx, buf),
            Connection::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl tokio::io::AsyncWrite for Connection {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Connection::Plain(s) => std::pin::Pin::new(s).poll_write(cx, buf),
            Connection::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            Connection::Plain(s) => std::pin::Pin::new(s).poll_flush(cx),
            Connection::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            Connection::Plain(s) => std::pin::Pin::new(s).poll_shutdown(cx),
            Connection::Tls(s) => std::pin::Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

struct EmptyBody;

impl http_body::Body for EmptyBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        std::task::Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        true
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(0)
    }
}

fn decode(
    url: &str,
    format: &str,
    body: &[u8],
) -> Result<reasonix_session::wallet::WalletReading, (WalletFailure, String)> {
    match format {
        "deepseek" => decode_deepseek(body),
        "moonshot" => decode_moonshot(url, body),
        "openrouter" => decode_openrouter(body),
        _ => Err((
            WalletFailure::FormatNotDeclared,
            "wallet format not declared for this endpoint".to_owned(),
        )),
    }
}

fn decode_deepseek(
    body: &[u8],
) -> Result<reasonix_session::wallet::WalletReading, (WalletFailure, String)> {
    #[derive(serde::Deserialize)]
    struct Response {
        #[serde(default)]
        is_available: bool,
        #[serde(default)]
        balance_infos: Vec<Info>,
    }
    #[derive(serde::Deserialize)]
    struct Info {
        #[serde(default)]
        currency: String,
        #[serde(default)]
        total_balance: String,
        #[serde(default)]
        granted_balance: String,
    }
    let response: Response =
        serde_json::from_slice(body).map_err(|err| (WalletFailure::Unreadable, err.to_string()))?;
    if response.balance_infos.is_empty() {
        return Err((
            WalletFailure::Unreadable,
            "wallet response carried no balance".to_owned(),
        ));
    }
    Ok(reasonix_session::wallet::WalletReading {
        available: response.is_available,
        lines: response
            .balance_infos
            .into_iter()
            .map(|info| reasonix_session::wallet::WalletLine {
                currency: info.currency,
                total: info.total_balance,
                granted: info.granted_balance,
            })
            .collect(),
    })
}

fn decode_moonshot(
    url: &str,
    body: &[u8],
) -> Result<reasonix_session::wallet::WalletReading, (WalletFailure, String)> {
    #[derive(serde::Deserialize)]
    struct Response {
        #[serde(default)]
        code: i64,
        data: Option<Data>,
    }
    #[derive(serde::Deserialize)]
    struct Data {
        #[serde(default)]
        available_balance: f64,
        #[serde(default)]
        voucher_balance: f64,
    }
    let response: Response =
        serde_json::from_slice(body).map_err(|err| (WalletFailure::Unreadable, err.to_string()))?;
    if response.code != 0 {
        return Err((
            WalletFailure::Unreadable,
            format!("wallet response code {}", response.code),
        ));
    }
    let Some(data) = response.data else {
        return Err((
            WalletFailure::Unreadable,
            "wallet response carried no data".to_owned(),
        ));
    };
    let host = url_host(url).unwrap_or_default();
    let currency = if host.ends_with(".ai") { "USD" } else { "CNY" };
    Ok(reasonix_session::wallet::WalletReading {
        available: data.available_balance > 0.0,
        lines: vec![reasonix_session::wallet::WalletLine {
            currency: currency.to_owned(),
            total: format!("{:.2}", data.available_balance),
            granted: format!("{:.2}", data.voucher_balance),
        }],
    })
}

fn decode_openrouter(
    body: &[u8],
) -> Result<reasonix_session::wallet::WalletReading, (WalletFailure, String)> {
    #[derive(serde::Deserialize)]
    struct Response {
        data: Option<Data>,
    }
    #[derive(serde::Deserialize)]
    struct Data {
        total_credits: Option<f64>,
        total_usage: Option<f64>,
    }
    let response: Response =
        serde_json::from_slice(body).map_err(|err| (WalletFailure::Unreadable, err.to_string()))?;
    let Some(data) = response.data else {
        return Err((
            WalletFailure::Unreadable,
            "wallet response carried no data".to_owned(),
        ));
    };
    let (Some(credits), Some(usage)) = (data.total_credits, data.total_usage) else {
        return Err((
            WalletFailure::Unreadable,
            "wallet response was missing totals".to_owned(),
        ));
    };
    let remaining = credits - usage;
    Ok(reasonix_session::wallet::WalletReading {
        available: remaining > 0.0,
        lines: vec![reasonix_session::wallet::WalletLine {
            currency: "USD".to_owned(),
            total: format!("{remaining:.2}"),
            granted: String::new(),
        }],
    })
}

#[cfg(test)]
#[path = "balance_tests.rs"]
mod tests;
