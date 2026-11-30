//! Environment probes and the `## Environment` prompt section (paths.md §10).
//!
//! Parity target: `internal/platform/environment`. A probe answers what a
//! machine has installed, and its rendering sits inside the cache-stable system
//! prompt, so the same facts must produce the same bytes across a boot, a
//! rebuild, and the process that wrote the last snapshot.
//!
//! The process facts a probe reads — the child environment, PATH, the clock and
//! the timeout — arrive through [`ProbeHost`] rather than being read from the
//! process: the credential filter belongs to PATHS-022, and a probe test has to
//! be able to say what PATH was.

mod cache;
mod format;
mod resolve;
mod result;
mod snapshot;
mod spawn;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reasonix_core::shellparse::{self, StaticCommandPolicy};

use crate::probe::resolve::{blocked_executable, expand_home, file_executable, look_path};
use crate::probe::result::{denied, first_line, reusable_here, sort_results};

#[cfg(test)]
mod tests;

pub use format::format_section;
pub use result::{ProbeFailure, ProbeResult};

/// How long one probe command may take (paths.md §10.1).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a finished probe may keep its pipes open (Go `probeWaitDelay`).
pub const PROBE_WAIT_DELAY: Duration = Duration::from_secs(1);
/// How long an in-process answer stands.
pub const PROBE_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// How long a persisted snapshot is served without re-probing.
pub const PROBE_SNAPSHOT_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// v2 records the resolved path; a v1 file describes one workspace and cannot
/// be checked against another's, so it is not read.
pub const PROBE_SNAPSHOT_VERSION: i64 = 2;
/// How many tools a section renders before it says how many it left out.
pub const MAX_RENDERED_TOOLS: usize = 24;

pub(crate) const NOT_FOUND_TEXT: &str = "not found";
pub(crate) const PROBE_SNAPSHOT_DIR: &str = "environment";

/// The PATH list separator on this platform.
#[cfg(windows)]
pub(crate) const PROBE_PATH_SEPARATOR: char = ';';
#[cfg(not(windows))]
pub(crate) const PROBE_PATH_SEPARATOR: char = ':';

/// The eleven tools the reference looks for, in order (paths.md §10.2).
pub fn default_probes() -> Vec<String> {
    [
        "go version",
        "python3 --version",
        "python --version",
        "node --version",
        "npm --version",
        "rustc --version",
        "cargo --version",
        "git version",
        "make --version",
        "rg --version",
        "docker --version",
    ]
    .iter()
    .map(|probe| (*probe).to_owned())
    .collect()
}

/// What this probe run may use and must not run (Go `ProbeOptions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeOptions {
    /// A tool's path, named by the binary it replaces.
    pub overrides: BTreeMap<String, String>,
    /// Roots no probe may execute inside.
    pub deny_roots: Vec<String>,
    /// Where the cross-restart snapshot lives; none disables persistence.
    pub snapshot_dir: Option<PathBuf>,
}

/// The process facts a probe reads.
#[derive(Debug, Clone)]
pub struct ProbeHost {
    /// The time this run is anchored to.
    pub now: DateTime<Utc>,
    /// `KEY=VALUE` pairs, given to every child explicitly.
    pub env: Vec<String>,
    /// The per-command budget.
    pub timeout: Duration,
}

impl ProbeHost {
    /// Reads the live process. The child environment is the seam PATHS-022
    /// fills with the credential-filtered set.
    pub fn from_process() -> Self {
        ProbeHost {
            now: Utc::now(),
            env: std::env::vars()
                .map(|(key, value)| format!("{key}={value}"))
                .collect(),
            timeout: PROBE_TIMEOUT,
        }
    }

    /// The last setting of `name`, which is what the reference's environment
    /// reader answers with.
    pub fn env_var(&self, name: &str) -> Option<&str> {
        let prefix = format!("{name}=");
        self.env.iter().rev().find_map(|entry| {
            entry.strip_prefix(&prefix).or_else(|| {
                if cfg!(windows) {
                    let (key, value) = entry.split_once('=')?;
                    key.eq_ignore_ascii_case(name).then_some(value)
                } else {
                    None
                }
            })
        })
    }
}

