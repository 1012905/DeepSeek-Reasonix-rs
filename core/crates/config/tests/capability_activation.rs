//! The skill activation machine: precedence, inheritance, the project key,
//! and what a broken record does.

use std::path::Path;

use reasonix_config::capability_activation::{
    ActivationError, ActivationFile, ActivationScope, ActivationStore, CapabilityKind, FILE_NAME,
    PATH_PREFIX, REPO_PREFIX, project_key, skill_override_for,
};
use reasonix_config::project_grants::path_fingerprint;

/// Renders one record the way the store writes it, so a read is tested against
/// a file a hand-edit could produce.
fn activation_rows(rows: &[(&str, &str, &str, &str, bool)]) -> String {
    let overrides = rows
        .iter()
        .map(|(kind, scope, key, name, enabled)| {
            reasonix_config::capability_activation::ActivationOverride {
                kind: reasonix_config::capability_activation::CapabilityKind::parse(kind),
                scope: reasonix_config::capability_activation::ActivationScope::parse(scope),
                key: (*key).to_owned(),
                name: (*name).to_owned(),
                enabled: *enabled,
                ..Default::default()
            }
        })
        .collect();
    let file = ActivationFile {
        version: 2,
        overrides,
    };
    format!(
        "{}
",
        serde_json::to_string_pretty(&file).expect("render")
    )
}

fn write_rows(home: &Path, version: i64, rows: &[(&str, &str, &str, bool)]) -> String {
    let rendered: Vec<String> = rows
        .iter()
        .map(|(kind, scope, key, enabled)| {
            let mut row = format!(
                "{{\"kind\": \"{kind}\", \"scope\": \"{scope}\", \"name\": \"review\", \"enabled\": {enabled}"
            );
            if !key.is_empty() {
                row.push_str(&format!(", \"key\": \"{key}\""));
            }
            row.push('}');
            row
        })
        .collect();
    let json = format!(
        "{{\"version\": {version}, \"overrides\": [{}]}}\n",
        rendered.join(", ")
    );
    std::fs::create_dir_all(home).expect("home");
    std::fs::write(home.join(FILE_NAME), &json).expect("rows");
    json
}

#[test]
fn a_project_row_beats_the_global_row_then_the_declared_default() {
    let home = tempfile::tempdir().expect("home");
    let root = std::env::current_dir()
        .expect("cwd")
        .to_string_lossy()
        .into_owned();
    let key = project_key(&root);
    write_rows(
        home.path(),
        2,
        &[
            ("skill", "global", "", true),
            ("skill", "project", &key, false),
        ],
    );
    let store = ActivationStore::new(home.path());
    assert!(!store.skill_enabled("review", &root, true).expect("read"));
    assert_eq!(
        store
            .skill_override_scope("review", &root)
            .expect("scope reads"),
        Some(ActivationScope::Project)
    );
}

#[test]
fn a_legacy_fingerprint_row_answers_untouched() {
    let home = tempfile::tempdir().expect("home");
    let root = std::env::current_dir()
        .expect("cwd")
        .to_string_lossy()
        .into_owned();
    let key = format!("legacy:{}", path_fingerprint(&root));
    write_rows(home.path(), 2, &[("skill", "project", &key, false)]);
    let store = ActivationStore::new(home.path());
    assert!(
        !store
            .skill_enabled("review", &root, true)
            .expect("legacy row reads")
    );
}

#[test]
fn with_no_row_the_skill_keeps_what_it_declares() {
    let home = tempfile::tempdir().expect("home");
    let root = std::env::current_dir()
        .expect("cwd")
        .to_string_lossy()
        .into_owned();
    let store = ActivationStore::new(home.path());
    assert!(store.skill_enabled("review", &root, true).expect("on"));
    assert!(!store.skill_enabled("review", &root, false).expect("off"));
    assert_eq!(
        store.skill_override_scope("review", &root).expect("scope"),
        None
    );
}

#[test]
fn clearing_a_row_makes_the_skill_inherit_again() {
    let home = tempfile::tempdir().expect("home");
    let root = std::env::current_dir()
        .expect("cwd")
        .to_string_lossy()
        .into_owned();
    let store = ActivationStore::new(home.path());
    store
        .set_skill_enabled("review", &root, ActivationScope::Global, false)
        .expect("switch off");
    assert!(
        !store
            .skill_enabled("review", &root, true)
            .expect("off reads")
    );
    store
        .clear_skill("review", &root, ActivationScope::Global)
        .expect("clear");
    assert!(
        store
            .skill_enabled("review", &root, true)
            .expect("re-resolved"),
        "the reply carries the inherited value, not the absence of a row"
    );
    assert_eq!(
        store.skill_override_scope("review", &root).expect("scope"),
        None
    );
}

