//! The session catalog target list (SESS-087, docs/contracts/session-format.md
//! §19.3): the retired desktop-projects.json is read, never written.

use std::fs;
use std::path::{Path, PathBuf};

use reasonix_session::paths::{CatalogScope, default_session_catalog_targets, project_session_dir};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("catalog-targets");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpcatalogs")
        .tempdir_in(&base)
        .unwrap()
}

#[test]
fn targets_start_with_the_global_store_and_the_global_workspace() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let state = tmp.path().join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();

    let targets = default_session_catalog_targets(&home, &state);
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0].path, state.join("sessions"));
    assert_eq!(targets[0].scope, CatalogScope::Global);
    assert_eq!(targets[0].scope.as_str(), "global");
    assert!(targets[0].workspace_root.is_empty());

    let global_workspace = home.join("global-workspace");
    assert_eq!(
        targets[1].path,
        project_session_dir(&state, &global_workspace.to_string_lossy()).unwrap()
    );
    assert_eq!(targets[1].scope, CatalogScope::Global);
    assert!(
        targets[1]
            .path
            .to_string_lossy()
            .contains("global-workspace"),
        "{}",
        targets[1].path.display()
    );
}

#[test]
fn desktop_projects_add_one_project_target_per_root_in_file_order() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let state = tmp.path().join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();
    let first = tmp.path().join("work").join("app");
    let second = tmp.path().join("work").join("lib");
    fs::write(
        home.join("desktop-projects.json"),
        serde_json::json!({
            "projects": [
                { "root": first.to_string_lossy() },
                { "root": second.to_string_lossy() }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let targets = default_session_catalog_targets(&home, &state);
    assert_eq!(targets.len(), 4);
    for (target, root) in targets[2..].iter().zip([&first, &second]) {
        assert_eq!(target.scope, CatalogScope::Project);
        assert_eq!(target.scope.as_str(), "project");
        assert_eq!(target.workspace_root, root.to_string_lossy());
        assert_eq!(
            target.path,
            project_session_dir(&state, &root.to_string_lossy()).unwrap()
        );
    }
}

#[test]
fn blank_and_repeated_roots_are_dropped() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let state = tmp.path().join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();
    let app = tmp.path().join("work").join("app");
    fs::write(
        home.join("desktop-projects.json"),
        serde_json::json!({
            "projects": [
                { "root": "   " },
                { "root": app.to_string_lossy() },
                { "root": app.to_string_lossy() }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let targets = default_session_catalog_targets(&home, &state);
    let project_targets: Vec<_> = targets
        .iter()
        .filter(|target| target.scope == CatalogScope::Project)
        .collect();
    assert_eq!(project_targets.len(), 1, "targets: {targets:?}");
    assert_eq!(project_targets[0].workspace_root, app.to_string_lossy());
}

#[test]
fn an_unreadable_or_malformed_projects_file_contributes_nothing() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let state = tmp.path().join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();

    fs::write(home.join("desktop-projects.json"), "{not json").unwrap();
    assert_eq!(default_session_catalog_targets(&home, &state).len(), 2);

    fs::write(
        home.join("desktop-projects.json"),
        r#"{"projects":[{"root":42}]}"#,
    )
    .unwrap();
    assert_eq!(default_session_catalog_targets(&home, &state).len(), 2);

    fs::remove_file(home.join("desktop-projects.json")).unwrap();
    assert_eq!(default_session_catalog_targets(&home, &state).len(), 2);
}

#[test]
fn an_unresolvable_state_root_yields_no_targets() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    assert!(default_session_catalog_targets(&home, Path::new("")).is_empty());
}

#[test]
fn the_reader_never_writes_the_retired_projects_file() {
    let tmp = tempdir();
    let home = tmp.path().join("home");
    let state = tmp.path().join("state");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&state).unwrap();
    let file = home.join("desktop-projects.json");
    fs::write(&file, r#"{"projects":[{"root":"/w"}]}"#).unwrap();
    let before = fs::read(&file).unwrap();
    let _ = default_session_catalog_targets(&home, &state);
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(
        fs::read_dir(&home).unwrap().count(),
        1,
        "no reader companion is written beside the retired file"
    );
    let _: PathBuf = state;
}