/// How long ago `now` sees `stored`; a clock that ran backwards reads fresh.
pub(crate) fn age(stored: DateTime<Utc>, now: DateTime<Utc>) -> Duration {
    now.signed_duration_since(stored)
        .to_std()
        .unwrap_or(Duration::ZERO)
}

/// The GOOS/GOARCH spelling the reference puts in this line: the prompt prefix
/// is compared byte for byte, so the Rust target names are translated.
pub fn os_name(os: &str, arch: &str) -> String {
    let os = match os {
        "macos" => "darwin",
        "linux" | "windows" | "android" | "freebsd" | "netbsd" | "openbsd" | "ios" => os,
        other => other,
    };
    let arch = match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        "powerpc64" => "ppc64",
        other => other,
    };
    format!("{os}/{arch}")
}

/// The default `- OS:` line's value.
pub fn default_os_name() -> String {
    os_name(std::env::consts::OS, std::env::consts::ARCH)
}

/// Runs the commands, answering from a fresh snapshot, the in-process cache, or
/// a join on whoever is already probing this fingerprint (paths.md §10.5).
pub fn run_probes_with_options(
    commands: &[String],
    opts: &ProbeOptions,
    host: &ProbeHost,
) -> Vec<ProbeResult> {
    let key = probe_fingerprint(commands, opts, host);
    let now = host.now;
    let dir = snapshot_dir(opts);
    let persisted = snapshot::load(dir, &key);
    if let Some(snapshot) = &persisted
        && age(snapshot.stored_at, now) < PROBE_SNAPSHOT_TTL
        && reusable_here(&snapshot.results, &opts.deny_roots, host)
    {
        return snapshot.results.clone();
    }
    let cached = cache::cached_results(&key, now)
        .filter(|results| reusable_here(results, &opts.deny_roots, host));
    if let Some(cached) = cached {
        return adopt_shared(opts, &key, persisted.as_ref(), &cached, host);
    }
    if let Some(call) = cache::begin_probe(&key) {
        let shared = cache::await_call(&call);
        if reusable_here(&shared, &opts.deny_roots, host) {
            return adopt_shared(opts, &key, persisted.as_ref(), &shared, host);
        }
        // Someone else's answer ran something this workspace will not. Its own
        // run below is not shared back, so it neither reads nor writes the key.
        return run_probes_uncached(commands, opts, host);
    }
    let mut results = run_probes_uncached(commands, opts, host);
    if let Some(snapshot) = &persisted
        && reusable_here(&snapshot.results, &opts.deny_roots, host)
    {
        // Even an expired snapshot anchors the flap merge: transient failures
        // keep the previous successful observation so a slow tool cannot
        // rewrite the prompt prefix.
        results = snapshot::merge(&snapshot.results, &results);
    }
    // Shared only when nothing was refused: a run that denied a binary
    // describes this workspace, not this machine.
    if denied(&results) {
        cache::release_probe(&key, &results);
        return results;
    }
    snapshot::save(dir, &key, &results, now);
    cache::finish_probe(&key, &results, now);
    results
}

/// Shared results refresh only missing or expired snapshots. A previous trusted
/// success still anchors transient-failure merging, whichever caller probed.
fn adopt_shared(
    opts: &ProbeOptions,
    key: &str,
    previous: Option<&snapshot::Snapshot>,
    results: &[ProbeResult],
    host: &ProbeHost,
) -> Vec<ProbeResult> {
    let mut results = results.to_vec();
    if let Some(previous) = previous
        && reusable_here(&previous.results, &opts.deny_roots, host)
    {
        results = snapshot::merge(&previous.results, &results);
    }
    snapshot::save(snapshot_dir(opts), key, &results, host.now);
    results
}

fn snapshot_dir(opts: &ProbeOptions) -> Option<&std::path::Path> {
    opts.snapshot_dir
        .as_deref()
        .filter(|dir| !dir.as_os_str().is_empty() && !dir.display().to_string().trim().is_empty())
}

