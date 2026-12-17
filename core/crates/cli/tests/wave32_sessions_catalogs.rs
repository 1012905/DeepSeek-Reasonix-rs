//! `sessions` maintenance verbs, their fall-through to the session machine, and
//! `catalogs reindex`: CLI-035, CLI-036. The parse layer is exercised through
//! `dispatch`; the backend effects run through the same flags the route carries.

use std::path::{Path, PathBuf};

use reasonix_cli::text::{CATALOGS_REINDEX_USAGE, CATALOGS_UNKNOWN, SESSIONS_MAINTENANCE_USAGE};
use reasonix_cli::{BuildInfo, CliEnv, CliOutcome, Route};
use reasonix_config::{RootEnv, RootId};
use reasonix_contract::provider::{Message, Role};
use reasonix_state::sessionstore::Session;
use reasonix_state::sessionstore::branch::{BranchMeta, save_branch_meta};
use reasonix_state::sessionstore::eventlog::writer_id::digest_string;
use reasonix_state::sessionstore::session::digest_session_messages;
use reasonix_state::store::naming::session_meta;

fn info() -> BuildInfo {
    BuildInfo::from_build()
}

fn run(argv: &[&str]) -> CliOutcome {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe())
}

fn maintenance_flags(argv: &[&str]) -> (String, reasonix_cli::flags::ParsedFlags) {
    match run(argv).route {
        Route::SessionsMaintenance { verb, flags } => (verb, flags),
        other => panic!("{argv:?} did not route to maintenance: {other:?}"),
    }
}

fn scratch(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "reasonix-cli-sessions-catalogs-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("create scratch dir");
    base
}

fn binding(home: &Path) -> RootEnv {
    let mut binding = RootEnv::for_home(&home.to_string_lossy());
    binding.configured.push((RootId::State, home.join("state")));
    binding.configured.push((RootId::Cache, home.join("cache")));
    binding
}

fn user(content: &str) -> Message {
    Message {
        role: Role::USER,
        content: content.to_owned(),
        ..Message::default()
    }
}

fn seed_session(dir: &Path, name: &str) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create session dir");
    let path = dir.join(format!("{name}.jsonl"));
    let session = Session::new("sys");
    session.add(user("hello"));
    session.save(&path.to_string_lossy()).expect("save session");
    save_branch_meta(
        &path,
        BranchMeta {
            id: name.to_owned(),
            ..BranchMeta::default()
        },
    )
    .expect("save branch meta");
    path
}

fn seed_recovery_branch(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create session dir");
    let parent = dir.join("parent.jsonl");
    let live = Session::new("sys");
    live.add(user("first"));
    live.save(&parent.to_string_lossy()).expect("save parent");

    let branch = dir.join("branch-recovery.jsonl");
    let copy = Session::new("sys");
    copy.add(user("first"));
    copy.save(&branch.to_string_lossy()).expect("save branch");
    let digest = digest_session_messages(&copy.snapshot()).expect("digest");
    save_branch_meta(
        &branch,
        BranchMeta {
            id: "branch-recovery".to_owned(),
            parent_id: "parent".to_owned(),
            recovered: true,
            recovery_digest: digest_string(&digest),
            recovery_depth: 1,
            ..BranchMeta::default()
        },
    )
    .expect("save recovery meta");
    branch
}

/// The census holds a recovery branch for the grace Go gives it before any
/// reclaim may touch it, so a branch seeded this second is nobody's to collect.
/// The reclaim tests sit their fixture behind that hold. `save_branch_meta`
/// always stamps `updated_at` with the present, so the fixture rewrites the
/// sidecar field the scan actually reads rather than the file's mtime.
fn stamp_the_branch_behind_the_grace(branch: &Path) {
    let sidecar = session_meta(branch);
    let mut raw: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&sidecar).expect("read the sidecar"))
            .expect("the sidecar is a json object");
    raw["updated_at"] = serde_json::Value::String("2026-01-01T00:00:00Z".to_owned());
    std::fs::write(
        &sidecar,
        serde_json::to_vec(&raw).expect("encode the sidecar"),
    )
    .expect("write the aged sidecar");
}

