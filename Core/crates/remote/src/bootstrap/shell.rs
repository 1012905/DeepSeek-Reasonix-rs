//! Everything this layer has to say to a machine that is not this one: the
//! shell it speaks, where its files live, how a process is started there and
//! found again. Keeping the difference behind one trait is what stops it from
//! becoming a branch at every call site.
//!
//! Windows is reached through PowerShell handed over as `-EncodedCommand` —
//! base64 of UTF-16LE — which has no character `cmd` treats as special, so the
//! outer quoting problem is removed rather than solved.

use std::future::Future;
use std::pin::Pin;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;

use super::error::{BootstrapError, BootstrapResult, UnsupportedRemote};
use super::state::{StatePaths, paths_for};
use super::{CliDownload, LaunchSpec};
use crate::exec::Cancel;
use crate::execfs::shell_quote;
use crate::volume::Files;

pub type HomeFuture<'a> = Pin<Box<dyn Future<Output = BootstrapResult<String>> + Send + 'a>>;

/// The CLI's file name differs per platform, and the state slug is derived from
/// a path spelled one way, so which shell a machine answers is decided here.
// Go: bootstrap/remoteos.go:16 remoteOS.
pub trait RemoteOs: Send + Sync {
    fn executable(&self) -> &'static str;
    /// The user's directory, spelled the way the file layer addresses it.
    fn home<'a>(&'a self, fs: &'a dyn Files, cancel: &'a Cancel) -> HomeFuture<'a>;
    fn paths(&self, home: &str, workspace: &str) -> StatePaths;
    /// Strips a leading `~` separator, reporting whether there was one.
    fn home_relative(&self, p: &str) -> Option<String>;
    /// Whether `p` is rooted on that machine, in the file layer's spelling.
    fn absolute(&self, p: &str) -> Option<String>;
    fn launch_script(&self, spec: &LaunchSpec, p: &StatePaths) -> Option<(String, Vec<u8>)>;
    fn launch(&self, spec: &LaunchSpec, p: &StatePaths) -> String;
    fn fetch(&self, d: &CliDownload, dir: &str, bin: &str) -> String;
    fn downloader(&self) -> String;
    fn alive(&self, pid: i64, p: &StatePaths) -> String;
    fn stop(&self, pid: i64, p: &StatePaths) -> String;
    fn serve_version(&self, pid: i64) -> String;
    fn logs(&self, log_file: &str, n: i64) -> String;
    fn locate(&self, uploaded_bin: &str, flags: &[&str]) -> String;
    fn npm_version(&self) -> String;
    /// The file layer's path spelled the way that machine's own kernel writes it.
    fn native_path(&self, p: &str) -> String;
}

/// Linux and macOS remotes. The commands are the contract this package has
/// always had, so they live in `posix` below and the trait only dispatches.
// Go: bootstrap/posixshell.go:14 posixShell.
#[derive(Debug, Clone, Copy)]
pub struct PosixShell;

/// Windows remotes, reached through PowerShell.
// Go: bootstrap/windowsshell.go:19 windowsShell.
#[derive(Debug, Clone, Copy)]
pub struct WindowsShell;

/// The shell for a target OS.
// Go: bootstrap/remoteos.go:62 osFor.
pub fn shell_for(goos: &str) -> Box<dyn RemoteOs> {
    if goos == "windows" {
        Box::new(WindowsShell)
    } else {
        Box::new(PosixShell)
    }
}

/// The flags a launch puts on the command line, which is exactly what the probe
/// asks a kernel about. One flag cannot stand for the set: `--port-file` predates
/// the broker pair by a release line.
// Go: bootstrap/launch.go:135 LaunchFlags.
pub fn launch_flags(with_broker: bool) -> Vec<&'static str> {
    let mut flags = vec!["addr", "auth", "token-file", "port-file", "pid-file"];
    if with_broker {
        flags.push("provider-broker-file");
    }
    flags
}

