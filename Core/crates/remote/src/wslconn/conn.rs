//! One distribution as a connection (Go `wslconn/conn.go`): what it takes to bind,
//! and the three argv shapes everything else is built from.

use std::sync::Arc;

use reasonix_platform::wsl::{self, Distro, WslCommand, WslError, WslResult, WslRunner, exec_args};

use crate::error::ExecError;
use crate::exec::{ExecResult, Runner, ScriptFuture, ScriptRequest};
use crate::execfs::Execfs;

/// One distribution as a bootstrap connection.
pub struct WslConn {
    distro: Distro,
    command: Arc<dyn WslCommand>,
}

impl WslConn {
    /// Binds to an installed distribution. The name must be one `wsl.exe` lists,
    /// which keeps anything else out of its argument list, and the distribution must
    /// be generation 2: a WSL1 one has no init of its own, so nothing launched in it
    /// does not outlive the call that launched it.
    ///
    /// The listing run blocks on `wsl.exe`; an async caller reaches this from
    /// `spawn_blocking`, the way the SSH dial is reached.
    // Go: conn.go:22 New.
    pub fn bind(
        list: &dyn WslRunner,
        command: Arc<dyn WslCommand>,
        name: &str,
    ) -> Result<Self, WslError> {
        let all = wsl::list(list)?;
        for distro in all {
            if distro.name != name {
                continue;
            }
            if distro.version != 2 {
                return Err(WslError::Unsupported(wsl::Unsupported::Generation {
                    distro: name.to_string(),
                    version: distro.version,
                }));
            }
            return Ok(Self { distro, command });
        }
        Err(WslError::NoDistro {
            name: name.to_string(),
        })
    }

    /// The distribution this connection is bound to, as `wsl.exe` listed it.
    pub fn distro(&self) -> &Distro {
        &self.distro
    }

    /// Runs `cmd` under `/bin/sh` in the distribution, as an SSH exec would run it
    /// under the account's shell.
    // Go: conn.go:43 Exec.
    pub fn exec(&self, cmd: &str) -> Result<WslResult, WslError> {
        let argv = exec_args(&self.distro.name, &["/bin/sh", "-c", cmd]);
        self.command.run(None, &refs(&argv))
    }

    /// Starts a `wsl.exe` session that lives until the call returns, feeding stdin
    /// to the program `argv` names.
    // Go: conn.go:74 Run.
    pub fn run(&self, stdin: Option<&[u8]>, argv: &[&str]) -> Result<WslResult, WslError> {
        let full = exec_args(&self.distro.name, argv);
        self.command.run(stdin, &refs(&full))
    }

    /// Runs `body` under `/bin/sh` with `args` as `$1...` and stdin. The literal
    /// `sh` after the body is `$0`, which is what keeps the caller's arguments in
    /// the positions the scripts read.
    // Go: conn.go:79 script.
    pub fn script(
        &self,
        stdin: Option<&[u8]>,
        body: &str,
        args: &[&str],
    ) -> Result<WslResult, WslError> {
        let mut inner: Vec<&str> = vec!["/bin/sh", "-c", body, "sh"];
        inner.extend(args.iter().copied());
        let full = exec_args(&self.distro.name, &inner);
        self.command.run(stdin, &refs(&full))
    }

    /// The file layer over this distribution: `crate::execfs`' fixed scripts, run
    /// the way a distribution runs them.
    // Go: conn.go:52 Volume.
    pub fn volume(conn: Arc<WslConn>) -> Execfs {
        Execfs::new(Box::new(ScriptRunner(conn)))
    }
}

/// The command arm is a process seam with nothing to print, so what a log sees is
/// the distribution it is bound to.
impl std::fmt::Debug for WslConn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WslConn")
            .field("distro", &self.distro)
            .finish_non_exhaustive()
    }
}

/// The distribution as `execfs` sees a transport (Go's unexported `runner{c}`).
struct ScriptRunner(Arc<WslConn>);

impl Runner for ScriptRunner {
    /// The child is a blocking process, so it is run off the async side of the
    /// boundary. What ends an over-long one is the launcher's deadline rather than
    /// this future being dropped: the same bound Go's context carried.
    fn script<'a>(&'a self, req: ScriptRequest<'a>) -> ScriptFuture<'a> {
        Box::pin(run_script(self.0.clone(), req))
    }
}

async fn run_script(conn: Arc<WslConn>, req: ScriptRequest<'_>) -> Result<ExecResult, ExecError> {
    let op = req.op.to_string();
    if req.cancel.is_cancelled() {
        return Err(ExecError::Cancelled { op });
    }
    let command = conn.command.clone();
    let body = req.body.to_string();
    let args: Vec<String> = req.args.iter().map(|arg| (*arg).to_string()).collect();
    let stdin = req.stdin.map(|bytes| bytes.to_vec());
    let mut inner: Vec<&str> = vec!["/bin/sh", "-c", &body, "sh"];
    inner.extend(args.iter().map(|arg| arg.as_str()));
    let argv = exec_args(&conn.distro.name, &inner);
    let outcome = tokio::task::spawn_blocking(move || command.run(stdin.as_deref(), &refs(&argv)))
        .await
        .map_err(|err| transport(&op, err))?
        .map_err(|err| transport(&op, err))?;
    if req.cancel.is_cancelled() {
        return Err(ExecError::Cancelled { op });
    }
    Ok(ExecResult {
        stdout: outcome.stdout,
        stderr: outcome.stderr,
        exit_code: outcome.exit_code,
    })
}

/// The argv builders hand back owned strings, which is what `spawn_blocking` needs
/// to move them; the command traits take borrowed ones, which is what a caller with
/// literals needs. This is the one place between them.
fn refs(argv: &[String]) -> Vec<&str> {
    argv.iter().map(String::as_str).collect()
}

fn transport(op: &str, source: impl std::fmt::Display) -> ExecError {
    ExecError::Transport {
        op: op.to_string(),
        message: source.to_string(),
    }
}