/// The three maintenance verbs land on the sessions-maintenance route with an
/// empty parse outcome.
#[test]
fn sessions_maintenance_verbs_route_through() {
    for verb in ["reindex", "diagnose", "cleanup"] {
        let out = run(&["sessions", verb]);
        assert!(
            matches!(&out.route, Route::SessionsMaintenance { verb: v, .. } if v == verb),
            "{verb}: {out:?}"
        );
        assert_eq!(out.code, 0, "{verb}: {out:?}");
        assert!(
            out.stdout.is_empty() && out.stderr.is_empty(),
            "{verb}: {out:?}"
        );
    }
}

/// A maintenance verb with an unknown flag is a parse error, exit 2.
#[test]
fn sessions_maintenance_unknown_flag_exit_two() {
    let out = run(&["sessions", "reindex", "--bogus"]);
    assert_eq!(out.code, 2);
    assert_eq!(out.stderr, "error: unknown flag: --bogus\n");
}

/// A positional argument is a usage error, exit 2.
#[test]
fn sessions_maintenance_positional_usage_exit_two() {
    let out = run(&["sessions", "diagnose", "extra"]);
    assert_eq!(out.code, 2);
    assert_eq!(out.stderr, format!("{SESSIONS_MAINTENANCE_USAGE}\n"));
}

/// `--apply` belongs to cleanup only.
#[test]
fn sessions_maintenance_apply_is_cleanup_only() {
    let out = run(&["sessions", "reindex", "--apply"]);
    assert_eq!(out.code, 2);
    assert_eq!(out.stderr, "error: unknown flag: --apply\n");
}

/// Non-maintenance verbs fall through to the session machine interface.
#[test]
fn sessions_non_maintenance_falls_through_to_session_machine() {
    let out = run(&["sessions", "list", "--json"]);
    assert_eq!(out.code, 0);
    assert_eq!(
        out.stdout,
        "{\"schema_version\":1,\"command\":\"session.list\",\"sessions\":[]}"
    );
}

/// `sessions reindex` lists the sessions of the named directory and reports
/// the directory-mode status.
#[test]
fn sessions_reindex_reports_the_directory_census() {
    let home = scratch("reindex");
    let dir = home.join("store");
    seed_session(&dir, "20260101-000000-alpha");
    seed_session(&dir, "20260102-000000-beta");
    let (_, flags) = maintenance_flags(&[
        "sessions",
        "reindex",
        "--json",
        "--dir",
        &dir.to_string_lossy(),
    ]);
    let (stdout, stderr, code) =
        reasonix_cli::sessions_maintenance::execute_with("reindex", &flags, &binding(&home));
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["state"], "ready");
    assert_eq!(value["mode"], "directory");
    assert_eq!(value["revision"], 0);
    assert_eq!(value["indexed"], 2);
    assert_eq!(value["total"], 2);
    let _ = std::fs::remove_dir_all(&home);
}

/// Text reindex names the directory listing and the count.
#[test]
fn sessions_reindex_text_report_names_the_catalog() {
    let home = scratch("reindex-text");
    let dir = home.join("store");
    seed_session(&dir, "20260101-000000-alpha");
    let (_, flags) = maintenance_flags(&["sessions", "reindex", "--dir", &dir.to_string_lossy()]);
    let (stdout, _, code) =
        reasonix_cli::sessions_maintenance::execute_with("reindex", &flags, &binding(&home));
    assert_eq!(code, 0);
    assert_eq!(
        stdout,
        "session catalog: sessions are listed from their directories, \
         nothing to rebuild (1 sessions)\n"
    );
    let _ = std::fs::remove_dir_all(&home);
}

