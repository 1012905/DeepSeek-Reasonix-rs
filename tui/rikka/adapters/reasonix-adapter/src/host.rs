//! Studio host 子进程：唯一入口是命令行给出的 host 程序路径。
//!
//! 上游契约 `docs/contracts/host.md`：host 绑定 loopback 后往 stdout 写一行
//! `{"version":1,"origin":"http://127.0.0.1:<port>","token":"<64 hex>"}`；stdin
//! 是父进程租约，关闭它 host 才退出；握手之后 stdout 只承载 act 行。
//!
//! 不带 `--host-home` 时不设置 `REASONIX_HOME`，host 用平台默认 home，
//! 与 Studio GUI 共用同一份数据。适配器不探测、不扫描自己的 host。

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::config::Config;

/// 握手行上限，与 shell 侧同一常量
const HANDSHAKE_LIMIT: u64 = 4096;
/// host 要先加载配置、建 runtime 才 bind，超时给到 shell 的默认值
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// 关掉租约后等 host 自己收尾的时间
const DRAIN: Duration = Duration::from_secs(5);
/// stderr 只留尾部：诊断够用，长时间运行也不会攒满内存
const STDERR_TAIL_BYTES: usize = 2048;
/// 握手承诺的版本
const HANDSHAKE_VERSION: u64 = 1;
/// 令牌最短长度，与 shell 的接受规则一致
const MIN_TOKEN_LEN: usize = 32;

/// 一次 host 启动给出的连接信息：loopback origin、本次启动的凭证，以及
/// Windows 上 hook 到的 host 进程 id（用于接管时等旧 host 释放 lease）。
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub origin: String,
    pub token: Zeroizing<String>,
    pub pid: Option<u32>,
}

/// 活着的 host 进程：退出前关掉 `stdin`（租约），host 才有序收尾。
#[derive(Debug)]
pub struct Host {
    endpoint: Endpoint,
    child: Child,
    stdin: Option<ChildStdin>,
    stderr: Arc<Mutex<Vec<u8>>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        // 接管被 abort、rebind 失败等路径会把 Host 直接丢掉；不能留下
        // 一个还占着 home / lease 的子进程。
        let _ = self.child.start_kill();
    }
}

impl Host {
    pub async fn start(config: &Config) -> Result<Self, String> {
        let started = Instant::now();
        config.validate()?;
        let binary = config.host_bin.as_path();
        if !binary.is_file() {
            return Err(format!("host binary {} does not exist", binary.display()));
        }
        let home = config.host_home.as_deref();
        if let Some(home) = home {
            std::fs::create_dir_all(home)
                .map_err(|error| format!("create host data dir {}: {error}", home.display()))?;
        }

        let mut child = spawn_host(binary, home)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "host stdout is not piped".to_string())?;
        let (stderr, stderr_task) = drain_stderr(
            child
                .stderr
                .take()
                .ok_or_else(|| "host stderr is not piped".to_string())?,
        );
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "host stdin is not piped".to_string())?;

        let mut stdout = BufReader::new(stdout);
        let line = match tokio::time::timeout(HANDSHAKE_TIMEOUT, read_handshake(&mut stdout)).await
        {
            Ok(Ok(line)) => line,
            Ok(Err(error)) => return Err(abort(child, error, &stderr, stderr_task).await),
            Err(_) => {
                let error = format!(
                    "host sent no handshake within {} s",
                    HANDSHAKE_TIMEOUT.as_secs()
                );
                return Err(abort(child, error, &stderr, stderr_task).await);
            }
        };
        let endpoint = match parse_handshake(&line, child.id()) {
            Ok(endpoint) => endpoint,
            Err(error) => return Err(abort(child, error, &stderr, stderr_task).await),
        };
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis(),
            "host listening on {}",
            endpoint.origin
        );
        // 握手之后 stdout 只有 act 行：不读走会撑满管道把 host 卡在写操作上
        tokio::spawn(drain_acts(stdout));
        Ok(Self {
            endpoint,
            child,
            stdin: Some(stdin),
            stderr,
        })
    }

    pub fn endpoint(&self) -> Endpoint {
        self.endpoint.clone()
    }

    /// 关租约让 host 有序收尾；超时仍在就直接杀。
    pub async fn shutdown(&mut self) {
        drop(self.stdin.take());
        if tokio::time::timeout(DRAIN, self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
            let _ = self.child.wait().await;
        }
        let tail = stderr_tail(&self.stderr);
        if !tail.is_empty() {
            tracing::debug!("host stderr: {tail}");
        }
    }
}

