//! CLI-030 end to end against a local HTTP server that speaks the
//! `workers/accounts` device-flow surface: success, pending/slow_down, expiry,
//! cancellation (130, no token), denial, an unreachable service, logout, and a
//! corrupt token file.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use reasonix_cli::account::{
    AccountError, AccountPort, AccountSetup, CancelHandle, DeviceAccount, PollResponse,
    TOKEN_FILE_NAME, TokenStore, execute, login_into, logout, whoami,
};
use reasonix_cli::text::LOGIN_CANCELLED;
use reasonix_cli::{BuildInfo, CliEnv, Route, dispatch};

// ---------------------------------------------------------------------------
// Minimal HTTP server: one request per connection, queued canned answers.
// ---------------------------------------------------------------------------

struct Canned {
    path: String,
    status: u16,
    body: String,
}

struct ServerState {
    queue: VecDeque<Canned>,
    total: usize,
    seen: Vec<String>,
    mismatches: Vec<String>,
}

struct MockService {
    base: String,
    state: Arc<Mutex<ServerState>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MockService {
    fn start(canned: Vec<(&str, u16, String)>) -> Self {
        // `bind` puts the socket in the listening state before `start` returns,
        // so a client that connects immediately is queued by the kernel rather
        // than refused: the bound address is itself the readiness signal, and no
        // test has to wait for the accept loop to come up.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the mock service");
        listener.set_nonblocking(true).expect("non-blocking accept");
        let base = format!("http://{}", listener.local_addr().expect("local addr"));
        let total = canned.len();
        let queue = canned
            .into_iter()
            .map(|(path, status, body)| Canned {
                path: path.to_owned(),
                status,
                body,
            })
            .collect();
        let state = Arc::new(Mutex::new(ServerState {
            queue,
            total,
            seen: Vec::new(),
            mismatches: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_stop = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            // The listener is held until `stop`, never released the moment the
            // canned answers run out. Releasing it handed the port back to the
            // ephemeral pool while the owning test was still running, where a
            // sibling test's `bind(127.0.0.1:0)` could be given it.
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        serve_one(stream, &thread_state);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    // A spurious accept error must not surrender the port: the
                    // whole point of the guard is that the listener stays bound
                    // until the owning test is over.
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
            }
            drop(listener);
        });
        Self {
            base,
            state,
            stop,
            thread: Some(thread),
        }
    }

    fn setup(&self, dir: &std::path::Path) -> AccountSetup {
        AccountSetup {
            service_url: self.base.clone(),
            token_path: dir.join(TOKEN_FILE_NAME),
            token_env: None,
            proxy: None,
            proxy_problem: None,
        }
    }

    fn assert_satisfied(&self) {
        let state = self.state.lock().expect("mock state");
        assert!(state.mismatches.is_empty(), "{:?}", state.mismatches);
        assert_eq!(
            state.seen.len(),
            state.total,
            "unserved answers: {:?}",
            state.seen
        );
    }
}

impl Drop for MockService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve_one(mut stream: TcpStream, state: &Arc<Mutex<ServerState>>) {
    stream.set_nonblocking(false).ok();
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let Ok(read_side) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_side);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.trim().is_empty() {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let mut content_length = 0usize;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }

