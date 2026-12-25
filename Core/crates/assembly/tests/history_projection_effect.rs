//! `/history/search` at its final boundary: the composition root binds the
//! history projection, so a transcript that was already on disk reaches an HTTP
//! answer through the booted router. Nothing here installs a catalog by hand — a
//! boot that binds none cannot answer, which is the defect this file keeps away.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// One raw HTTP/1.1 GET over a real socket, because the assembly crate wires no
/// test transport of its own.
async fn get(addr: std::net::SocketAddr, path: &str, token: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nCookie: reasonix_token={token}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("a response head");
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("a status code");
    (status, body.to_owned())
}

/// The roots are process-wide, so the fixture pins a scratch install and puts
/// back what it found.
struct Install {
    dir: tempfile::TempDir,
    previous: Vec<(&'static str, Option<OsString>)>,
}

impl Install {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("scratch");
        let pins = [
            ("REASONIX_RS_HOME", dir.path().join("home")),
            ("REASONIX_RS_STATE_HOME", dir.path().join("state")),
            ("REASONIX_RS_CACHE_HOME", dir.path().join("cache")),
        ];
        let mut previous = Vec::new();
        for (name, value) in pins {
            previous.push((name, std::env::var_os(name)));
            unsafe { std::env::set_var(name, &value) };
            std::fs::create_dir_all(value).expect("root");
        }
        Self { dir, previous }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        for (name, value) in self.previous.iter_mut() {
            match value.take() {
                Some(stored) => unsafe { std::env::set_var(name, stored) },
                None => unsafe { std::env::remove_var(name) },
            }
        }
    }
}

/// Boots the real composition root, serves the router it returns, and asks the
/// hub's search route what the projection holds.
#[tokio::test]
async fn a_transcript_on_disk_before_the_boot_answers_a_history_search() {
    let install = Install::new();
    let cwd = install.path("cwd");
    std::fs::create_dir_all(&cwd).expect("cwd");
    let sessions = install.path("state").join("sessions");
    std::fs::create_dir_all(&sessions).expect("sessions");
    std::fs::write(
        sessions.join("cordite.jsonl"),
        "{\"role\":\"user\",\"content\":\"the cordite is buried under the third line\"}\n\
         {\"role\":\"assistant\",\"content\":\"dug it out of the cordite heap\"}\n",
    )
    .expect("transcript");

    let boot = reasonix_assembly::host::prepare(reasonix_assembly::host::HostBootOptions {
        page: None,
        token: String::new(),
        token_mode: false,
        listen_addr: None,
        app_exe: PathBuf::new(),
        on_phase: Arc::new(|_phase| {}),
        on_log: Arc::new(|_line| {}),
        cwd,
        supervised: false,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        install: None,
        studio_crash_dir: None,
        grants: reasonix_assembly::host::HostGrants::NONE,
    })
    .await
    .expect("the host boots");

    let addr = boot.listener.local_addr().expect("bound addr");
    let token = boot.token.clone();
    tokio::spawn(async move {
        let _ = axum::serve(boot.listener, boot.router).await;
    });

    // The scan is the boot's own work, off its path: the answer appears when the
    // projection has read the transcript, so the wait is for that, not for a
    // handler the test drove itself.
    let mut last = String::new();
    let mut status = 0;
    for _ in 0..150 {
        let (code, body) = get(addr, "/history/search?q=cordite", &token).await;
        let answered: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        let whole = answered["index"]["partial"].as_bool() == Some(false)
            && !answered["hits"].as_array().is_some_and(|h| h.is_empty());
        status = code;
        last = body;
        if whole {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(status, 200, "the search route answered: {last}");
    let answer: serde_json::Value = serde_json::from_str(&last).expect("a json answer");
    let hits = answer["hits"].as_array().expect("a hits array");
    assert!(
        !hits.is_empty(),
        "the transcript on disk never reached the answer: {last}"
    );
    let snippet = hits[0]["snippet"].as_str().expect("a hit snippet");
    assert!(
        snippet.to_lowercase().contains("cordite"),
        "the hit carries no passage of what matched: {snippet}"
    );
    assert_eq!(hits[0]["path"].as_str().unwrap_or_default(), {
        sessions
            .join("cordite.jsonl")
            .to_string_lossy()
            .into_owned()
    });
    assert_eq!(
        answer["index"]["partial"].as_bool(),
        Some(false),
        "the answer came back while the projection was still building: {last}"
    );
    assert!(
        answer["index"]["indexed"].as_i64().unwrap_or(0) >= 1,
        "the counters say nothing was indexed: {last}"
    );
}
