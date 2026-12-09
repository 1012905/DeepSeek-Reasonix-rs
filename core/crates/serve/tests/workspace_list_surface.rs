//! The serve workspace-list surface (SESS-086, docs/contracts/session-format.md
//! §19.2): ordering, capacity, add/keep/forget/move/place.

use std::fs;
use std::path::{Path, PathBuf};

use reasonix_config::WorkspaceTrust;
use reasonix_serve::workspace_list::{
    WorkspaceListContext, WorkspaceListError, add_remembered_workspace, ensure_auto_workspace,
    forget_workspace, keep_used_workspace, launch_workspaces, move_workspace, place_workspace,
    workspaces,
};
use reasonix_state::workspacelist;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("serve-workspace-list");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpwslist")
        .tempdir_in(&base)
        .unwrap()
}

struct Fixture {
    _tmp: tempfile::TempDir,
    ctx: WorkspaceListContext,
    root: PathBuf,
}

fn fixture(limit: usize) -> Fixture {
    let tmp = tempdir();
    let state_root = tmp.path().join("state");
    fs::create_dir_all(&state_root).unwrap();
    let auto = state_root.join("workspaces").join("auto");
    let managed = tmp.path().join("worktrees");
    let root = tmp.path().join("projects");
    fs::create_dir_all(&root).unwrap();
    Fixture {
        _tmp: tmp,
        ctx: WorkspaceListContext {
            state_root,
            auto_workspace: auto,
            managed_root: managed,
            limit,
        },
        root,
    }
}

fn project(fix: &Fixture, name: &str) -> String {
    let dir = fix.root.join(name);
    fs::create_dir_all(&dir).unwrap();
    dir.to_string_lossy().into_owned()
}

fn store(fix: &Fixture, paths: &[&str], launch: &str) {
    let file = workspacelist::workspaces_file(&fix.ctx.state_root);
    let body = serde_json::json!({ "paths": paths, "launch": launch });
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(file, body.to_string()).unwrap();
}

fn stored(fix: &Fixture) -> workspacelist::WorkspaceList {
    workspacelist::read(&workspacelist::workspaces_file(&fix.ctx.state_root)).unwrap()
}

#[test]
fn workspaces_read_the_stored_order_and_launch_puts_its_project_first() {
    let fix = fixture(0);
    let a = project(&fix, "a");
    let b = project(&fix, "b");
    let c = project(&fix, "c");
    store(&fix, &[&a, &b, &c], &b);

    assert_eq!(workspaces(&fix.ctx), vec![a.clone(), b.clone(), c.clone()]);
    assert_eq!(
        launch_workspaces(&fix.ctx),
        vec![b.clone(), a.clone(), c.clone()],
        "the launch project leads without changing the stored order"
    );
    assert_eq!(stored(&fix).paths, vec![a, b, c]);
}

#[test]
fn adding_a_new_project_prepends_it_and_makes_it_the_launch_project() {
    let fix = fixture(0);
    let a = project(&fix, "a");
    let b = project(&fix, "b");
    add_remembered_workspace(&fix.ctx, &a).expect("first project");
    add_remembered_workspace(&fix.ctx, &b).expect("second project");

    let list = stored(&fix);
    assert_eq!(list.paths, vec![b.clone(), a.clone()]);
    assert_eq!(list.launch, b);
}

#[test]
fn adding_an_alias_of_a_remembered_project_inserts_it_right_after() {
    let fix = fixture(0);
    let a = project(&fix, "a");
    let b = project(&fix, "b");
    add_remembered_workspace(&fix.ctx, &a).expect("project");
    store(&fix, &[&a, &b], &a);
    add_remembered_workspace(&fix.ctx, &a).expect("same spelling is a no-op");
    assert_eq!(stored(&fix).paths, vec![a.clone(), b.clone()]);

    let alias = if cfg!(windows) {
        format!("{a}\\.")
    } else {
        format!("{a}/.")
    };
    add_remembered_workspace(&fix.ctx, &alias).expect("alias project");
    let list = stored(&fix);
    assert_eq!(
        list.paths,
        vec![a.clone(), alias.clone(), b.clone()],
        "the alias sits right after its project"
    );
    assert_eq!(list.launch, alias);
}

#[test]
fn a_full_list_refuses_a_new_project_with_the_limit_reason() {
    let fix = fixture(2);
    let a = project(&fix, "a");
    let b = project(&fix, "b");
    let c = project(&fix, "c");
    add_remembered_workspace(&fix.ctx, &a).unwrap();
    add_remembered_workspace(&fix.ctx, &b).unwrap();

    let err = add_remembered_workspace(&fix.ctx, &c).expect_err("limit reached");
    assert_eq!(err, WorkspaceListError::Full);
    assert_eq!(
        err.to_string(),
        "the project list is at the limit you set (desktop.max_workspaces); remove one before adding another"
    );
    let (status, reason) = err.refusal().expect("full is a refusal");
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert_eq!(reason.code, "workspace.limit_reached");
    assert_eq!(reason.error, err.to_string());
    assert_eq!(
        stored(&fix).paths,
        vec![b.clone(), a.clone()],
        "a refused add leaves the list alone"
    );

    // A spelling of a remembered project still fits at the limit.
    let alias = if cfg!(windows) {
        format!("{a}\\.")
    } else {
        format!("{a}/.")
    };
    add_remembered_workspace(&fix.ctx, &alias).expect("alias fits");
}

#[test]
fn no_limit_is_set_unless_the_context_declares_one() {
    let fix = fixture(0);
    for name in ["a", "b", "c", "d"] {
        add_remembered_workspace(&fix.ctx, &project(&fix, name)).unwrap();
    }
    assert_eq!(stored(&fix).paths.len(), 4);
}

