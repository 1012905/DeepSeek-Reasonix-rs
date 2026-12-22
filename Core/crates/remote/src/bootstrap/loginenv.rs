//! The remote user's terminal environment, as far as the bring-up uses it. A
//! kernel installed by nvm or an interactive-only prefix is not on the PATH an
//! exec channel inherits, so one round trip asks the account's own login shell.
//!
//! It never fails: a connection that cannot answer keeps the exec PATH, which is
//! what this package did before the capture existed.

use super::error::EnvOutcome;
use super::shell::{PosixShell, RemoteOs};
use super::{Conn, ExecFuture};
use crate::exec::Cancel;
use crate::execfs::shell_quote;

/// Bounds on what a remote rc file can make this side hold or run.
// Go: bootstrap/loginenv.go:30-35.
const ENV_OUTPUT_LIMIT: usize = 16 << 10;
const ENV_PATH_LIMIT: usize = 8 << 10;
const ENV_MAX_ENTRIES: usize = 256;
/// One round trip, bounded: a shell that reads from a terminal it does not have
/// would otherwise hold the connect open for its own timeout.
pub const ENV_CAPTURE_LIMIT_MS: u64 = 10_000;

/// Runs under `sh` whatever the account's shell is: it resolves that shell, runs
/// one interactive login command printing PATH between nonce-keyed lines, and
/// keeps only the output's tail. Silence is split into "cannot evaluate POSIX"
/// and "ran and failed" by a non-interactive check.
// Go: bootstrap/loginenv.go:55 captureScript.
const CAPTURE_SCRIPT: &str = r#"N={NONCE}
S=$(getent passwd "$(id -un)" 2>/dev/null | cut -d: -f7)
[ -x "$S" ] || S=${SHELL:-}
[ -x "$S" ] || { printf '%s:noshell\n' "$N"; exit 0; }
OUT=$("$S" -i -l -c 'printf "\n%s:arith=%s\n%s:path=%s\n" {NONCE} "$((6*7))" {NONCE} "$PATH"' </dev/null 2>/dev/null | tail -c {LIMIT})
case "$OUT" in
*"$N:path="*) printf '%s\n' "$OUT" ;;
*) if [ "$("$S" -c 'echo $((6*7))' </dev/null 2>/dev/null)" = 42 ]; then printf '%s:failed\n' "$N"; else printf '%s:nonposix\n' "$N"; fi ;;
esac
exit 0"#;

/// The captured environment and why there is none when there is none.
// Go: bootstrap/loginenv.go:39 loginEnv.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoginEnv {
    pub outcome: EnvOutcome,
    pub path: Vec<String>,
}