impl RemoteOs for PosixShell {
    fn executable(&self) -> &'static str {
        "reasonix"
    }

    fn home<'a>(&'a self, fs: &'a dyn Files, cancel: &'a Cancel) -> HomeFuture<'a> {
        Box::pin(async move {
            fs.real_path("~", cancel)
                .await
                .map_err(BootstrapError::Transport)
        })
    }

    fn paths(&self, home: &str, workspace: &str) -> StatePaths {
        paths_for(home, workspace)
    }

    fn home_relative(&self, p: &str) -> Option<String> {
        p.strip_prefix("~/").map(str::to_string)
    }

    fn absolute(&self, p: &str) -> Option<String> {
        p.starts_with('/').then(|| p.to_string())
    }

    fn launch_script(&self, _spec: &LaunchSpec, _p: &StatePaths) -> Option<(String, Vec<u8>)> {
        None
    }

    fn launch(&self, spec: &LaunchSpec, p: &StatePaths) -> String {
        launch_command(spec, p)
    }

    fn fetch(&self, d: &CliDownload, dir: &str, bin: &str) -> String {
        fetch_command(d, dir, bin)
    }

    fn downloader(&self) -> String {
        "if command -v curl >/dev/null 2>&1; then echo curl;\
         elif command -v wget >/dev/null 2>&1; then echo wget; fi; exit 0"
            .to_string()
    }

    fn alive(&self, pid: i64, p: &StatePaths) -> String {
        serve_alive_command(pid, p)
    }

    fn serve_version(&self, pid: i64) -> String {
        serve_version_command(pid)
    }

    fn stop(&self, pid: i64, p: &StatePaths) -> String {
        stop_command(pid, p)
    }

    fn logs(&self, log_file: &str, n: i64) -> String {
        logs_command(log_file, n)
    }

    fn locate(&self, uploaded_bin: &str, flags: &[&str]) -> String {
        locate_command(uploaded_bin, flags)
    }

    fn npm_version(&self) -> String {
        "npm --version 2>/dev/null".to_string()
    }

    fn native_path(&self, p: &str) -> String {
        p.to_string()
    }
}

/// Builds the `sh -c` script that starts a detached serve in the workspace. The
/// binary path and every operand are single-quote-escaped so a hostile path
/// cannot break out.
///
/// `setsid` fully divorces the process but is absent on stock macOS, so it is
/// used only when present; `nohup` plus backgrounding plus `</dev/null` is
/// sufficient over a non-interactive exec. The log is created 0600 so a
/// same-machine user cannot read serve output.
// Go: bootstrap/launch.go:55 LaunchCommand.
pub fn launch_command(spec: &LaunchSpec, p: &StatePaths) -> String {
    format!(
        "mkdir -p {dir} && cd {ws} && umask 077 && : >>{log} && chmod 600 {log} && \
         SX=; command -v setsid >/dev/null 2>&1 && SX=setsid; \
         $SX nohup {bin} serve --addr 127.0.0.1:0 --auth token --token-file {token} --port-file {port} --pid-file {pid}{broker} </dev/null >>{log} 2>&1 & echo $!",
        dir = shell_quote(&p.dir),
        ws = shell_quote(&spec.workspace),
        log = shell_quote(&p.log_file),
        bin = shell_quote(&spec.bin),
        token = shell_quote(&p.token_file),
        port = shell_quote(&p.port_file),
        pid = shell_quote(&p.pid_file),
        broker = posix_broker_args(spec, p),
    )
}

/// The broker half of the serve command line. The token rides a file for the
/// same reason the serve token does: argv is world-readable in `ps`.
fn posix_broker_args(spec: &LaunchSpec, p: &StatePaths) -> String {
    if spec.broker_addr.is_empty() || p.broker_endpoint.is_empty() {
        return String::new();
    }
    format!(
        " --provider-broker-file {}",
        shell_quote(&p.broker_endpoint)
    )
}

