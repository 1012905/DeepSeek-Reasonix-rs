//! The macOS Seatbelt backend for the [`OsSandbox`] seam: the SBPL profile that
//! confines one launch, and the host question of whether `sandbox-exec` can.
//!
//! Port of Go `internal/safety/sandbox/seatbelt_darwin.go`, with `fold` from
//! `protects.go` and the fault identities from `sandbox.go`. Everything here
//! builds and unit-tests on every target — only the platform decision is made at
//! runtime — so the profile a macOS run ships is reviewable from a host that
//! cannot run it. [`super::default_engine`] installs it on a macOS host; whether
//! this host confines is the probe's answer, asked per spec.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{OsSandbox, Shell, Spec, unavailable_message};
use reasonix_core::{filepath, hostwrite};

/// The tool a confined launch is wrapped with (Go `seatbelt_darwin.go:24`).
pub const SANDBOX_EXEC: &str = "sandbox-exec";

/// Go's probe bound (`seatbelt_darwin.go:43`).
pub const PROBE_BOUND: Duration = Duration::from_secs(10);

/// The command the probe runs (`seatbelt_darwin.go:44`).
pub const PROBE_COMMAND: &str = "/usr/bin/true";

/// The profile the probe applies (`seatbelt_darwin.go:68`): everything allowed,
/// so only the host's refusal of the operation itself can fail it.
pub const PROBE_PROFILE: &str = "(version 1)(allow default)";

/// Why Seatbelt cannot confine a launch (Go `sandbox.go:164-165, 215-216`). Each
/// arm is a different thing to do next, so it crosses the boundary as an identity
/// rather than as a sentence somebody has to match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// No `sandbox-exec` on PATH.
    Missing,
    /// One ran and the host refused to apply a profile — exit 71, the restricted
    /// macOS case Go names at `seatbelt_darwin.go:47-50`.
    Denied,
    /// One never started, or never finished its probe inside the bound.
    Unrunnable,
    /// This is the macOS backend and the host is not macOS.
    UnsupportedPlatform,
}

impl Fault {
    /// The wire identity (Go `unavailableCode`'s darwin arms,
    /// `sandbox.go:215-216`, plus `:220` for a host this backend never serves).
    /// Go names one darwin code for every probe failure; the variant above is
    /// what an in-host caller branches on, and no wider code is minted here.
    pub fn code(self) -> &'static str {
        match self {
            Fault::UnsupportedPlatform => "sandbox.unsupported_platform",
            Fault::Missing | Fault::Denied | Fault::Unrunnable => "sandbox.no_sandbox_exec",
        }
    }

    /// What the reader can do about it (Go `remediation`, `sandbox.go:164-165`
    /// for darwin and `:169` for the platform this backend does not serve).
    pub fn remediation(self) -> &'static str {
        match self {
            Fault::UnsupportedPlatform => {
                "Set [sandbox] bash = \"off\" in config.toml / Settings -> Sandbox to run shell \
                 commands unconfined on this platform."
            }
            _ => {
                "Ensure `sandbox-exec` is installed and usable (the host must allow \
                 `sandbox_apply`), or set [sandbox] bash = \"off\" in config.toml / Settings -> \
                 Sandbox to restore pre-1.16 unconfined shell execution."
            }
        }
    }

    /// Go `unavailableMessage` (`sandbox.go:135-137`): the seam's refusal with
    /// this fault's remediation in place of the generic one.
    pub fn message(self) -> String {
        format!("{}{}", super::UNAVAILABLE_PREFIX, self.remediation())
    }
}

/// What one probe run proved (Go `usableSandboxExecPath`,
/// `seatbelt_darwin.go:66-77`). Go answers a bool; the arms that reach the same
/// bool are different things to do next, and only one of them is transient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// It ran and exited zero: this host applies a profile.
    Usable,
    /// It ran and exited non-zero — 71 being `sandbox_apply` refused.
    Denied,
    /// It never started, so nothing about Seatbelt was proven.
    Unspawnable,
    /// The bound expired: a slow host, and no answer to hold onto.
    TimedOut,
}