    // Only a request that asks for the next queued endpoint consumes it. The
    // old code popped on arrival order, so one foreign connection (a sibling
    // test reaching this port) shifted every later answer by one and turned a
    // port collision into a baffling "unknown poll status".
    let reply = {
        let mut state = state.lock().expect("mock state");
        state.seen.push(format!("{method} {path}"));
        match state.queue.front() {
            Some(canned) if canned.path == path => state.queue.pop_front(),
            Some(canned) => {
                let wanted = canned.path.clone();
                state
                    .mismatches
                    .push(format!("{method} {path} (wanted {wanted})"));
                None
            }
            None => {
                state
                    .mismatches
                    .push(format!("{method} {path} (no queued answer left)"));
                None
            }
        }
    };
    let Some(reply) = reply else {
        let _ = stream.write_all(
            b"HTTP/1.1 503 No Queued Answer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.flush();
        return;
    };
    let response = format!(
        "HTTP/1.1 {} MOCK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        reply.status,
        reply.body.len(),
        reply.body
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

// ---------------------------------------------------------------------------
// A loopback endpoint that owns its port and cannot answer.
// ---------------------------------------------------------------------------

/// The deterministic stand-in for "the identity service cannot be reached".
///
/// The port is bound for the whole life of the guard, so no other test — in
/// this binary or any other process — can be handed it. The old probe bound
/// `127.0.0.1:0`, read the port, `drop`ped the listener and then assumed the
/// port would stay dead; the moment it was closed it went back into the
/// ephemeral pool, and a sibling test's `MockService::start` could be given
/// exactly that port. `whoami` then reached a live mock, answered `Ok` and the
/// `assert_eq!(out.code, 1)` flipped to `left: 0`.
struct DeadService {
    base: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DeadService {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the dead service");
        listener
            .set_nonblocking(true)
            .expect("non-blocking dead accept");
        let base = format!("http://{}", listener.local_addr().expect("local addr"));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        // Hang up without reading or writing a byte, so no HTTP
                        // answer can ever be produced and the client necessarily
                        // fails inside the transport layer. Whether the kernel
                        // emits RST or FIN is irrelevant to the guard: both map
                        // to `AccountError::Unreachable`. Only `stream` is
                        // dropped here — `listener` stays open and keeps the
                        // port reserved for this test.
                        drop(stream);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    // A spurious accept error must not surrender the port: the
                    // whole point of the guard is that the listener stays bound
                    // until the owning test is over.
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
            }
            drop(listener);
        });
        Self {
            base,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for DeadService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Bodies, as `workers/accounts` answers them.
// ---------------------------------------------------------------------------

fn grant_body(interval: u64, expires_in: u64) -> String {
    format!(
        r#"{{"deviceCode":"dev-code-12345","userCode":"ABCD-EFGH","verificationUri":"https://id.example/device","interval":{interval},"expiresIn":{expires_in}}}"#
    )
}

fn pending_body() -> String {
    r#"{"status":"authorization_pending","interval":1}"#.to_owned()
}

fn slow_down_body() -> String {
    r#"{"status":"slow_down","interval":1}"#.to_owned()
}

fn complete_body(token: &str) -> String {
    format!(
        r#"{{"status":"complete","sessionToken":"{token}","user":{{"handle":"ada","email":"ada@example.com","displayName":"Ada"}}}}"#
    )
}

fn me_body() -> String {
    r#"{"user":{"handle":"ada","email":"ada@example.com","displayName":"Ada"}}"#.to_owned()
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[test]
fn account_verbs_route_to_the_account_flow() {
    let info = BuildInfo::from_build();
    for command in ["login", "whoami", "logout"] {
        let argv = [command.to_owned()];
        let out = dispatch(&argv, &info, &CliEnv::pipe());
        assert_eq!(out.code, 0, "{command}");
        assert_eq!(
            out.route,
            Route::Account {
                command: command.to_owned()
            },
            "{command}"
        );
    }
}

#[test]
fn login_polls_pending_then_completes_and_stores_the_token() {
    let mock = MockService::start(vec![
        ("/device/start", 200, grant_body(1, 600)),
        ("/device/poll", 200, pending_body()),
        ("/device/poll", 200, complete_body("tok-session")),
        ("/me", 200, me_body()),
    ]);
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = mock.setup(dir.path());
    let mut port = DeviceAccount::with_cancel(&setup, CancelHandle::new()).expect("port");

    let mut chunks: Vec<String> = Vec::new();
    let out = login_into(&[], &mut port, &mut |text| chunks.push(text.to_owned()));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("ABCD-EFGH"), "{}", out.stdout);
    assert!(
        out.stdout
            .contains("Signed in as Ada <ada@example.com>\nToken stored in "),
        "{}",
        out.stdout
    );
    assert_eq!(
        chunks.concat(),
        out.stdout,
        "every chunk is emitted exactly once"
    );
    assert_eq!(port.current_token(), "tok-session");
    assert_eq!(port.token_problem(), None);
    let stored = std::fs::read_to_string(&setup.token_path).expect("token file");
    assert!(stored.contains("tok-session"), "{stored}");

    let out = whoami(&[], &mut port);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, "Ada <ada@example.com>\nHandle: ada\n");
    mock.assert_satisfied();
}

#[test]
fn the_wait_stops_at_the_grant_window_and_stores_nothing() {
    let mock = MockService::start(vec![
        ("/device/start", 200, grant_body(1, 1)),
        ("/device/poll", 200, pending_body()),
    ]);
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = mock.setup(dir.path());
    let mut port = DeviceAccount::with_cancel(&setup, CancelHandle::new()).expect("port");
    let started = std::time::Instant::now();
    let out = login_into(&[], &mut port, &mut |_| {});
    assert_eq!(out.code, 1);
    assert_eq!(out.stderr, "login: the sign-in request expired\n");
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "{:?}",
        started.elapsed()
    );
    assert!(
        !setup.token_path.exists(),
        "an expired sign-in stores no token"
    );
    mock.assert_satisfied();
}

#[test]
fn slow_down_defers_the_next_poll_instead_of_failing() {
    let mock = MockService::start(vec![
        ("/device/start", 200, grant_body(1, 600)),
        ("/device/poll", 200, pending_body()),
        ("/device/poll", 200, slow_down_body()),
        ("/device/poll", 200, complete_body("tok-slow")),
    ]);
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = mock.setup(dir.path());
    let mut port = DeviceAccount::with_cancel(&setup, CancelHandle::new()).expect("port");
    let started = std::time::Instant::now();
    let out = login_into(&[], &mut port, &mut |_| {});
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(port.current_token(), "tok-slow");
    // 1 s pending plus the widened 5 s slow-down wait; anything less means the
    // transport answered slow_down without honoring it.
    assert!(
        started.elapsed() >= Duration::from_secs(6),
        "{:?}",
        started.elapsed()
    );
    mock.assert_satisfied();
}

#[test]
fn poll_maps_every_wire_outcome() {
    let mock = MockService::start(vec![
        ("/device/poll", 200, pending_body()),
        ("/device/poll", 200, slow_down_body()),
        ("/device/poll", 200, complete_body("tok-poll")),
        (
            "/device/poll",
            403,
            r#"{"error":{"code":"access_denied","message":"The sign-in request was denied."}}"#.to_owned(),
        ),
        (
            "/device/poll",
            410,
            r#"{"error":{"code":"expired_token","message":"This sign-in request has expired."}}"#.to_owned(),
        ),
        (
            "/device/poll",
            400,
            r#"{"error":{"code":"invalid_grant","message":"Unknown or already-used device code."}}"#.to_owned(),
        ),
    ]);
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = mock.setup(dir.path());
    let mut port = DeviceAccount::with_cancel(&setup, CancelHandle::new()).expect("port");

    assert_eq!(
        port.poll_once("dev-code-12345").expect("pending"),
        PollResponse::Pending
    );
    assert_eq!(
        port.poll_once("dev-code-12345").expect("slow_down"),
        PollResponse::SlowDown
    );
    match port.poll_once("dev-code-12345").expect("complete") {
        PollResponse::Approved { token, user } => {
            assert_eq!(token, "tok-poll");
            assert_eq!(user.expect("a user").handle, "ada");
        }
        other => panic!("expected an approval, got {other:?}"),
    }
    assert_eq!(
        port.poll_once("dev-code-12345").expect("denied"),
        PollResponse::Denied
    );
    assert_eq!(
        port.poll_once("dev-code-12345").expect("expired"),
        PollResponse::Expired
    );
    match port.poll_once("dev-code-12345") {
        Err(AccountError::Failed(detail)) => {
            assert!(
                detail.contains("Unknown or already-used device code."),
                "{detail}"
            );
        }
        other => panic!("expected a typed refusal, got {other:?}"),
    }
    mock.assert_satisfied();
}

#[test]
fn cancellation_answers_130_and_writes_no_token_file() {
    let mock = MockService::start(vec![
        ("/device/start", 200, grant_body(1, 600)),
        ("/device/poll", 200, pending_body()),
    ]);
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = mock.setup(dir.path());
    let cancel = CancelHandle::new();
    let mut port = DeviceAccount::with_cancel(&setup, cancel.clone()).expect("port");
    let interrupter = thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        cancel.cancel();
    });

    let out = login_into(&[], &mut port, &mut |_| {});
    interrupter.join().expect("interrupt thread");
    assert_eq!(out.code, 130);
    assert_eq!(out.stderr, format!("{LOGIN_CANCELLED}\n"));
    assert!(out.stdout.contains("Ctrl+C to cancel"), "{}", out.stdout);
    assert!(
        !setup.token_path.exists(),
        "a cancelled sign-in stores no token"
    );
    assert_eq!(port.current_token(), "");
}