/// TERMs the pid, waits up to ~5s, then KILLs if still alive. The caller has
/// already confirmed the pid is our serve, so PID reuse cannot signal a stranger.
// Go: bootstrap/launch.go:87 StopCommand.
pub fn stop_command(pid: i64, p: &StatePaths) -> String {
    let token = shell_quote(&p.token_file);
    let port = shell_quote(&p.port_file);
    format!(
        "T={token}; P={port}; ours() {{ A=$(ps -p {pid} -o args= 2>/dev/null || ps -p {pid} -o command= 2>/dev/null); \
         case \"$A\" in *reasonix*serve*) case \"$A\" in *\"$T\"*) case \"$A\" in *\"$P\"*) return 0;; esac;; esac;; esac; return 1; }}; \
         ours || exit 0; kill -TERM {pid} 2>/dev/null; \
         for i in 1 2 3 4 5; {{ kill -0 {pid} 2>/dev/null || exit 0; ours || exit 0; sleep 1; }}; \
         ours && kill -KILL {pid} 2>/dev/null; exit 0",
        pid = pid,
    )
}

/// Prints "1" only when the pid is running AND its command line looks like our
/// serve, so a recycled PID is not mistaken for it and later signalled.
// Go: bootstrap/launch.go:102 ServeAliveCommand.
pub fn serve_alive_command(pid: i64, p: &StatePaths) -> String {
    let token = shell_quote(&p.token_file);
    let port = shell_quote(&p.port_file);
    format!(
        "T={token}; P={port}; kill -0 {pid} 2>/dev/null || {{ echo 0; exit 0; }}; \
         A=$(ps -p {pid} -o args= 2>/dev/null || ps -p {pid} -o command= 2>/dev/null); \
         case \"$A\" in *reasonix*serve*) case \"$A\" in *\"$T\"*) case \"$A\" in *\"$P\"*) echo 1; exit 0;; esac;; esac;; esac; echo 0",
        pid = pid,
    )
}

/// What the binary behind a running serve reports, or nothing when it cannot be
/// named or run.
// Go: bootstrap/launch.go:113 ServeVersionCommand.
pub fn serve_version_command(pid: i64) -> String {
    format!(
        "E=$(readlink /proc/{pid}/exe 2>/dev/null); \
         [ -n \"$E\" ] || E=$(ps -p {pid} -o args= 2>/dev/null | awk '{{print $1}}'); \
         [ -x \"$E\" ] && \"$E\" --version 2>/dev/null | head -n 1; exit 0",
        pid = pid,
    )
}

pub fn logs_command(log_file: &str, n: i64) -> String {
    let n = if n <= 0 { 200 } else { n };
    format!("tail -n {n} {} 2>/dev/null || true", shell_quote(log_file))
}

fn flag_checks(flags: &[&str]) -> String {
    flags
        .iter()
        .map(|f| {
            // `-name` up to whitespace or the line end: `-provider-broker` is a
            // prefix of `-provider-broker-token-file`.
            format!(
                "if printf '%s\\n' \"$H\" | grep -qE -- {pat}; then echo {yes}; else echo {no}; fi; ",
                pat = shell_quote(&format!("-{f}([[:space:]]|$)")),
                yes = shell_quote(&format!("flag {f} yes")),
                no = shell_quote(&format!("flag {f} no")),
            )
        })
        .collect()
}

/// Reports every reasonix it finds as `bin <path>`, `ver <...>` and one
/// `flag <name> yes|no` line per flag. A machine can hold an old one on PATH and
/// a current one beside it, and only the caller knows which counts.
// Go: bootstrap/launch.go:162 LocateCommand.
pub fn locate_command(uploaded_bin: &str, flags: &[&str]) -> String {
    format!(
        "probe() {{ [ -n \"$1\" ] && [ -x \"$1\" ] || return 0; \
         echo \"bin $1\"; echo \"ver $(\"$1\" --version 2>/dev/null | head -n 1)\"; \
         H=$(\"$1\" serve --help 2>&1); {checks}}}; \
         probe \"$(command -v reasonix 2>/dev/null)\"; \
         probe {uploaded}; \
         P=\"$(npm prefix -g 2>/dev/null)\"; \
         if [ -n \"$P\" ]; then probe \"$P/bin/reasonix\"; fi; \
         exit 0",
        checks = flag_checks(flags),
        uploaded = shell_quote(uploaded_bin),
    )
}

