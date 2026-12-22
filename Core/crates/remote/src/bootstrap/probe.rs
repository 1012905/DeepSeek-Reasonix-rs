//! Answers what one machine can and cannot do, in a single session, and changes
//! nothing over there. A cold connect walks the install routes one at a time and
//! stops at the first failure, so each failed attempt teaches the reader exactly
//! one missing piece; this reports all of them at once, for a connect that has not
//! been tried.

use super::error::{BootstrapError, BootstrapResult, NpmUnavailable};
use super::install::{AUTO_ROUTES, Route, outdated, probe_binaries, upload_closed};
use super::loginenv::{self, LoginEnv};
use super::shell::launch_flags;
use super::state::uploaded_bin_path;
use super::{Conn, Install, Mode, Options, files_mode};
use crate::exec::Cancel;

/// Routes the auto strategy takes that no strategy names — nobody can ask for
/// either alone. `remote_fetch` has the machine download its own release;
/// `download` fetches it here and pushes it over the file layer.
// Go: bootstrap/probe.go:16-19.
pub const ROUTE_REMOTE_FETCH: &str = "remote_fetch";
pub const ROUTE_DOWNLOAD: &str = "download";

/// What one machine was found to offer. Every field is what a connect would act on,
/// read in the order a connect reads it.
// Go: bootstrap/probe.go:25 Report.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    pub os: String,
    pub arch: String,
    /// Home as that machine spells it: the file layer's `/C:/Users/...` is not a
    /// path anybody there would type.
    pub home: String,
    /// How that machine's files are reached, or why the connection does not say.
    pub files: Option<Mode>,
    /// A reasonix already there that this caller could drive.
    pub kernel: String,
    pub version: String,
    /// One that is there and below the floor — having an old one is a different
    /// next move from having none.
    pub outdated: String,
    /// npm's own version over there; empty means it would not run.
    pub npm: String,
    /// What that machine would fetch its own release with — curl, wget, or
    /// PowerShell's own. Empty closes the route auto takes first.
    pub downloader: String,
    pub routes: Vec<RouteState>,
    env: LoginEnv,
}

impl Report {
    /// Whether a connect would find or install a kernel. It promises a route
    /// exists, never that it will land: npm can still refuse to write, and only
    /// trying finds that out.
    // Go: bootstrap/probe.go:60 Ready.
    pub fn ready(&self) -> bool {
        !self.kernel.is_empty() || self.routes.iter().any(RouteState::ok)
    }
}

/// One way a kernel could reach that machine, and what stands in the way. The error
/// carries this layer's own identities, so a probe and a failed connect name the
/// same obstacle the same way.
// Go: bootstrap/probe.go:49 Route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteState {
    pub name: &'static str,
    pub error: Option<BootstrapError>,
}

impl RouteState {
    /// Whether this route could be taken.
    pub fn ok(&self) -> bool {
        self.error.is_none()
    }
}

/// Reads everything a first connect depends on, and changes nothing over there.
// Go: bootstrap/probe.go:74 Probe.
pub async fn probe(conn: &dyn Conn, opts: &Options) -> BootstrapResult<Report> {
    let cancel = Cancel::new();
    let fs = conn
        .files(&cancel)
        .await
        .map_err(BootstrapError::Transport)?;
    let (target, goos, goarch, home) = super::remote_for(conn, &*fs, &cancel).await?;
    let env = loginenv::capture(conn, &*target, &cancel).await;
    let wrapped = loginenv::wrap(conn, &env);
    let runner = wrapped.as_conn();
    let mut rep = Report {
        os: goos.clone(),
        arch: goarch.clone(),
        home: target.native_path(&home),
        files: files_mode(&*fs),
        env,
        ..Default::default()
    };
    // The whole set, not the subset this call carries: a probe answers for a
    // connect, and every connect that opens a pane publishes a broker. Calling a
    // kernel usable that the connect then refuses is what this prevents.
    let flags = launch_flags(true);
    let found = probe_binaries(
        runner,
        &*target,
        &uploaded_bin_path(&home, target.executable()),
        &flags,
        &cancel,
    )
    .await;
    for candidate in &found {
        if candidate.usable(&opts.min_version, &flags) {
            rep.kernel = candidate.path.clone();
            rep.version = candidate.version.clone();
            break;
        }
    }
    rep.outdated = outdated(&found, &opts.min_version);
    if let Ok(res) = runner.exec(&target.npm_version(), &cancel).await
        && res.exit_code == 0
    {
        rep.npm = String::from_utf8_lossy(&res.stdout).trim().to_string();
    }
    if let Ok(res) = runner.exec(&target.downloader(), &cancel).await
        && res.exit_code == 0
    {
        rep.downloader = String::from_utf8_lossy(&res.stdout).trim().to_string();
    }
    rep.routes = routes_for(&rep, opts, &goos, &goarch);
    Ok(rep)
}