/// Go's `err == nil` switch (`seatbelt_darwin.go:75`), into the fault it means.
pub fn classify(probe: Probe) -> Result<(), Fault> {
    match probe {
        Probe::Usable => Ok(()),
        Probe::Denied => Err(Fault::Denied),
        Probe::Unspawnable | Probe::TimedOut => Err(Fault::Unrunnable),
    }
}

/// Whether a probe answer may be memoed (`seatbelt_darwin.go:69-74`): every
/// definitive failure, including exit 71, stays cached so no later command pays
/// for it; a timeout does not, so a slow host cannot poison the process.
pub fn caches(probe: Probe) -> bool {
    !matches!(probe, Probe::TimedOut)
}

/// The host question the engine cannot answer from the spec alone: whether a
/// `sandbox-exec` exists here, and whether it can apply a profile.
pub trait SeatbeltHost: Send + Sync {
    /// Go `usableSandboxExec` (`seatbelt_darwin.go:51-57`).
    fn usable(&self) -> Result<(), Fault>;
}

/// The host that runs Go's probe, memoing each resolved binary path
/// (`seatbelt_darwin.go:38-40`).
pub struct ProcessHost {
    seen: Mutex<HashMap<String, Result<(), Fault>>>,
}

impl Default for ProcessHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessHost {
    pub fn new() -> Self {
        Self {
            seen: Mutex::new(HashMap::new()),
        }
    }
}

impl SeatbeltHost for ProcessHost {
    fn usable(&self) -> Result<(), Fault> {
        self.usable_at(shell_which_sandbox_exec().as_deref(), run_probe)
    }
}

impl ProcessHost {
    /// Go `usableSandboxExec`'s caller (`seatbelt_darwin.go:52-56`): nothing is
    /// asked of a binary the PATH walk did not find, and an empty path is Go's
    /// own early false (`:60-62`). The lookup arrives resolved so the fault order
    /// holds without mutating the process environment.
    fn usable_at(&self, path: Option<&str>, run: impl Fn(&str) -> Probe) -> Result<(), Fault> {
        let Some(path) = path.filter(|p| !p.is_empty()) else {
            return Err(Fault::Missing);
        };
        self.probe(path, run)
    }

    /// Go `sandboxExecUsability` (`seatbelt_darwin.go:38-40, 63-64, 76-77`), keyed
    /// by the resolved binary path — the one thing the probe's answer is a
    /// function of, since the profile and the command are constants here.
    fn probe(&self, path: &str, run: impl Fn(&str) -> Probe) -> Result<(), Fault> {
        if let Some(seen) = self.read(path) {
            return seen;
        }
        let outcome = run(path);
        let answer = classify(outcome);
        if caches(outcome)
            && let Ok(mut map) = self.seen.lock()
        {
            map.entry(path.to_owned()).or_insert(answer);
        }
        answer
    }

    fn read(&self, path: &str) -> Option<Result<(), Fault>> {
        self.seen.lock().ok()?.get(path).copied()
    }
}

/// Go `exec.LookPath("sandbox-exec")`, on the PATH walk the shell module owns.
fn shell_which_sandbox_exec() -> Option<String> {
    super::shell::which(SANDBOX_EXEC)
}

/// The probe argv (Go `seatbelt_darwin.go:68`): the all-allow profile applied to
/// `/usr/bin/true`, which only the operation itself can fail.
pub fn probe_argv() -> [&'static str; 3] {
    ["-p", PROBE_PROFILE, PROBE_COMMAND]
}

/// Runs the probe within Go's bound.
fn run_probe(path: &str) -> Probe {
    run_probe_within(path, PROBE_BOUND)
}

/// `Probe::Unspawnable` when the process never started, `Probe::TimedOut` when
/// the bound expired (and the child is cut, as Go's context does), else the exit
/// status's verdict.
fn run_probe_within(path: &str, bound: Duration) -> Probe {
    let mut cmd = std::process::Command::new(path);
    cmd.args(probe_argv());
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    super::shell::hide_window(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return Probe::Unspawnable;
    };
    let deadline = Instant::now() + bound;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Probe::Usable
                } else {
                    Probe::Denied
                };
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Probe::TimedOut;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Probe::Unspawnable;
            }
        }
    }
}