fn spawn_host(binary: &Path, home: Option<&Path>) -> Result<Child, String> {
    let mut command = Command::new(binary);
    // 显式 home 才设置 REASONIX_HOME；不设置时继承环境，host 用默认 home，
    // 也就是 Studio GUI 用的那一份
    if let Some(home) = home {
        command.env("REASONIX_HOME", home);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .spawn()
        .map_err(|error| format!("spawn host {}: {error}", binary.display()))
}

/// 读握手行：第一行必须在上限内结束，否则按溢出拒绝。
async fn read_handshake<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<String, String> {
    let mut line = Vec::new();
    let read = reader
        .take(HANDSHAKE_LIMIT + 1)
        .read_until(b'\n', &mut line)
        .await
        .map_err(|error| format!("read host handshake: {error}"))?;
    if read == 0 {
        return Err("host exited before it said anything".into());
    }
    if line.last() != Some(&b'\n') && read as u64 > HANDSHAKE_LIMIT {
        return Err("host handshake ran past its limit".into());
    }
    String::from_utf8(line).map_err(|_| "host handshake was not UTF-8".to_string())
}

/// 接受规则的顺序与 shell 一致：版本、凭证、origin、协议、主机、端口。
fn parse_handshake(line: &str, pid: Option<u32>) -> Result<Endpoint, String> {
    let body: Value =
        serde_json::from_str(line.trim()).map_err(|_| "host handshake was not JSON".to_string())?;
    let version = body.get("version").and_then(Value::as_u64);
    if version != Some(HANDSHAKE_VERSION) {
        return Err(format!(
            "unsupported host handshake version {}",
            version.map_or_else(|| "(none)".to_string(), |value| value.to_string())
        ));
    }
    let token = body
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if token.len() < MIN_TOKEN_LEN {
        return Err("host handshake carried no usable credential".into());
    }
    let origin = body
        .get("origin")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Ok(Endpoint {
        origin: parse_origin(origin)?,
        token: Zeroizing::new(token.to_owned()),
        pid,
    })
}

/// origin 只接受 `http://127.0.0.1:<port>`，规范化掉尾斜杠。
fn parse_origin(raw: &str) -> Result<String, String> {
    let rest = raw
        .strip_prefix("http://127.0.0.1:")
        .ok_or_else(|| format!("host handshake origin `{raw}` is not a loopback http origin"))?;
    let port: u16 = rest
        .strip_suffix('/')
        .unwrap_or(rest)
        .parse()
        .map_err(|_| format!("host handshake origin `{raw}` names no usable port"))?;
    if port == 0 {
        return Err(format!("host handshake origin `{raw}` names port zero"));
    }
    Ok(format!("http://127.0.0.1:{port}"))
}

/// 后台读走 act 行；适配器不执行任何 act，只为不让管道堵住。
async fn drain_acts(mut stdout: BufReader<ChildStdout>) {
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut stdout)
            .take(HANDSHAKE_LIMIT)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

fn drain_stderr(
    mut stderr: impl AsyncRead + Unpin + Send + 'static,
) -> (Arc<Mutex<Vec<u8>>>, JoinHandle<()>) {
    let tail = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&tail);
    let task = tokio::spawn(async move {
        let mut chunk = [0u8; 512];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(read) => {
                    let Ok(mut tail) = sink.lock() else { return };
                    tail.extend_from_slice(&chunk[..read]);
                    let overflow = tail.len().saturating_sub(STDERR_TAIL_BYTES);
                    if overflow > 0 {
                        tail.drain(..overflow);
                    }
                }
            }
        }
    });
    (tail, task)
}

fn stderr_tail(stderr: &Arc<Mutex<Vec<u8>>>) -> String {
    stderr
        .lock()
        .map(|tail| String::from_utf8_lossy(&tail).trim().to_string())
        .unwrap_or_default()
}