/// Has the remote download its own kernel and verify it. The digest is resolved
/// on this side: a host fetching both the archive and its checksums would verify
/// one against another the same network handed it.
// Go: bootstrap/fetch.go:14 FetchCommand.
pub fn fetch_command(d: &CliDownload, dir: &str, bin: &str) -> String {
    [
        "set -e".to_string(),
        format!("D={}", shell_quote(dir)),
        r#"T="$D/.fetch""#.to_string(),
        r#"rm -rf "$T""#.to_string(),
        r#"mkdir -p "$T" "$D""#.to_string(),
        // `set -e` is what made a failed download leave the staging directory
        // for the next attempt to find and start beside.
        r#"trap 'cd "$D" 2>/dev/null; rm -rf "$T"' EXIT"#.to_string(),
        r#"cd "$T""#.to_string(),
        format!("A={}", shell_quote(&d.asset)),
        format!("U={}", shell_quote(&d.url)),
        // Bounded on connecting and on stalling, never on total time: 40MB over a
        // slow link is not a failure.
        r#"if command -v curl >/dev/null 2>&1; then curl -fsSL --retry 2 --connect-timeout 15 --speed-time 30 --speed-limit 1024 -o "$A" "$U"; elif command -v wget >/dev/null 2>&1; then wget -q --tries=2 --connect-timeout=15 --read-timeout=30 -O "$A" "$U"; else echo "bootstrap: neither curl nor wget is installed" >&2; exit 1; fi"#.to_string(),
        format!("S={}", shell_quote(&d.sha256)),
        r#"if command -v sha256sum >/dev/null 2>&1; then echo "$S  $A" | sha256sum -c - >/dev/null; elif command -v shasum >/dev/null 2>&1; then echo "$S  $A" | shasum -a 256 -c - >/dev/null; else echo "bootstrap: neither sha256sum nor shasum is installed" >&2; exit 1; fi"#.to_string(),
        r#"tar xzf "$A""#.to_string(),
        // By name, at any depth: the release has shipped the binary both at the
        // archive root and one directory down.
        format!(
            r#"F=$(find . -type f -name {} | head -n 1)"#,
            shell_quote(&d.executable)
        ),
        format!(
            r#"[ -n "$F" ] || {{ echo "bootstrap: no {} in the archive" >&2; exit 1; }}"#,
            d.executable
        ),
        format!("B={}", shell_quote(bin)),
        r#"mv "$F" "$B""#.to_string(),
        r#"chmod 755 "$B""#.to_string(),
        r#"cd "$D""#.to_string(),
    ]
    .join("; ")
}

