//! PATHS-017 at the run entry's own boundary: the hub `reasonix run` opens binds
//! a legacy rescue producer, so the bare `/migrate` arm runs a real rescue
//! through that hub's controller, announces each half, and answers a pinned home
//! with the decline rather than the no-data line. Nothing here assigns the seam
//! by hand — the hub is the one `run_cmd` builds, and the roots are the binding
//! that hub was opened with.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use reasonix_cli::run_cmd::{self, RunPaths};
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_session::hub::HubPaths;
use reasonix_session::model::RuntimeId;
use reasonix_session::seams::RescueSummary;
use tempfile::TempDir;

/// The roots one run resolves, all inside one disposable tree. `pinned_home`
/// stands for `REASONIX_RS_HOME` being set, which is how a production process
/// reaches the decline.
struct Scratch {
    _dir: TempDir,
    paths: RunPaths,
    home: PathBuf,
    state: PathBuf,
}

impl Scratch {
    fn new(pinned_home: bool) -> Self {
        let dir = tempfile::tempdir().expect("scratch");
        let home = dir.path().join("home");
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        let ws = dir.path().join("ws");
        for path in [&home, &config, &state, &ws] {
            std::fs::create_dir_all(path).expect("root");
        }
        let legacy = home.join(".reasonix");
        std::fs::create_dir_all(legacy.join("memory")).expect("legacy memory");
        std::fs::create_dir_all(legacy.join("sessions")).expect("legacy sessions");
        std::fs::write(legacy.join("REASONIX.md"), b"legacy notes").expect("legacy note");
        std::fs::write(legacy.join("memory/global.md"), b"legacy global").expect("global");
        std::fs::write(
            legacy.join("sessions/legacy-chat.jsonl"),
            b"{\"role\":\"assistant\",\"content\":\"kept from v0.x\"}\n",
        )
        .expect("legacy transcript");

        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert("USERPROFILE".to_owned(), path_text(&home).into_owned());
            vars.insert("APPDATA".to_owned(), path_text(&config).into_owned());
            vars.insert(
                "LOCALAPPDATA".to_owned(),
                path_text(&config.join("cache")).into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), path_text(&home).into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                path_text(&config).into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                path_text(&config.join("cache")).into_owned(),
            );
        }
        // The state root is pinned so every byte the rescue moves stays here;
        // a state pin alone never declines the bare rescue.
        vars.insert(
            "REASONIX_RS_STATE_HOME".to_owned(),
            path_text(&state).into_owned(),
        );
        if pinned_home {
            vars.insert("REASONIX_RS_HOME".to_owned(), path_text(&home).into_owned());
        }
        let binding = RootEnv {
            env: DirEnv::with_vars(vars, home.clone()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        };
        Self {
            paths: RunPaths {
                cwd: ws,
                root_env: binding,
                hub_paths: HubPaths {
                    state_root: state.clone(),
                },
            },
            home,
            state,
            _dir: dir,
        }
    }

    fn legacy(&self) -> PathBuf {
        self.home.join(".reasonix")
    }
}

fn path_text(path: &Path) -> std::borrow::Cow<'_, str> {
    path.to_string_lossy()
}

/// The hub the run opens, for a workspace whose provider was never configured:
/// the arm under test is the hub's seam, not a turn.
fn bound_hub(scratch: &Scratch) -> std::sync::Arc<reasonix_session::hub::Hub> {
    let argv: Vec<String> = Vec::new();
    let options = run_cmd::options_from_args(&argv).expect("no flags is a valid run");
    let root = path_text(&scratch.paths.cwd).into_owned();
    let mut stderr = Vec::new();
    let spec = run_cmd::boot_spec(&options, &scratch.paths.root_env, &root, &mut stderr);
    let hub = run_cmd::open_hub(spec, &options, &scratch.paths);
    hub.open_runtime(reasonix_session::model::OpenRuntimeRequest {
        root,
        ..Default::default()
    })
    .expect("the runtime opens");
    hub
}

fn rescue(hub: &reasonix_session::hub::Hub) -> (RescueSummary, Vec<String>) {
    let ctrl = hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("the opened runtime has a controller");
    let mut lines: Vec<String> = Vec::new();
    let summary = ctrl
        .run_legacy_rescue(&mut |line| lines.push(line.to_owned()))
        .expect("the run hub binds a rescue producer");
    (summary, lines)
}

#[test]
fn the_run_hub_binds_a_rescue_producer_that_scans_every_half_once() {
    let scratch = Scratch::new(false);
    let hub = bound_hub(&scratch);
    let (summary, lines) = rescue(&hub);

    assert_eq!(
        (
            summary.config_migrated,
            summary.memory_imported,
            summary.sessions_imported,
            summary.warnings,
        ),
        (false, 2, 1, 0),
        "the installed producer moved the tree it was given: {summary:?}"
    );
    assert_eq!(
        lines,
        [
            "migration rescue: checking legacy config and credentials",
            "migration rescue: scanning legacy memory",
            "migration rescue: scanning legacy sessions",
        ],
        "one notice per half, in the order the producer scanned them"
    );
    assert_eq!(
        summary.summary(),
        "migration rescue complete: imported 2 memory file(s) and 1 past session(s)"
    );
    let state = &scratch.state;
    assert_eq!(
        std::fs::read(state.join("REASONIX.md")).expect("landed note"),
        b"legacy notes"
    );
    assert!(
        state.join("sessions/legacy-chat.jsonl").exists(),
        "the transcript reached the store this hub reads"
    );

    // A second arm runs the producer again, and finds nothing left to move.
    let (again, second_lines) = rescue(&hub);
    assert_eq!(second_lines.len(), 3, "the halves are announced again");
    assert_eq!(
        (
            again.memory_imported,
            again.sessions_imported,
            again.warnings
        ),
        (0, 0, 0),
        "nothing is moved twice: {again:?}"
    );
}

#[test]
fn a_pinned_home_answers_the_decline_and_reads_nothing() {
    let scratch = Scratch::new(true);
    let hub = bound_hub(&scratch);
    let (summary, lines) = rescue(&hub);

    assert_eq!(
        summary.summary(),
        "migration rescue: REASONIX_RS_HOME is set; implicit legacy migration is skipped"
    );
    assert_ne!(
        summary.summary(),
        RescueSummary::default().summary(),
        "a rescue that never read a root cannot answer as one that found nothing"
    );
    assert!(
        lines.is_empty(),
        "the decline announces no half it never scanned: {lines:?}"
    );
    assert_eq!(
        (
            summary.memory_imported,
            summary.sessions_imported,
            summary.warnings
        ),
        (0, 0, 0)
    );
    assert!(
        !scratch.state.join("REASONIX.md").exists(),
        "and nothing is written to the root it declined to read"
    );
    assert!(
        scratch.legacy().join("REASONIX.md").exists(),
        "a rescue that declined leaves the legacy tree alone"
    );
}