/// 失败收尾：杀掉还在跑的 host，把 stderr 尾巴并进错误。
async fn abort(
    mut child: Child,
    message: String,
    stderr: &Arc<Mutex<Vec<u8>>>,
    stderr_task: JoinHandle<()>,
) -> String {
    let _ = child.kill().await;
    let _ = child.wait().await;
    // 子进程退出会关掉 stderr 管道，等读任务收尾；遗留子进程占着管道时用 DRAIN 兜底
    let _ = tokio::time::timeout(DRAIN, stderr_task).await;
    let tail = stderr_tail(stderr);
    if tail.is_empty() {
        message
    } else {
        format!("{message}: {tail}")
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use tokio::io::{AsyncBufRead, AsyncRead};

    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    /// 启动后一直不说话：start 的超时就是等它。
    struct Silent;

    impl AsyncRead for Silent {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    impl AsyncBufRead for Silent {
        fn poll_fill_buf(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
            Poll::Pending
        }

        fn consume(self: Pin<&mut Self>, _amount: usize) {}
    }

    fn line(version: u64, origin: &str, token: &str) -> String {
        format!("{{\"version\":{version},\"origin\":\"{origin}\",\"token\":\"{token}\"}}\n")
    }

    #[test]
    fn accepts_a_loopback_handshake() {
        let endpoint =
            parse_handshake(&line(1, "http://127.0.0.1:5281", TOKEN), Some(42)).expect("parses");
        assert_eq!(endpoint.origin, "http://127.0.0.1:5281");
        assert_eq!(endpoint.token.as_str(), TOKEN);
        assert_eq!(endpoint.pid, Some(42));
    }

    #[test]
    fn normalises_a_trailing_slash() {
        let endpoint =
            parse_handshake(&line(1, "http://127.0.0.1:5281/", TOKEN), None).expect("parses");
        assert_eq!(endpoint.origin, "http://127.0.0.1:5281");
        assert_eq!(endpoint.pid, None);
    }

    #[test]
    fn refuses_what_it_cannot_account_for() {
        assert!(parse_handshake("not json", None).is_err());
        assert!(parse_handshake(&line(2, "http://127.0.0.1:5281", TOKEN), None).is_err());
        assert!(parse_handshake(&line(1, "http://127.0.0.1:5281", "short"), None).is_err());
        assert!(parse_handshake(&line(1, "https://127.0.0.1:5281", TOKEN), None).is_err());
        assert!(parse_handshake(&line(1, "http://localhost:5281", TOKEN), None).is_err());
        assert!(parse_handshake(&line(1, "http://0.0.0.0:5281", TOKEN), None).is_err());
        assert!(parse_handshake(&line(1, "http://127.0.0.1", TOKEN), None).is_err());
        assert!(parse_handshake(&line(1, "http://127.0.0.1:0", TOKEN), None).is_err());
        assert!(parse_handshake(&line(1, "http://127.0.0.1:5281/path", TOKEN), None).is_err());
    }

    #[tokio::test]
    async fn a_line_past_the_limit_is_refused() {
        let long = vec![b'x'; HANDSHAKE_LIMIT as usize + 16];
        let mut reader = BufReader::new(long.as_slice());
        assert!(
            read_handshake(&mut reader)
                .await
                .unwrap_err()
                .contains("limit")
        );
    }

    #[tokio::test]
    async fn a_line_within_the_limit_is_read() {
        let short = vec![b'x'; HANDSHAKE_LIMIT as usize - 1];
        let mut reader = BufReader::new(short.as_slice());
        assert_eq!(
            read_handshake(&mut reader).await.expect("reads").len(),
            HANDSHAKE_LIMIT as usize - 1
        );
    }

    #[tokio::test]
    async fn an_empty_stream_is_an_early_exit() {
        let mut reader = BufReader::new(&b""[..]);
        assert!(
            read_handshake(&mut reader)
                .await
                .unwrap_err()
                .contains("exited")
        );
    }

    #[tokio::test]
    async fn a_silent_host_times_out() {
        let mut reader = BufReader::new(Silent);
        let waited = tokio::time::timeout(Duration::from_millis(50), read_handshake(&mut reader));
        assert!(
            waited.await.is_err(),
            "a host that never speaks must time out"
        );
    }
}