impl RemoteOs for WindowsShell {
    fn executable(&self) -> &'static str {
        "reasonix.exe"
    }

    /// Does not ask the shell: OpenSSH on Windows will not resolve `~`, but every
    /// SFTP session starts in the user's directory, so the file layer's own idea
    /// of "." answers the same question without a second command.
    fn home<'a>(&'a self, fs: &'a dyn Files, cancel: &'a Cancel) -> HomeFuture<'a> {
        Box::pin(async move {
            let home = fs
                .real_path(".", cancel)
                .await
                .map_err(BootstrapError::Transport)?;
            if home.trim().is_empty() {
                return Err(UnsupportedRemote {
                    reason: "the machine reported no home directory".to_string(),
                }
                .into());
            }
            Ok(to_sftp_path(&home))
        })
    }

    /// Accepts rooted, drive-qualified and UNC paths. One folder gets one spelling
    /// because the state slug is derived from it.
    fn absolute(&self, p: &str) -> Option<String> {
        let mut p = p.replace('\\', "/");
        if let Some(rest) = p.strip_prefix("//?/") {
            if !has_drive_root(rest) {
                return None;
            }
            p = rest.to_string();
        }
        if has_drive_root(&p) {
            let drive = p[..1].to_ascii_uppercase();
            p = format!("/{drive}{}", &p[1..]);
        } else if !p.starts_with('/') {
            return None;
        }
        let trimmed = p.trim_end_matches('/');
        if !trimmed.is_empty() {
            p = trimmed.to_string();
        }
        Some(p)
    }

    /// Also takes the backslash spelling of `~`.
    fn home_relative(&self, p: &str) -> Option<String> {
        if let Some(rest) = p.strip_prefix("~\\") {
            return Some(rest.to_string());
        }
        PosixShell.home_relative(p)
    }

    fn paths(&self, home: &str, workspace: &str) -> StatePaths {
        paths_for(&to_sftp_path(home), &to_sftp_path(workspace))
    }

    fn launch_script(&self, spec: &LaunchSpec, p: &StatePaths) -> Option<(String, Vec<u8>)> {
        let inner = format!(
            "& {} serve --addr 127.0.0.1:0 --auth token --token-file {} --port-file {} --pid-file {}{} *>> {}",
            ps_quote(&to_shell_path(&spec.bin)),
            ps_quote(&to_shell_path(&p.token_file)),
            ps_quote(&to_shell_path(&p.port_file)),
            ps_quote(&to_shell_path(&p.pid_file)),
            windows_broker_args(spec, p),
            ps_quote(&to_shell_path(&p.log_file)),
        );
        // Windows PowerShell 5.1 needs a BOM to read non-ASCII paths as UTF-8.
        let script = format!(
            "\u{feff}try {{\r\n{inner}\r\nexit $LASTEXITCODE\r\n}} catch {{\r\n$_ | Out-File -LiteralPath {} -Append -Encoding utf8\r\nexit 1\r\n}}\r\n",
            ps_quote(&to_shell_path(&p.log_file))
        );
        Some((format!("{}.ps1", p.port_file), script.into_bytes()))
    }

    /// OpenSSH ends a session's children with the session, `Start-Process`
    /// included. What the WMI service creates has no such parent; this is the
    /// setsid of here.
    fn launch(&self, spec: &LaunchSpec, p: &StatePaths) -> String {
        let launch = format!(
            "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\"",
            to_shell_path(&format!("{}.ps1", p.port_file))
        );
        ps_command(&[
            "$ErrorActionPreference='Stop'",
            &format!(
                "New-Item -ItemType Directory -Force -Path {} | Out-Null",
                ps_quote(&to_shell_path(&p.dir))
            ),
            &format!(
                "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{CommandLine={launch_arg}; CurrentDirectory={ws}}}",
                launch_arg = ps_quote(&launch),
                ws = ps_quote(&to_shell_path(&spec.workspace)),
            ),
            "if ($r.ReturnValue -ne 0) { throw \"Win32_Process.Create returned $($r.ReturnValue)\" }",
            // The wrapper's pid; serve writes its own to --pid-file, which is what
            // everything downstream treats as authoritative.
            "$r.ProcessId",
        ])
    }

    fn fetch(&self, d: &CliDownload, dir: &str, bin: &str) -> String {
        windows_fetch_command(d, dir, bin)
    }

    /// Never empty on Windows: Invoke-WebRequest is part of the shell this whole
    /// file already requires.
    fn downloader(&self) -> String {
        ps_command(&["'iwr'"])
    }

    fn alive(&self, pid: i64, p: &StatePaths) -> String {
        ps_command(&[
            &command_line_of(pid),
            &format!("if ({}) {{ '1' }} else {{ '0' }}", owns_serve(p)),
        ])
    }

    fn serve_version(&self, pid: i64) -> String {
        ps_command(&[&format!(
            "$e = (Get-Process -Id {pid} -ErrorAction SilentlyContinue).Path; if ($e) {{ & $e --version 2>$null | Select-Object -First 1 }}",
            pid = pid
        )])
    }

    fn stop(&self, pid: i64, p: &StatePaths) -> String {
        ps_command(&[
            &command_line_of(pid),
            &format!(
                "if ({}) {{ Stop-Process -Id {pid} -Force -ErrorAction SilentlyContinue }}",
                owns_serve(p)
            ),
        ])
    }

    fn logs(&self, log_file: &str, n: i64) -> String {
        let n = if n <= 0 { 200 } else { n };
        let path = ps_quote(&to_shell_path(log_file));
        ps_command(&[&format!(
            "if (Test-Path -LiteralPath {path}) {{ Get-Content -LiteralPath {path} -Tail {n} -ErrorAction SilentlyContinue }}"
        )])
    }

    /// Reports the same records the POSIX probe does, one block per candidate.
    fn locate(&self, uploaded_bin: &str, flags: &[&str]) -> String {
        let checks: Vec<String> = flags
            .iter()
            .map(|f| {
                // Anchored the way the POSIX side is: a prefix match would call
                // the short flag present whenever only the long one is.
                format!(
                    "if ([regex]::IsMatch($h, {pat})) {{ {yes} }} else {{ {no} }}",
                    pat = ps_quote(&format!("-{f}(\\s|$)")),
                    yes = ps_quote(&format!("flag {f} yes")),
                    no = ps_quote(&format!("flag {f} no")),
                )
            })
            .collect();
        ps_command(&[
            &format!(
                "function probe($p) {{ if (-not $p -or -not (Test-Path -LiteralPath $p)) {{ return }}; 'bin ' + $p; 'ver ' + ((& $p --version 2>$null | Select-Object -First 1) -join ''); $h = (& $p serve --help 2>&1 | Out-String); {} }}",
                checks.join("; ")
            ),
            "$c = Get-Command 'reasonix.exe' -ErrorAction SilentlyContinue",
            "if ($c) {{ probe $c.Source }}",
            &format!("probe {}", ps_quote(&to_shell_path(uploaded_bin))),
        ])
    }

    fn npm_version(&self) -> String {
        ps_command(&["(& npm --version 2>$null | Select-Object -First 1) -join ''"])
    }

    fn native_path(&self, p: &str) -> String {
        to_shell_path(p)
    }
}

