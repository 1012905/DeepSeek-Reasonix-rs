use super::*;
use axum::body::Body;
use axum::http::Method;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::turns::{TurnController, TurnControllerParts};
use tower::ServiceExt as _;

struct BlackHole;

impl Sink for BlackHole {
    fn emit(&self, _e: Event) {}

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

fn controller(root: &str) -> Arc<TurnController> {
    TurnController::new(TurnControllerParts {
        config: AgentConfig::default(),
        provider: std::sync::Arc::new(
            build_client(&ClientConfig::new("t", "http://127.0.0.1:1", "m"))
                .expect("client builds"),
        ),
        registry: std::sync::Arc::new(reasonix_tools::Registry::new()),
        sink: std::sync::Arc::new(BlackHole),
        workspace_root: root.to_owned(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: reasonix_agent::approval::Policy::default(),
        memory: None,
    })
}

async fn send(app: Router, path: &str) -> Response {
    app.oneshot(
        axum::extract::Request::builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .expect("router call")
}

async fn json_body(response: Response) -> (StatusCode, serde_json::Value) {
    let status = response.status();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (
        status,
        serde_json::from_slice(&raw).unwrap_or(serde_json::Value::Null),
    )
}

fn wallet(url: String, format: &str) -> reasonix_session::hub::RuntimeWallet {
    reasonix_session::hub::RuntimeWallet {
        url,
        format: format.to_owned(),
        api_key: "k".to_owned(),
        display_currency: "CNY".to_owned(),
    }
}

async fn wallet_server(body: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        let mut buf = vec![0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = sock.write_all(response.as_bytes()).await;
        let _ = sock.shutdown().await;
    });
    format!("http://{addr}/user/balance")
}

/// No declared `balance_url` is an absence, not a failure: 204 with no body.
#[tokio::test]
async fn a_provider_without_a_wallet_answers_204() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy());
    let response = send(balance_routes(Some(ctrl)), "/balance").await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

/// A relay's balance URL with no declared shape is not queried: the key never
/// goes to a host nothing vouches for (409 `wallet.format_not_declared`).
#[tokio::test]
async fn a_declared_wallet_without_a_shape_is_refused_before_any_request() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy());
    ctrl.set_wallet(wallet("http://127.0.0.1:1/user/balance".to_owned(), ""));
    let (status, json) = json_body(send(balance_routes(Some(ctrl)), "/balance").await).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["code"], "wallet.format_not_declared");
}

/// DeepSeek's `GET /user/balance` shape renders through the read model: the
/// requested currency is picked, amounts keep the provider's own strings, and
/// an unexpired promotional credit is named.
#[tokio::test]
async fn a_deepseek_wallet_is_read_and_rendered() {
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy());
    let url = wallet_server(
        r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"12.34","granted_balance":"2.00","topped_up_balance":"10.34"}]}"#,
    )
    .await;
    ctrl.set_wallet(wallet(url, "deepseek"));
    let (status, json) = json_body(send(balance_routes(Some(ctrl)), "/balance").await).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["display"], "¥12.34");
    assert_eq!(json["available"], true);
    assert_eq!(json["stale"], false);
    assert!(json["fetchedAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(json["lines"][0]["currency"], "CNY");
    assert_eq!(json["lines"][0]["total"], "¥12.34");
    assert_eq!(json["lines"][0]["granted"], "¥2.00");
}

/// A rejected credential is the user's to fix and names itself; a response
/// nobody's shape decodes to is `wallet.unreadable`, never a zero balance.
#[tokio::test]
async fn wallet_failures_keep_their_identities() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        let mut buf = vec![0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let body = "not json";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(response.as_bytes()).await;
    });
    let tmp = crate::test_support::tempdir();
    let ctrl = controller(&tmp.path().to_string_lossy());
    ctrl.set_wallet(wallet(format!("http://{addr}/user/balance"), "deepseek"));
    let (status, json) = json_body(send(balance_routes(Some(ctrl)), "/balance").await).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(json["code"], "wallet.unreadable");
}

fn reading(lines: &[(&str, &str)]) -> reasonix_session::wallet::WalletReading {
    reasonix_session::wallet::WalletReading {
        available: true,
        lines: lines
            .iter()
            .map(|(currency, total)| reasonix_session::wallet::WalletLine {
                currency: (*currency).to_owned(),
                total: (*total).to_owned(),
                granted: String::new(),
            })
            .collect(),
    }
}

/// DeepSeek's response keeps every currency as its own line and the provider's
/// own amount strings: the decoder combines nothing.
#[test]
fn decode_deepseek_keeps_every_currency_and_the_providers_own_amounts() {
    let decoded = decode_deepseek(
        br#"{"is_available":true,"balance_infos":[
            {"currency":"CNY","total_balance":"12.34","granted_balance":"2.00"},
            {"currency":"USD","total_balance":"1.50","granted_balance":"0"}
        ]}"#,
    )
    .expect("deepseek shape decodes");
    assert!(decoded.available);
    assert_eq!(decoded.lines.len(), 2);
    assert_eq!(decoded.lines[0].currency, "CNY");
    assert_eq!(decoded.lines[0].total, "12.34");
    assert_eq!(decoded.lines[0].granted, "2.00");
    assert_eq!(decoded.lines[1].currency, "USD");
    assert_eq!(decoded.lines[1].total, "1.50");
}