/// The engine: `sandbox-exec -p <profile>` in front of every launch the spec
/// asks to confine.
pub struct SeatbeltSandbox {
    host: Arc<dyn SeatbeltHost>,
}

impl Default for SeatbeltSandbox {
    fn default() -> Self {
        Self::new()
    }
}

impl SeatbeltSandbox {
    /// The engine that asks the running host, as Go's `Command` does.
    pub fn new() -> Self {
        Self {
            host: Arc::new(ProcessHost::new()),
        }
    }

    /// The engine over an injected host, for the fault classes and the memo.
    pub fn with_host(host: Arc<dyn SeatbeltHost>) -> Self {
        Self { host }
    }

    /// Go `Available` (`seatbelt_darwin.go:83-85`). No platform gate on the
    /// profile builder, one on the claim: a backend type is never availability,
    /// and off macOS this backend confines nothing.
    pub fn availability(&self) -> Result<(), Fault> {
        if !cfg!(target_os = "macos") {
            return Err(Fault::UnsupportedPlatform);
        }
        self.host.usable()
    }

    /// Why this launch cannot be confined, when it cannot.
    pub fn fault(&self) -> Option<Fault> {
        self.availability().err()
    }

    /// Go `UnavailableMessageFor` (`sandbox.go:133`) for this backend's fault.
    pub fn message(&self) -> String {
        match self.fault() {
            Some(fault) => fault.message(),
            // Nothing to explain: the seam's generic answer is for a host that
            // names no finer fault (Go's `remediation` default arm).
            None => unavailable_message(),
        }
    }
}

impl OsSandbox for SeatbeltSandbox {
    fn command(&self, spec: &Spec, sh: &Shell, launch: &str) -> (Vec<String>, bool) {
        // Go `Command` (`seatbelt_darwin.go:20-25`): an unusable sandbox-exec
        // hands back the unwrapped shell argv and `wrapped == false`, which the
        // caller reads as a refusal. Never a half-built sandbox.
        confine_with(self.availability().is_ok(), spec, sh, launch)
    }

    fn unavailable_message(&self) -> String {
        self.message()
    }
}

/// Go `Command`'s body once availability is answered, so the wrapping a macOS run
/// ships is asserted where no Seatbelt runs, and `wrapped == true` is tied to the
/// host's answer rather than to the build target.
pub fn confine_with(usable: bool, spec: &Spec, sh: &Shell, launch: &str) -> (Vec<String>, bool) {
    if !usable {
        return (sh.argv(launch), false);
    }
    (wrap(spec, sh, launch), true)
}

/// The launch the engine ships, split from [`OsSandbox::command`] so the profile
/// bytes a macOS run writes are asserted where no Seatbelt runs, and the wrapped
/// switch is asserted on its own.
pub fn wrap(spec: &Spec, sh: &Shell, launch: &str) -> Vec<String> {
    let mut argv = vec![
        String::from(SANDBOX_EXEC),
        String::from("-p"),
        profile(spec),
    ];
    argv.extend(sh.argv(launch));
    argv
}

/// The profile for one spec on this host (Go `seatbeltProfile`,
/// `seatbelt_darwin.go:95-129`).
pub fn profile(spec: &Spec) -> String {
    let mut out = profile_for(&write_allow_dirs(spec), network_open(spec));
    // Go puts these after every write allowance (`:102-110`): SBPL takes the
    // final match, so a blind overwrite of a masked path needs its own denial.
    for dir in forbid_read_dirs(&spec.forbid_read_roots) {
        for verb in ["file-read*", "file-write*"] {
            out.push_str(&format!("(deny {verb} (subpath {}))\n", sbpl_string(&dir)));
        }
    }
    out
}

/// Go `forbidReadDirs` (`seatbelt_darwin.go:263-283`): each configured root as
/// the absolute, link-resolved path a rule matches, blanks and unresolvable
/// names dropped, the first spelling of a path kept. Unlike bubblewrap's mask a
/// rule needs no existence check and covers its own subtree.
pub fn forbid_read_dirs(roots: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for root in roots {
        if root.is_empty() {
            continue;
        }
        let Ok(abs) = filepath::abs_path(root) else {
            continue;
        };
        let abs = filepath::resolve_links(&abs);
        if !out.contains(&abs) {
            out.push(abs);
        }
    }
    out
}