/// Windows is FetchCommand for a machine that ships a zip and has neither curl's
/// flags nor sha256sum. Same guarantee: the digest comes from this side and the
/// archive is discarded unless it matches.
// Go: bootstrap/fetch.go:56 WindowsFetchCommand.
pub fn windows_fetch_command(d: &CliDownload, dir: &str, bin: &str) -> String {
    ps_command(&[
        "$ErrorActionPreference='Stop'",
        &format!("$d = {}", ps_quote(&to_shell_path(dir))),
        "$t = Join-Path $d '.fetch'",
        "if (Test-Path -LiteralPath $t) { Remove-Item -Recurse -Force -LiteralPath $t }",
        "New-Item -ItemType Directory -Force -Path $d,$t | Out-Null",
        &format!("$a = Join-Path $t {}", ps_quote(&d.asset)),
        "$ProgressPreference='SilentlyContinue'",
        // try/finally for the reason the POSIX side has a trap: Stop turns the
        // first failure into a throw, and the cleanup after it never ran.
        "try {",
        // Invoke-WebRequest has no connect timeout, so a short HEAD runs first.
        &format!(
            "Invoke-WebRequest -UseBasicParsing -Method Head -Uri {} -TimeoutSec 20 | Out-Null",
            ps_quote(&d.url)
        ),
        &format!(
            "Invoke-WebRequest -UseBasicParsing -Uri {} -OutFile $a -TimeoutSec 900",
            ps_quote(&d.url)
        ),
        "$h = (Get-FileHash -Algorithm SHA256 -LiteralPath $a).Hash.ToLower()",
        &format!(
            "if ($h -ne {}) {{ throw 'bootstrap: SHA-256 mismatch on the downloaded archive' }}",
            ps_quote(&d.sha256.to_lowercase())
        ),
        "Expand-Archive -LiteralPath $a -DestinationPath $t -Force",
        &format!(
            "$f = Get-ChildItem -Path $t -Recurse -File -Filter {} | Select-Object -First 1",
            ps_quote(&d.executable)
        ),
        &format!(
            "if (-not $f) {{ throw 'bootstrap: no {} in the archive' }}",
            d.executable
        ),
        &format!(
            "Move-Item -Force -LiteralPath $f.FullName -Destination {}",
            ps_quote(&to_shell_path(bin))
        ),
        "} finally {{ Remove-Item -Recurse -Force -LiteralPath $t -ErrorAction SilentlyContinue }}",
    ])
}

