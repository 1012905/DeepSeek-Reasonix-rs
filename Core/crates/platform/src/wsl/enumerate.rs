//! Reading what `wsl.exe` answered (Go `wsl.go`): the bytes, the list, the probe.

use std::time::Duration;

use crate::wsl::error::{Unsupported, WslError};

/// What one listing run may hand back (Go `maxOutput`).
pub const MAX_OUTPUT: usize = 64 << 10;

/// How long a probe may take before it is stopped (Go `probeTimeout`). The bound
/// lives on the launcher that runs the child, not here.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// An installed distribution. `version` is its WSL generation, 1 or 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Distro {
    pub name: String,
    pub is_default: bool,
    pub version: u8,
}

/// What a distribution answered. `arch` is a GOARCH spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub distro: Distro,
    pub arch: String,
    pub user: String,
}

/// Runs `wsl.exe` with `args` and hands back what it wrote to stdout.
///
/// The answers a caller must tell apart are in [`WslError`]: no WSL on this
/// machine, a stopped call, and a run that exited non-zero.
pub trait WslRunner: Send + Sync {
    /// What `wsl.exe` wrote to stdout (Go's `Runner` return).
    fn stdout(&self, args: &[&str]) -> Result<Vec<u8>, WslError>;
}

/// The listing run (Go `List`'s `-l -v`).
const LIST_ARGS: &[&str] = &["-l", "-v"];
/// The fixed architecture probe (Go wsl.go:183).
const ARCH_PROBE: &[&str] = &["uname", "-m"];
/// The fixed account probe (Go wsl.go:190).
const USER_PROBE: &[&str] = &["id", "-un"];

/// Turns `wsl.exe` output into text: UTF-16 when it is piped, UTF-8 when the
/// machine was asked for it, and a byte-order mark off either.
// Go: wsl.go:90 Decode.
pub fn decode(bytes: &[u8]) -> String {
    // A NUL byte is the only reliable tell: UTF-8 text never carries one, and a
    // piped wsl.exe answer is UTF-16LE, which always does.
    let text = if bytes.contains(&0) {
        // Go's `utf16.Decode` replaces an unpaired surrogate rather than failing,
        // and a cut-off final byte is no character at all: the 2-byte chunks drop it.
        char::decode_utf16(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]])),
        )
        .map(|decoded| decoded.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect::<String>()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    text.strip_prefix('\u{FEFF}').unwrap_or(&text).to_string()
}

/// Reads `wsl -l -v`: after the header line, each row is an optional `*`, the
/// name, a state word, and the version.
// Go: wsl.go:103 ParseList.
pub fn parse_list(out: &str) -> Result<Vec<Distro>, WslError> {
    let mut rows = Vec::new();
    let mut header = true;
    for line in out.replace('\r', "").lines() {
        let mut fields = line.split_whitespace().peekable();
        if fields.peek().is_none() {
            continue;
        }
        if header {
            header = false;
            continue;
        }
        let mut fields = fields.collect::<Vec<&str>>();
        let mut is_default = false;
        if fields[0] == "*" {
            is_default = true;
            fields.remove(0);
        }
        let Some(version) = fields.get(2).and_then(|text| text.parse::<u8>().ok()) else {
            return Err(bad_row(line));
        };
        // The columns are positional: a row of any other shape, or a generation
        // outside the two that exist, is not a distribution.
        if fields.len() != 3 || !(1..=2).contains(&version) {
            return Err(bad_row(line));
        }
        rows.push(Distro {
            name: fields[0].to_string(),
            is_default,
            version,
        });
    }
    Ok(rows)
}

/// Maps `uname -m` to a GOARCH; anything else is not a machine a kernel runs on.
// Go: wsl.go:153 ParseArch.
pub fn parse_arch(out: &str) -> Result<&'static str, WslError> {
    let answer = out.trim();
    match answer {
        "x86_64" => Ok("amd64"),
        "aarch64" | "arm64" => Ok("arm64"),
        other => Err(WslError::Unsupported(Unsupported::Arch {
            arch: other.to_string(),
        })),
    }
}

/// The installed distributions. A machine with none installed is an empty list and
/// no error; a machine with no WSL, or a stopped call, is neither.
// Go: wsl.go:136 List.
pub fn list(runner: &dyn WslRunner) -> Result<Vec<Distro>, WslError> {
    let bytes = match runner.stdout(LIST_ARGS) {
        Ok(bytes) => bytes,
        // With nothing installed wsl.exe exits non-zero and says so in prose, which
        // is an empty machine rather than a failed question.
        Err(WslError::Failed { .. }) => return Ok(Vec::new()),
        // No wsl.exe, or a call the host stopped: only the host knows which, and an
        // ended deadline must not read as a machine with nothing on it.
        Err(err) => return Err(err),
    };
    parse_list(&decode(&bytes))
}

/// Asks a distribution what it is. `name` must be one of the listed distributions,
/// which keeps anything else out of `wsl.exe`'s argv; the commands run are fixed and
/// go through `--exec`, with no shell in between.
// Go: wsl.go:166 Check.
pub fn check(runner: &dyn WslRunner, name: &str) -> Result<Probe, WslError> {
    let mut found = None;
    for distro in list(runner)? {
        if distro.name == name {
            found = Some(distro);
        }
    }
    let distro = found.ok_or(WslError::NoDistro {
        name: name.to_string(),
    })?;
    let machine = runner
        .stdout(&borrowed_args(&distro.name, ARCH_PROBE))
        .map_err(|err| probe_stopped(err, &distro.name, "uname"))?;
    let arch = parse_arch(&decode(&machine))?.to_string();
    let user = runner
        .stdout(&borrowed_args(&distro.name, USER_PROBE))
        .map_err(|err| probe_stopped(err, &distro.name, "id"))?;
    Ok(Probe {
        distro,
        arch,
        user: decode(&user).trim().to_string(),
    })
}

/// The `wsl.exe` arguments that run `argv` inside `distro`, as borrowed strings.
// Go: command.go:64 ExecArgs.
pub(crate) fn borrowed_args<'a>(distro: &'a str, argv: &[&'a str]) -> Vec<&'a str> {
    let mut out = Vec::with_capacity(argv.len() + 3);
    out.extend(["-d", distro, "--exec"]);
    out.extend_from_slice(argv);
    out
}

/// Why a listing row cannot be read. The row travels so a reader sees what the
/// machine actually printed; the identity is the variant.
fn bad_row(line: &str) -> WslError {
    WslError::Unsupported(Unsupported::ListRow {
        row: line.trim().to_string(),
    })
}

/// A probe that stopped is the host's answer, not the distribution's.
fn probe_stopped(err: WslError, distro: &str, command: &'static str) -> WslError {
    match err {
        WslError::Stopped | WslError::Unavailable => err,
        _ => WslError::Unsupported(Unsupported::NoAnswer {
            distro: distro.to_string(),
            command,
        }),
    }
}
