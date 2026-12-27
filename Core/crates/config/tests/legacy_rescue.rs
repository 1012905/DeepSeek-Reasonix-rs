//! PATHS-017's producer side: the bare `/migrate` rescue runs the three halves
//! Go's `RunLegacyRescue` runs (`internal/state/migration/migration.go:97-129`),
//! in that order, against the roots this binding resolves — and a profile that
//! was redirected says so instead of importing nothing in silence.
//!
//! The session store lives below `reasonix-config`, so the import arrives as a
//! callback: the fixtures answer what the real pass would, and the test reads
//! both what was offered and what landed on disk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use reasonix_config::RootEnv;
use reasonix_config::legacy_keyring::{FnProbe, ProbeOutcome, ProbeStatus};
use reasonix_config::paths::DirEnv;
use reasonix_config::rescue::{
    LegacySessionPass, LegacySessionSource, LegacySessionStore, RescueDecline,
    copy_legacy_memory_root, legacy_memory_dest, legacy_session_sources,
    migrate_legacy_sources_for_root, run_legacy_rescue_for_root,
};
use tempfile::TempDir;

struct Fixture {
    binding: RootEnv,
    home: PathBuf,
    state: PathBuf,
    _tmp: TempDir,
}

impl Fixture {
    /// The v0.x install directory beside the user's home: the root the rescue
    /// reads first, and the one both platforms resolve apart from the state root.
    fn legacy(&self) -> PathBuf {
        self.home.join(".reasonix")
    }
}

