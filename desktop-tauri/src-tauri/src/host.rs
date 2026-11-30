// The kernel sidecar: spawned with piped stdio, its first stdout line is the
// launch handshake and every later line an act it asks of this shell. stdin is
// the lease — the host drains when this end closes, so it cannot outlive the
// shell that started it.
use serde::Deserialize;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const PROTOCOL_VERSION: u32 = 1;
// A child that never sends a handshake must not grow this process while it
// waits, nor hold the launch open forever.
pub const HANDSHAKE_LIMIT: u64 = 4096;
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
const RETRY_WITHIN: Duration = Duration::from_secs(10);
const MIN_TOKEN_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    pub origin: String,
    pub token: String,
}

/// Why a launch has no kernel. Callers branch on the variant, never on text.
#[derive(Debug)]
pub enum StartError {
    Spawn(String),
    Exited(Option<i32>),
    Timeout,
    Overflow,
    Malformed(String),
}

impl StartError {
    /// The frozen code a caller may branch on: `timeout`, `exited`, `spawn`,
    /// `overflow` or `malformed` (host.md §2.3).
    pub fn code(&self) -> &'static str {
        match self {
            Self::Spawn(_) => "spawn",
            Self::Exited(_) => "exited",
            Self::Timeout => "timeout",
            Self::Overflow => "overflow",
            Self::Malformed(_) => "malformed",
        }
    }
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(why) => write!(f, "the kernel could not be started: {why}"),
            Self::Exited(Some(code)) => {
                write!(f, "the kernel exited with {code} before saying anything")
            }
            Self::Exited(None) => write!(f, "the kernel ended before saying anything"),
            Self::Timeout => write!(
                f,
                "the kernel was still running but sent no handshake within {} s",
                HANDSHAKE_TIMEOUT.as_secs()
            ),
            Self::Overflow => write!(f, "the handshake ran past its limit"),
            Self::Malformed(why) => write!(f, "{why}"),
        }
    }
}

/// Refuses anything it cannot account for, in the frozen order: version,
/// credential, origin, protocol, host, port (host.md §2.2). Each rule reads
/// the field's own type, so a token that is not a string is a missing
/// credential rather than a line that is not JSON.
pub fn parse(line: &str) -> Result<Handshake, String> {
    let body: serde_json::Value =
        serde_json::from_str(line.trim()).map_err(|_| "the handshake was not JSON".to_string())?;
    let version = body.get("version");
    if version.and_then(serde_json::Value::as_u64) != Some(u64::from(PROTOCOL_VERSION)) {
        return Err(format!(
            "unsupported handshake version {}",
            version.map_or_else(|| "(none)".to_string(), ToString::to_string)
        ));
    }
    let token = body
        .get("token")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if token.len() < MIN_TOKEN_LEN {
        return Err("the handshake carried no usable credential".into());
    }
    let origin = body
        .get("origin")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let url: tauri::Url = origin
        .parse()
        .map_err(|_| "the handshake carried no usable origin".to_string())?;
    if url.scheme() != "http" {
        return Err(format!(
            "the handshake named {}:, which this shell does not load",
            url.scheme()
        ));
    }
    if url.host_str() != Some("127.0.0.1") {
        return Err(format!(
            "the handshake named {}, which is not this machine",
            url.host_str().unwrap_or("")
        ));
    }
    let port = url.port().ok_or("the handshake named no port")?;
    Ok(Handshake {
        origin: format!("http://127.0.0.1:{port}"),
        token: token.to_string(),
    })
}

/// Where an act line names one the shell performs; anything else is ignored.
pub fn parse_act(line: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Act {
        act: String,
    }
    serde_json::from_str::<Act>(line.trim()).ok().map(|a| a.act)
}

pub struct Running {
    pub child: Child,
    pub stdin: ChildStdin,
    pub stdout: BufReader<ChildStdout>,
    pub handshake: Handshake,
}

