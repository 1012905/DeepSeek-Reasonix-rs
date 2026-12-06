//! `reasonix-rs acp --attach`: stdio ↔ Studio loopback bridge.
//!
//! An ACP editor host only speaks stdio. When the editor is pointed at a
//! running Studio instead of a fresh CLI process, this shim resolves the
//! Studio's endpoint record, completes the loopback token handshake, then
//! pumps bytes both ways: editor stdin → Studio socket, Studio socket → editor
//! stdout. It owns no ACP state; every frame is relayed untouched.

use std::io::Read as _;
use std::io::Write as _;
use std::net::TcpStream;
use std::thread;

use reasonix_acp::transport::{self, EndpointInfo};
use reasonix_platform::process::pid_alive;

/// Bridge startup failure exit code, matching the stdio service's
/// unrecoverable-error code.
const EXIT_UNAVAILABLE: i32 = 1;

/// Resolves the Studio endpoint and relays stdio to it. Returns the process
/// exit code.
pub fn run_attach() -> i32 {
    let state_dir = reasonix_config::reasonix_state_dir();
    let target = match transport::resolve_attach_target(&state_dir, &pid_alive) {
        Ok(info) => info,
        Err(err) => {
            eprintln!("reasonix-rs acp: {err}");
            return EXIT_UNAVAILABLE;
        }
    };
    match bridge(&target) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

fn bridge(target: &EndpointInfo) -> Result<(), i32> {
    let mut stream = TcpStream::connect(&target.endpoint).map_err(|e| {
        eprintln!(
            "reasonix-rs acp: cannot connect to {}: {e}",
            target.endpoint
        );
        EXIT_UNAVAILABLE
    })?;
    handshake(&mut stream, &target.token).map_err(|e| {
        eprintln!("reasonix-rs acp: {e}");
        EXIT_UNAVAILABLE
    })?;
    pump(stream)
}

/// First line after connect presents the token; the host answers one line,
/// `{"ok": true}`. Anything else, or a closed socket, is a rejection.
fn handshake(stream: &mut TcpStream, token: &str) -> Result<(), String> {
    let mut line = serde_json::json!({ "token": token }).to_string();
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("handshake write: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("handshake flush: {e}"))?;

    let mut buf = [0u8; 1024];
    let n = stream
        .read(&mut buf)
        .map_err(|e| format!("handshake read: {e}"))?;
    if n == 0 {
        return Err("handshake rejected by Studio host".to_owned());
    }
    let resp: serde_json::Value =
        serde_json::from_slice(&buf[..n]).map_err(|e| format!("handshake response: {e}"))?;
    if resp.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err("handshake rejected by Studio host".to_owned());
    }
    Ok(())
}

/// Relays bytes until either side closes. One owned handle per direction so the
/// reader and writer never share a borrow across threads.
fn pump(stream: TcpStream) -> Result<(), i32> {
    let outbound = stream.try_clone().map_err(|e| {
        eprintln!("reasonix-rs acp: cannot clone connection: {e}");
        EXIT_UNAVAILABLE
    })?;

    let stdin_to_socket = thread::spawn(move || {
        let mut outbound = outbound;
        let mut chunk = [0u8; 64 << 10];
        let mut stdin = std::io::stdin().lock();
        loop {
            match stdin.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if outbound.write_all(&chunk[..n]).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let socket_to_stdout = thread::spawn(move || {
        let mut stream = stream;
        let mut chunk = [0u8; 64 << 10];
        let mut stdout = std::io::stdout().lock();
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if stdout.write_all(&chunk[..n]).is_err() {
                        break;
                    }
                    let _ = stdout.flush();
                }
                Err(_) => break,
            }
        }
    });

    let _ = stdin_to_socket.join();
    let _ = socket_to_stdout.join();
    Ok(())
}