/// The SBPL text for a resolved write set: writes denied everywhere and granted
/// back under `dirs`, network denied unless `network_open`. The sections Go
/// appends here besides the forbid-read rules [`profile`] adds — pinned Git
/// metadata (`:111-173`), the egress bridge (`:205-218`), the authority
/// endpoints (`:119-127`) — name inputs this `Spec` does not carry.
pub fn profile_for(dirs: &[String], network_open: bool) -> String {
    let mut out = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    if !dirs.is_empty() {
        // Go's block header (`seatbelt_darwin.go:97`). An empty set omits the
        // block instead of closing it: a bare `(allow file-write*)` matches every
        // write, and SBPL takes the last match, so it would reopen the denial.
        out.push_str("(allow file-write*\n");
        for dir in dirs {
            out.push_str("    (subpath ");
            out.push_str(&sbpl_string(dir));
            out.push_str(")\n");
        }
        out.push_str(")\n");
    }
    if !network_open {
        out.push_str("(deny network*)\n");
    }
    out
}

/// Go `Network` and its egress arm (`seatbelt_darwin.go:113-118`) as one answer.
/// Go opens the network when a route's proxy port is known; this build's
/// [`super::EgressRoute`] answers no port, so a route keeps egress shut rather
/// than falling back to open — the choice `bwrap::unshares_net` makes.
pub fn network_open(spec: &Spec) -> bool {
    spec.network && spec.egress.is_none()
}

/// Go `writeAllowDirsForSpec` (`seatbelt_darwin.go:236-238`) minus the link check
/// and the root pins Go's `planWriteRoots` runs (`write_roots.go:143-196`): this
/// build pins nothing, so each root is granted as named. A name Seatbelt does not
/// match grants less than Go's resolved path, never more.
pub fn write_allow_dirs(spec: &Spec) -> Vec<String> {
    let mut named: Vec<String> = spec.write_roots.clone();
    named.extend(backend_write_dirs(spec));
    granted_dirs(PLATFORM, &named)
}

/// Go's dedup by `fold`ed path (`write_roots.go:180-194`) over the names in the
/// order they were given: blanks drop, and the first spelling of a directory is
/// the one the profile names.
pub fn granted_dirs(os: &str, named: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for root in named {
        let key = root.trim();
        if key.is_empty() {
            continue;
        }
        if !dirs
            .iter()
            .any(|kept| fold_for(os, kept) == fold_for(os, key))
        {
            dirs.push(key.to_owned());
        }
    }
    dirs
}

/// Go `backendWriteDirs` (`seatbelt_darwin.go:242-251`): `/dev`, the session
/// temp, and the toolchain caches. Go drops the caches for a `MinimalWrites`
/// spec, which only a plugin or MCP launch sets; the only spec this engine is
/// reached with is the shell's, and this `Spec` has no such field.
fn backend_write_dirs(spec: &Spec) -> Vec<String> {
    let mut dirs = vec![String::from("/dev")];
    let temp = spec.session_temp.trim();
    if !temp.is_empty() {
        dirs.push(temp.to_owned());
    }
    dirs.extend(hostwrite::dirs());
    dirs
}

/// Go `fold` (`protects.go:16-21`): the comparison form a case-insensitive
/// filesystem uses. Rust's target names stand in for Go's `GOOS` spellings, so
/// both branches are reachable from any host that runs the test.
pub fn fold_for(os: &str, path: &str) -> String {
    if matches!(os, "macos" | "windows") {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

/// The target [`granted_dirs`] folds path names for, in the spellings
/// [`fold_for`] reads.
const PLATFORM: &str = if cfg!(target_os = "macos") {
    "macos"
} else if cfg!(windows) {
    "windows"
} else {
    "linux"
};

/// Go `sbplString` (`seatbelt_darwin.go:253-259`): a path as an SBPL string
/// literal, with backslash and quote escaped so a path cannot break out of the
/// profile syntax.
pub fn sbpl_string(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests;
