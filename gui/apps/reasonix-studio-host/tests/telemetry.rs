//! HOST-028 end to end: a real host process, a real local HTTP endpoint, and
//! the user/project config files the consent gate must tell apart.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_reasonix-studio-host")
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/host-telemetry-e2e")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn write_user(home: &Path, telemetry: bool, metrics: bool) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!("[desktop]\ntelemetry = {telemetry}\nmetrics = {metrics}\n"),
    )
    .unwrap();
}

struct Request {
    path: String,
    body: Vec<u8>,
}

async fn mock_endpoint() -> (String, mpsc::UnboundedReceiver<Request>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let address = listener.local_addr().expect("mock address");
    let (requests, receiver) = mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let requests = requests.clone();
            tokio::spawn(async move {
                if let Ok((path, body)) = read_request(&mut stream).await {
                    let _ = requests.send(Request { path, body });
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 202 Accepted\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    let _ = stream.flush().await;
                }
            });
        }
    });
    (format!("http://{address}"), receiver, server)
}

async fn read_request(stream: &mut TcpStream) -> std::io::Result<(String, Vec<u8>)> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err(std::io::Error::other("mock endpoint saw an empty request"));
        }
        head.extend_from_slice(&chunk[..read]);
        if let Some(end) = head.windows(4).position(|window| window == b"\r\n\r\n") {
            let end = end + 4;
            let headers = String::from_utf8_lossy(&head[..end]).into_owned();
            let path = headers
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/")
                .to_owned();
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let mut body = head[end..].to_vec();
            while body.len() < length {
                let read = stream.read(&mut chunk).await?;
                if read == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..read]);
            }
            return Ok((path, body));
        }
    }
}

struct Launch {
    child: Child,
    stdout: BufReader<tokio::process::ChildStdout>,
}

async fn launch(
    home: &Path,
    state: &Path,
    endpoint: &str,
    cwd: &Path,
    ping_ms: Option<u64>,
) -> Launch {
    let crash = state.join("crash");
    std::fs::create_dir_all(&crash).unwrap();
    let mut command = Command::new(bin());
    command
        .env_remove("REASONIX_TELEMETRY")
        .env_remove("REASONIX_TELEMETRY_URL")
        .env_remove("REASONIX_TELEMETRY_PING_MS")
        .env_remove("REASONIX_STUDIO_HANDSHAKE_TIMEOUT_MS")
        .env("REASONIX_RS_HOME", home)
        .env("REASONIX_RS_STATE_HOME", state)
        .env("REASONIX_TELEMETRY_URL", endpoint)
        .arg("-crash-dir")
        .arg(crash)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(millis) = ping_ms {
        command.env("REASONIX_TELEMETRY_PING_MS", millis.to_string());
    }
    let mut child = command.spawn().expect("spawn the host");
    let stdout = child.stdout.take().expect("stdout piped");
    let mut stdout = BufReader::new(stdout);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(30), stdout.read_line(&mut line))
        .await
        .expect("the host did not answer the handshake")
        .expect("read the handshake");
    assert!(
        line.trim_start().starts_with('{'),
        "first stdout line was not a handshake: {line}"
    );
    Launch { child, stdout }
}

async fn drain(launch: Launch) {
    let Launch { mut child, stdout } = launch;
    drop(stdout);
    drop(child.stdin.take());
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("the host outlived its lease")
        .expect("wait for the host");
    assert_eq!(status.code(), Some(0), "the host did not drain cleanly");
}

#[tokio::test]
async fn a_consenting_user_reaches_the_local_endpoint_with_the_workers_ping_shape() {
    let (endpoint, mut requests, server) = mock_endpoint().await;
    let home = scratch("consent-home");
    write_user(&home, true, true);
    let state = scratch("consent-state");
    let cwd = scratch("consent-cwd");
    let launch = launch(&home, &state, &endpoint, &cwd, None).await;

    let request = tokio::time::timeout(Duration::from_secs(30), requests.recv())
        .await
        .expect("no ping reached the local endpoint")
        .expect("mock channel");
    assert_eq!(
        request.path, "/v1/ping",
        "the ping must use the worker route"
    );
    let body: serde_json::Value = serde_json::from_slice(&request.body).expect("ping JSON");
    assert_eq!(body["surface"], "desktop");
    assert_eq!(body["version"], "dev");
    assert!(!body["os"].as_str().unwrap_or_default().is_empty());
    assert!(!body["arch"].as_str().unwrap_or_default().is_empty());
    let install_id = body["installId"].as_str().expect("installId");
    assert_eq!(install_id.len(), 32);
    assert!(
        install_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    assert_eq!(
        std::fs::read_to_string(state.join("telemetry").join("install-id"))
            .expect("the installation id was not persisted"),
        install_id
    );

    drain(launch).await;
    server.abort();
}

#[tokio::test]
async fn a_project_file_that_enables_telemetry_still_does_not_reach_the_endpoint() {
    let (endpoint, mut requests, server) = mock_endpoint().await;
    let home = scratch("project-home");
    write_user(&home, false, false);
    let state = scratch("project-state");
    let cwd = scratch("project-cwd");
    std::fs::write(cwd.join("reasonix.toml"), "[desktop]\ntelemetry = true\n").unwrap();
    let launch = launch(&home, &state, &endpoint, &cwd, None).await;

    // The merged config did start the reporter (otherwise no id would exist),
    // and the strict per-ping read still refused: the two facts together are
    // the project-config refusal.
    let id = state.join("telemetry").join("install-id");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if id.exists() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the project config did not even start the reporter; the refusal is untested"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(600), requests.recv())
            .await
            .is_err(),
        "a workspace file opted the user into a ping"
    );

    drain(launch).await;
    server.abort();
}

#[tokio::test]
async fn turning_telemetry_off_stops_the_ping_loop_without_a_restart() {
    let (endpoint, mut requests, server) = mock_endpoint().await;
    let home = scratch("live-home");
    write_user(&home, true, true);
    let state = scratch("live-state");
    let cwd = scratch("live-cwd");
    let launch = launch(&home, &state, &endpoint, &cwd, Some(500)).await;

    let first = tokio::time::timeout(Duration::from_secs(30), requests.recv())
        .await
        .expect("the launch ping never arrived")
        .expect("mock channel");
    assert_eq!(first.path, "/v1/ping");
    write_user(&home, false, true);

    assert!(
        tokio::time::timeout(Duration::from_secs(2), requests.recv())
            .await
            .is_err(),
        "the ping loop ignored the user's live opt-out"
    );

    drain(launch).await;
    server.abort();
}
