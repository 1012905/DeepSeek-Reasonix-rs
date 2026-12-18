//! The kernel-side serve frontend: the binary links the crate that may boot a
//! host, and the CLI passes it the argv it already validated.
//!
//! `reasonix serve` and `reasonix web` share this boot. The listener is bound
//! by `assembly::host::prepare`, which also owns the twelve-phase startup, the
//! router, and the graceful drain; this module owns the token, the port/pid
//! files, and the two stdout lines the person at the terminal needs.

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reasonix_assembly::host::{self, BootError, HostBootOptions, HostGrants};
use reasonix_cli::{BuildInfo, HostFrontend, ServeAuth, ServeOptions};

/// The binary's host: boots the assembly composition for `serve`/`web`.
pub struct AssemblyHost;

impl HostFrontend for AssemblyHost {
    fn serve(&self, opts: ServeOptions) -> i32 {
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(err) => {
                eprintln!("serve: cannot start the async runtime: {err}");
                return 1;
            }
        };
        runtime.block_on(async move {
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let signals = tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    let _ = stop.send(());
                }
            });
            let code = run_serve(opts, async move {
                let _ = stopped.await;
            })
            .await;
            signals.abort();
            code
        })
    }
}

/// Boots, announces, and serves one launch until `shutdown` completes.
///
/// Kept separate from [`AssemblyHost::serve`] so an in-process test can pass
/// its own shutdown instead of waiting for a terminal signal.
pub(crate) async fn run_serve(
    opts: ServeOptions,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> i32 {
    let (token, generated) = match resolved_token(&opts.auth) {
        Ok(resolved) => resolved,
        Err(err) => {
            eprintln!("serve: {err}");
            return 2;
        }
    };
    let token_mode = matches!(opts.auth, ServeAuth::Token { .. });
    let boot = match host::prepare(HostBootOptions {
        page: opts.page.clone(),
        token,
        token_mode,
        listen_addr: Some(opts.addr.clone()),
        app_exe: PathBuf::new(),
        on_phase: Arc::new(|phase: &str| eprintln!("serve: {phase}")),
        on_log: Arc::new(|line: &str| eprintln!("serve: {line}")),
        cwd: opts.dir.clone(),
        supervised: false,
        version: BuildInfo::from_build().version,
        install: None,
        // A terminal launch has no shell-owned logs folder, so the logs route
        // refuses the question by name.
        studio_crash_dir: None,
        // `reasonix serve` is a networked host: it opens no editing surface
        // (Go's serve_frontend.go grants nothing either).
        grants: HostGrants::NONE,
    })
    .await
    {
        Ok(boot) => boot,
        Err(BootError::Bind(message) | BootError::Auth(message)) => {
            eprintln!("serve: {message}");
            return 2;
        }
        Err(err) => {
            eprintln!("serve: {err}");
            return 1;
        }
    };

    let port = match boot.listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(err) => {
            eprintln!("serve: cannot read the bound address: {err}");
            return 1;
        }
    };
    let mut cleanup = FileCleanup::default();
    // The port file is the readiness signal a consumer polls, so it is written
    // last: once a port appears, the pid file it pairs with is already there.
    if let Err(err) = write_state_file(
        &mut cleanup,
        opts.pid_file.as_deref(),
        &format!("{}\n", std::process::id()),
    ) {
        eprintln!("serve: cannot write the pid file: {err}");
        return 1;
    }
    if let Err(err) = write_state_file(
        &mut cleanup,
        opts.port_file.as_deref(),
        &format!("{port}\n"),
    ) {
        eprintln!("serve: cannot write the port file: {err}");
        return 1;
    }

    println!("serve listening on {}", boot.origin);
    if generated {
        println!("serve token: {}", boot.token);
    }

    let result = host::serve_until(boot, shutdown).await;
    drop(cleanup);
    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("serve: {err}");
            1
        }
    }
}

/// Resolves the credential the gate will check and whether this launch minted
/// it. An empty token means "let `prepare` generate one".
fn resolved_token(auth: &ServeAuth) -> Result<(String, bool), String> {
    match auth {
        ServeAuth::None => Ok((String::new(), false)),
        ServeAuth::Token { token, token_file } => {
            if let Some(token) = token {
                if token_file.is_some() {
                    return Err(
                        "--token and --token-file name the token twice; give one".to_owned()
                    );
                }
                let token = token.trim();
                if token.is_empty() {
                    return Err("--token is empty".to_owned());
                }
                return Ok((token.to_owned(), false));
            }
            match token_file {
                Some(path) => {
                    let text = std::fs::read_to_string(path).map_err(|err| {
                        format!("cannot read --token-file {}: {err}", path.display())
                    })?;
                    let token = text.trim();
                    if token.is_empty() {
                        return Err(format!("--token-file {} is empty", path.display()));
                    }
                    Ok((token.to_owned(), false))
                }
                // Nothing stated: `prepare` mints a 256-bit token and the
                // second stdout line tells the person what it is.
                None => Ok((String::new(), true)),
            }
        }
    }
}