/// One goroutine per command, ordered afterwards (Go `runProbesUncached`).
fn run_probes_uncached(
    commands: &[String],
    opts: &ProbeOptions,
    host: &ProbeHost,
) -> Vec<ProbeResult> {
    let handles = commands.iter().map(|command| {
        let command = command.clone();
        let opts = opts.clone();
        let host = host.clone();
        std::thread::spawn(move || run_one(&command, &opts, &host))
    });
    let mut results: Vec<ProbeResult> = handles
        .map(|handle| handle.join().unwrap_or_default())
        .collect();
    sort_results(&mut results);
    results
}

/// `v1`, the trimmed commands, the sorted overrides, then PATH: the roots
/// decide afterwards whether to run what PATH resolves (paths.md §10.5).
pub(crate) fn probe_fingerprint(
    commands: &[String],
    opts: &ProbeOptions,
    host: &ProbeHost,
) -> String {
    let mut key = String::from("v1");
    for command in commands {
        key.push('\0');
        key.push_str(command.trim());
    }
    for name in opts.overrides.keys().filter(|name| !name.trim().is_empty()) {
        key.push('\0');
        key.push_str(name);
        key.push('=');
        key.push_str(&expand_home(&opts.overrides[name], host));
    }
    key.push('\0');
    key.push_str("path=");
    key.push_str(host.env_var("PATH").unwrap_or_default());
    key
}

/// Resolves, runs, and classifies one command (Go `runOne`, paths.md §10.4).
fn run_one(command: &str, opts: &ProbeOptions, host: &ProbeHost) -> ProbeResult {
    let parsed = shellparse::parse_static_command(
        command,
        StaticCommandPolicy {
            allow_env_assignments: true,
            allow_stderr_to_stdout: true,
        },
    );
    let probe = match parsed {
        Ok(probe) => probe,
        Err(err) => {
            return unanswerable(command, format!("invalid command: {err}"));
        }
    };
    let Some((binary, args)) = probe.argv.split_first() else {
        return unanswerable(command, "empty command".to_owned());
    };

    let mut result = ProbeResult {
        command: command.to_owned(),
        binary: binary.clone(),
        ..Default::default()
    };
    let override_path = opts
        .overrides
        .get(binary)
        .map(|path| path.trim())
        .filter(|path| !path.is_empty());
    let exe = match override_path {
        Some(path) => {
            let path = expand_home(path, host);
            if !PathBuf::from(&path).is_absolute() {
                result.error = Some(ProbeFailure::NotTrusted);
                return result;
            }
            if !file_executable(&path) {
                result.error = Some(ProbeFailure::NotFound);
                return result;
            }
            path
        }
        None => {
            let Some(found) = look_path(binary, host) else {
                result.error = Some(ProbeFailure::NotFound);
                return result;
            };
            found
        }
    };
    result.path = exe.clone();
    if blocked_executable(&exe, &opts.deny_roots, host) {
        result.error = Some(ProbeFailure::NotTrusted);
        return result;
    }

    let mut env = host.env.clone();
    env.extend(probe.env.iter().cloned());
    let outcome = spawn::run(
        &exe,
        args,
        &env,
        probe.merge_stderr,
        host.timeout,
        PROBE_WAIT_DELAY,
    );
    let mut out = outcome.stdout.trim().to_owned();
    if out.is_empty() {
        out = outcome.stderr.trim().to_owned();
    }
    if outcome.timed_out {
        result.error = Some(ProbeFailure::Timeout);
        return result;
    }
    if let Some(reason) = outcome.failed {
        result.error = Some(if out.is_empty() {
            ProbeFailure::Exit(reason)
        } else {
            ProbeFailure::Message(first_line(&out))
        });
        return result;
    }
    result.found = true;
    result.output = first_line(&out);
    result
}

fn unanswerable(command: &str, reason: String) -> ProbeResult {
    ProbeResult {
        command: command.to_owned(),
        binary: command.to_owned(),
        error: Some(ProbeFailure::Message(reason)),
        ..Default::default()
    }
}