/// Mirrors what [`super::install::ensure_binary`] would try, in the order it would
/// try them. The two have to agree: a probe reporting a route the installer never
/// takes is worse than no probe at all.
// Go: bootstrap/probe.go:112 routesFor.
pub fn routes_for(rep: &Report, opts: &Options, goos: &str, goarch: &str) -> Vec<RouteState> {
    if opts.install == Install::Never {
        return vec![RouteState {
            name: Install::Never.as_str(),
            error: Some(BootstrapError::InstallDisabled),
        }];
    }
    let routes: Vec<Route> = match opts.install {
        Install::Auto => AUTO_ROUTES.to_vec(),
        other => vec![match other {
            Install::Npm => Route::Npm,
            Install::Upload => Route::Upload,
            _ => Route::RemoteFetch,
        }],
    };
    routes
        .into_iter()
        .map(|route| RouteState {
            name: route.as_str(),
            error: route_closed(route, rep, opts, goos, goarch),
        })
        .collect()
}

/// Names what stands in one route's way, or `None` when nothing visibly does. It
/// answers for exactly the routes `run_route` takes, so the two cannot drift into a
/// probe promising something the installer never tries.
// Go: bootstrap/probe.go:134 routeClosed.
pub fn route_closed(
    route: Route,
    rep: &Report,
    opts: &Options,
    goos: &str,
    goarch: &str,
) -> Option<BootstrapError> {
    match route {
        Route::RemoteFetch => {
            if opts.release.is_none() {
                return Some(BootstrapError::RemoteFetchUnavailable {
                    reason: "this build cannot name a release".to_string(),
                });
            }
            if let Err(closed) = release_supported(opts, goos, goarch) {
                return Some(closed);
            }
            if rep.downloader.is_empty() {
                return Some(BootstrapError::RemoteFetchUnavailable {
                    reason: "neither curl nor wget is installed".to_string(),
                });
            }
            None
        }
        Route::Npm => {
            if rep.npm.is_empty() {
                return Some(
                    NpmUnavailable {
                        searched: rep.env.path.clone(),
                        outcome: rep.env.outcome,
                        reason: String::new(),
                    }
                    .into(),
                );
            }
            None
        }
        Route::Upload => upload_closed(opts, goos, goarch).err(),
        Route::Download => {
            if opts.release.is_none() {
                // No identity of its own: this is the caller wiring no fetcher,
                // not anything about the machine, and it never happens in a
                // shipped build.
                return Some(BootstrapError::NoFetcher);
            }
            release_supported(opts, goos, goarch).err()
        }
    }
}