/// `diagnose` reports the reference keys and leaves every branch in place.
#[test]
fn sessions_diagnose_reports_keys_and_stays_dry() {
    let home = scratch("diagnose");
    let dir = home.join("store");
    let branch = seed_recovery_branch(&dir);
    stamp_the_branch_behind_the_grace(&branch);
    let (_, flags) = maintenance_flags(&[
        "sessions",
        "diagnose",
        "--json",
        "--dir",
        &dir.to_string_lossy(),
    ]);
    let (stdout, stderr, code) =
        reasonix_cli::sessions_maintenance::execute_with("diagnose", &flags, &binding(&home));
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    for key in [
        "directories",
        "sourceSessions",
        "indexedSessions",
        "unindexedSessions",
        "staleDirectories",
        "branches",
        "cleanupEligible",
        "movedToTrash",
        "busy",
        "errors",
        "dryRun",
    ] {
        assert!(value.get(key).is_some(), "missing {key}: {stdout}");
    }
    assert_eq!(value["directories"], 1);
    assert_eq!(value["sourceSessions"], 2);
    assert_eq!(value["branches"], 1);
    assert_eq!(value["cleanupEligible"], 1);
    assert_eq!(value["movedToTrash"], 0);
    assert_eq!(value["dryRun"], true);
    assert!(branch.exists(), "diagnose must not move the branch");
    let _ = std::fs::remove_dir_all(&home);
}

/// `cleanup` without `--apply` prints the dry-run hint and moves nothing.
#[test]
fn sessions_cleanup_without_apply_is_a_dry_run() {
    let home = scratch("cleanup-dry");
    let dir = home.join("store");
    let branch = seed_recovery_branch(&dir);
    stamp_the_branch_behind_the_grace(&branch);
    let (_, flags) = maintenance_flags(&["sessions", "cleanup", "--dir", &dir.to_string_lossy()]);
    let (stdout, _, code) =
        reasonix_cli::sessions_maintenance::execute_with("cleanup", &flags, &binding(&home));
    assert_eq!(code, 0);
    assert!(
        stdout.ends_with("dry run; pass --apply to move safe branches to recoverable trash\n"),
        "{stdout}"
    );
    assert!(branch.exists(), "a dry run must not move the branch");
    let _ = std::fs::remove_dir_all(&home);
}

/// `cleanup --apply` moves the covered recovery branch into recoverable trash.
#[test]
fn sessions_cleanup_apply_moves_the_safe_branch() {
    let home = scratch("cleanup-apply");
    let dir = home.join("store");
    let branch = seed_recovery_branch(&dir);
    stamp_the_branch_behind_the_grace(&branch);
    let (_, flags) = maintenance_flags(&[
        "sessions",
        "cleanup",
        "--apply",
        "--json",
        "--dir",
        &dir.to_string_lossy(),
    ]);
    let (stdout, stderr, code) =
        reasonix_cli::sessions_maintenance::execute_with("cleanup", &flags, &binding(&home));
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["dryRun"], false);
    assert_eq!(value["movedToTrash"], 1);
    assert!(!branch.exists(), "the covered branch moved to trash");
    assert!(dir.join(".trash").exists(), "trash keeps it recoverable");
    let _ = std::fs::remove_dir_all(&home);
}

/// The grace, held from the other side: a branch recovered moments ago is
/// covered by its parent and idle on every other count, and `--apply` still
/// leaves it alone. This is the seed's own state — nothing ages it.
#[test]
fn sessions_cleanup_holds_a_branch_younger_than_the_grace() {
    let home = scratch("cleanup-grace");
    let dir = home.join("store");
    let branch = seed_recovery_branch(&dir);
    let (_, flags) = maintenance_flags(&[
        "sessions",
        "cleanup",
        "--apply",
        "--json",
        "--dir",
        &dir.to_string_lossy(),
    ]);
    let (stdout, stderr, code) =
        reasonix_cli::sessions_maintenance::execute_with("cleanup", &flags, &binding(&home));
    assert_eq!(code, 0, "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json report");
    assert_eq!(value["branches"], 1);
    assert_eq!(value["cleanupEligible"], 0, "{stdout}");
    assert_eq!(value["movedToTrash"], 0, "{stdout}");
    assert!(branch.exists(), "the fresh branch outlives the run");
    let _ = std::fs::remove_dir_all(&home);
}

