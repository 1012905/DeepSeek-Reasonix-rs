//! Resolves a kernel on the far side that this caller can drive, installing one
//! per the strategy when what is there will not do. Present-but-below-the-floor
//! is not the same answer as absent: an upgrade over there and an install are
//! different moves.

use std::collections::HashMap;

use super::error::{BootstrapError, BootstrapResult, KernelTooOld, NpmUnavailable};
use super::loginenv::LoginEnv;
use super::platform::{compare_versions, meets_min_version, parse_version};
use super::shell::{RemoteOs, launch_flags};
use super::state::uploaded_bin_path;
use super::{Conn, Options, ReleaseUnsupported};
use crate::exec::Cancel;
use crate::volume::{FileMode, Files};

/// How a kernel can reach that machine, and the one thing a strategy names. The
/// route is a type rather than a string because a name nobody recognizes is a
/// route nothing runs, and the probe has to answer for exactly this set.
// Go: bootstrap/install.go:16-19 plus the Install* constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The machine downloads its own release.
    RemoteFetch,
    /// The local binary is pushed over the file layer.
    Upload,
    /// The release is fetched here and pushed over the file layer.
    Download,
    /// Node installs it over there.
    Npm,
}

impl Route {
    /// The spelling a report and a config entry share.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RemoteFetch => super::ROUTE_REMOTE_FETCH,
            Self::Upload => "upload",
            Self::Download => super::ROUTE_DOWNLOAD,
            Self::Npm => "npm",
        }
    }
}

/// The order auto tries a machine in, and the only place that order is written —
/// the probe reports this same list. The remote fetching its own release is first
/// because it spends nobody's uplink; npm is last because it needs Node on the far
/// side to deliver the identical static binary.
// Go: bootstrap/install.go:19 autoRouteOrder.
pub const AUTO_ROUTES: [Route; 4] = [
    Route::RemoteFetch,
    Route::Upload,
    Route::Download,
    Route::Npm,
];

/// One reasonix the probe found, with what it answered about itself.
// Go: bootstrap/install.go:137 candidate.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Candidate {
    pub path: String,
    pub version: String,
    /// What `serve --help` answered per flag the launch will pass. A set rather
    /// than one bool: the launch's flags arrived in two release lines.
    pub flags: HashMap<String, bool>,
}

impl Candidate {
    /// Two things make one usable: every flag the launch passes, and a version at
    /// or above the caller's floor. A version nothing could read clears the floor.
    // Go: bootstrap/install.go:146 usable.
    pub fn usable(&self, min_version: &str, need: &[&str]) -> bool {
        if self.path.is_empty() || !meets_min_version(&self.version, min_version) {
            return false;
        }
        need.iter()
            .all(|flag| self.flags.get(*flag).copied().unwrap_or(false))
    }
}

/// Resolves `(bin, version)` for a kernel this caller can drive.
// Go: bootstrap/install.go:25 ensureBinary.
#[allow(clippy::too_many_arguments)]
pub async fn ensure_binary(
    conn: &dyn Conn,
    env: &LoginEnv,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    opts: &Options,
    home: &str,
    goos: &str,
    goarch: &str,
    cancel: &Cancel,
) -> BootstrapResult<(String, String)> {
    let uploaded = uploaded_bin_path(home, target.executable());
    // What the launch will ask of a kernel decides what counts as one here.
    let flags = launch_flags(opts.broker.configured());
    let found = probe_binaries(conn, target, &uploaded, &flags, cancel).await;
    for candidate in &found {
        if candidate.usable(&opts.min_version, &flags) {
            return Ok((candidate.path.clone(), candidate.version.clone()));
        }
    }
    // Held now because the probe below runs against a tree the install may have
    // changed.
    let stale = outdated(&found, &opts.min_version);
    opts.progress("install", opts.install.as_str());
    if opts.install == super::Install::Never {
        return Err(too_old(&stale, opts, BootstrapError::InstallDisabled));
    }
    let mut attempts = Vec::new();
    for route in route_order(opts.install) {
        match run_route(
            conn, env, target, fs, opts, route, goos, goarch, &uploaded, &flags, cancel,
        )
        .await
        {
            Ok(landed) => return Ok(landed),
            Err(error) => attempts.push(error),
        }
    }
    // One route asked for by name failed for its own reason, which the caller
    // should see. Every route failing is a different fact about the machine.
    if attempts.len() == 1 {
        return Err(too_old(
            &stale,
            opts,
            attempts.pop().expect("length checked"),
        ));
    }
    Err(too_old(
        &stale,
        opts,
        BootstrapError::NoInstallPath { attempts },
    ))
}