/// A non-pinned binding whose config, cache and state roots all sit inside one
/// disposable tree, so no run touches the real profile.
fn scratch(name: &str) -> Fixture {
    let tmp = tempfile::Builder::new()
        .prefix(name)
        .tempdir()
        .expect("scratch");
    let home = tmp.path().join("home");
    let config = tmp.path().join("config");
    let state = tmp.path().join("state");
    std::fs::create_dir_all(&home).expect("home");
    std::fs::create_dir_all(&config).expect("config");
    let mut vars = BTreeMap::new();
    #[cfg(windows)]
    {
        vars.insert("USERPROFILE".to_owned(), path_text(&home));
        vars.insert("APPDATA".to_owned(), path_text(&config));
        vars.insert("LOCALAPPDATA".to_owned(), path_text(&config.join("cache")));
    }
    #[cfg(not(windows))]
    {
        vars.insert("HOME".to_owned(), path_text(&home));
        vars.insert("XDG_CONFIG_HOME".to_owned(), path_text(&config));
        vars.insert(
            "XDG_CACHE_HOME".to_owned(),
            path_text(&config.join("cache")),
        );
    }
    vars.insert("REASONIX_RS_STATE_HOME".to_owned(), path_text(&state));
    let binding = RootEnv {
        env: DirEnv::with_vars(vars, home.clone()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    };
    Fixture {
        binding,
        home,
        state,
        _tmp: tmp,
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn absent_probe() -> FnProbe<impl Fn(&str) -> ProbeOutcome + Send + Sync> {
    FnProbe(|_: &str| ProbeOutcome {
        status: ProbeStatus::Absent,
        value: String::new(),
    })
}

/// Seeds the v0.x install: a config to import, the memory the rescue copies,
/// and one past session the store-side import owns.
fn seed_legacy(fixture: &Fixture) {
    let legacy = fixture.legacy();
    std::fs::create_dir_all(legacy.join("memory")).expect("memory");
    std::fs::create_dir_all(legacy.join("projects/demo/memory")).expect("project memory");
    std::fs::create_dir_all(legacy.join("sessions")).expect("sessions");
    std::fs::write(legacy.join("REASONIX.md"), b"legacy notes").expect("notes");
    std::fs::write(legacy.join("memory/global.md"), b"global memory").expect("global");
    std::fs::write(
        legacy.join("projects/demo/memory/project.md"),
        b"project memory",
    )
    .expect("project");
    std::fs::write(
        legacy.join("sessions/one.jsonl"),
        b"{\"role\":\"user\",\"content\":\"old\"}\n",
    )
    .expect("session");
    let fixture_toml = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("legacy")
        .join("v1-era-config.toml");
    std::fs::copy(fixture_toml, legacy.join("reasonix.toml")).expect("legacy config");
}

/// The answer the real session pass would give for this fixture: only the
/// v0.x home directory holds a transcript.
fn session_pass(source: &LegacySessionSource) -> LegacySessionPass {
    let imported = std::fs::read_dir(&source.dir)
        .map(|entries| entries.filter_map(|entry| entry.ok()).count())
        .unwrap_or_default();
    LegacySessionPass {
        imported,
        skipped: 0,
    }
}

#[test]
fn a_bare_rescue_moves_config_memory_and_sessions() {
    let fix = scratch("bare");
    seed_legacy(&fix);
    let mut offered: Vec<LegacySessionSource> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let report = run_legacy_rescue_for_root(
        &fix.binding,
        &absent_probe(),
        &mut |line: &str| lines.push(line.to_owned()),
        &mut |source: &LegacySessionSource| {
            offered.push(source.clone());
            Ok(session_pass(source))
        },
    );

    assert_eq!(report.declined, None, "an unpinned profile is rescued");
    assert!(
        report.config_migrated,
        "the legacy config reached the user config: {report:?}"
    );
    assert_eq!(
        report.memory_imported, 3,
        "notes, global and project memory"
    );
    assert_eq!(
        report.sessions_imported, 1,
        "the one transcript the store held"
    );
    assert_eq!(report.warnings(), 0, "{report:?}");
    assert_eq!(
        lines,
        [
            "migration rescue: checking legacy config and credentials",
            "migration rescue: scanning legacy memory",
            "migration rescue: scanning legacy sessions",
        ],
        "one notice per half, in the order the scan runs"
    );

    let state = legacy_memory_dest(&fix.binding);
    assert_eq!(
        std::fs::read(state.join("REASONIX.md")).expect("landed notes"),
        b"legacy notes"
    );
    assert_eq!(
        std::fs::read(state.join("memory/global.md")).expect("landed global"),
        b"global memory"
    );
    assert_eq!(
        std::fs::read(state.join("projects/demo/memory/project.md"))
            .expect("landed project memory"),
        b"project memory"
    );

    let home_store = offered
        .iter()
        .filter(|source| source.store == LegacySessionStore::Home)
        .collect::<Vec<_>>();
    assert_eq!(home_store.len(), 1, "the v0.x store is offered once");
    assert_eq!(home_store[0].dir, fix.legacy().join("sessions"));
    assert_eq!(home_store[0].dest, state.join("sessions"));
    assert!(
        offered
            .last()
            .is_some_and(|source| source.dir == source.dest),
        "the current store back-fills v0.x logs left by a redirected config root"
    );
}

#[test]
fn a_second_bare_rescue_moves_nothing_it_already_moved() {
    let fix = scratch("repeat");
    seed_legacy(&fix);
    let first = run_legacy_rescue_for_root(&fix.binding, &absent_probe(), &mut |_| {}, &mut |_| {
        Ok(LegacySessionPass::default())
    });
    let second =
        run_legacy_rescue_for_root(&fix.binding, &absent_probe(), &mut |_| {}, &mut |_| {
            Ok(LegacySessionPass::default())
        });
    assert_eq!(first.memory_imported, 3);
    assert_eq!(
        second.memory_imported, 0,
        "the destination's own file is the marker"
    );
    assert!(!second.config_migrated, "the import runs once");
}

#[test]
fn an_isolated_home_rescue_says_it_skipped_and_moves_nothing() {
    let fix = scratch("isolated");
    seed_legacy(&fix);
    let mut pinned = fix.binding.clone();
    pinned.stated_home = fix.home.clone();
    let mut calls = 0usize;
    let mut lines: Vec<String> = Vec::new();
    let report = run_legacy_rescue_for_root(
        &pinned,
        &absent_probe(),
        &mut |line| lines.push(line.to_owned()),
        &mut |_| {
            calls += 1;
            Ok(LegacySessionPass::default())
        },
    );
    assert!(
        lines.is_empty(),
        "a decline sends no half it never scanned: {lines:?}"
    );

    assert_eq!(report.declined, Some(RescueDecline::IsolatedHome));
    assert_eq!(
        (
            report.config_migrated,
            report.memory_imported,
            report.sessions_imported,
            report.warnings()
        ),
        (false, 0, 0, 0),
        "the decline is the whole verdict"
    );
    assert_eq!(calls, 0, "a redirected home is never read");
    assert_eq!(report.memory_imported, 0);
    assert_eq!(report.sessions_imported, 0);
    assert!(
        !legacy_memory_dest(&fix.binding)
            .join("REASONIX.md")
            .exists(),
        "and nothing is written to the destination it declined to read"
    );
}

#[test]
fn the_automatic_import_declines_for_a_redirected_state_root() {
    let fix = scratch("state-pin");
    seed_legacy(&fix);
    let automatic =
        migrate_legacy_sources_for_root(&fix.binding, &mut |source| Ok(session_pass(source)));
    assert_eq!(automatic.declined, Some(RescueDecline::IsolatedState));
    assert_eq!(automatic.sessions_imported, 0);

    let asked =
        run_legacy_rescue_for_root(&fix.binding, &absent_probe(), &mut |_| {}, &mut |source| {
            Ok(session_pass(source))
        });
    assert_eq!(asked.declined, None, "an explicit rescue still imports");
    assert_eq!(asked.sessions_imported, 1);
    assert_eq!(asked.memory_imported, 3);
}

#[test]
fn a_session_root_is_offered_once_per_pair_and_never_unnamed() {
    let fix = scratch("sources");
    seed_legacy(&fix);
    let sources = legacy_session_sources(&fix.binding);
    let mut pairs: Vec<(PathBuf, PathBuf)> = Vec::new();
    for source in &sources {
        let pair = (source.dir.clone(), source.dest.clone());
        assert!(!pairs.contains(&pair), "{:?} is offered twice", source.dir);
        pairs.push(pair);
        assert!(
            !source.label.trim().is_empty(),
            "every notice names its root"
        );
    }
    assert!(
        sources
            .iter()
            .any(|source| source.dir == fix.legacy().join("sessions")
                && source.store == LegacySessionStore::Home),
        "the v0.x home store is read"
    );
    let projects = fix.legacy().join("projects/demo/sessions");
    std::fs::create_dir_all(&projects).expect("project sessions");
    let after = legacy_session_sources(&fix.binding);
    assert!(
        after.iter().any(|source| source.dir == projects),
        "a project store that appears between launches is picked up"
    );
}

#[test]
fn copying_a_memory_root_never_rewrites_the_destination() {
    let fix = scratch("copy");
    let legacy = fix.legacy();
    std::fs::create_dir_all(legacy.join("memory")).expect("memory");
    std::fs::create_dir_all(&fix.state).expect("state");
    std::fs::write(legacy.join("AGENTS.md"), b"legacy agents").expect("legacy agents");
    std::fs::write(legacy.join("memory/global.md"), b"legacy global").expect("legacy global");
    std::fs::write(legacy.join("memory/older.md"), b"legacy older").expect("older");
    std::fs::write(fix.state.join("AGENTS.md"), b"mine").expect("existing agents");

    let copied = copy_legacy_memory_root(&legacy, &fix.state).expect("copy");
    assert_eq!(copied, 2, "the file the destination holds is not a move");
    assert_eq!(
        std::fs::read(fix.state.join("AGENTS.md")).expect("kept"),
        b"mine"
    );
    assert!(
        !fix.state.join("CLAUDE.md").exists(),
        "an absent legacy note is not an error"
    );
    assert_eq!(
        copy_legacy_memory_root(&legacy, &legacy).expect("same root"),
        0,
        "a root that is its own destination moves nothing"
    );
}
