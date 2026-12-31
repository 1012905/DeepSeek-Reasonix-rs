//! The Linux bubblewrap backend for the [`OsSandbox`] seam: the argv that
//! confines one launch, and the host question of whether it can.
//!
//! Port of Go `internal/safety/sandbox/seatbelt_other.go` and
//! `bwrap_devices.go`. Everything here builds and unit-tests on every target —
//! only the platform decision is made at runtime — so the argv a Linux run
//! ships is reviewable from a host that cannot run it. [`super::default_engine`]
//! installs it on a Linux host; whether this host confines is the probe's answer,
//! asked per spec.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{OsSandbox, Shell, Spec, unavailable_message};
use reasonix_core::{filepath, hostwrite};

/// Go `maxBoundDevices` (`bwrap_devices.go:15`): how many nodes a set of globs
/// may bind, so a broad pattern cannot turn the sandbox's /dev back into the
/// host's.
pub const MAX_BOUND_DEVICES: usize = 64;

/// Go's probe bound (`seatbelt_other.go:69`).
pub const PROBE_BOUND: Duration = Duration::from_secs(2);

/// The path the session temp is bound at inside the namespaces, and the value
/// [`super::session_temp_env`] points the temp variables at on Linux.
/// [`session_temp_mount`] emits the pair's other half; a test compares the two
/// instead of restating the path.
pub const VIRTUAL_TEMP: &str = "/tmp";

/// Why bubblewrap cannot confine a launch (Go `sandbox.go:177-182`). Each arm
/// is a different thing to do next, so it crosses the boundary as an identity
/// rather than as a sentence somebody has to match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// No `bwrap` on PATH.
    Missing,
    /// One ran and could not enter a namespace.
    NamespaceDenied,
    /// One entered a namespace but not a network one.
    NetworkDenied,
    /// One never started, or did not finish its check in time.
    Unrunnable,
    /// This is the Linux backend and the host is not Linux.
    UnsupportedPlatform,
}

impl Fault {
    /// The wire identity (Go `unavailableCode`'s linux arms, `sandbox.go:202-214`).
    pub fn code(self) -> &'static str {
        match self {
            Fault::NetworkDenied => "sandbox.bwrap_network_denied",
            Fault::NamespaceDenied => "sandbox.bwrap_namespace_denied",
            Fault::Unrunnable => "sandbox.bwrap_unrunnable",
            Fault::Missing => "sandbox.no_bubblewrap",
            Fault::UnsupportedPlatform => "sandbox.unsupported_platform",
        }
    }

    /// What the reader can do about it (Go `remediation`, `sandbox.go:146-169`).
    pub fn remediation(self) -> &'static str {
        match self {
            Fault::NetworkDenied => {
                "Bubblewrap can start here but cannot give a command its own network namespace, \
                 which needs CAP_NET_ADMIN (a default container lacks it). Grant the container \
                 CAP_NET_ADMIN, or set [sandbox] network = true so commands share the host \
                 network, or set [sandbox] bash = \"off\" in config.toml / Settings -> Sandbox; \
                 shell commands then run unconfined and the container or host is the only \
                 boundary."
            }
            Fault::NamespaceDenied => {
                "Bubblewrap is installed but cannot create a namespace here, which is typical \
                 inside a default container or on a kernel that restricts unprivileged user \
                 namespaces. Run the container with the privileges bubblewrap needs (typically \
                 CAP_SYS_ADMIN together with an unconfined seccomp profile; either widens the \
                 container itself), or set [sandbox] bash = \"off\" in config.toml / Settings -> \
                 Sandbox; shell commands then run unconfined and the container or host is the \
                 only boundary."
            }
            Fault::Unrunnable => {
                "Bubblewrap is on PATH but could not be started (it may not be executable here, \
                 or did not finish its check in time). Check that `bwrap --version` runs, or set \
                 [sandbox] bash = \"off\" in config.toml / Settings -> Sandbox; shell commands \
                 then run unconfined and the container or host is the only boundary."
            }
            Fault::Missing => {
                "Install bubblewrap (`bwrap`) or set [sandbox] bash = \"off\" in config.toml / \
                 Settings -> Sandbox to restore pre-1.16 unconfined shell execution."
            }
            Fault::UnsupportedPlatform => {
                "Set [sandbox] bash = \"off\" in config.toml / Settings -> Sandbox to run shell \
                 commands unconfined on this platform."
            }
        }
    }

    /// Go `unavailableMessage` (`sandbox.go:135-137`): the seam's refusal with
    /// this fault's remediation in place of the generic one.
    pub fn message(self) -> String {
        format!("{}{}", super::UNAVAILABLE_PREFIX, self.remediation())
    }
}