fn too_old(stale: &str, opts: &Options, error: BootstrapError) -> BootstrapError {
    if stale.is_empty() {
        return error;
    }
    KernelTooOld::with_cause(stale.to_string(), opts.min_version.clone(), error).into()
}

/// The routes one strategy walks. `auto` is the only one that is a list.
// Go: bootstrap/install.go:60-63.
fn route_order(strategy: super::Install) -> Vec<Route> {
    match strategy {
        super::Install::Auto => AUTO_ROUTES.to_vec(),
        super::Install::Npm => vec![Route::Npm],
        super::Install::Upload => vec![Route::Upload],
        // `never` is answered before the walk starts, so it has no route.
        super::Install::Never => Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_route(
    conn: &dyn Conn,
    env: &LoginEnv,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    opts: &Options,
    route: Route,
    goos: &str,
    goarch: &str,
    uploaded: &str,
    flags: &[&str],
    cancel: &Cancel,
) -> BootstrapResult<(String, String)> {
    match route {
        Route::RemoteFetch => {
            install_via_remote_fetch(conn, target, opts, goos, goarch, uploaded, flags, cancel)
                .await
        }
        Route::Npm => install_via_npm(conn, env, target, opts, flags, cancel).await,
        Route::Upload => {
            install_via_upload(
                conn, target, fs, opts, goos, goarch, uploaded, flags, cancel,
            )
            .await
        }
        Route::Download => {
            install_via_download(
                conn, target, fs, opts, goos, goarch, uploaded, flags, cancel,
            )
            .await
        }
    }
}

/// Has the machine download its own kernel. Nothing crosses the connection but the
/// command and its result: the archive travels over that host's own link, which is
/// usually the fatter one.
// Go: bootstrap/install.go:91 installViaRemoteFetch.
#[allow(clippy::too_many_arguments)]
async fn install_via_remote_fetch(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    opts: &Options,
    goos: &str,
    goarch: &str,
    uploaded: &str,
    flags: &[&str],
    cancel: &Cancel,
) -> BootstrapResult<(String, String)> {
    let Some(release) = &opts.release else {
        return Err(BootstrapError::RemoteFetchUnavailable {
            reason: "this build cannot name a release".to_string(),
        });
    };
    release
        .supports(&opts.product_version, goos, goarch)
        .map_err(no_release)?;
    let download = release
        .resolve_download(cancel, &opts.product_version, goos, goarch)
        .await
        .map_err(|source| BootstrapError::RemoteFetchUnavailable {
            reason: source.to_string(),
        })?;
    let res = conn
        .exec(
            &target.fetch(&download, &dir_of(uploaded), uploaded),
            cancel,
        )
        .await
        .map_err(|source| BootstrapError::RemoteFetchUnavailable {
            reason: source.to_string(),
        })?;
    if res.exit_code != 0 {
        return Err(BootstrapError::RemoteFetchUnavailable {
            reason: tail(&res.stdout, 400),
        });
    }
    let loc = locate(conn, target, uploaded, &opts.min_version, flags, cancel).await;
    if loc.path.is_empty() {
        return Err(BootstrapError::BinaryNotRunnable {
            reason: String::new(),
        });
    }
    Ok((loc.path, loc.version))
}

/// Fetches the release here and pushes it over the file layer — the route for a
/// machine that cannot reach the release itself.
// Go: bootstrap/install.go:118 installViaDownload.
#[allow(clippy::too_many_arguments)]
async fn install_via_download(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    opts: &Options,
    goos: &str,
    goarch: &str,
    uploaded: &str,
    flags: &[&str],
    cancel: &Cancel,
) -> BootstrapResult<(String, String)> {
    let binary = fetch_here(opts, goos, goarch, cancel).await?;
    install_binary_bytes(conn, target, fs, &binary, opts, uploaded, flags, cancel).await
}

/// The release bytes, fetched by this machine.
// Go: bootstrap/install.go:126-133.
async fn fetch_here(
    opts: &Options,
    goos: &str,
    goarch: &str,
    cancel: &Cancel,
) -> BootstrapResult<Vec<u8>> {
    let Some(release) = &opts.release else {
        // Not an obstacle about the machine: this is the caller wiring no
        // fetcher, which never happens in a shipped build.
        return Err(BootstrapError::NoFetcher);
    };
    release
        .supports(&opts.product_version, goos, goarch)
        .map_err(no_release)?;
    release
        .fetch_binary(cancel, &opts.product_version, goos, goarch)
        .await
        .map_err(|source| {
            BootstrapError::Transport(crate::error::ExecError::Transport {
                op: format!("fetch official {goos}/{goarch} CLI"),
                message: source.to_string(),
            })
        })
}

/// Uploads the running binary when the remote platform matches the local one. A
/// differing platform is served by the verified release download instead.
// Go: bootstrap/install.go:258 installViaUpload.
#[allow(clippy::too_many_arguments)]
async fn install_via_upload(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    opts: &Options,
    goos: &str,
    goarch: &str,
    uploaded: &str,
    flags: &[&str],
    cancel: &Cancel,
) -> BootstrapResult<(String, String)> {
    upload_closed(opts, goos, goarch)?;
    let data = std::fs::read(&opts.local_binary).map_err(|source| {
        BootstrapError::Transport(crate::error::ExecError::Transport {
            op: "read local binary".to_string(),
            message: source.to_string(),
        })
    })?;
    install_binary_bytes(conn, target, fs, &data, opts, uploaded, flags, cancel).await
}

/// Why the local binary cannot be pushed there, or the route is open. Kept apart
/// from the install itself so a probe can answer without reading a file.
// Go: bootstrap/probe.go:152 routeClosed's upload arm.
pub fn upload_closed(opts: &Options, goos: &str, goarch: &str) -> Result<(), BootstrapError> {
    if opts.local_binary.is_empty() {
        return Err(BootstrapError::PlatformMismatch {
            reason: "no local Reasonix CLI to upload".to_string(),
        });
    }
    if opts.local_goos != goos || opts.local_goarch != goarch {
        return Err(BootstrapError::PlatformMismatch {
            reason: format!(
                "local is {}/{}, remote is {}/{}",
                opts.local_goos, opts.local_goarch, goos, goarch
            ),
        });
    }
    Ok(())
}

fn no_release(unsupported: ReleaseUnsupported) -> BootstrapError {
    BootstrapError::NoReleaseForBuild {
        reason: unsupported.to_string(),
    }
}

/// Writes one binary blob where the probe looks, then asks whether it runs.
// Go: bootstrap/install.go:273 installBinaryBytes.
#[allow(clippy::too_many_arguments)]
async fn install_binary_bytes(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    data: &[u8],
    opts: &Options,
    uploaded: &str,
    flags: &[&str],
    cancel: &Cancel,
) -> BootstrapResult<(String, String)> {
    if data.is_empty() {
        return Err(BootstrapError::BinaryNotRunnable {
            reason: "the download was empty".to_string(),
        });
    }
    let dir = dir_of(uploaded);
    fs.mkdir_all(&dir, cancel)
        .await
        .map_err(BootstrapError::Transport)?;
    fs.write_file_atomic(uploaded, data, FileMode::from_bits(0o755), cancel)
        .await
        .map_err(|source| {
            BootstrapError::Transport(crate::error::ExecError::Transport {
                op: "upload binary".to_string(),
                message: source.to_string(),
            })
        })?;
    let loc = locate(conn, target, uploaded, &opts.min_version, flags, cancel).await;
    if loc.path.is_empty() {
        return Err(BootstrapError::BinaryNotRunnable {
            reason: String::new(),
        });
    }
    Ok((loc.path, loc.version))
}

/// Installs through Node, then probes explicitly: npm may write somewhere the
/// login PATH does not look.
// Go: bootstrap/install.go:231 installViaNPM.
async fn install_via_npm(
    conn: &dyn Conn,
    env: &LoginEnv,
    target: &dyn RemoteOs,
    opts: &Options,
    flags: &[&str],
    cancel: &Cancel,
) -> BootstrapResult<(String, String)> {
    let res = conn.exec("npm i -g reasonix 2>&1", cancel).await;
    match res {
        Ok(res) if res.exit_code == 0 => {}
        Ok(res) => return Err(npm_unavailable(env, tail(&res.stdout, 400))),
        Err(source) => return Err(npm_unavailable(env, source.to_string())),
    }
    let found = probe_binaries(conn, target, "", flags, cancel).await;
    for candidate in &found {
        if candidate.usable(&opts.min_version, flags) {
            return Ok((candidate.path.clone(), candidate.version.clone()));
        }
    }
    // It installed and this caller still cannot drive what it left. A PATH to fix
    // and a line publishing too old are different next moves, so the answer comes
    // from the version that was read rather than one assumed of npm.
    let stale = outdated(&found, &opts.min_version);
    if !stale.is_empty() {
        return Err(KernelTooOld::Bare {
            found: stale,
            need: opts.min_version.clone(),
        }
        .into());
    }
    Err(BootstrapError::NpmOutsidePath)
}

fn npm_unavailable(env: &LoginEnv, reason: String) -> BootstrapError {
    NpmUnavailable {
        searched: env.path.clone(),
        outcome: env.outcome,
        reason,
    }
    .into()
}

/// The first reasonix on the remote this caller can drive. A binary present but
/// below the floor is not one of them: it would launch, answer, then refuse the
/// only calls the caller had for it.
// Go: bootstrap/install.go:161 locate.
pub async fn locate(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    uploaded: &str,
    min_version: &str,
    flags: &[&str],
    cancel: &Cancel,
) -> Candidate {
    for candidate in probe_binaries(conn, target, uploaded, flags, cancel).await {
        if candidate.usable(min_version, flags) {
            return candidate;
        }
    }
    Candidate::default()
}

/// Runs the probe, which changes nothing. A connection that cannot answer holds no
/// candidates rather than failing the connect.
// Go: bootstrap/install.go:170 probeBinaries.
pub async fn probe_binaries(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    uploaded: &str,
    flags: &[&str],
    cancel: &Cancel,
) -> Vec<Candidate> {
    conn.exec(&target.locate(uploaded, flags), cancel)
        .await
        .map(|res| parse_candidates(&String::from_utf8_lossy(&res.stdout)))
        .unwrap_or_default()
}

/// Reads the probe's records. `bin` opens one and the lines after it fill it, so a
/// machine with several installs comes back as several candidates in the order the
/// probe looked.
// Go: bootstrap/install.go:181 parseCandidates.
pub fn parse_candidates(out: &str) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = Vec::new();
    for line in out.split('\n') {
        let Some((key, value)) = line.trim().split_once(' ') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if key == "bin" {
            found.push(Candidate {
                path: value.to_string(),
                ..Default::default()
            });
            continue;
        }
        let Some(last) = found.last_mut() else {
            continue;
        };
        match key {
            "ver" => last.version = parse_version(value).unwrap_or_default(),
            "flag" => {
                if let Some((name, state)) = value.split_once(' ') {
                    last.flags.insert(name.to_string(), state.trim() == "yes");
                }
            }
            _ => {}
        }
    }
    found
}

/// The newest version found and turned down for its age. That is what separates
/// "this machine has none" from "this machine has one from another line".
// Go: bootstrap/install.go:218 outdated.
pub fn outdated(found: &[Candidate], min_version: &str) -> String {
    let mut newest = String::new();
    for candidate in found {
        if candidate.version.is_empty() || meets_min_version(&candidate.version, min_version) {
            continue;
        }
        if newest.is_empty() || compare_versions(&candidate.version, &newest).is_gt() {
            newest = candidate.version.clone();
        }
    }
    newest
}

/// The last path separator's left side, or the whole string.
// Go: bootstrap/install.go:289 dirOf.
pub fn dir_of(p: &str) -> String {
    match p.rfind('/') {
        Some(index) => p[..index].to_string(),
        None => ".".to_string(),
    }
}

/// The tail of a remote answer, for a log. It is display text, never a classifier.
// Go: bootstrap/install.go:296 tail.
pub fn tail(bytes: &[u8], n: usize) -> String {
    let text = String::from_utf8_lossy(bytes).trim().to_string();
    if text.len() > n {
        format!("...{}", &text[text.len() - n..])
    } else {
        text
    }
}