#[test]
fn a_corrupt_token_store_reads_as_signed_out_and_login_replaces_it() {
    let mock = MockService::start(vec![
        ("/device/start", 200, grant_body(1, 600)),
        ("/device/poll", 200, complete_body("tok-fresh")),
        ("/me", 200, me_body()),
    ]);
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = mock.setup(dir.path());
    std::fs::write(&setup.token_path, "{\"token\": broken").expect("seed a corrupt store");
    let mut port = DeviceAccount::with_cancel(&setup, CancelHandle::new()).expect("port");

    assert_eq!(port.current_token(), "");
    assert_eq!(
        port.token_problem(),
        None,
        "a corrupt credential line is not a token, and not a blocker"
    );

    let out = whoami(&[], &mut port);
    assert_eq!(out.code, 1);
    assert!(out.stderr.starts_with("Not signed in."), "{}", out.stderr);

    let out = login_into(&[], &mut port, &mut |_| {});
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(port.current_token(), "tok-fresh");

    let out = whoami(&[], &mut port);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, "Ada <ada@example.com>\nHandle: ada\n");
    mock.assert_satisfied();
}

#[test]
fn logout_revokes_before_removing_the_stored_token() {
    let mock = MockService::start(vec![("/auth/logout", 200, r#"{"ok":true}"#.to_owned())]);
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = mock.setup(dir.path());
    let store = TokenStore::with_env(setup.token_path.clone(), None);
    store.write("tok-live").expect("seed a session");
    let mut port = DeviceAccount::with_cancel(&setup, CancelHandle::new()).expect("port");

    let out = logout(&[], &mut port);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "Signed out. Sessions, memory and configuration are untouched.\n"
    );
    assert_eq!(store.read().token, "", "the stored token is gone");
    assert_eq!(port.current_token(), "");
    mock.assert_satisfied();
}

#[test]
fn an_unreachable_service_is_not_a_signed_out_answer() {
    let dead = DeadService::start();
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = AccountSetup {
        service_url: dead.base.clone(),
        token_path: dir.path().join(TOKEN_FILE_NAME),
        token_env: None,
        proxy: None,
        proxy_problem: None,
    };
    TokenStore::with_env(setup.token_path.clone(), None)
        .write("tok-live")
        .expect("seed a session");
    let mut port = DeviceAccount::with_cancel(&setup, CancelHandle::new()).expect("port");
    let out = whoami(&[], &mut port);
    assert_eq!(out.code, 1);
    assert!(
        out.stderr
            .starts_with("whoami: cannot reach the identity service: "),
        "{}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("Not signed in"),
        "a transport failure must not be reported as signed out: {}",
        out.stderr
    );
    assert_eq!(
        port.current_token(),
        "tok-live",
        "an unreachable service does not discard a live session"
    );
}

#[test]
fn a_non_loopback_plain_http_service_is_refused() {
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = AccountSetup {
        service_url: "http://id.example".to_owned(),
        token_path: dir.path().join(TOKEN_FILE_NAME),
        token_env: None,
        proxy: None,
        proxy_problem: None,
    };
    let err = match DeviceAccount::with_cancel(&setup, CancelHandle::new()) {
        Ok(_) => panic!("plain http off loopback must be refused"),
        Err(err) => err,
    };
    assert!(matches!(err, AccountError::Failed(_)), "{err:?}");
    assert!(format!("{err}").contains("must be https"), "{err}");
}

#[test]
fn the_process_entry_runs_login_then_whoami_and_streams_each_stdout_chunk() {
    let mock = MockService::start(vec![
        ("/device/start", 200, grant_body(1, 600)),
        ("/device/poll", 200, complete_body("tok-entry")),
        ("/me", 200, me_body()),
    ]);
    let dir = tempfile::tempdir().expect("temp dir");
    let setup = mock.setup(dir.path());

    let mut chunks: Vec<String> = Vec::new();
    let out = execute("login", &setup, &mut |text| chunks.push(text.to_owned()));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(chunks.concat(), out.stdout);
    assert!(out.stdout.contains("ABCD-EFGH"), "{}", out.stdout);
    assert!(
        std::fs::read_to_string(&setup.token_path)
            .expect("token file")
            .contains("tok-entry")
    );

    let mut chunks: Vec<String> = Vec::new();
    let out = execute("whoami", &setup, &mut |text| chunks.push(text.to_owned()));
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(chunks.concat(), out.stdout);
    assert_eq!(out.stdout, "Ada <ada@example.com>\nHandle: ada\n");
    mock.assert_satisfied();
}
