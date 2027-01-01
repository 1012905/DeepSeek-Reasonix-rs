//! The production OAuth peers: a real HTTP client, the loopback callback
//! listener, and the system-browser opener. `flow.rs`'s `authorize` runs
//! unchanged over them; the scripted peers stay behind `cfg(test)`.
//!
//! Parity target: `internal/ext/plugin/oauth.go` `AuthorizeHTTPMCP` (bind the
//! listener before dynamic client registration, answer the browser in the
//! callback handler) and `internal/frontend/serve/mcp_signin.go`
//! `openAuthorizationPage` (per-OS opener program).

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use bytes::Bytes;
use hyper::Method;
use hyper::header::{ACCEPT, CONTENT_TYPE};
use hyper::{Request, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;

use super::flow::{
    AuthorizationOutcome, AuthorizationRequest, BrowserOpener, CallbackSource, OAuthError,
    OAuthHttp, authorize, parse_query, validate_authorization,
};
use super::helpers::{CallbackExpectation, IssuerMismatchError, SignInConsentGate, issuer_matches};
use crate::mcp::http::{MAX_HTTP_BODY, drain_body};
use crate::mcp::http_connector::{Connector, OnceBody};
use crate::redact::redact_credentials;

/// How long the loopback listener waits for the browser's callback (Go
/// `mcpSignInBound`).
pub const CALLBACK_WINDOW: Duration = Duration::from_secs(5 * 60);

/// The path the redirect URI carries; the listener refuses every other path.
const CALLBACK_PATH: &str = "/oauth/callback";

/// The success page the browser is left on (Go `oauthCallbackHandler`).
const AUTHORIZED_PAGE: &str = "<!doctype html><title>Reasonix MCP authorized</title><p>Authorization completed. You can close this window and return to Reasonix.</p>";

/// The failure page (Go answers the same text with a 400).
const CALLBACK_FAILED_PAGE: &str =
    "Reasonix could not complete MCP authorization. You can close this window.";

/// How long one callback connection may take to deliver its request head (Go
/// `ReadHeaderTimeout`).
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// One-shot HTTP client for the flow's JSON and form requests, over the same
/// rustls connector the MCP transport uses (rustls only, no native TLS).
pub struct ProdHttp {
    client: Client<Connector, OnceBody>,
    runtime: tokio::runtime::Runtime,
}

impl ProdHttp {
    /// Builds the TLS config and the runtime each request blocks on.
    pub fn new() -> Result<Self, OAuthError> {
        let connector = Connector::new()
            .map_err(|err| OAuthError::Token(redact_credentials(&err.to_string())))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| OAuthError::Token(redact_credentials(&err.to_string())))?;
        // No idle pool: the flow makes a handful of requests to three
        // endpoints, and a stale pooled connection would surface as a failure
        // on the next one.
        let client = Client::builder(TokioExecutor::new())
            .pool_max_idle_per_host(0)
            .build(connector);
        Ok(Self { client, runtime })
    }

    fn exchange(
        &self,
        method: Method,
        url: &str,
        body: Option<(&'static str, Bytes)>,
    ) -> Result<String, String> {
        let uri: Uri = url
            .parse()
            .map_err(|_| format!("unparsable OAuth URL {url:?}"))?;
        let mut builder = Request::builder().method(method).uri(uri);
        builder = builder.header(ACCEPT, "application/json");
        if let Some((content_type, _)) = &body {
            builder = builder.header(CONTENT_TYPE, *content_type);
        }
        let request = builder
            .body(OnceBody::new(body.map(|(_, bytes)| bytes)))
            .map_err(|err| redact_credentials(&err.to_string()))?;
        self.runtime.block_on(async {
            let response = self
                .client
                .request(request)
                .await
                .map_err(|err| redact_credentials(&err.to_string()))?;
            let status = response.status();
            let bytes = drain_body(response.into_body(), MAX_HTTP_BODY)
                .await
                .map_err(|err| redact_credentials(&err.to_string()))?;
            if !status.is_success() {
                return Err(format!("http {status}"));
            }
            String::from_utf8(bytes).map_err(|_| "response body is not UTF-8".to_owned())
        })
    }
}

impl OAuthHttp for ProdHttp {
    fn get_json(&self, url: &str) -> Result<String, String> {
        self.exchange(Method::GET, url, None)
    }

    fn post_json(&self, url: &str, body: &str) -> Result<String, String> {
        self.exchange(
            Method::POST,
            url,
            Some(("application/json", Bytes::from(body.to_owned()))),
        )
    }

    fn post_form(&self, url: &str, form: &str) -> Result<String, String> {
        self.exchange(
            Method::POST,
            url,
            Some((
                "application/x-www-form-urlencoded",
                Bytes::from(form.to_owned()),
            )),
        )
    }
}

/// The machine's browser, through the platform's protocol handler (Go
/// `openAuthorizationPage`); the launcher starts and is not waited on.
pub struct SystemBrowser;

impl BrowserOpener for SystemBrowser {
    fn open(&self, url: &str) -> Result<(), String> {
        reasonix_platform::opendoc::open_url(url).map_err(|err| err.to_string())
    }
}

/// The loopback listener the authorization server redirects to. It binds
/// `127.0.0.1:0` at construction so the redirect URI the flow registers is the
/// address actually bound (Go binds before dynamic client registration).
pub struct LoopbackCallback {
    addr: SocketAddr,
    listener: TcpListener,
    deadline: Instant,
}

impl LoopbackCallback {
    /// Binds the listener with the default callback window.
    pub fn bind() -> Result<Self, OAuthError> {
        Self::bind_with_deadline(Instant::now() + CALLBACK_WINDOW)
    }

    /// [`bind`] with an explicit deadline, so tests wait briefly.
    pub fn bind_with_deadline(deadline: Instant) -> Result<Self, OAuthError> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| {
            OAuthError::Token(redact_credentials(&format!(
                "bind the OAuth callback listener: {err}"
            )))
        })?;
        let addr = listener.local_addr().map_err(|err| {
            OAuthError::Token(redact_credentials(&format!(
                "read the OAuth callback address: {err}"
            )))
        })?;
        Ok(Self {
            addr,
            listener,
            deadline,
        })
    }

    /// Answers one connection: 404 off the callback path, the completion page
    /// for a response the flow's checks accept, and a 400 for one they reject
    /// (Go `oauthCallbackHandler`). `None` when the connection was not a
    /// callback and the listener must keep waiting.
    fn answer(
        &self,
        expect: &CallbackExpectation,
        mut stream: TcpStream,
    ) -> Result<Option<BTreeMap<String, String>>, OAuthError> {
        let _ = stream.set_read_timeout(Some(HEADER_READ_TIMEOUT));
        let Some(head) = read_request_head(&mut stream) else {
            return Ok(None);
        };
        let target = head.split_whitespace().nth(1).unwrap_or_default();
        let path = target.split('?').next().unwrap_or_default();
        if path != CALLBACK_PATH {
            write_page(&mut stream, 404, "not found");
            return Ok(None);
        }
        let query = target.split_once('?').map(|(_, rest)| rest).unwrap_or("");
        let query: BTreeMap<String, String> = parse_query(query).into_iter().collect();
        let accepted = self.validate(&query, expect);
        match &accepted {
            Ok(_) => write_page(&mut stream, 200, AUTHORIZED_PAGE),
            Err(_) => write_page(&mut stream, 400, CALLBACK_FAILED_PAGE),
        }
        accepted.map(Some)
    }

    /// The four checks the flow's `read_callback` applies, in Go's handler
    /// order, so the browser is told the truth before the flow re-reads them.
    fn validate(
        &self,
        query: &BTreeMap<String, String>,
        expect: &CallbackExpectation,
    ) -> Result<BTreeMap<String, String>, OAuthError> {
        if query.get("state").map(String::as_str) != Some(expect.state.as_str()) {
            return Err(OAuthError::CallbackStateMismatch);
        }
        if !issuer_matches(query, expect) {
            return Err(OAuthError::Token(IssuerMismatchError.to_string()));
        }
        if query.get("error").is_some_and(|value| !value.is_empty()) {
            return Err(OAuthError::AuthorizationRejected);
        }
        match query.get("code") {
            Some(code) if !code.trim().is_empty() => Ok(query.clone()),
            _ => Err(OAuthError::CallbackMissingCode),
        }
    }
}

