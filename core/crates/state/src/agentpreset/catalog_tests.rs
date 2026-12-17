use std::fs;
use std::path::{Path, PathBuf};

use reasonix_contract::agentcomposition::{self as composition, Definition};

use super::Catalog;
use super::store::{PresetError, Store, write_json_file};

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp dir")
}

fn definition(id: &str) -> Definition {
    let mut d = composition::builtins()
        .into_iter()
        .next()
        .expect("a built-in preset");
    d.id = id.to_owned();
    d
}

fn plant(scope: &Path, name: &str, id: &str) {
    fs::create_dir_all(scope).expect("definitions directory");
    write_json_file(&scope.join(format!("{name}.json")), &definition(id)).expect("planted");
}

fn user_scope(state: &Path) -> PathBuf {
    state.join("agent-presets").join("definitions")
}

fn project_scope(workspace: &Path) -> PathBuf {
    workspace
        .join(".reasonix")
        .join("agent-presets")
        .join("definitions")
}

fn ids(catalog: &Catalog) -> Vec<String> {
    catalog
        .presets
        .iter()
        .map(|version| version.definition.id.clone())
        .collect()
}

#[test]
fn nothing_written_yet_still_answers_the_shipped_default() {
    let state = tempdir();
    let catalog = Store::new(state.path(), None).list().expect("catalog");

    assert_eq!(catalog.default, "builtin:general");
    assert_eq!(ids(&catalog), vec!["builtin:general", "builtin:minimal"]);
    assert!(catalog.diagnostics.is_empty(), "{:?}", catalog.diagnostics);
    assert!(catalog.modules.is_none());
}

#[test]
fn every_scope_is_listed_by_the_identity_it_answers() {
    let state = tempdir();
    let workspace = tempdir();
    plant(&user_scope(state.path()), "zeta", "user:zeta");
    plant(&user_scope(state.path()), "alpha", "user:alpha");
    plant(&project_scope(workspace.path()), "beta", "project:beta");

    let store = Store::new(state.path(), Some(workspace.path().to_path_buf()));
    let mut expected: Vec<String> = composition::builtins().into_iter().map(|d| d.id).collect();
    expected.extend(["project:beta", "user:alpha", "user:zeta"].map(str::to_owned));
    expected.sort();
    assert_eq!(ids(&store.list().expect("catalog")), expected);
}

#[test]
fn the_project_scope_stands_down_without_a_workspace() {
    let state = tempdir();
    let workspace = tempdir();
    plant(&project_scope(workspace.path()), "beta", "project:beta");

    let catalog = Store::new(state.path(), None).list().expect("catalog");
    assert!(
        ids(&catalog).iter().all(|id| !id.starts_with("project:")),
        "{:?}",
        ids(&catalog)
    );
}

#[test]
fn a_broken_declaration_is_reported_instead_of_dropping_the_catalog() {
    let state = tempdir();
    let definitions = user_scope(state.path());
    fs::create_dir_all(&definitions).expect("definitions directory");
    fs::write(
        definitions.join("bad.json"),
        b"{\"schemaVersion\": \"nope\"}",
    )
    .expect("broken");
    plant(&definitions, "alpha", "user:alpha");

    let catalog = Store::new(state.path(), None).list().expect("catalog");
    assert_eq!(
        ids(&catalog).last().expect("a declared preset"),
        "user:alpha"
    );
    let reported = catalog
        .diagnostics
        .iter()
        .find(|d| d.module == "user:bad")
        .expect("the broken declaration was dropped silently");
    assert_eq!(reported.code, "agent_composition.invalid");
    assert!(!reported.detail.is_empty());
}

#[test]
fn a_default_nothing_answers_carries_its_own_diagnostic() {
    let state = tempdir();
    fs::create_dir_all(state.path().join("agent-presets")).expect("user directory");
    fs::write(
        state.path().join("agent-presets").join("settings.json"),
        br#"{"default":"user:gone"}"#,
    )
    .expect("settings");

    let catalog = Store::new(state.path(), None).list().expect("catalog");
    assert_eq!(catalog.default, "user:gone");
    let diagnostic = catalog
        .diagnostics
        .iter()
        .find(|d| d.code == composition::UNAVAILABLE_CODE)
        .expect("no unavailable report");
    assert_eq!(diagnostic.module, "user:gone");
    assert_eq!(
        diagnostic.detail,
        "The selected default is unavailable. Select an available default explicitly."
    );
    assert_eq!(catalog.presets.len(), composition::builtins().len());
}

#[test]
fn settings_that_do_not_parse_are_a_store_failure() {
    let state = tempdir();
    fs::create_dir_all(state.path().join("agent-presets")).expect("user directory");
    fs::write(
        state.path().join("agent-presets").join("settings.json"),
        b"{\"default\":",
    )
    .expect("settings");

    let error = Store::new(state.path(), None)
        .list()
        .expect_err("a torn settings file was read");
    assert!(matches!(error, PresetError::Malformed { .. }), "{error}");
}

#[test]
fn only_json_files_below_definitions_are_presets() {
    let state = tempdir();
    let definitions = user_scope(state.path());
    fs::create_dir_all(&definitions).expect("definitions directory");
    fs::write(definitions.join("notes.txt"), b"{}").expect("not a preset");
    fs::create_dir_all(definitions.join("pack.json")).expect("shadow directory");
    fs::write(definitions.join(".hidden.json"), b"not even json").expect("hidden");

    let catalog = Store::new(state.path(), None).list().expect("catalog");
    let listed = ids(&catalog);
    assert_eq!(listed, vec!["builtin:general", "builtin:minimal"]);
    assert!(
        catalog
            .diagnostics
            .iter()
            .any(|d| d.module == "user:.hidden"),
        "{:?}",
        catalog.diagnostics
    );
}

#[test]
fn the_catalog_body_carries_the_mirrored_field_names() {
    let state = tempdir();
    plant(&user_scope(state.path()), "alpha", "user:alpha");

    let catalog = Store::new(state.path(), None).list().expect("catalog");
    let body = serde_json::to_value(&catalog).expect("serializable");
    assert_eq!(
        body.get("presets").and_then(|v| v.as_array()).map(Vec::len),
        Some(catalog.presets.len())
    );
    assert!(body.get("default").and_then(|v| v.as_str()).is_some());
    assert_eq!(body.get("diagnostics").map(|v| v.is_array()), Some(true));
    assert!(
        body.get("modules").is_none(),
        "an empty module map was sent"
    );
    let first = &body["presets"][0];
    assert!(first.get("definition").is_some());
    assert_eq!(first.get("revision").map(|v| v.is_string()), Some(true));
}

#[test]
fn a_catalog_survives_a_state_root_that_does_not_exist() {
    let missing = tempdir().path().join("never-created");
    let store = Store::new(missing.clone(), None);

    let catalog = store.list().expect("catalog");
    assert_eq!(catalog.default, "builtin:general");
    assert!(matches!(
        store.get("user:alpha"),
        Err(PresetError::NotFound)
    ));
}