pub type StderrSink = std::sync::Arc<dyn Fn(&[u8]) + Send + Sync>;

pub struct Launch<'a> {
    pub binary: &'a Path,
    pub args: Vec<String>,
    pub system_language: Option<String>,
    pub timeout: Duration,
    pub stderr: StderrSink,
}

// Drained from the moment of the spawn: what a host says before it gives up is
// usually why, and a pipe nobody reads would stall it mid-sentence.
fn drain(stderr: ChildStderr, sink: StderrSink) {
    std::thread::spawn(move || {
        let mut stderr = stderr;
        let mut buf = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                return;
            }
            sink(&buf[..n]);
        }
    });
}

fn spawn(launch: &Launch<'_>) -> Result<Child, StartError> {
    let mut command = Command::new(launch.binary);
    command
        .args(&launch.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(lang) = &launch.system_language {
        command.env("REASONIX_SYSTEM_LANG", lang);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .spawn()
        .map_err(|e| StartError::Spawn(e.to_string()))
}

/// Reads the handshake line: the first newline-terminated line, bounded by
/// the limit. A line that does not end within the limit is an overflow, and a
/// reader that stays silent is a timeout.
fn first_line<R: Read + Send + 'static>(
    reader: R,
    timeout: Duration,
) -> Result<(String, BufReader<R>), StartError> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut line = Vec::new();
        // One byte past the limit: a line of exactly the limit is still
        // within it, and only what exceeds it is an overflow.
        let read = (&mut reader)
            .take(HANDSHAKE_LIMIT + 1)
            .read_until(b'\n', &mut line);
        let _ = tx.send((read, line, reader));
    });
    match rx.recv_timeout(timeout) {
        Err(_) => Err(StartError::Timeout),
        Ok((Err(e), _, _)) => Err(StartError::Malformed(format!("reading the handshake: {e}"))),
        Ok((Ok(0), _, _)) => Err(StartError::Exited(None)),
        Ok((Ok(_), line, reader)) => {
            if line.last() != Some(&b'\n') && line.len() as u64 > HANDSHAKE_LIMIT {
                return Err(StartError::Overflow);
            }
            Ok((String::from_utf8_lossy(&line).into_owned(), reader))
        }
    }
}

fn attempt(launch: &Launch<'_>) -> Result<Running, StartError> {
    let mut child = spawn(launch)?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let stdin = child.stdin.take().expect("stdin is piped");
    drain(
        child.stderr.take().expect("stderr is piped"),
        launch.stderr.clone(),
    );
    let read = first_line(stdout, launch.timeout);
    let (line, stdout) = match read {
        Ok(found) => found,
        Err(StartError::Exited(_)) => {
            let code = child.wait().ok().and_then(|s| s.code());
            return Err(StartError::Exited(code));
        }
        Err(err) => {
            let _ = child.kill();
            // A killed child is reaped here, not left for the app's
            // lifetime while a retry spawns a replacement.
            let _ = child.wait();
            return Err(err);
        }
    };
    let handshake = parse(&line).map_err(|why| {
        let _ = child.kill();
        let _ = child.wait();
        StartError::Malformed(why)
    })?;
    Ok(Running {
        child,
        stdin,
        stdout,
        handshake,
    })
}

/// One more attempt only for a kernel that stopped, or could not be run, soon
/// after it was started: a scanner holding a fresh binary lets go about that fast.
pub fn should_retry(err: &StartError, attempt: u32, elapsed: Duration) -> bool {
    attempt < 2
        && matches!(err, StartError::Exited(_) | StartError::Spawn(_))
        && elapsed <= RETRY_WITHIN
}

pub fn start(launch: &Launch<'_>, on_retry: impl Fn(&StartError)) -> Result<Running, StartError> {
    let mut tries = 0;
    loop {
        tries += 1;
        let began = Instant::now();
        match attempt(launch) {
            Ok(running) => return Ok(running),
            Err(err) if should_retry(&err, tries, began.elapsed()) => {
                on_retry(&err);
                std::thread::sleep(Duration::from_secs(1));
            }
            Err(err) => return Err(err),
        }
    }
}

