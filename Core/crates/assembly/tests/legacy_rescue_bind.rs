//! PATHS-017 at its final boundary: the desktop host's launch binds a legacy
//! migration runner instead of leaving the hub slot `None`, and the bound runner
//! answers counts a rescue summary is built from. Nothing here assigns the seam
//! by hand — both tests read it off the real `prepare`, and the files they assert
//! on are where the real session store and the real memory roots put them.
//!
//! The rescue reads the process roots, so the fixture redirects the whole root
//! chain into one disposable tree and lifts the pins that would decline it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reasonix_serve::boot::reasonix_config::RootEnv;
use reasonix_serve::boot::reasonix_config::rescue::legacy_memory_dest;
use reasonix_session::seams::LegacyMigrationRunner;

/// The root chain is process-wide, so one launch at a time: a parallel test
/// would point this boot at the other's tree.
static ROOT_CHAIN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// An environment variable this launch had to change, and what it held before.
struct Scratch {
    dir: tempfile::TempDir,
    saved: Vec<(&'static str, Option<OsString>)>,
}

/// The pins that make a rescue decline, and the OS roots it resolves through.
const PINS: [&str; 3] = [
    "REASONIX_RS_HOME",
    "REASONIX_RS_STATE_HOME",
    "REASONIX_RS_CACHE_HOME",
];
const OS_ROOTS: [&str; 6] = [
    "USERPROFILE",
    "HOME",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
];

impl Scratch {
    /// A tree whose home, config and cache roots all sit inside it, with no
    /// Reasonix pin left standing.
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("scratch");
        let home = dir.path().join("home");
        let config = dir.path().join("config");
        let cache = dir.path().join("cache");
        for path in [&home, &config, &cache] {
            std::fs::create_dir_all(path).expect("root");
        }
        let mut saved = Vec::new();
        let mut remember = |key: &'static str| {
            saved.push((key, std::env::var_os(key)));
        };
        for key in PINS.iter().chain(OS_ROOTS.iter()) {
            remember(key);
        }
        for key in PINS.iter() {
            unsafe { std::env::remove_var(key) };
        }
        for key in OS_ROOTS.iter() {
            let value = match *key {
                "USERPROFILE" | "HOME" => home.clone(),
                "APPDATA" | "XDG_CONFIG_HOME" => config.clone(),
                _ => cache.clone(),
            };
            unsafe { std::env::set_var(key, path_text(&value)) };
        }
        std::fs::create_dir_all(home.join(".reasonix").join("memory")).expect("legacy memory");
        std::fs::create_dir_all(home.join(".reasonix").join("sessions")).expect("legacy sessions");
        std::fs::write(home.join(".reasonix").join("REASONIX.md"), b"legacy notes")
            .expect("legacy notes");
        std::fs::write(
            home.join(".reasonix").join("memory/global.md"),
            b"legacy global",
        )
        .expect("legacy global");
        Self { dir, saved }
    }

    fn cwd(&self) -> PathBuf {
        let cwd = self.dir.path().join("cwd");
        std::fs::create_dir_all(&cwd).expect("cwd");
        cwd
    }

    /// The state root this process now resolves: where the rescue lands.
    fn state(&self) -> PathBuf {
        legacy_memory_dest(&RootEnv::process())
    }

    fn legacy(&self) -> PathBuf {
        self.dir.path().join("home").join(".reasonix")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        while let Some((key, value)) = self.saved.pop() {
            match value {
                Some(value) => unsafe { std::env::set_var(key, value) },
                None => unsafe { std::env::remove_var(key) },
            }
        }
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A v0.x transcript, in the flat message shape the home pass reads.
fn seed_legacy_session(home: &Path) {
    let record = r#"{"role":"assistant","content":"kept from v0.x"}"#;
    std::fs::write(
        home.join("sessions/legacy-chat.jsonl"),
        format!("{record}\n"),
    )
    .expect("legacy transcript");
}

/// The real composition root, handed nothing but the workspace directory.
async fn launch(cwd: &Path) -> reasonix_assembly::host::HostBoot {
    reasonix_assembly::host::prepare(reasonix_assembly::host::HostBootOptions {
        page: None,
        token: String::new(),
        token_mode: false,
        listen_addr: None,
        app_exe: PathBuf::new(),
        on_phase: Arc::new(|_phase| {}),
        on_log: Arc::new(|_line| {}),
        cwd: cwd.to_path_buf(),
        supervised: false,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        install: None,
        studio_crash_dir: None,
        grants: reasonix_assembly::host::HostGrants::NONE,
    })
    .await
    .expect("the host boots")
}

#[tokio::test]
async fn the_launch_runs_one_migration_runner_and_the_read_reports_it() {
    let _chain = ROOT_CHAIN.lock().await;
    let scratch = Scratch::new();
    seed_legacy_session(&scratch.legacy());
    let boot = launch(&scratch.cwd()).await;
    assert!(
        boot.legacy_rescue.report().is_none(),
        "the launch binds a runner, it does not run one"
    );

    let sessions = boot
        .legacy_rescue
        .migrate_legacy_sessions()
        .expect("the bound runner answers");
    assert_eq!(sessions, 1, "the one v0.x transcript the store held");
    let report = boot
        .legacy_rescue
        .report()
        .expect("the run recorded its counts");
    assert_eq!(report.declined, None, "an unpinned profile is rescued");
    assert_eq!(report.sessions_imported, 1);
    assert_eq!(report.memory_imported, 2, "the note and the global memory");
    assert_eq!(report.warnings(), 0, "{report:?}");

    let state = scratch.state();
    assert_eq!(
        std::fs::read(state.join("REASONIX.md")).expect("landed note"),
        b"legacy notes"
    );
    assert!(
        state.join("sessions/legacy-chat.jsonl").exists(),
        "the transcript reached the store the launch reads"
    );
}

#[tokio::test]
async fn the_bound_runner_reports_the_counts_the_summary_renders_from() {
    let _chain = ROOT_CHAIN.lock().await;
    let scratch = Scratch::new();
    let boot = launch(&scratch.cwd()).await;
    boot.legacy_rescue
        .migrate_legacy_sessions()
        .expect("the first rescue runs");
    let first = boot.legacy_rescue.report().expect("the first run answered");
    assert_eq!(
        (
            first.config_migrated,
            first.memory_imported,
            first.sessions_imported,
            first.warnings()
        ),
        (false, 2, 0, 0),
        "the boot lane moves memory and leaves the config import to its entry"
    );

    let again = boot
        .legacy_rescue
        .migrate_legacy_sessions()
        .expect("the second rescue runs");
    let second = boot
        .legacy_rescue
        .report()
        .expect("the second run answered");
    assert_eq!(again, 0, "nothing is moved twice");
    assert_eq!(
        (
            second.memory_imported,
            second.sessions_imported,
            second.warnings()
        ),
        (0, 0, 0),
        "the read is the last run, not the first one"
    );
}

/// A v1-era config in the install directory: the half the boot entry leaves to
/// the CLI, and the one only the bare rescue's producer runs.
fn seed_legacy_config(home: &Path) {
    std::fs::write(
        home.join("reasonix.toml"),
        "default_model = \"gw/gpt-5\"\nlanguage = \"zh\"\n",
    )
    .expect("legacy config");
}

/// With a v1-era config present, the config import's support-data half lands the
/// legacy `sessions` tree before the store pass reads it, so the session count
/// stays zero while the summary still names the config import.
#[tokio::test]
async fn the_bare_rescue_reports_the_config_import_the_boot_entry_never_runs() {
    let _chain = ROOT_CHAIN.lock().await;
    let scratch = Scratch::new();
    seed_legacy_session(&scratch.legacy());
    seed_legacy_config(&scratch.legacy());
    let boot = launch(&scratch.cwd()).await;

    let mut lines: Vec<String> = Vec::new();
    let summary = boot
        .legacy_rescue
        .run_legacy_rescue(&mut |line| lines.push(line.to_owned()));
    assert_eq!(
        (
            summary.config_migrated,
            summary.memory_imported,
            summary.sessions_imported,
            summary.warnings,
        ),
        (true, 2, 0, 0),
        "config, memory, then sessions: {summary:?}"
    );
    assert_eq!(
        lines,
        [
            "migration rescue: checking legacy config and credentials",
            "migration rescue: scanning legacy memory",
            "migration rescue: scanning legacy sessions",
        ],
        "each half is announced before the summary, in scan order"
    );
    assert_eq!(
        summary.summary(),
        "migration rescue complete: imported config/credentials and 2 memory file(s)"
    );

    let state = scratch.state();
    assert!(
        state.join("sessions/legacy-chat.jsonl").exists(),
        "the transcript reached the store"
    );
    assert_eq!(
        std::fs::read(state.join("REASONIX.md")).expect("landed note"),
        b"legacy notes"
    );
    let report = boot
        .legacy_rescue
        .report()
        .expect("the bare rescue records its counts for the read");
    assert_eq!(report.declined, None);
    assert_eq!(report.warnings(), 0, "{report:?}");
    assert!(
        boot.legacy_rescue
            .run_legacy_rescue(&mut |_| {})
            .summary()
            .starts_with("migration rescue complete: no legacy data"),
        "the second bare rescue moves nothing it already moved"
    );
}

/// A v0.x-only install has no config to bring, so the bare rescue reports the
/// memory and session halves alone.
#[tokio::test]
async fn the_bare_rescue_imports_a_v0_x_session_without_a_config_half() {
    let _chain = ROOT_CHAIN.lock().await;
    let scratch = Scratch::new();
    seed_legacy_session(&scratch.legacy());
    let boot = launch(&scratch.cwd()).await;

    let summary = boot.legacy_rescue.run_legacy_rescue(&mut |_| {});
    assert_eq!(
        (
            summary.config_migrated,
            summary.memory_imported,
            summary.sessions_imported,
            summary.warnings,
        ),
        (false, 2, 1, 0),
        "no legacy config to import: {summary:?}"
    );
    assert_eq!(
        summary.summary(),
        "migration rescue complete: imported 2 memory file(s) and 1 past session(s)"
    );
}