/// `catalogs reindex history|usage` routes to the catalog anchor.
#[test]
fn catalogs_reindex_known_catalogs_route_through() {
    for catalog in ["history", "usage"] {
        let out = run(&["catalogs", "reindex", catalog]);
        assert!(
            matches!(&out.route, Route::Catalogs { catalog: c, .. } if c == catalog),
            "{catalog}: {out:?}"
        );
        assert_eq!(out.code, 0, "{catalog}: {out:?}");
        assert!(
            out.stdout.is_empty() && out.stderr.is_empty(),
            "{catalog}: {out:?}"
        );
    }
}

/// An unregistered catalog (e.g. `tasks`) goes to the unknown-catalog
/// diagnostic, exit 2; the reference registers only history/usage.
#[test]
fn catalogs_unknown_catalog_exit_two() {
    let out = run(&["catalogs", "reindex", "tasks"]);
    assert_eq!(out.code, 2);
    assert_eq!(
        out.stderr,
        format!("{}\n", CATALOGS_UNKNOWN.replace("%s", "tasks"))
    );
}

/// A missing `reindex` target prints the catalog usage, exit 2.
#[test]
fn catalogs_missing_target_usage_exit_two() {
    let cases: &[&[&str]] = &[&["catalogs"], &["catalogs", "reindex"]];
    for argv in cases {
        let out = run(argv);
        assert_eq!(out.code, 2, "{argv:?}");
        assert_eq!(
            out.stderr,
            format!("{CATALOGS_REINDEX_USAGE}\n"),
            "{argv:?}"
        );
    }
}

/// An unknown catalog flag is a parse error, exit 2.
#[test]
fn catalogs_unknown_flag_exit_two() {
    let out = run(&["catalogs", "reindex", "history", "--bogus"]);
    assert_eq!(out.code, 2);
    assert_eq!(out.stderr, "error: unknown flag: --bogus\n");
}

/// `usage` takes no `--dir`; only `history` indexes a named directory.
#[test]
fn catalogs_usage_rejects_dir_flag() {
    let out = run(&["catalogs", "reindex", "usage", "--dir", "/tmp/x"]);
    assert_eq!(out.code, 2);
    assert_eq!(out.stderr, "error: unknown flag: --dir\n");
}

/// `catalogs reindex history` rebuilds the disposable projection on disk and
/// prints its status.
#[test]
fn catalogs_reindex_history_writes_the_projection() {
    let home = scratch("history");
    let dir = home.join("store");
    seed_session(&dir, "20260101-000000-alpha");
    let out = run(&[
        "catalogs",
        "reindex",
        "history",
        "--json",
        "--dir",
        &dir.to_string_lossy(),
    ]);
    let Route::Catalogs { catalog, flags } = &out.route else {
        panic!("{out:?}");
    };
    let (stdout, stderr, code) =
        reasonix_cli::catalogs::execute_with(catalog, flags, &binding(&home));
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json status");
    assert_eq!(value["state"], "ready");
    assert_eq!(value["mode"], "disk");
    assert!(
        home.join("cache")
            .join("history-search")
            .join("v1.sqlite")
            .exists(),
        "the history projection lands under the cache root"
    );
    let _ = std::fs::remove_dir_all(&home);
}

/// `catalogs reindex usage` rebuilds the usage rollup on disk and prints its
/// status compactly by default.
#[test]
fn catalogs_reindex_usage_writes_the_projection() {
    let home = scratch("usage");
    let out = run(&["catalogs", "reindex", "usage"]);
    let Route::Catalogs { catalog, flags } = &out.route else {
        panic!("{out:?}");
    };
    let (stdout, stderr, code) =
        reasonix_cli::catalogs::execute_with(catalog, flags, &binding(&home));
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("json status");
    assert_eq!(value["state"], "ready");
    assert_eq!(value["mode"], "disk");
    assert!(
        home.join("cache")
            .join("usage-catalog")
            .join("v8.sqlite")
            .exists(),
        "the usage projection lands under the cache root"
    );
    let _ = std::fs::remove_dir_all(&home);
}