/// Carries on after the handshake, one act per line. A child writing without
/// newlines is cut at the limit rather than allowed to grow this process.
pub fn read_acts(stdout: BufReader<ChildStdout>, on_act: impl Fn(String) + Send + 'static) {
    std::thread::spawn(move || {
        let mut reader = stdout;
        loop {
            let mut line = Vec::new();
            match (&mut reader)
                .take(HANDSHAKE_LIMIT)
                .read_until(b'\n', &mut line)
            {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    // host.md: a buffer over the limit without a newline is
                    // dropped whole — drain the tail so it cannot come back
                    // around as an act of its own.
                    if line.last() != Some(&b'\n') {
                        discard_to_newline(&mut reader);
                        continue;
                    }
                    if let Some(act) = parse_act(&String::from_utf8_lossy(&line)) {
                        on_act(act);
                    }
                }
            }
        }
    });
}

/// Consumes the tail of an over-limit line, in bounded steps, to its
/// newline or the end of the stream.
fn discard_to_newline(mut reader: &mut BufReader<ChildStdout>) {
    loop {
        let mut discard = Vec::new();
        match (&mut reader)
            .take(HANDSHAKE_LIMIT)
            .read_until(b'\n', &mut discard)
        {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                if discard.last() == Some(&b'\n') {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    /// A reader that blocks instead of answering, like a kernel that starts
    /// and never speaks.
    #[derive(Debug)]
    struct Silent;

    impl Read for Silent {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_secs(5));
            Ok(0)
        }
    }

    fn line(version: u32, origin: &str, token: &str) -> String {
        format!("{{\"version\":{version},\"origin\":\"{origin}\",\"token\":\"{token}\"}}\n")
    }

    #[test]
    fn parse_accepts_a_loopback_handshake() {
        let bound = parse(&line(1, "http://127.0.0.1:5281", TOKEN)).expect("parses");
        assert_eq!(
            bound,
            Handshake {
                origin: "http://127.0.0.1:5281".into(),
                token: TOKEN.into()
            }
        );
    }

    #[test]
    fn parse_normalises_the_origin() {
        let bound = parse(&line(1, "http://127.0.0.1:5281/", TOKEN)).expect("parses");
        assert_eq!(bound.origin, "http://127.0.0.1:5281");
    }

    #[test]
    fn parse_refuses_what_it_cannot_account_for() {
        assert!(parse("not json").is_err());
        assert!(parse(&line(2, "http://127.0.0.1:5281", TOKEN)).is_err());
        assert!(parse(&line(1, "http://127.0.0.1:5281", "short")).is_err());
        assert!(parse(&line(1, "https://127.0.0.1:5281", TOKEN)).is_err());
        assert!(parse(&line(1, "http://localhost:5281", TOKEN)).is_err());
        assert!(parse(&line(1, "http://0.0.0.0:5281", TOKEN)).is_err());
        assert!(parse(&line(1, "http://127.0.0.1", TOKEN)).is_err());
    }

    #[test]
    fn a_credential_of_exactly_thirty_two_characters_is_accepted() {
        let short = "a".repeat(31);
        let exact = "a".repeat(32);
        assert!(parse(&line(1, "http://127.0.0.1:5281", &short)).is_err());
        assert!(parse(&line(1, "http://127.0.0.1:5281", &exact)).is_ok());
    }

    #[test]
    fn a_field_of_the_wrong_type_is_refused_by_its_own_rule() {
        // A version that is not the number one, a token that is not a string
        // and an origin that is not a string are each their own refusal.
        assert!(parse(r#"{"version":"1","origin":"http://127.0.0.1:5281","token":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#).is_err());
        assert!(
            parse(r#"{"version":1,"origin":"http://127.0.0.1:5281","token":12345678901234567890}"#)
                .is_err()
        );
        assert!(
            parse(r#"{"version":1,"origin":12345,"token":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#)
                .is_err()
        );
    }

    #[test]
    fn the_limit_and_the_timeout_are_the_frozen_ones() {
        assert_eq!(HANDSHAKE_LIMIT, 4096);
        assert_eq!(HANDSHAKE_TIMEOUT, Duration::from_secs(60));
        assert_eq!(PROTOCOL_VERSION, 1);
    }

    #[test]
    fn a_line_past_the_limit_is_an_overflow() {
        let long = vec![b'x'; HANDSHAKE_LIMIT as usize + 16];
        let err = first_line(Cursor::new(long), Duration::from_secs(5)).unwrap_err();
        assert_eq!(err.code(), "overflow");
    }

    #[test]
    fn a_line_within_the_limit_is_read() {
        let short = vec![b'x'; HANDSHAKE_LIMIT as usize - 1];
        let (line, _) = first_line(Cursor::new(short), Duration::from_secs(5)).expect("reads");
        assert_eq!(line.len(), HANDSHAKE_LIMIT as usize - 1);
    }

    #[test]
    fn a_silent_kernel_is_a_timeout() {
        // A reader that never delivers is what a kernel that starts but never
        // speaks looks like.
        let err = first_line(Silent, Duration::from_millis(50)).unwrap_err();
        assert_eq!(err.code(), "timeout");
    }

    #[test]
    fn an_empty_stream_is_an_early_exit() {
        let err = first_line(&b""[..], Duration::from_secs(5)).unwrap_err();
        assert_eq!(err.code(), "exited");
    }

    #[test]
    fn the_codes_are_the_frozen_five() {
        assert_eq!(StartError::Timeout.code(), "timeout");
        assert_eq!(StartError::Exited(Some(1)).code(), "exited");
        assert_eq!(StartError::Spawn("busy".into()).code(), "spawn");
        assert_eq!(StartError::Overflow.code(), "overflow");
        assert_eq!(StartError::Malformed("bad".into()).code(), "malformed");
    }

    #[test]
    fn parse_never_repeats_the_credential() {
        let err = parse(&line(2, "http://127.0.0.1:5281", TOKEN)).unwrap_err();
        assert!(!err.contains(TOKEN));
    }

    #[test]
    fn parse_act_reads_only_named_acts() {
        assert_eq!(parse_act("{\"act\":\"show\"}\n"), Some("show".into()));
        assert_eq!(parse_act("{\"other\":1}"), None);
        assert_eq!(parse_act("garbage"), None);
    }

    #[test]
    fn retry_is_once_and_only_for_an_early_stop() {
        let soon = Duration::from_secs(1);
        assert!(should_retry(&StartError::Exited(Some(1)), 1, soon));
        assert!(should_retry(&StartError::Spawn("busy".into()), 1, soon));
        assert!(!should_retry(&StartError::Exited(Some(1)), 2, soon));
        assert!(!should_retry(&StartError::Timeout, 1, soon));
        assert!(!should_retry(
            &StartError::Exited(Some(1)),
            1,
            Duration::from_secs(30)
        ));
    }

    #[test]
    fn a_malformed_or_overflowing_handshake_is_never_retried() {
        let soon = Duration::from_secs(1);
        assert!(!should_retry(&StartError::Malformed("bad".into()), 1, soon));
        assert!(!should_retry(&StartError::Overflow, 1, soon));
    }

    #[test]
    fn the_retry_window_is_ten_seconds() {
        assert!(should_retry(
            &StartError::Exited(Some(1)),
            1,
            Duration::from_millis(10_000)
        ));
        assert!(!should_retry(
            &StartError::Exited(Some(1)),
            1,
            Duration::from_millis(10_001)
        ));
    }
}