impl CallbackSource for LoopbackCallback {
    /// The redirect URI handed to dynamic client registration, the
    /// authorization URL, and the token exchange.
    fn redirect_uri(&self) -> String {
        format!("http://{}{CALLBACK_PATH}", self.addr)
    }

    fn wait(&self, expect: &CallbackExpectation) -> Result<BTreeMap<String, String>, OAuthError> {
        let _ = self.listener.set_nonblocking(true);
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    // Darwin/BSD accepted sockets inherit the listener's O_NONBLOCK (Linux does not, man 2 accept); restore blocking so the head read waits instead of dropping the callback.
                    let _ = stream.set_nonblocking(false);
                    if let Some(query) = self.answer(expect, stream)? {
                        return Ok(query);
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(err) => {
                    return Err(OAuthError::Token(redact_credentials(&format!(
                        "OAuth callback listener: {err}"
                    ))));
                }
            }
            if Instant::now() >= self.deadline {
                return Err(OAuthError::CallbackTimeout);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Reads one request head, bounded so a connection that never finishes cannot
/// hold the loop open. `None` when the head never arrived.
fn read_request_head(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|window| window == b"\r\n\r\n") || buf.len() > 8192 {
                    return Some(String::from_utf8_lossy(&buf).into_owned());
                }
            }
            Err(_) => return None,
        }
    }
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    }
}