/// The host question the engine cannot answer from the spec alone: where a
/// `bwrap` is, and whether one can enter the namespaces this launch needs.
pub trait BwrapHost: Send + Sync {
    /// Go `probeBwrap` (`seatbelt_other.go:48-57`): the binary to wrap with,
    /// for a launch that unshares the network when `deny_net` says so.
    fn resolve(&self, deny_net: bool) -> Result<String, Fault>;
}

/// The host that reads PATH and runs Go's namespace probe, caching each
/// outcome per binary and network requirement (Go `bwrapUsability`).
pub struct ProcessHost {
    seen: Mutex<HashMap<(String, bool), Result<(), Fault>>>,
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

impl BwrapHost for ProcessHost {
    fn resolve(&self, deny_net: bool) -> Result<String, Fault> {
        self.resolve_at(shell_which_bwrap().as_deref(), deny_net)
    }
}

impl ProcessHost {
    /// Go `probeBwrap`'s caller (`seatbelt_other.go:44-47`): nothing is asked of
    /// a `bwrap` the PATH walk did not find. The lookup arrives resolved so the
    /// fault order holds without mutating the process environment.
    fn resolve_at(&self, bwrap: Option<&str>, deny_net: bool) -> Result<String, Fault> {
        let Some(bwrap) = bwrap else {
            return Err(Fault::Missing);
        };
        self.probe(bwrap, deny_net, run_probe)
    }

    /// Go `probeBwrap` (`seatbelt_other.go:48-57`): the base probe answers for
    /// both requests, and the network variant runs only once a namespace is
    /// known to start. `run` is the process contact, so the ordering and the
    /// memo are decided where no bubblewrap is installed.
    fn probe(
        &self,
        bwrap: &str,
        deny_net: bool,
        run: impl Fn(&str, bool) -> Result<(), Fault>,
    ) -> Result<String, Fault> {
        let base = self.memo(bwrap, false, || run(bwrap, false));
        if base.is_err() || !deny_net {
            return base.map(|()| bwrap.to_owned());
        }
        self.memo(bwrap, true, || run(bwrap, true))
            .map(|()| bwrap.to_owned())
    }

    /// The memo Go keeps in `bwrapUsability` (`seatbelt_other.go:60-64,85-87`).
    /// A usable answer is cached beside a refused one, so the launch pays for
    /// the probe once and a hardened host is not re-argued with per command.
    fn memo(
        &self,
        bwrap: &str,
        deny_net: bool,
        run: impl FnOnce() -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        let key = (bwrap.to_owned(), deny_net);
        if let Some(seen) = self.read(&key) {
            return seen;
        }
        let outcome = run();
        if let Ok(mut map) = self.seen.lock() {
            map.entry(key).or_insert(outcome);
        }
        outcome
    }

    fn read(&self, key: &(String, bool)) -> Option<Result<(), Fault>> {
        self.seen.lock().ok()?.get(key).copied()
    }
}

/// Go `exec.LookPath("bwrap")`, on the PATH walk the shell module already owns.
fn shell_which_bwrap() -> Option<String> {
    super::shell::which("bwrap")
}

/// The probe command (Go `runBwrapProbe`, `seatbelt_other.go:65-68`): a
/// sandbox that binds the whole tree read-only and runs `true`.
fn probe_argv(deny_net: bool) -> Vec<&'static str> {
    let mut argv = vec![
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--",
        "true",
    ];
    if deny_net {
        argv.insert(0, "--unshare-net");
    }
    argv
}

/// Go `runBwrapProbe`'s fault switch (`seatbelt_other.go:71-83`). Only a bwrap
/// that ran and exited non-zero got as far as asking for a namespace, and which
/// namespace it failed to enter is what the probe was asked for. `None` is Go's
/// `!errors.As(&exited) || ctx.Err() != nil`: never started and past the bound
/// are one fault, because neither proved anything about the namespace.
fn classify(outcome: Option<bool>, deny_net: bool) -> Result<(), Fault> {
    match outcome {
        None => Err(Fault::Unrunnable),
        Some(true) => Ok(()),
        Some(false) => Err(if deny_net {
            Fault::NetworkDenied
        } else {
            Fault::NamespaceDenied
        }),
    }
}