/// A folder with no repository above it is its own project (`workspaceid.
/// Describe` keys it `path:`), so a switch flipped there stays local to it and
/// never answers in another folder.
#[test]
fn a_plain_folder_is_a_project_of_its_own() {
    let outside = tempfile::tempdir().expect("outside");
    let root = outside.path().to_string_lossy().into_owned();
    let key = project_key(&root);
    assert!(key.starts_with(PATH_PREFIX), "got {key}");

    let row = skill_override_for("review", &root, ActivationScope::Project);
    assert_eq!(row.scope, ActivationScope::Project);
    assert_eq!(row.key, key);

    let other = tempfile::tempdir().expect("other");
    let elsewhere = other.path().to_string_lossy().into_owned();
    assert_ne!(key, project_key(&elsewhere), "two folders are two projects");

    let home = tempfile::tempdir().expect("home");
    let store = ActivationStore::new(home.path());
    store
        .set_skill_enabled("review", &root, ActivationScope::Project, false)
        .expect("save");
    assert!(
        !store.skill_enabled("review", &root, true).expect("here"),
        "the project row did not govern its own folder"
    );
    assert!(
        store
            .skill_enabled("review", &elsewhere, true)
            .expect("there"),
        "a project row leaked into another folder"
    );
}

/// No workspace to name is the one case with no project row possible: the
/// switch lands globally instead of filing an unreachable row.
#[test]
fn a_switch_with_no_root_to_name_lands_globally() {
    let row = skill_override_for("review", "", ActivationScope::Project);
    assert_eq!(row.scope, ActivationScope::Global);
    assert!(row.key.is_empty());
}

#[test]
fn two_worktrees_of_one_repository_share_one_row() {
    let base = tempfile::tempdir().expect("base");
    let repo = base.path().join("repo");
    let worktree = base.path().join("wt");
    std::fs::create_dir_all(repo.join(".git")).expect("git dir");
    std::fs::create_dir_all(&worktree).expect("worktree");
    // A linked worktree's .git is a file naming its own registration; cutting
    // that element is what makes nine trees read as one project.
    std::fs::create_dir_all(repo.join(".git").join("worktrees").join("wt")).expect("reg");
    std::fs::write(
        worktree.join(".git"),
        format!(
            "gitdir: {}\n",
            repo.join(".git").join("worktrees").join("wt").display()
        ),
    )
    .expect("marker file");
    let repo_key = project_key(&repo.to_string_lossy());
    let wt_key = project_key(&worktree.to_string_lossy());
    assert!(repo_key.starts_with(REPO_PREFIX), "got {repo_key}");
    assert_eq!(repo_key, wt_key);

    let home = tempfile::tempdir().expect("home");
    write_rows(home.path(), 2, &[("skill", "project", &repo_key, false)]);
    let store = ActivationStore::new(home.path());
    assert!(
        !store
            .skill_enabled("review", &worktree.to_string_lossy(), true)
            .expect("worktree reads"),
        "a row flipped in one tree governs every other"
    );
}

#[test]
fn a_broken_file_fails_the_read_and_an_unknown_version_keeps_its_rows() {
    let home = tempfile::tempdir().expect("home");
    let root = std::env::current_dir()
        .expect("cwd")
        .to_string_lossy()
        .into_owned();
    let store = ActivationStore::new(home.path());
    std::fs::create_dir_all(home.path()).expect("home");
    std::fs::write(home.path().join(FILE_NAME), "{\"overrides\": [").expect("truncated");
    assert!(matches!(
        store.skill_enabled("review", &root, true),
        Err(ActivationError::Unparsed { .. })
    ));
    write_rows(home.path(), 7, &[("skill", "global", "", false)]);
    assert!(
        !store
            .skill_enabled("review", &root, true)
            .expect("rows survive"),
        "a future version is read, not discarded"
    );
}

#[test]
fn an_unnamed_row_is_dropped_and_a_duplicate_yields_to_the_last() {
    let home = tempfile::tempdir().expect("home");
    let root = std::env::current_dir()
        .expect("cwd")
        .to_string_lossy()
        .into_owned();
    std::fs::create_dir_all(home.path()).expect("home");
    std::fs::write(
        home.path().join(FILE_NAME),
        activation_rows(&[
            ("skill", "global", "", "review", true),
            ("skill", "global", "", "  ", true),
            ("mcp", "global", "", "review", false),
        ]),
    )
    .expect("rows");
    let store = ActivationStore::new(home.path());
    let file = store.load().expect("loads");
    assert_eq!(file.overrides.len(), 2, "the unnamed row goes");
    let mcp = skill_override_for("review", &root, ActivationScope::Global);
    assert_eq!(file.overrides[1].kind, CapabilityKind::Mcp);
    assert!(mcp.name == "review");
}

#[test]
fn switches_lists_the_names_discovery_cannot_ask_for() {
    let home = tempfile::tempdir().expect("home");
    let root = std::env::current_dir()
        .expect("cwd")
        .to_string_lossy()
        .into_owned();
    let key = project_key(&root);
    std::fs::create_dir_all(home.path()).expect("home");
    std::fs::write(
        home.path().join(FILE_NAME),
        activation_rows(&[
            ("skill", "project", &key, "mine", false),
            ("skill", "global", "", "off-one", false),
            ("skill", "global", "", "on-one", true),
        ]),
    )
    .expect("rows");
    let resolver = ActivationStore::new(home.path())
        .skill_resolver_for(&root)
        .expect("resolver");
    let (off, on) = resolver.switches();
    assert!(off.contains(&"off-one".to_owned()) && off.contains(&"mine".to_owned()));
    assert_eq!(on, vec!["on-one".to_owned()]);
}