fn write_page(stream: &mut TcpStream, status: u16, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len(),
        reason = status_reason(status),
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// Runs the whole sign-in over the production peers (Go `AuthorizeHTTPMCP`):
/// the eligibility checks answer before any socket or TLS work, the private
/// state directory is prepared and its generation captured, then `authorize`
/// runs over the real HTTP client, the consent gate, the system browser, and
/// the loopback listener. The gate is asked before the browser opens and never
/// after.
pub fn authorize_in_production(
    request: &AuthorizationRequest,
    consent: &dyn SignInConsentGate,
) -> Result<AuthorizationOutcome, OAuthError> {
    validate_authorization(request)?;
    let generation = capture_generation(&request.state_dir)?;
    let request = AuthorizationRequest {
        generation,
        ..request.clone()
    };
    let http = ProdHttp::new()?;
    let callback = LoopbackCallback::bind()?;
    authorize(&request, &http, &SystemBrowser, &callback, consent)
}

/// Prepares the state directory and reads the generation counter under the
/// state lock (Go `captureMCPOAuthGeneration`).
fn capture_generation(state_dir: &str) -> Result<String, OAuthError> {
    if state_dir.trim().is_empty() {
        return Err(OAuthError::NoStateDir);
    }
    std::fs::create_dir_all(state_dir)
        .map_err(|err| OAuthError::Token(redact_credentials(&err.to_string())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(state_dir, std::fs::Permissions::from_mode(0o700));
    }
    let _lock = super::refresh::acquire_state_lock(state_dir, "MCP OAuth sign-in")
        .map_err(|err| OAuthError::Token(redact_credentials(&err.to_string())))?;
    super::state::load_oauth_generation(state_dir).map_err(|err| OAuthError::Token(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::oauth::flow::{OAuthRequest, ScriptedHttp, percent_encode};
    use crate::mcp::oauth::helpers::{ConsentAnswer, ConsentRefusal};
    use crate::mcp::oauth::state;

    /// A scratch state directory.
    fn state_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("scratch state dir")
    }

    /// The server-side legs agree to the host without recording it; the
    /// recording arm is the flow's own tests.
    struct Agreed;

    impl SignInConsentGate for Agreed {
        fn consent(&self, _host: &str) -> Result<ConsentAnswer, ConsentRefusal> {
            Ok(ConsentAnswer::Allow)
        }
    }

    /// Sends one request to the listener and reads its response head.
    fn browser_visit(addr: SocketAddr, target: &str) -> String {
        let mut stream = TcpStream::connect(addr).expect("browser connects");
        stream
            .write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .expect("browser sends");
        let mut buf = Vec::new();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn the_redirect_uri_is_the_address_actually_bound() {
        let callback = LoopbackCallback::bind().expect("bind");
        let uri = callback.redirect_uri();
        assert!(uri.starts_with("http://127.0.0.1:"), "{uri}");
        assert!(uri.ends_with(CALLBACK_PATH), "{uri}");
        let port = uri
            .trim_start_matches("http://127.0.0.1:")
            .trim_end_matches(CALLBACK_PATH)
            .parse::<u16>()
            .expect("a real port");
        assert!(port > 0, "{uri} must name the bound port, not :0");
    }

    #[test]
    fn a_genuine_callback_is_answered_with_the_completion_page() {
        let callback =
            LoopbackCallback::bind_with_deadline(Instant::now() + Duration::from_secs(5))
                .expect("bind");
        let expect = CallbackExpectation {
            state: "the-state".to_owned(),
            issuer: "https://id.example.com".to_owned(),
            iss_required: false,
        };
        let addr = callback.addr;
        let waiter = std::thread::spawn(move || callback.wait(&expect).expect("callback"));
        let response = browser_visit(addr, "/oauth/callback?state=the-state&code=the-code");
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("Authorization completed"), "{response}");
        let query = waiter.join().expect("wait ends");
        assert_eq!(query.get("state").map(String::as_str), Some("the-state"));
        assert_eq!(query.get("code").map(String::as_str), Some("the-code"));
    }

    #[test]
    fn a_callback_that_fails_a_check_answers_400_and_refuses_the_flow() {
        let callback =
            LoopbackCallback::bind_with_deadline(Instant::now() + Duration::from_secs(5))
                .expect("bind");
        let expect = CallbackExpectation {
            state: "the-state".to_owned(),
            issuer: "https://id.example.com".to_owned(),
            iss_required: false,
        };
        let addr = callback.addr;
        let waiter = std::thread::spawn(move || callback.wait(&expect));
        let response = browser_visit(addr, "/oauth/callback?state=another-state&code=the-code");
        assert!(
            response.starts_with("HTTP/1.1 400 Bad Request"),
            "{response}"
        );
        assert!(
            waiter
                .join()
                .expect("wait ends")
                .expect_err("state mismatch refuses")
                .to_string()
                .contains("state did not match"),
        );
    }

    #[test]
    fn an_off_path_request_is_answered_404_and_the_listener_keeps_waiting() {
        let callback =
            LoopbackCallback::bind_with_deadline(Instant::now() + Duration::from_secs(5))
                .expect("bind");
        let expect = CallbackExpectation {
            state: "the-state".to_owned(),
            issuer: "https://id.example.com".to_owned(),
            iss_required: false,
        };
        let addr = callback.addr;
        let waiter = std::thread::spawn(move || callback.wait(&expect).expect("callback"));
        let response = browser_visit(addr, "/other/path?state=the-state");
        assert!(response.starts_with("HTTP/1.1 404 Not Found"), "{response}");
        let response = browser_visit(addr, "/oauth/callback?state=the-state&code=the-code");
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        waiter.join().expect("wait ends");
    }

    #[test]
    fn a_waiting_listener_answers_its_deadline_with_the_timeout_identity() {
        let callback =
            LoopbackCallback::bind_with_deadline(Instant::now() + Duration::from_millis(120))
                .expect("bind");
        let expect = CallbackExpectation::default();
        let err = callback.wait(&expect).expect_err("nothing connects");
        assert!(matches!(err, OAuthError::CallbackTimeout), "{err}");
    }

    /// Serves one canned HTTP answer on a local plain port. The request head
    /// is drained before answering, and the socket stays open until the
    /// client closes it: closing over a live client resets its body read.
    fn canned_server(answer: &'static str) -> (SocketAddr, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind canned server");
        let addr = listener.local_addr().expect("local addr");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("one connection");
            let mut head = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(&chunk[..n]),
                }
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            stream.write_all(answer.as_bytes()).expect("serve");
            stream.flush().expect("flush");
            while matches!(stream.read(&mut chunk), Ok(n) if n > 0) {}
        });
        (addr, handle)
    }

    #[test]
    fn the_production_client_gets_a_json_document_and_reports_a_non_success() {
        let (addr, server) = canned_server(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 12\r\nConnection: close\r\n\r\n{\"ok\":true}\n",
        );
        let http = ProdHttp::new().expect("client");
        let body = http
            .get_json(&format!("http://{addr}/.well-known/x"))
            .expect("body");
        assert!(body.contains("\"ok\":true"), "{body}");
        server.join().expect("server ends");

        let (addr, server) = canned_server(
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let err = http
            .get_json(&format!("http://{addr}/missing"))
            .expect_err("404");
        assert!(err.contains("404"), "{err}");
        server.join().expect("server ends");
    }

    #[test]
    fn the_production_client_posts_the_form_content_type() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("one connection");
            // The client is keep-alive: read to the posted form's last byte,
            // never to EOF, or the reply never leaves and both sides wait.
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !buf.ends_with(b"grant_type=authorization_code") {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let head = String::from_utf8_lossy(&buf).into_owned();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                )
                .expect("serve");
            stream.flush().expect("flush");
            while matches!(stream.read(&mut chunk), Ok(n) if n > 0) {}
            head
        });
        let http = ProdHttp::new().expect("client");
        let body = http
            .post_form(
                &format!("http://{addr}/token"),
                "grant_type=authorization_code",
            )
            .expect("body");
        assert_eq!(body, "{}");
        let head = server.join().expect("server ends");
        let lowered = head.to_ascii_lowercase();
        assert!(
            lowered.contains("content-type: application/x-www-form-urlencoded"),
            "{head}"
        );
        assert!(head.contains("grant_type=authorization_code"), "{head}");
    }

    /// A scripted peer for the server-side legs, wired through the flow's own
    /// test-only peer; the browser and the listener stay production.
    fn flow_script() -> Vec<(String, Result<String, String>)> {
        vec![
            (
                "https://mcp.example.test/.well-known/oauth-protected-resource/mcp".to_owned(),
                Ok(r#"{"resource":"https://mcp.example.test/mcp","authorization_servers":["https://auth.example.test"],"scopes_supported":["mcp:connect"]}"#.to_owned()),
            ),
            (
                "https://auth.example.test/.well-known/oauth-authorization-server".to_owned(),
                Ok(r#"{"issuer":"https://auth.example.test","authorization_endpoint":"https://auth.example.test/authorize","token_endpoint":"https://auth.example.test/token","registration_endpoint":"https://auth.example.test/register","code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"]}"#.to_owned()),
            ),
            (
                "https://auth.example.test/register".to_owned(),
                Ok(r#"{"client_id":"cid-1"}"#.to_owned()),
            ),
            (
                "https://auth.example.test/token".to_owned(),
                Ok(r#"{"access_token":"at-1","refresh_token":"rt-1","token_type":"Bearer","expires_in":3600,"scope":"mcp:connect"}"#.to_owned()),
            ),
        ]
    }

    #[test]
    fn the_full_flow_runs_over_the_production_peers() {
        let dir = state_dir();
        let state_path = dir.path().to_str().unwrap().to_owned();
        state::save_oauth_generation(&state_path, "gen-prod").expect("generation");
        let http = ScriptedHttp::new(flow_script());
        let callback =
            LoopbackCallback::bind_with_deadline(Instant::now() + Duration::from_secs(5))
                .expect("bind");
        let redirect_uri = callback.redirect_uri();
        let browser_addr = callback.addr;

        struct SimulatedBrowser {
            addr: SocketAddr,
        }
        impl BrowserOpener for SimulatedBrowser {
            fn open(&self, url: &str) -> Result<(), String> {
                // The authorization server redirects with the flow's own state;
                // the redirect target is the registered loopback address.
                let state = url
                    .split("state=")
                    .nth(1)
                    .and_then(|rest| rest.split('&').next())
                    .unwrap_or_default()
                    .to_owned();
                let mut stream = TcpStream::connect(self.addr).expect("browser connects");
                stream
                    .write_all(
                        format!("GET /oauth/callback?state={state}&code=the-code HTTP/1.1\r\nHost: x\r\n\r\n")
                            .as_bytes(),
                    )
                    .expect("browser sends");
                Ok(())
            }
        }

        let request = AuthorizationRequest {
            endpoint: "https://mcp.example.test/mcp".to_owned(),
            transport: "http".to_owned(),
            state_dir: state_path.clone(),
            generation: "gen-prod".to_owned(),
            ..AuthorizationRequest::default()
        };
        let outcome = authorize(
            &request,
            &http,
            &SimulatedBrowser { addr: browser_addr },
            &callback,
            &Agreed,
        )
        .expect("the flow completes");
        assert!(
            outcome
                .authorization_url
                .contains(&format!("redirect_uri={}", percent_encode(&redirect_uri))),
            "the registered redirect URI reaches the authorization URL: {}",
            outcome.authorization_url
        );
        assert_eq!(outcome.state.access_token, "at-1");
        let seen = http.seen();
        assert!(
            seen.iter().any(|request| matches!(request,
                OAuthRequest::PostJson { url, body }
                    if url == "https://auth.example.test/register" && body.contains(&redirect_uri)
            )),
            "dynamic client registration carries the bound redirect URI: {seen:?}"
        );
        assert!(
            seen.iter().any(|request| matches!(request,
                OAuthRequest::PostForm { url, form }
                    if url == "https://auth.example.test/token" && form.contains(&percent_encode(&redirect_uri))
            )),
            "the token exchange carries the bound redirect URI: {seen:?}"
        );
        let stored = state::load_oauth_state(&state_path).expect("stored");
        assert_eq!(stored.access_token, "at-1");
    }

    #[test]
    fn the_production_composition_refuses_eligibility_before_asking_consent() {
        let dir = state_dir();
        let state_path = dir.path().to_str().unwrap().to_owned();
        struct NeverConsulted;
        impl SignInConsentGate for NeverConsulted {
            fn consent(&self, _host: &str) -> Result<ConsentAnswer, ConsentRefusal> {
                panic!("the consent gate must not be consulted before eligibility refuses");
            }
        }
        let request = AuthorizationRequest {
            endpoint: "https://mcp.example.test/mcp".to_owned(),
            transport: "http".to_owned(),
            headers: BTreeMap::from([("Authorization".to_owned(), "Bearer hand-set".to_owned())]),
            state_dir: state_path.clone(),
            generation: "gen-prod".to_owned(),
            ..AuthorizationRequest::default()
        };
        let err =
            authorize_in_production(&request, &NeverConsulted).expect_err("hand-set credentials");
        assert_eq!(err, OAuthError::ExplicitAuthConfigured);
        assert!(
            state::load_oauth_state(&state_path)
                .expect("no stored state")
                .access_token
                .is_empty()
        );
    }

    #[test]
    fn the_production_loopback_refuses_a_browser_nobody_agreed_to() {
        let dir = state_dir();
        let state_path = dir.path().to_str().unwrap().to_owned();
        state::save_oauth_generation(&state_path, "gen-prod").expect("generation");
        let http = ScriptedHttp::new(flow_script());
        let callback =
            LoopbackCallback::bind_with_deadline(Instant::now() + Duration::from_secs(5))
                .expect("bind");
        struct SilentBrowser;
        impl BrowserOpener for SilentBrowser {
            fn open(&self, _url: &str) -> Result<(), String> {
                panic!("the browser must not open for a host nobody agreed to");
            }
        }
        struct NobodyAsked;
        impl SignInConsentGate for NobodyAsked {
            fn consent(&self, _host: &str) -> Result<ConsentAnswer, ConsentRefusal> {
                Err(ConsentRefusal::NotAsked)
            }
        }
        let request = AuthorizationRequest {
            endpoint: "https://mcp.example.test/mcp".to_owned(),
            transport: "http".to_owned(),
            state_dir: state_path.clone(),
            generation: "gen-prod".to_owned(),
            ..AuthorizationRequest::default()
        };
        let err = authorize(&request, &http, &SilentBrowser, &callback, &NobodyAsked)
            .expect_err("nobody agreed");
        assert!(
            matches!(err, OAuthError::ConsentRequired(ref host) if host == "auth.example.test"),
            "{err}"
        );
        assert!(
            state::load_oauth_state(&state_path)
                .expect("no stored state")
                .access_token
                .is_empty()
        );
    }
}