#[test]
fn keeping_a_used_folder_appends_without_moving_launch_and_skips_when_full() {
    let fix = fixture(2);
    let a = project(&fix, "a");
    let b = project(&fix, "b");
    let c = project(&fix, "c");
    store(&fix, &[&a], &a);
    keep_used_workspace(&fix.ctx, &b);
    let list = stored(&fix);
    assert_eq!(list.paths, vec![a.clone(), b.clone()]);
    assert_eq!(list.launch, a, "keeping a folder does not move the launch");

    keep_used_workspace(&fix.ctx, &c);
    let list = stored(&fix);
    assert_eq!(
        list.paths,
        vec![a.clone(), b.clone()],
        "full skips silently"
    );
    assert_eq!(list.launch, a);
}

#[test]
fn forgetting_removes_every_spelling_and_resets_launch() {
    let fix = fixture(0);
    let a = project(&fix, "a");
    let b = project(&fix, "b");
    let alias = if cfg!(windows) {
        format!("{a}\\.")
    } else {
        format!("{a}/.")
    };
    store(&fix, &[&a, &alias, &b], &alias);
    forget_workspace(&fix.ctx, &a);
    let list = stored(&fix);
    assert_eq!(list.paths, vec![b.clone()]);
    assert_eq!(
        list.launch, b,
        "launch falls back to the first remaining path"
    );

    forget_workspace(&fix.ctx, &b);
    assert!(stored(&fix).launch.is_empty());
    assert!(stored(&fix).paths.is_empty());
}

#[test]
fn moving_swaps_project_roots_and_refuses_an_unknown_one() {
    let fix = fixture(0);
    let a = project(&fix, "a");
    let b = project(&fix, "b");
    let c = project(&fix, "c");
    store(&fix, &[&a, &b, &c], &a);

    move_workspace(&fix.ctx, &a, 1).expect("down");
    assert_eq!(stored(&fix).paths, vec![b.clone(), a.clone(), c.clone()]);
    move_workspace(&fix.ctx, &a, -1).expect("up");
    assert_eq!(stored(&fix).paths, vec![a.clone(), b.clone(), c.clone()]);
    move_workspace(&fix.ctx, &c, 1).expect("past the end is a no-op");
    assert_eq!(stored(&fix).paths, vec![a.clone(), b.clone(), c.clone()]);

    let gone = fix.root.join("gone").to_string_lossy().into_owned();
    let err = move_workspace(&fix.ctx, &gone, 1).expect_err("unknown project");
    assert_eq!(err, WorkspaceListError::NotRemembered);
    assert_eq!(err.to_string(), "workspace is not remembered");
}

#[test]
fn placing_drops_a_project_before_a_named_one_or_at_the_end() {
    let fix = fixture(0);
    let a = project(&fix, "a");
    let b = project(&fix, "b");
    let c = project(&fix, "c");
    store(&fix, &[&a, &b, &c], &a);

    place_workspace(&fix.ctx, &c, &a).expect("before a");
    assert_eq!(stored(&fix).paths, vec![c.clone(), a.clone(), b.clone()]);
    assert_eq!(stored(&fix).launch, a, "placing keeps the launch project");

    place_workspace(&fix.ctx, &c, "").expect("at the end");
    assert_eq!(stored(&fix).paths, vec![a.clone(), b.clone(), c.clone()]);

    let gone = fix.root.join("gone").to_string_lossy().into_owned();
    assert_eq!(
        place_workspace(&fix.ctx, &gone, &a).unwrap_err(),
        WorkspaceListError::NotRemembered
    );
    assert_eq!(
        place_workspace(&fix.ctx, &a, &gone).unwrap_err(),
        WorkspaceListError::NotRemembered
    );
}

#[test]
fn the_auto_workspace_is_never_listed_and_is_created_on_demand() {
    let fix = fixture(0);
    let auto = fix.ctx.auto_workspace.to_string_lossy().into_owned();
    add_remembered_workspace(&fix.ctx, &auto).expect("auto is skipped");
    keep_used_workspace(&fix.ctx, &auto);
    assert!(stored(&fix).paths.is_empty());

    assert_eq!(ensure_auto_workspace(&fix.ctx), fix.ctx.auto_workspace);
    assert!(fix.ctx.auto_workspace.is_dir());

    let mut ctx = fix.ctx.clone();
    ctx.auto_workspace = PathBuf::new();
    assert_eq!(ensure_auto_workspace(&ctx), PathBuf::new());
}

#[test]
fn an_unreadable_list_answers_no_projects_instead_of_failing_the_sidebar() {
    let fix = fixture(0);
    fs::write(
        workspacelist::workspaces_file(&fix.ctx.state_root),
        "{broken",
    )
    .unwrap();
    assert!(workspaces(&fix.ctx).is_empty());
    assert!(launch_workspaces(&fix.ctx).is_empty());
    // A write repairs the record rather than refusing every later edit.
    let a = project(&fix, "a");
    add_remembered_workspace(&fix.ctx, &a).expect("write repairs");
    assert_eq!(stored(&fix).paths, vec![a]);
}

#[test]
fn the_config_trust_decision_and_the_list_are_separate_records() {
    // The list carries order and launch; trust is the grant record's answer,
    // so a listed project is not implicitly trusted.
    let fix = fixture(0);
    let a = project(&fix, "a");
    add_remembered_workspace(&fix.ctx, &a).unwrap();
    let grants = reasonix_config::project_grants::ProjectGrantStore::new(fix._tmp.path());
    assert_eq!(
        grants.workspace_trust(&a),
        WorkspaceTrust::Undecided,
        "listing a project never grants trust"
    );
}