/// The nonce only separates the block from rc noise; it is not authentication.
fn new_nonce() -> String {
    let mut bytes = [0u8; 8];
    // A missing CSPRNG leaves the capture unrunnable rather than predictable:
    // without a nonce the parser cannot tell rc noise from the answer.
    if getrandom::fill(&mut bytes).is_err() {
        return String::new();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The command that asks, or `None` when no nonce could be drawn.
pub fn capture_command(nonce: &str, limit: usize) -> String {
    format!(
        "sh -c {}",
        shell_quote(
            &CAPTURE_SCRIPT
                .replace("{NONCE}", nonce)
                .replace("{LIMIT}", &limit.to_string())
        )
    )
}

/// Spends one round trip. A transport that cannot answer is `Unavailable`.
// Go: bootstrap/loginenv.go:68 captureLoginEnv.
pub async fn capture(conn: &dyn Conn, target: &dyn RemoteOs, cancel: &Cancel) -> LoginEnv {
    // Windows commands run in PowerShell and have no rc files to read.
    if !is_posix(target) {
        return LoginEnv::default();
    }
    let nonce = new_nonce();
    if nonce.is_empty() {
        return LoginEnv::default();
    }
    let res = tokio::time::timeout(
        std::time::Duration::from_millis(ENV_CAPTURE_LIMIT_MS),
        conn.exec(&capture_command(&nonce, ENV_OUTPUT_LIMIT), cancel),
    )
    .await;
    let Ok(Ok(res)) = res else {
        return LoginEnv::default();
    };
    let mut out = res.stdout;
    if out.len() > ENV_OUTPUT_LIMIT {
        out = out.split_off(out.len() - ENV_OUTPUT_LIMIT);
    }
    let text = String::from_utf8_lossy(&out).replace("\r\n", "\n");
    parse(&text, &nonce)
}

// Go: bootstrap/loginenv.go:83 parseLoginEnv.
fn parse(out: &str, nonce: &str) -> LoginEnv {
    let nonposix = format!("{nonce}:nonposix\n");
    if out.contains(&format!("\n{nonposix}")) || out.starts_with(&nonposix) {
        return LoginEnv {
            outcome: EnvOutcome::NonPosix,
            path: Vec::new(),
        };
    }
    let path_key = format!("{nonce}:path=");
    let arith_key = format!("{nonce}:arith=42");
    let lines: Vec<&str> = out.split('\n').collect();
    for index in (1..lines.len()).rev() {
        let Some(raw) = lines[index].strip_prefix(path_key.as_str()) else {
            continue;
        };
        if lines[index - 1] != arith_key {
            return LoginEnv::default();
        }
        let path = clean_path(raw);
        return if path.is_empty() {
            LoginEnv::default()
        } else {
            LoginEnv {
                outcome: EnvOutcome::Captured,
                path,
            }
        };
    }
    LoginEnv::default()
}

/// Keeps absolute, printable entries. A relative or empty entry means the current
/// directory, which the commands run from is not the user's.
// Go: bootstrap/loginenv.go:107 cleanPath.
fn clean_path(raw: &str) -> Vec<String> {
    if raw.len() > ENV_PATH_LIMIT
        || raw
            .chars()
            .any(|ch| (ch as u32) < 0x20 || ch as u32 == 0x7f)
    {
        return Vec::new();
    }
    raw.split(':')
        .filter(|entry| entry.starts_with('/'))
        .take(ENV_MAX_ENTRIES)
        .map(str::to_string)
        .collect()
}

/// Runs every command with the captured PATH in front of the one the exec channel
/// had. The value is single-quoted, so it is data to the shell.
// Go: bootstrap/loginenv.go:125 envConn.
pub struct WithLoginEnv<'a> {
    inner: &'a dyn Conn,
    path: Vec<String>,
}

impl<'a> WithLoginEnv<'a> {
    fn prefix(&self, command: &str) -> String {
        format!(
            "export PATH={}:\"$PATH\"; {command}",
            shell_quote(&self.path.join(":"))
        )
    }
}

/// Wraps the connection only when the capture produced a PATH.
// Go: bootstrap/loginenv.go:146 withLoginEnv.
pub fn wrap<'a>(conn: &'a dyn Conn, env: &LoginEnv) -> Wrapped<'a> {
    if env.outcome != EnvOutcome::Captured {
        return Wrapped::Plain(conn);
    }
    Wrapped::Captured(WithLoginEnv {
        inner: conn,
        path: env.path.clone(),
    })
}

/// Either the connection as it came or the same one with a PATH in front.
pub enum Wrapped<'a> {
    Plain(&'a dyn Conn),
    Captured(WithLoginEnv<'a>),
}

impl<'a> Wrapped<'a> {
    pub fn as_conn(&'a self) -> &'a dyn Conn {
        match self {
            Self::Plain(conn) => *conn,
            Self::Captured(wrapped) => wrapped,
        }
    }
}

impl Conn for WithLoginEnv<'_> {
    fn exec<'a>(&'a self, command: &'a str, cancel: &'a Cancel) -> ExecFuture<'a> {
        let wrapped = self.prefix(command);
        Box::pin(async move { self.inner.exec(&wrapped, cancel).await })
    }

    /// Keeps the captured PATH on a launch and leaves it to the wrapped connection
    /// how the launched process is kept alive.
    fn exec_detached<'a>(&'a self, command: &'a str, cancel: &'a Cancel) -> ExecFuture<'a> {
        let wrapped = self.prefix(command);
        Box::pin(async move { self.inner.exec_detached(&wrapped, cancel).await })
    }

    fn files<'a>(&'a self, cancel: &'a Cancel) -> super::FilesFuture<'a> {
        self.inner.files(cancel)
    }
}

/// Whether the target is the POSIX shell, which is the only one with rc files.
pub fn is_posix(target: &dyn RemoteOs) -> bool {
    target
        .executable()
        .eq_ignore_ascii_case(PosixShell.executable())
}