/// Runs the probe under [`PROBE_BOUND`]: `Some(success)` once bwrap exited,
/// `None` when it never started or never finished within the bound.
fn capped_status(bwrap: &str, argv: &[&str]) -> Option<bool> {
    let mut cmd = std::process::Command::new(bwrap);
    cmd.args(argv);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    super::shell::hide_window(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return None;
    };
    let deadline = Instant::now() + PROBE_BOUND;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn run_probe(bwrap: &str, deny_net: bool) -> Result<(), Fault> {
    classify(capped_status(bwrap, &probe_argv(deny_net)), deny_net)
}

/// The engine: `bwrap` in front of every launch the spec asks to confine.
pub struct BwrapSandbox {
    host: Arc<dyn BwrapHost>,
}

impl Default for BwrapSandbox {
    fn default() -> Self {
        Self::new()
    }
}

impl BwrapSandbox {
    /// The engine that asks the running host, as Go's `Command` does.
    pub fn new() -> Self {
        Self {
            host: Arc::new(ProcessHost::new()),
        }
    }

    /// The engine over an injected host, for the fault classes and the cache.
    pub fn with_host(host: Arc<dyn BwrapHost>) -> Self {
        Self { host }
    }

    /// Go `probeBwrap` behind this request (`seatbelt_other.go:48-57`): the
    /// binary the spec's network need requires, or the fault that says there is
    /// none. No platform gate — the host question is asked the same way on
    /// every target.
    pub fn host_binary(&self, spec: &Spec) -> Result<String, Fault> {
        self.host.resolve(unshares_net(spec))
    }

    /// Go `AvailableFor` (`sandbox.go:189-192`): usable for the request this
    /// spec describes. A backend type is never availability, and a spec that
    /// denies the network needs a network namespace a base probe cannot prove.
    pub fn availability(&self, spec: &Spec) -> Result<String, Fault> {
        if !cfg!(target_os = "linux") {
            return Err(Fault::UnsupportedPlatform);
        }
        self.host_binary(spec)
    }

    /// Why this launch cannot be confined, when it cannot (Go `bwrapFaultFor`).
    pub fn fault_for(&self, spec: &Spec) -> Option<Fault> {
        self.availability(spec).err()
    }

    /// Go `UnavailableMessageFor` (`sandbox.go:133`).
    pub fn message_for(&self, spec: &Spec) -> String {
        match self.fault_for(spec) {
            Some(fault) => fault.message(),
            // Nothing to explain: the seam's generic answer is for a host that
            // names no finer fault (Go's `remediation` default arm).
            None => unavailable_message(),
        }
    }
}

impl OsSandbox for BwrapSandbox {
    fn command(&self, spec: &Spec, sh: &Shell, launch: &str) -> (Vec<String>, bool) {
        // Go `Command` (`seatbelt_other.go:102-113`): an unusable bwrap hands
        // back the unwrapped shell argv and `wrapped == false`, which the
        // caller reads as a refusal. Never a half-built sandbox.
        let Ok(bwrap) = self.availability(spec) else {
            return (sh.argv(launch), false);
        };
        (wrap(&bwrap, spec, sh, launch), true)
    }

    fn unavailable_message(&self) -> String {
        self.message_for(&Spec {
            network: true,
            ..Spec::default()
        })
    }
}

/// The launch the engine ships: the binary, the confinement prefix, the
/// interpreter. Split from [`OsSandbox::command`] so the bytes a Linux run
/// writes are asserted where no bubblewrap runs, and the wrapped switch is
/// asserted on its own.
pub fn wrap(bwrap: &str, spec: &Spec, sh: &Shell, launch: &str) -> Vec<String> {
    let devices = device_bind_args(&spec.allow_devices, &host_glob, &host_is_device);
    let binds = write_binds(spec);
    let mut argv = vec![bwrap.to_owned()];
    argv.extend(args(spec, &binds, &devices, sh, launch));
    argv
}

/// Go `unsharesNet` (`seatbelt_other.go:41`): whether the launch gives the
/// command a network namespace of its own. An egress route keeps it closed
/// because this build mounts no bridge, which is Go's own rule for a route
/// without a socket (`seatbelt_other.go:404-409`) — egress stays shut rather
/// than falling back to open.
pub fn unshares_net(spec: &Spec) -> bool {
    !spec.network || spec.egress.is_some()
}

/// Go `bwrapArgs` (`seatbelt_other.go:142-148`): the sandbox prefix, then the
/// interpreter argv the launch runs.
pub fn args(
    spec: &Spec,
    binds: &[String],
    devices: &[String],
    sh: &Shell,
    launch: &str,
) -> Vec<String> {
    let mut argv = base_args(spec, binds, devices);
    argv.extend(sh.argv(launch));
    argv
}

/// Go `bwrapBaseArgs` (`seatbelt_other.go:174-199`), in its order: the network
/// gate, the read-only tree, the private /dev and /proc, the bound device
/// nodes, the temporary mount, then one writable bind per root. `binds` and
/// `devices` are what [`write_binds`] and [`device_bind_args`] answered for
/// this host, so the shipped bytes are decided where no bubblewrap runs.
pub fn base_args(spec: &Spec, binds: &[String], devices: &[String]) -> Vec<String> {
    let mut argv: Vec<String> = Vec::new();
    if unshares_net(spec) {
        // Go opens the network by slicing `--unshare-net` off after these
        // mounts (`:183-186`); naming the gate here ships the same bytes.
        argv.push(String::from("--unshare-net"));
    }
    argv.extend(
        ["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]
            .into_iter()
            .map(String::from),
    );
    argv.extend_from_slice(devices);
    argv.extend(session_temp_mount(spec));
    for root in binds {
        argv.extend([String::from("--bind"), root.clone(), root.clone()]);
    }
    argv.extend(forbid_read_mounts(&forbid_read_entries(
        &spec.forbid_read_roots,
    )));
    // What Go appends after these — pinned Git metadata (`:206-236`) and the
    // denied authority endpoints (`:195-197`) — this `Spec` names no input for:
    // the first needs the Git-metadata walk, the second the host-authority
    // model, and neither is ported.
    argv
}

/// Go `bwrapForbidReadArgs`' host half (`seatbelt_other.go:250-273`): each
/// configured root as the absolute, link-resolved entry the mount namespace
/// will name, with the ones that do not exist dropped — there are no bytes to
/// protect, and a missing mount destination fails an otherwise valid sandbox
/// closed.
fn forbid_read_entries(roots: &[String]) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for root in roots {
        let Ok(abs) = filepath::abs_path(root) else {
            continue;
        };
        let abs = filepath::resolve_links(&abs);
        let Ok(info) = std::fs::metadata(&abs) else {
            continue;
        };
        out.push((abs, info.is_dir()));
    }
    out
}

/// Go `bwrapForbidReadArgs`' argv half (`seatbelt_other.go:275-295`): bubblewrap
/// cannot mount a tmpfs on a file, so a directory becomes an empty mount and a
/// file a read-only `/dev/null`. One entry per path, and a path under a masked
/// directory is masked by it, so an over-long list costs no extra mount.
pub fn forbid_read_mounts(entries: &[(String, bool)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (index, (path, is_dir)) in entries.iter().enumerate() {
        if entries[..index].iter().any(|(other, _)| other == path) {
            continue;
        }
        let covered = entries
            .iter()
            .any(|(parent, parent_dir)| *parent_dir && parent != path && path_within(parent, path));
        if covered {
            continue;
        }
        if *is_dir {
            out.extend([String::from("--tmpfs"), path.clone()]);
        } else {
            out.extend([
                String::from("--ro-bind"),
                String::from("/dev/null"),
                path.clone(),
            ]);
        }
    }
    out
}

/// Go `bwrapTmpMountArgs` (`seatbelt_other.go:238-243`): the session-private
/// directory replaces /tmp, so consecutive launches in one session share their
/// temporary files; with no private directory /tmp is a fresh empty tmpfs.
pub fn session_temp_mount(spec: &Spec) -> Vec<String> {
    let dir = spec.session_temp.trim();
    if dir.is_empty() {
        return vec![String::from("--tmpfs"), VIRTUAL_TEMP.to_owned()];
    }
    vec![
        String::from("--bind"),
        dir.to_owned(),
        VIRTUAL_TEMP.to_owned(),
    ]
}

/// Go `bwrapWriteBinds` (`seatbelt_other.go:330-338`): the caller's roots beside
/// the backend's own cache directories, each an existing directory outside the
/// replaced /tmp, outermost ones only. Go's list is what `planWriteRoots`
/// resolved and pinned; this build has neither the pins nor the link check
/// (`write_roots.go:143-196`, the root-pinning row), so a root binds as named.
pub fn write_binds(spec: &Spec) -> Vec<String> {
    let extra = backend_write_dirs();
    let mut dirs: Vec<String> = Vec::new();
    for root in spec.write_roots.iter().chain(extra.iter()) {
        if root != VIRTUAL_TEMP && dir_exists(root) && !dirs.contains(root) {
            dirs.push(root.clone());
        }
    }
    collapse_nested(&dirs)
}

/// Go `backendWriteDirs` / `linuxWriteDirs` (`seatbelt_other.go:361-377`): the
/// toolchain caches bound beside the caller's roots. Go omits them for a
/// `MinimalWrites` spec, which only a plugin or MCP launch sets; the only spec
/// this engine is reached with is the shell's.
fn backend_write_dirs() -> Vec<String> {
    hostwrite::dirs()
        .into_iter()
        .filter(|d| dir_exists(d))
        .collect()
}

fn dir_exists(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

/// Go `collapseNested` (`seatbelt_other.go:344-359`): a bind of a nested root
/// adds nothing its ancestor does not grant, and its path runs through a
/// directory the confined command can rewrite between the check and the mount.
fn collapse_nested(dirs: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for d in dirs {
        let nested = dirs.iter().any(|other| other != d && path_within(other, d));
        if !nested {
            out.push(d.clone());
        }
    }
    out
}

/// Go `pathWithin` (`protects.go:23-26`) over the `/`-separated paths a Linux
/// bind names: `p` is `root` or below it, so `/ab` is not within `/a`.
fn path_within(root: &str, p: &str) -> bool {
    let root = if root.len() > 1 {
        root.trim_end_matches('/')
    } else {
        root
    };
    if root == "/" {
        return p.starts_with('/');
    }
    p == root
        || p.strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Go `deviceBindArgs` (`bwrap_devices.go:31-62`): the allow list narrowed to
/// real device nodes under /dev — a pattern leaving /dev, a `..`, a symlink, a
/// directory and a regular file each bind nothing — sorted, deduplicated, capped
/// at [`MAX_BOUND_DEVICES`] nodes, then one `--dev-bind` triple per node. `glob`
/// and `is_device` are Go's injected `filepath.Glob` and `os.Lstat`.
pub fn device_bind_args(
    patterns: &[String],
    glob: &dyn Fn(&str) -> Vec<String>,
    is_device: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut nodes: Vec<String> = Vec::new();
    for pattern in patterns {
        let clean = clean_path(pattern.trim());
        if !clean.starts_with("/dev/") || pattern.contains("..") {
            continue;
        }
        for found in glob(&clean) {
            if !found.starts_with("/dev/") || nodes.contains(&found) || !is_device(&found) {
                continue;
            }
            nodes.push(found);
        }
    }
    nodes.sort();
    nodes.truncate(MAX_BOUND_DEVICES);
    let mut argv = Vec::new();
    for node in nodes {
        argv.extend([String::from("--dev-bind"), node.clone(), node]);
    }
    argv
}

/// Go `filepath.Clean` for the absolute path an allow list names: duplicate and
/// trailing separators collapse, and `.` steps disappear.
fn clean_path(p: &str) -> String {
    if !p.starts_with('/') {
        return p.to_owned();
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Go `filepath.Glob` over the one `/dev` level an allow list names
/// (`bwrap_devices.go:38`). A pattern whose meta character sits above the last
/// element matches nothing here, which binds fewer nodes than Go rather than
/// more.
fn host_glob(pattern: &str) -> Vec<String> {
    let Some((parent, leaf)) = pattern.rsplit_once('/') else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(if parent.is_empty() { "/" } else { parent }) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if match_leaf(leaf, &name) {
                Some(if parent.is_empty() {
                    format!("/{name}")
                } else {
                    format!("{parent}/{name}")
                })
            } else {
                None
            }
        })
        .collect();
    out.sort();
    out
}

/// Go `filepath.Match` for a single element (`path.Match`'s whole contract
/// minus the classes): `?` is any one character, `*` any run, and no separator
/// is ever crossed. Go's bracket classes and escapes match nothing here.
fn match_leaf(pattern: &str, name: &str) -> bool {
    if pattern.contains(['[', '\\']) {
        return false;
    }
    match_tail(
        &pattern.chars().collect::<Vec<char>>(),
        &name.chars().collect::<Vec<char>>(),
    )
}

fn match_tail(pat: &[char], name: &[char]) -> bool {
    let Some((head, rest)) = pat.split_first() else {
        return name.is_empty();
    };
    match head {
        '*' => (0..=name.len()).any(|taken| match_tail(rest, &name[taken..])),
        '?' => !name.is_empty() && match_tail(rest, &name[1..]),
        literal => !name.is_empty() && name[0] == *literal && match_tail(rest, &name[1..]),
    }
}

/// Go's `os.Lstat` test (`bwrap_devices.go:46-49`): a character or block node
/// that is not a symlink. No such node exists off Unix, so nothing binds.
fn host_is_device(path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        std::fs::symlink_metadata(path).ok().is_some_and(|m| {
            let kind = m.file_type();
            !m.is_symlink() && (kind.is_char_device() || kind.is_block_device())
        })
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

#[cfg(test)]
mod tests;