fn windows_broker_args(spec: &LaunchSpec, p: &StatePaths) -> String {
    if spec.broker_addr.is_empty() || p.broker_endpoint.is_empty() {
        return String::new();
    }
    format!(
        " --provider-broker-file {}",
        ps_quote(&to_shell_path(&p.broker_endpoint))
    )
}

/// Binds `$c` to a pid's command line, or nothing when it is gone.
fn command_line_of(pid: i64) -> String {
    format!(
        "$c = (Get-CimInstance Win32_Process -Filter 'ProcessId={pid}' -ErrorAction SilentlyContinue).CommandLine"
    )
}

/// The test for "this is the process we started". `Contains`, not `-like`: a path
/// is data here, and the wildcard operator would read a bracket as a pattern.
fn owns_serve(p: &StatePaths) -> String {
    format!(
        "$c -and $c.Contains({token}) -and $c.Contains({port})",
        token = ps_quote(&to_shell_path(&p.token_file)),
        port = ps_quote(&to_shell_path(&p.port_file)),
    )
}

/// A PowerShell string literal. Single quotes suppress every expansion the
/// language has, and the only escape inside one is a doubled quote.
pub fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Wraps a script so that cmd, which receives it, sees only base64. Progress is
/// silenced first: PowerShell serialises progress records as CLIXML, and a module
/// loading for the first time would put a document where a path is read.
pub fn ps_command(parts: &[&str]) -> String {
    let script = parts.join("; ");
    format!(
        "powershell -NoProfile -NonInteractive -EncodedCommand {}",
        encode_ps(&format!("$ProgressPreference='SilentlyContinue'; {script}"))
    )
}

fn encode_ps(script: &str) -> String {
    let mut raw: Vec<u8> = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        raw.extend_from_slice(&unit.to_le_bytes());
    }
    BASE64_STANDARD.encode(&raw)
}

/// A drive letter followed by a separator or nothing. `C:` and `C:foo` are
/// relative to that drive's current directory, not rooted.
fn has_drive_root(p: &str) -> bool {
    let bytes = p.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' {
        return false;
    }
    let letter = bytes[0] | 0x20;
    if !letter.is_ascii_lowercase() {
        return false;
    }
    bytes.len() == 2 || bytes[2] == b'/'
}

/// How the file layer addresses a Windows path: its server answers with
/// `/C:/Users/...` for what the shell calls `C:\Users\...`.
pub fn to_sftp_path(p: &str) -> String {
    let slashed = p.replace('\\', "/");
    if slashed.starts_with('/') {
        slashed
    } else {
        format!("/{slashed}")
    }
}

/// The reverse of `to_sftp_path`, for a path going into a script.
pub fn to_shell_path(p: &str) -> String {
    if let Some(rest) = p.strip_prefix("//") {
        return format!("\\\\{}", rest.replace('/', "\\"));
    }
    p.trim_start_matches('/').replace('/', "\\")
}
