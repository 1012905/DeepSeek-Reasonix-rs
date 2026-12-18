//! Loopback ACP service attached to the running Studio host.
//!
//! The editor side only speaks stdio; when it attaches to an already-running
//! Studio, this service accepts a loopback connection, completes the per-launch
//! token handshake, and relays the ACP frame stream to the host's own hub. The
//! service binds `127.0.0.1` only, caps concurrent connections, and removes its
//! endpoint record on shutdown.
//!
//! Scope of this slice: the read surface (`initialize`, `session/list`) is
//! answered from the host hub. Writer methods that target a session already
//! driven by Studio are refused with the lease-held error; opening a brand-new
//! session from an ACP attach is not wired here yet (see PR Remaining).

use std::io::{self, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reasonix_acp::caps;
use reasonix_acp::errors::{RpcError, RpcErrorCode};
use reasonix_acp::frame::{encode_frame, next_frame};
use reasonix_acp::jsonrpc::{Envelope, error_frame, success_frame};
use reasonix_acp::methods::{INITIALIZE, SESSION_LIST, SESSION_LOAD, SESSION_NEW, SESSION_RESUME};
use reasonix_acp::transport::{
    ConnectionGovernor, ConnectionLog, EndpointInfo, IDLE_TIMEOUT_SECS, RecentConnection,
    ensure_loopback_host, mint_token, remove_endpoint_file, write_endpoint_file,
};
use reasonix_acp::wire::{SessionInfo, SessionListResult};
use reasonix_session::hub::Hub;
use serde_json::Value;

/// Why the host could not start its ACP service.
#[derive(Debug, thiserror::Error)]
pub enum AcpBootError {
    #[error("ACP bind refused: {0}")]
    Bind(String),
    #[error("ACP bind failed: {0}")]
    BindIo(io::Error),
    #[error("ACP endpoint file: {0}")]
    EndpointFile(io::Error),
}

/// Snapshot the Studio settings page reads for the ACP service tile.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AcpStatus {
    /// Whether the service was enabled in config.
    pub enabled: bool,
    /// Whether the accept loop is still running.
    pub running: bool,
    /// Loopback endpoint the shim dials, when bound.
    pub endpoint: Option<String>,
    /// Connections currently held open.
    pub active_connections: usize,
    /// Most recent inbound connections, oldest first.
    pub recent: Vec<RecentConnection>,
}

struct ServiceInner {
    state_dir: PathBuf,
    token: String,
    shutdown: Arc<AtomicBool>,
    governor: Arc<ConnectionGovernor>,
    log: Arc<ConnectionLog>,
    hub: Arc<Hub>,
    agent_name: String,
    agent_version: String,
}

/// Owns the accept loop and endpoint record for one host process.
pub struct AcpServiceHandle {
    inner: Arc<ServiceInner>,
    endpoint: String,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl AcpServiceHandle {
    /// Binds the loopback endpoint, writes the endpoint record, and starts the
    /// accept thread. The bind address is fixed to `127.0.0.1`; a non-loopback
    /// host cannot reach this constructor.
    pub fn spawn(
        state_dir: PathBuf,
        hub: Arc<Hub>,
        agent_name: String,
        agent_version: String,
    ) -> Result<Self, AcpBootError> {
        ensure_loopback_host("127.0.0.1").map_err(|e| AcpBootError::Bind(e.to_string()))?;
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").map_err(AcpBootError::BindIo)?);
        let endpoint = listener
            .local_addr()
            .map_err(AcpBootError::BindIo)?
            .to_string();
        let token = mint_token();
        let info = EndpointInfo::loopback(endpoint.clone(), token.clone());
        write_endpoint_file(&state_dir, &info).map_err(AcpBootError::EndpointFile)?;

        let inner = Arc::new(ServiceInner {
            state_dir,
            token,
            shutdown: Arc::new(AtomicBool::new(false)),
            governor: Arc::new(ConnectionGovernor::default()),
            log: Arc::new(ConnectionLog::new()),
            hub,
            agent_name,
            agent_version,
        });
        let listener_shared = listener.clone();
        let thread = std::thread::spawn({
            let inner = inner.clone();
            move || accept_loop(inner, listener_shared)
        });

        Ok(Self {
            inner,
            endpoint,
            thread: Mutex::new(Some(thread)),
        })
    }

    /// Settings-page snapshot.
    pub fn status(&self) -> AcpStatus {
        AcpStatus {
            enabled: true,
            running: !self.inner.shutdown.load(Ordering::Relaxed),
            endpoint: Some(self.endpoint.clone()),
            active_connections: self.inner.governor.active(),
            recent: self.inner.log.recent(),
        }
    }

    /// Stops the accept loop, removes the endpoint record, and joins the thread.
    /// Idempotent: a second call is a no-op.
    pub fn shutdown(&self) {
        self.inner.shutdown.store(true, Ordering::Relaxed);
        let _ = remove_endpoint_file(&self.inner.state_dir);
        // A dummy loopback connection wakes the blocked accept() so the loop can
        // observe the shutdown flag instead of waiting for a real peer.
        let _ = TcpStream::connect(&self.endpoint);
        if let Ok(mut slot) = self.thread.lock()
            && let Some(thread) = slot.take()
        {
            let _ = thread.join();
        }
    }
}

impl Drop for AcpServiceHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn accept_loop(inner: Arc<ServiceInner>, listener: Arc<TcpListener>) {
    while !inner.shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, addr)) => handle_connection(inner.clone(), stream, addr.ip().to_string()),
            Err(_) => break,
        }
    }
}