/// A DeepSeek answer with no balance, or bytes that are not the shape, is
/// `wallet.unreadable` — never a zero balance.
#[test]
fn decode_deepseek_refuses_a_body_without_a_balance() {
    assert!(matches!(
        decode_deepseek(br#"{"is_available":true,"balance_infos":[]}"#),
        Err((WalletFailure::Unreadable, _))
    ));
    assert!(matches!(
        decode_deepseek(b"not json"),
        Err((WalletFailure::Unreadable, _))
    ));
}

/// Moonshot quotes the balance in the currency of the host that answered:
/// `api.moonshot.ai` in USD, `api.moonshot.cn` in CNY. The two decimals are the
/// provider's; a non-zero `code` or a missing `data` is unreadable.
#[test]
fn decode_moonshot_prices_the_balance_in_the_hosts_currency() {
    let body = br#"{"code":0,"data":{"available_balance":10.5,"voucher_balance":2}}"#;
    let usd = decode_moonshot("https://api.moonshot.ai/v1/user/balance", body)
        .expect("moonshot ai decodes");
    assert!(usd.available);
    assert_eq!(usd.lines[0].currency, "USD");
    assert_eq!(usd.lines[0].total, "10.50");
    assert_eq!(usd.lines[0].granted, "2.00");

    let cny = decode_moonshot("https://api.moonshot.cn/v1/user/balance", body)
        .expect("moonshot cn decodes");
    assert_eq!(cny.lines[0].currency, "CNY");

    assert!(matches!(
        decode_moonshot(
            "https://api.moonshot.cn/v1/user/balance",
            br#"{"code":401,"data":null}"#
        ),
        Err((WalletFailure::Unreadable, _))
    ));
    assert!(matches!(
        decode_moonshot("https://api.moonshot.cn/v1/user/balance", br#"{"code":0}"#),
        Err((WalletFailure::Unreadable, _))
    ));
}

/// OpenRouter reports lifetime credits and usage; what is left is the difference
/// in USD. A missing total is unreadable rather than a guess.
#[test]
fn decode_openrouter_subtracts_usage_from_credits() {
    let decoded = decode_openrouter(br#"{"data":{"total_credits":10.5,"total_usage":2.25}}"#)
        .expect("openrouter shape decodes");
    assert!(decoded.available);
    assert_eq!(decoded.lines[0].currency, "USD");
    assert_eq!(decoded.lines[0].total, "8.25");

    assert!(matches!(
        decode_openrouter(br#"{"data":{"total_credits":10.5}}"#),
        Err((WalletFailure::Unreadable, _))
    ));
    assert!(matches!(
        decode_openrouter(br#"{"data":null}"#),
        Err((WalletFailure::Unreadable, _))
    ));
}

/// An undeclared format is its own failure (`wallet.format_not_declared`), not
/// a decode failure: the endpoint is known, its shape is not.
#[test]
fn decode_refuses_a_format_it_was_not_given() {
    assert!(matches!(
        decode("http://127.0.0.1:1/user/balance", "", b"{}"),
        Err((WalletFailure::FormatNotDeclared, _))
    ));
    assert!(matches!(
        decode("http://127.0.0.1:1/user/balance", "unknown", b"{}"),
        Err((WalletFailure::FormatNotDeclared, _))
    ));
}

/// The requested currency wins when the wallet carries it, whatever position
/// it holds; the ISO alias `RMB` still finds the CNY line.
#[test]
fn display_for_honours_the_requested_currency() {
    let both = reading(&[("USD", "1.50"), ("CNY", "12.34")]);
    assert_eq!(display_for(&both, "usd"), "$1.50");
    assert_eq!(display_for(&both, "CNY"), "¥12.34");
    assert_eq!(display_for(&both, "RMB"), "¥12.34");
}

/// With no requested currency the legacy CNY-first pick applies, even when CNY
/// is not the first line.
#[test]
fn display_for_falls_back_to_cny_first() {
    let both = reading(&[("USD", "1.50"), ("CNY", "12.34")]);
    assert_eq!(display_for(&both, ""), "¥12.34");
}

/// A wallet that cannot honour the request is prefixed with the currency it
/// actually holds: no implicit exchange rate, no silent mislabel.
#[test]
fn display_for_prefixes_a_currency_it_could_not_honour() {
    let usd_only = reading(&[("USD", "10.00")]);
    assert_eq!(display_for(&usd_only, "CNY"), "USD $10.00");
}

/// No line is an empty display, not a fabricated zero.
#[test]
fn display_for_an_empty_wallet_is_empty() {
    assert_eq!(display_for(&reading(&[]), "CNY"), "");
}