/// Removes the port and pid files when the launch ends.
#[derive(Default)]
struct FileCleanup {
    paths: Vec<PathBuf>,
}

impl Drop for FileCleanup {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Writes one state file through a same-directory temporary and a rename, so a
/// reader never sees a half-written port or pid.
fn write_state_file(
    cleanup: &mut FileCleanup,
    path: Option<&Path>,
    contents: &str,
) -> io::Result<()> {
    let Some(path) = path else {
        return Ok(());
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state".to_owned());
    let temp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
    std::fs::write(&temp, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
    }
    // Windows refuses a rename onto an existing name; removing first still
    // leaves the temporary as the only complete copy a reader could open.
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&temp, path)?;
    cleanup.paths.push(path.to_path_buf());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream as StdTcpStream;
    use std::time::Duration;

    use reasonix_testkit::isolation::install_isolated_user_state;

    use super::*;

    const TOKEN: &str = "wave21-test-token";

    #[test]
    fn a_missing_token_asks_prepare_to_mint_one_and_an_empty_one_is_refused() {
        assert_eq!(
            resolved_token(&ServeAuth::Token {
                token: None,
                token_file: None,
            }),
            Ok((String::new(), true))
        );
        assert!(
            resolved_token(&ServeAuth::Token {
                token: Some("  ".to_owned()),
                token_file: None,
            })
            .is_err()
        );
        assert_eq!(resolved_token(&ServeAuth::None), Ok((String::new(), false)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn serve_boots_on_an_ephemeral_loopback_port_and_status_requires_the_token() {
        let _isolation = install_isolated_user_state().expect("isolate user state");
        let root = std::env::temp_dir().join(format!("reasonix-serve-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let workspace = root.join("workspace");
        let page = root.join("page");
        std::fs::create_dir_all(&workspace).expect("workspace");
        std::fs::create_dir_all(&page).expect("page");
        std::fs::write(
            page.join("index.html"),
            "<!doctype html><title>wave21</title>",
        )
        .expect("page index");
        let port_file = root.join("serve.port");
        let pid_file = root.join("serve.pid");

        let opts = ServeOptions {
            addr: "127.0.0.1:0".to_owned(),
            auth: ServeAuth::Token {
                token: Some(TOKEN.to_owned()),
                token_file: None,
            },
            dir: workspace.clone(),
            page: Some(page),
            port_file: Some(port_file.clone()),
            pid_file: Some(pid_file.clone()),
        };
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(run_serve(opts, async move {
            let _ = stopped.await;
        }));

        let port = wait_for_port(&port_file, &task).await;
        assert_eq!(
            std::fs::read_to_string(&pid_file).expect("pid file"),
            format!("{}\n", std::process::id())
        );
        // `/status` is a runtime route; open the workspace runtime first, the
        // same way a pane does, and then the tokenless check can see a 401
        // instead of the no-runtime 503.
        let root = workspace.to_string_lossy().replace('\\', "/");
        let opened = http_request(
            port,
            "POST",
            "/runtimes",
            Some(TOKEN),
            Some(format!("{{\"root\":\"{root}\"}}")),
        );
        assert!(
            opened.starts_with("HTTP/1.1 200"),
            "opening the runtime should be 200, got:\n{opened}"
        );
        let with_token = http_request(port, "GET", "/status", Some(TOKEN), None);
        assert!(
            with_token.starts_with("HTTP/1.1 200"),
            "token request should be 200, got:\n{with_token}"
        );
        let without_token = http_request(port, "GET", "/status", None, None);
        assert!(
            without_token.starts_with("HTTP/1.1 401"),
            "tokenless request should be 401, got:\n{without_token}"
        );

        let _ = stop.send(());
        let code = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("serve task stops")
            .expect("serve task joins");
        assert_eq!(code, 0);
        assert!(!port_file.exists(), "port file removed on exit");
        assert!(!pid_file.exists(), "pid file removed on exit");
        let _ = std::fs::remove_dir_all(&root);
    }

    async fn wait_for_port(path: &Path, task: &tokio::task::JoinHandle<i32>) -> u16 {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if task.is_finished() {
                panic!("serve exited before writing its port file");
            }
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(port) = text.trim().parse::<u16>()
            {
                return port;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "port file was not written in time"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn http_request(
        port: u16,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<String>,
    ) -> String {
        let mut stream = StdTcpStream::connect(("127.0.0.1", port)).expect("connect");
        let auth = token
            .map(|token| format!("Authorization: Bearer {token}\r\n"))
            .unwrap_or_default();
        let body = body.unwrap_or_default();
        let content_type = if body.is_empty() {
            String::new()
        } else {
            "Content-Type: application/json\r\n".to_owned()
        };
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}{content_type}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("write request");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read response");
        String::from_utf8_lossy(&response).into_owned()
    }
}