fn handle_connection(inner: Arc<ServiceInner>, mut stream: TcpStream, peer: String) {
    let governor = inner.governor.clone();
    let Some(slot) = governor.try_acquire() else {
        inner.log.record(RecentConnection {
            peer,
            at: now_secs(),
            accepted: false,
        });
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(IDLE_TIMEOUT_SECS)));
    if handshake(&mut stream, &inner.token).is_err() {
        inner.log.record(RecentConnection {
            peer,
            at: now_secs(),
            accepted: false,
        });
        return;
    }
    inner.log.record(RecentConnection {
        peer,
        at: now_secs(),
        accepted: true,
    });

    let hub = inner.hub.clone();
    let name = inner.agent_name.clone();
    let version = inner.agent_version.clone();
    std::thread::spawn(move || {
        serve_stream(stream, hub, name, version);
        drop(slot);
    });
}

/// First line after connect presents the token; the host answers one ack
/// frame. A missing, malformed, or mismatched token closes the connection.
fn handshake(stream: &mut TcpStream, token: &str) -> Result<(), ()> {
    let mut line = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        if byte[0] == b'\n' {
            break;
        }
        if line.len() < 1024 {
            line.push(byte[0]);
        }
    }
    let value: Value = serde_json::from_slice(&line).map_err(|_| ())?;
    let presented = value.get("token").and_then(|v| v.as_str()).unwrap_or("");
    if !token_matches(presented, token) {
        return Err(());
    }
    let ack = serde_json::json!({ "ok": true });
    let _ = stream.write_all(&encode_frame(&ack));
    let _ = stream.flush();
    Ok(())
}

/// Length-check first, then byte compare; a short token cannot match a long
/// one regardless of prefix.
fn token_matches(presented: &str, expected: &str) -> bool {
    presented.len() == expected.len()
        && presented.bytes().zip(expected.bytes()).all(|(a, b)| a == b)
}

fn serve_stream(stream: TcpStream, hub: Arc<Hub>, agent_name: String, agent_version: String) {
    let mut reader = match stream.try_clone() {
        Ok(reader) => reader,
        Err(_) => return,
    };
    let mut writer = stream;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];

    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                while let Some(frame) = next_frame(&buf).unwrap_or(None) {
                    let consumed = frame.consumed;
                    let line = frame.line.to_vec();
                    let empty = frame.is_empty();
                    buf.drain(..consumed);
                    if empty {
                        continue;
                    }
                    if dispatch(&line, &mut writer, &hub, &agent_name, &agent_version).is_err() {
                        return;
                    }
                }
            }
            Err(_) => break,
        }
    }
}

fn dispatch(
    line: &[u8],
    writer: &mut TcpStream,
    hub: &Hub,
    agent_name: &str,
    agent_version: &str,
) -> io::Result<()> {
    let env = match Envelope::from_slice(line) {
        Ok(env) => env,
        Err(_) => {
            let frame = error_frame(None, &RpcError::parse_error());
            writer.write_all(&frame)?;
            return Ok(());
        }
    };
    if env.method.is_empty() {
        return Ok(());
    }
    // Notifications carry no id: the host drops them here.
    let Some(id) = env.id.clone() else {
        return Ok(());
    };

    match env.method.as_str() {
        INITIALIZE => {
            let result = caps::initialize_result(agent_name, agent_version);
            let value = serde_json::to_value(&result).unwrap_or(Value::Null);
            writer.write_all(&success_frame(&id, &value))?;
        }
        SESSION_LIST => {
            let sessions = hub
                .runtimes()
                .into_iter()
                .map(|rt| SessionInfo {
                    session_id: rt.id,
                    cwd: rt.root,
                    title: Some(rt.name),
                    additional_directories: None,
                    updated_at: None,
                    meta: None,
                })
                .collect();
            let result = SessionListResult {
                sessions,
                next_cursor: None,
            };
            let value = serde_json::to_value(&result).unwrap_or(Value::Null);
            writer.write_all(&success_frame(&id, &value))?;
        }
        SESSION_NEW | SESSION_LOAD | SESSION_RESUME => {
            let err = writer_method_refusal(hub, &env.params);
            writer.write_all(&error_frame(Some(&id), &err))?;
        }
        other => {
            let err = RpcError::method_not_found(other);
            writer.write_all(&error_frame(Some(&id), &err))?;
        }
    }
    writer.flush()?;
    Ok(())
}

