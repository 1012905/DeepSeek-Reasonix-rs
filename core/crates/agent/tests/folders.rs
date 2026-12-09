//! The scheduler folder source (SESS-091, docs/contracts/session-format.md
//! §19.7): remembered projects the person trusted, and textual matching.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use reasonix_agent::folders::{folders, match_folder, same_path};
use reasonix_state::workspacelist;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/test-tmp")
        .join("agent-folders");
    fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix(".tmpfolders")
        .tempdir_in(&base)
        .unwrap()
}

fn dir(root: &Path, name: &str) -> String {
    let path = root.join(name);
    fs::create_dir_all(&path).unwrap();
    path.to_string_lossy().into_owned()
}

fn write_list(state: &Path, paths: &[&str]) {
    fs::create_dir_all(state).unwrap();
    let list = workspacelist::WorkspaceList {
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        launch: paths
            .first()
            .map(|path| (*path).to_owned())
            .unwrap_or_default(),
    };
    let body = serde_json::json!({ "paths": list.paths, "launch": list.launch });
    fs::write(workspacelist::workspaces_file(state), body.to_string()).unwrap();
}

fn trust_for(trusted: &[&str]) -> HashSet<String> {
    trusted.iter().map(|path| (*path).to_owned()).collect()
}

#[test]
fn folders_are_the_trusted_remembered_projects_that_exist() {
    let tmp = tempdir();
    let state = tmp.path().join("state");
    let a = dir(tmp.path(), "a");
    let b = dir(tmp.path(), "b");
    let missing = tmp.path().join("gone").to_string_lossy().into_owned();
    let current = dir(tmp.path(), "current");
    write_list(&state, &[&a, &b, &missing]);
    let trusted = trust_for(&[&a, &current]);

    let found = folders(&workspacelist::workspaces_file(&state), &current, |path| {
        trusted.contains(path)
    });
    assert_eq!(found, vec![a.clone(), current.clone()]);
}

#[test]
fn an_untrusted_or_declined_project_is_not_a_folder() {
    let tmp = tempdir();
    let state = tmp.path().join("state");
    let a = dir(tmp.path(), "a");
    let b = dir(tmp.path(), "b");
    write_list(&state, &[&a, &b]);
    let trusted = trust_for(&[&a]);

    let found = folders(&workspacelist::workspaces_file(&state), "", |path| {
        trusted.contains(path)
    });
    assert_eq!(found, vec![a]);
}

#[test]
fn folders_dedupe_by_cleaned_path_and_keep_the_lists_spelling() {
    let tmp = tempdir();
    let state = tmp.path().join("state");
    let a = dir(tmp.path(), "a");
    let a_child = Path::new(&a).join("sub");
    fs::create_dir_all(&a_child).unwrap();
    let dotted = format!("{}{}.", a, std::path::MAIN_SEPARATOR);
    write_list(&state, &[&a, &dotted]);
    let trusted = trust_for(&[&a]);

    let found = folders(&workspacelist::workspaces_file(&state), &a, |path| {
        trusted.contains(path)
    });
    assert_eq!(
        found,
        vec![a.clone()],
        "one project, the list's own spelling"
    );
}

#[test]
fn an_unreadable_list_falls_back_to_the_current_folder() {
    let tmp = tempdir();
    let state = tmp.path().join("state");
    fs::create_dir_all(&state).unwrap();
    fs::write(workspacelist::workspaces_file(&state), "{broken").unwrap();
    let current = dir(tmp.path(), "current");
    let found = folders(&workspacelist::workspaces_file(&state), &current, |_| true);
    assert_eq!(found, vec![current]);
}

#[test]
fn match_requires_an_absolute_path_that_cleans_to_a_listed_folder() {
    let tmp = tempdir();
    let a = dir(tmp.path(), "a");
    let inside = Path::new(&a).join("sub");
    fs::create_dir_all(&inside).unwrap();
    let folders = vec![a.clone()];

    assert_eq!(match_folder(&folders, &format!(" {a} ")), Some(a.clone()));
    assert_eq!(
        match_folder(&folders, &format!("{}{}.", a, std::path::MAIN_SEPARATOR)),
        Some(a.clone()),
        "a lexical . names the same folder"
    );
    assert_eq!(
        match_folder(
            &folders,
            &format!("{}{}..", inside.display(), std::path::MAIN_SEPARATOR)
        ),
        Some(a.clone()),
        "a .. that stays inside the listed folder cleans to it"
    );
    assert_eq!(match_folder(&folders, ""), None);
    assert_eq!(match_folder(&folders, "relative/path"), None);
    assert_eq!(
        match_folder(&folders, &inside.to_string_lossy()),
        None,
        "a subdirectory is not the listed project"
    );
    let parent = tmp.path().to_string_lossy().into_owned();
    assert_eq!(match_folder(&folders, &parent), None);
}

#[test]
fn match_never_opens_the_requested_path() {
    let tmp = tempdir();
    let listed = dir(tmp.path(), "listed");
    let unlisted = dir(tmp.path(), "unlisted");
    let folders = vec![listed];
    assert_eq!(
        match_folder(&folders, &unlisted),
        None,
        "an existing but unlisted folder is not a folder a schedule may read"
    );
}

#[test]
fn same_path_folds_case_where_the_filesystem_does() {
    if cfg!(windows) {
        assert!(same_path("C:\\Work\\App", "C:\\Work\\App"));
        assert!(same_path("C:\\Work\\App\\", "C:\\Work\\App"));
        assert!(same_path("C:\\Work\\App", "c:\\work\\app"));
    } else if cfg!(target_os = "macos") {
        assert!(same_path("/Work/App", "/work/app"));
    } else {
        assert!(same_path("/work/app", "/work/app"));
        assert!(!same_path("/Work/App", "/work/app"));
    }
}

#[test]
fn current_is_only_a_candidate_when_it_is_trusted_and_present() {
    let tmp = tempdir();
    let state = tmp.path().join("state");
    let current = dir(tmp.path(), "current");
    write_list(&state, &[]);
    assert!(folders(&workspacelist::workspaces_file(&state), &current, |_| false).is_empty());
    let missing = tmp.path().join("gone").to_string_lossy().into_owned();
    assert!(folders(&workspacelist::workspaces_file(&state), &missing, |_| true).is_empty());
    assert_eq!(
        folders(&workspacelist::workspaces_file(&state), &current, |_| true),
        vec![current]
    );
}