fn release_supported(opts: &Options, goos: &str, goarch: &str) -> BootstrapResult<()> {
    match &opts.release {
        Some(release) => release
            .supports(&opts.product_version, goos, goarch)
            .map_err(|unsupported| BootstrapError::NoReleaseForBuild {
                reason: unsupported.to_string(),
            }),
        None => Err(BootstrapError::NoFetcher),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::{BootstrapKind, EnvOutcome, MIN_PANE_VERSION};

    #[test]
    fn a_route_a_probe_reports_is_a_route_the_installer_walks() {
        // Go: probe.go:112 — the two lists cannot drift, so both are read from one place.
        let opts = Options {
            install: Install::Auto,
            ..Default::default()
        };
        let rep = Report::default();
        let routes = routes_for(&rep, &opts, "linux", "amd64");
        assert_eq!(
            routes.iter().map(|r| r.name).collect::<Vec<_>>(),
            vec![ROUTE_REMOTE_FETCH, "upload", ROUTE_DOWNLOAD, "npm"]
        );
        assert!(!rep.ready(), "nothing here is open");

        let never = Options {
            install: Install::Never,
            ..Default::default()
        };
        let routes = routes_for(&rep, &never, "linux", "amd64");
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].name, Install::Never.as_str());
        assert_eq!(
            routes[0].error.as_ref().map(|e| e.kind()),
            Some(BootstrapKind::InstallDisabled)
        );

        let one = Options {
            install: Install::Npm,
            ..Default::default()
        };
        assert_eq!(routes_for(&rep, &one, "linux", "amd64").len(), 1);
    }

    #[test]
    fn each_route_names_the_one_obstacle_that_closes_it() {
        let opts = Options {
            min_version: MIN_PANE_VERSION.to_string(),
            ..Default::default()
        };
        let rep = Report {
            downloader: String::new(),
            npm: "10.9.0".to_string(),
            ..Default::default()
        };
        assert_eq!(
            route_closed(Route::RemoteFetch, &rep, &opts, "linux", "amd64").map(|e| e.kind()),
            Some(BootstrapKind::RemoteFetchUnavailable)
        );
        assert_eq!(
            route_closed(Route::Download, &rep, &opts, "linux", "amd64").map(|e| e.kind()),
            Some(BootstrapKind::NoFetcher)
        );
        assert_eq!(
            route_closed(Route::Upload, &rep, &opts, "linux", "amd64").map(|e| e.kind()),
            Some(BootstrapKind::PlatformMismatch)
        );
        assert_eq!(
            route_closed(Route::Npm, &rep, &opts, "linux", "amd64"),
            None
        );

        // A closed npm route carries the PATH that was searched, which is the whole
        // reason the report holds the capture: the next move is to fix a PATH.
        let no_node = Report {
            npm: String::new(),
            env: LoginEnv {
                outcome: EnvOutcome::Captured,
                path: vec!["/home/dev/.nvm/versions/node/v22/bin".to_string()],
            },
            ..Default::default()
        };
        let closed = route_closed(Route::Npm, &no_node, &opts, "linux", "amd64");
        let Some(BootstrapError::NpmUnavailable(reason)) = closed else {
            panic!("npm was not there, so that is the obstacle: {closed:?}");
        };
        assert_eq!(reason.outcome, EnvOutcome::Captured);
        assert_eq!(reason.searched, no_node.env.path);

        // A same-platform upload is open, and `ready` follows the routes rather than
        // the kernel: a machine with no kernel and one open route is worth connecting.
        let local = Options {
            local_binary: "/usr/local/bin/reasonix".to_string(),
            local_goos: "linux".to_string(),
            local_goarch: "amd64".to_string(),
            min_version: MIN_PANE_VERSION.to_string(),
            ..Default::default()
        };
        assert_eq!(
            route_closed(Route::Upload, &rep, &local, "linux", "amd64"),
            None
        );
        let open = Report {
            routes: vec![RouteState {
                name: "upload",
                error: None,
            }],
            ..Default::default()
        };
        assert!(open.ready());
        let stuck = Report {
            routes: vec![RouteState {
                name: "upload",
                error: Some(BootstrapError::NoFetcher),
            }],
            ..Default::default()
        };
        assert!(!stuck.ready());
        assert!(!stuck.routes[0].ok());
        let kernel = Report {
            kernel: "/usr/bin/reasonix".to_string(),
            ..Default::default()
        };
        assert!(kernel.ready(), "a kernel already there needs no route");
    }
}