/// Writer methods: a session already driven by Studio is refused with the
/// lease-held code; a session the hub does not know yet reports the open path
/// as not wired in this build.
fn writer_method_refusal(hub: &Hub, params: &Option<Value>) -> RpcError {
    let session_id = params
        .as_ref()
        .and_then(|p| p.get("sessionId"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !session_id.is_empty() && hub.runtimes().iter().any(|rt| rt.id == session_id) {
        return RpcError::new(
            RpcErrorCode::SessionLeaseHeld,
            format!(
                "session {session_id} is already driven by the Studio host; a second writer is refused"
            ),
        );
    }
    RpcError::new(
        RpcErrorCode::MethodNotFound,
        "opening a session from an ACP attach is not wired in this build",
    )
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_acp::transport::read_endpoint_file;
    use reasonix_session::hub::HubPaths;
    use tempfile::TempDir;

    /// Each hub owns its state root: every test in this module runs on its own
    /// thread of one process, so a root named after the pid is a root five tests
    /// delete and recreate at once — on Windows the recreate loses to the
    /// delete-pending directory with `Access denied`.
    fn test_hub() -> (TempDir, Arc<Hub>) {
        let tmp = tempfile::tempdir().expect("test state dir");
        let hub = Arc::new(Hub::new(HubPaths {
            state_root: tmp.path().to_path_buf(),
        }));
        (tmp, hub)
    }

    fn connect(endpoint: &str) -> TcpStream {
        TcpStream::connect(endpoint).expect("connect to loopback service")
    }

    /// The handshake reply is a fixed document (`{"ok":true,...}`). The helper
    /// checks the literal rather than deserializing socket bytes.
    fn handshake_client(stream: &mut TcpStream, token: &str) {
        let line = serde_json::json!({ "token": token });
        stream
            .write_all(&encode_frame(&line))
            .expect("send handshake");
        let mut ack = [0u8; 256];
        let n = stream.read(&mut ack).expect("read ack");
        let reply = std::str::from_utf8(&ack[..n]).expect("ack is utf8");
        assert!(reply.contains("\"ok\":true"), "handshake refused: {reply}");
    }

    #[test]
    fn service_writes_endpoint_listens_and_cleans_up() {
        let (_hub_dir, hub) = test_hub();
        let state_dir = std::env::temp_dir().join(format!("acp-host-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state_dir);
        let service = AcpServiceHandle::spawn(
            state_dir.clone(),
            hub,
            "reasonix-rs".to_owned(),
            "0.10.0".to_owned(),
        )
        .expect("spawn service");

        let info = read_endpoint_file(&state_dir).expect("endpoint record written");
        assert!(info.endpoint.starts_with("127.0.0.1:"));
        assert_eq!(
            info.transport,
            reasonix_acp::transport::TransportKind::Loopback
        );
        assert!(!info.token.is_empty());

        let mut stream = connect(&info.endpoint);
        handshake_client(&mut stream, &info.token);

        // session/list answers an empty page from the empty hub.
        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "session/list",
            "params": { "cwd": "/" }
        });
        stream.write_all(&encode_frame(&req)).expect("send list");
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            let n = stream.read(&mut byte).expect("read response");
            if n == 0 {
                break;
            }
            buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        let resp: Value = serde_json::from_slice(&buf).expect("list response");
        assert_eq!(
            resp["result"]["sessions"]
                .as_array()
                .expect("sessions")
                .len(),
            0
        );

        service.shutdown();
        assert!(!reasonix_acp::transport::endpoint_file_path(&state_dir).exists());
    }

    #[test]
    fn wrong_token_is_rejected_at_handshake() {
        let (_hub_dir, hub) = test_hub();
        let state_dir =
            std::env::temp_dir().join(format!("acp-host-reject-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state_dir);
        let service = AcpServiceHandle::spawn(
            state_dir,
            hub,
            "reasonix-rs".to_owned(),
            "0.10.0".to_owned(),
        )
        .expect("spawn service");
        let info = read_endpoint_file(&service.inner.state_dir).expect("endpoint");

        let mut stream = connect(&info.endpoint);
        let wrong = "0000000000000000000000000000000000000000000000000000000000000000";
        let line = serde_json::json!({ "token": wrong });
        stream
            .write_all(&encode_frame(&line))
            .expect("send bad token");
        let mut ack = [0u8; 64];
        let n = stream.read(&mut ack).expect("read after reject");
        assert_eq!(n, 0, "mismatched token must close the socket");

        service.shutdown();
    }

    fn read_one_line(stream: &mut TcpStream) -> Value {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            let n = stream.read(&mut byte).expect("read response");
            if n == 0 {
                break;
            }
            buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        serde_json::from_slice(&buf).expect("response json")
    }

    #[test]
    fn two_clients_can_handshake_concurrently() {
        let (_hub_dir, hub) = test_hub();
        let state_dir =
            std::env::temp_dir().join(format!("acp-host-concurrent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state_dir);
        let service = AcpServiceHandle::spawn(
            state_dir,
            hub,
            "reasonix-rs".to_owned(),
            "0.10.0".to_owned(),
        )
        .expect("spawn service");
        let info = read_endpoint_file(&service.inner.state_dir).expect("endpoint");

        let mut a = connect(&info.endpoint);
        let mut b = connect(&info.endpoint);
        handshake_client(&mut a, &info.token);
        handshake_client(&mut b, &info.token);

        for stream in [&mut a, &mut b] {
            let req = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/list",
                "params": { "cwd": "/" }
            });
            stream.write_all(&encode_frame(&req)).expect("send list");
            let resp = read_one_line(stream);
            assert_eq!(
                resp["result"]["sessions"]
                    .as_array()
                    .expect("sessions")
                    .len(),
                0
            );
        }

        service.shutdown();
    }

    #[test]
    fn connection_past_the_governor_cap_is_refused() {
        use reasonix_acp::transport::MAX_CONNECTIONS;
        let (_hub_dir, hub) = test_hub();
        let state_dir = std::env::temp_dir().join(format!("acp-host-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state_dir);
        let service = AcpServiceHandle::spawn(
            state_dir,
            hub,
            "reasonix-rs".to_owned(),
            "0.10.0".to_owned(),
        )
        .expect("spawn service");
        let info = read_endpoint_file(&service.inner.state_dir).expect("endpoint");

        let mut held: Vec<TcpStream> = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            let mut stream = connect(&info.endpoint);
            handshake_client(&mut stream, &info.token);
            held.push(stream);
        }
        // The next inbound connection exceeds the governor and is closed before
        // it can present a token.
        let mut overflow = connect(&info.endpoint);
        let mut byte = [0u8; 1];
        let n = overflow
            .read(&mut byte)
            .expect("read after overflow reject");
        assert_eq!(n, 0, "overflow connection must be closed");

        service.shutdown();
    }

    #[test]
    fn second_writer_to_a_host_session_is_refused() {
        // Adopt a runtime the hub already drives, then ask the ACP surface to
        // load it: the lease-held refusal must reach the wire.
        struct FixedController;
        impl reasonix_session::controller::Controller for FixedController {
            fn session_path(&self) -> String {
                "/studio/transcript.jsonl".to_owned()
            }
            fn session_dir(&self) -> String {
                "/studio".to_owned()
            }
            fn workspace_root(&self) -> String {
                "/studio".to_owned()
            }
        }

        let (_hub_dir, hub) = test_hub();
        hub.adopt(
            reasonix_session::model::RuntimeId("r1".into()),
            Arc::new(FixedController),
            None,
        );
        let state_dir = std::env::temp_dir().join(format!("acp-host-lease-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state_dir);
        let service = AcpServiceHandle::spawn(
            state_dir,
            hub,
            "reasonix-rs".to_owned(),
            "0.10.0".to_owned(),
        )
        .expect("spawn service");
        let info = read_endpoint_file(&service.inner.state_dir).expect("endpoint");

        let mut stream = connect(&info.endpoint);
        handshake_client(&mut stream, &info.token);

        let req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/load",
            "params": { "sessionId": "r1" }
        });
        stream.write_all(&encode_frame(&req)).expect("send load");
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            let n = stream.read(&mut byte).expect("read response");
            if n == 0 {
                break;
            }
            buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        let resp: Value = serde_json::from_slice(&buf).expect("load response");
        assert_eq!(resp["error"]["code"], -32022);

        service.shutdown();
    }
}
