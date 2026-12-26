use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reasonix_contract::agentcomposition::{self as composition, Definition};
use reasonix_core::filelock::FileLockError;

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

fn user_definitions(state: &Path) -> PathBuf {
    state.join("agent-presets").join("definitions")
}

fn write_settings(state: &Path, body: &serde_json::Value) {
    fs::create_dir_all(state.join("agent-presets")).expect("user directory");
    fs::write(
        state.join("agent-presets").join("settings.json"),
        serde_json::to_vec(body).expect("encoded"),
    )
    .expect("settings");
}

#[test]
fn the_revision_the_store_answers_is_the_contracts_digest() {
    let state = tempdir();
    let alpha = definition("user:alpha");
    fs::create_dir_all(user_definitions(state.path())).expect("definitions");
    write_json_file(&user_definitions(state.path()).join("alpha.json"), &alpha).expect("planted");

    let version = Store::new(state.path(), None)
        .get("user:alpha")
        .expect("declaration read");
    assert_eq!(version.revision, composition::revision(&alpha));
    assert_eq!(version.revision, composition::digest(&alpha));
}

#[test]
fn the_written_declaration_is_indented_newline_terminated_and_owner_only() {
    let state = tempdir();
    let store = Store::new(state.path(), None);
    let _guard = store
        .lock_declaration("user:alpha")
        .expect("declaration lock");
    let definitions = user_definitions(state.path());
    let path = definitions.join("alpha.json");
    write_json_file(&path, &definition("user:alpha")).expect("written");

    let text = String::from_utf8(fs::read(&path).expect("read back")).expect("utf-8");
    assert!(text.ends_with("}\n"), "{text}");
    assert!(text.contains("\n  \"id\": \"user:alpha\""), "{text}");
    assert!(!text.contains('\r'), "a CRLF file is not what Go wrote");
    let residue: Vec<String> = fs::read_dir(&definitions)
        .expect("definitions")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "alpha.json" && !name.ends_with(".lock"))
        .collect();
    assert!(residue.is_empty(), "a temp file survived: {residue:?}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).expect("mode").permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&definitions)
                .expect("mode")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    assert_eq!(
        store.get("user:alpha").expect("read back").definition.id,
        "user:alpha"
    );
}

#[test]
fn a_held_declaration_lock_keeps_the_file_lock_identity() {
    let state = tempdir();
    let store = Store::new(state.path(), None);
    let held = store.lock_declaration("user:alpha").expect("first lock");
    assert!(
        user_definitions(state.path())
            .join("alpha.json.lock")
            .is_file(),
        "Go keys the lock beside the declaration"
    );

    let started = Instant::now();
    let error = store
        .lock_declaration("user:alpha")
        .expect_err("two writers answered");
    assert!(
        matches!(error, PresetError::Lock(FileLockError::DeadlineExceeded)),
        "{error}"
    );
    assert!(
        started.elapsed() >= Duration::from_secs(4),
        "the deadline is Go's five seconds, not a poll count"
    );
    drop(held);
    drop(store.lock_declaration("user:alpha").expect("released lock"));
}

#[test]
fn a_project_declaration_locks_inside_the_user_directory() {
    let state = tempdir();
    let workspace = tempdir();
    let store = Store::new(state.path(), Some(workspace.path().to_path_buf()));
    let _held = store
        .lock_declaration("project:alpha")
        .expect("project lock");

    let declaration = workspace
        .path()
        .join(".reasonix")
        .join("agent-presets")
        .join("definitions")
        .join("alpha.json");
    let digest = composition::digest(&declaration.to_string_lossy().into_owned());
    assert!(
        state
            .path()
            .join("agent-presets")
            .join("project-locks")
            .join(format!("{digest}.lock"))
            .is_file()
    );
    assert_eq!(
        fs::read_dir(workspace.path()).expect("workspace").count(),
        0
    );
}

#[test]
fn the_builtin_scope_has_no_file_to_lock() {
    let state = tempdir();
    let store = Store::new(state.path(), None);

    assert!(store.get("builtin:general").is_ok());
    assert!(matches!(
        store.get("builtin:none"),
        Err(PresetError::NotFound)
    ));
    let error = store
        .lock_declaration("builtin:general")
        .expect_err("a built-in is read-only");
    assert!(matches!(error, PresetError::ReadOnly), "{error}");
    assert!(
        !state.path().join("agent-presets").exists(),
        "refusing the scope still created it"
    );
}

#[test]
fn the_workspace_choice_beats_the_stored_default() {
    let state = tempdir();
    let workspace = tempdir();
    let key = workspace.path().to_string_lossy().into_owned();
    write_settings(
        state.path(),
        &serde_json::json!({
            "default": "builtin:minimal",
            "workspaces": { key: "builtin:general" },
        }),
    );

    let bound = Store::new(state.path(), Some(workspace.path().to_path_buf()));
    assert_eq!(
        bound.default_id().expect("workspace choice"),
        "builtin:general"
    );
    let other = Store::new(state.path(), Some(PathBuf::from("Z:\\elsewhere")));
    assert_eq!(
        other.default_id().expect("global choice"),
        "builtin:minimal"
    );
}

#[test]
fn an_absent_or_null_key_leaves_the_shipped_default_standing() {
    let state = tempdir();
    let store = Store::new(state.path(), None);

    write_settings(state.path(), &serde_json::json!({}));
    assert_eq!(store.default_id().expect("seeded"), "builtin:general");
    write_settings(state.path(), &serde_json::json!({ "default": null }));
    assert_eq!(store.default_id().expect("seeded"), "builtin:general");
    write_settings(state.path(), &serde_json::json!({ "default": "" }));
    assert_eq!(store.default_id().expect("cleared"), "");
}

#[test]
fn a_store_without_a_root_reads_nothing_and_creates_nothing() {
    let missing = tempdir().path().join("never-created");
    let store = Store::new(missing.clone(), None);

    assert!(matches!(
        store.get("user:alpha"),
        Err(PresetError::NotFound)
    ));
    assert!(!missing.exists());
}

fn settings_path(state: &Path) -> PathBuf {
    state.join("agent-presets").join("settings.json")
}

fn plant_user_declaration(state: &Path, name: &str, id: &str) {
    fs::create_dir_all(user_definitions(state)).expect("definitions");
    write_json_file(
        &user_definitions(state).join(format!("{name}.json")),
        &definition(id),
    )
    .expect("planted");
}

fn plant_project_declaration(workspace: &Path, name: &str, id: &str) {
    let definitions = workspace
        .join(".reasonix")
        .join("agent-presets")
        .join("definitions");
    fs::create_dir_all(&definitions).expect("project definitions");
    write_json_file(&definitions.join(format!("{name}.json")), &definition(id)).expect("planted");
}

/// Go `SetDefault`'s global arm: the choice lands in the settings file the read
/// side consults, in the shape Go's `writeJSON` gives it.
#[test]
fn setting_the_global_default_writes_the_choice_the_read_side_consults() {
    let state = tempdir();
    let store = Store::new(state.path(), None);
    plant_user_declaration(state.path(), "alpha", "user:alpha");

    store
        .set_default("user:alpha", false)
        .expect("global default written");

    assert_eq!(
        store.default_id().expect("read back"),
        "user:alpha",
        "the setter wrote a file the getter cannot use"
    );
    let body = fs::read_to_string(settings_path(state.path())).expect("settings");
    assert!(body.contains("\n  \"default\": \"user:alpha\""), "{body}");
    assert!(
        body.contains("\"defaultChosen\": true"),
        "Go marks an explicit choice: {body}"
    );
    assert!(
        !body.contains("workspaces"),
        "an empty map is omitted as Go omits it: {body}"
    );
    assert!(body.ends_with("}\n"), "{body}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(settings_path(state.path()))
                .expect("mode")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

/// Go keys the settings write beside the file it edits, through the same
/// acquire as a declaration, so no second write path exists.
#[test]
fn the_default_setter_locks_the_sibling_of_the_settings_file() {
    let state = tempdir();
    let store = Store::new(state.path(), None);

    store
        .set_default("builtin:minimal", false)
        .expect("global default written");

    let directory = state.path().join("agent-presets");
    assert!(
        directory.join("settings.json.lock").is_file(),
        "Go takes <settings>.lock, not a separate lock root"
    );
    let residue: Vec<String> = fs::read_dir(&directory)
        .expect("user directory")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "settings.json" && name != "settings.json.lock")
        .collect();
    assert!(residue.is_empty(), "a temp file survived: {residue:?}");
}

/// Go stores one map keyed by the workspace root, so a choice made here cannot
/// answer for another root — nor for the empty key an unbound store reads.
#[test]
fn a_workspace_choice_leaves_the_global_default_and_the_other_roots() {
    let state = tempdir();
    let workspace = tempdir();
    let elsewhere = tempdir();
    let store = Store::new(state.path(), Some(workspace.path().to_path_buf()));
    plant_user_declaration(state.path(), "alpha", "user:alpha");

    store
        .set_default("user:alpha", false)
        .expect("global default written");
    store
        .set_default("builtin:minimal", true)
        .expect("workspace default written");

    assert_eq!(
        store.default_id().expect("workspace choice"),
        "builtin:minimal"
    );
    let unbound = Store::new(state.path(), None);
    assert_eq!(
        unbound.default_id().expect("empty workspace key"),
        "user:alpha",
        "an unbound store read the workspace entry keyed by the empty string"
    );
    let other = Store::new(state.path(), Some(elsewhere.path().to_path_buf()));
    assert_eq!(
        other.default_id().expect("other workspace"),
        "user:alpha",
        "the choice crossed roots"
    );
    let body = fs::read_to_string(settings_path(state.path())).expect("settings");
    assert!(
        body.contains("\"default\": \"user:alpha\""),
        "the workspace arm rewrote the global key: {body}"
    );
    assert!(
        body.contains("\"defaultChosen\": true"),
        "the workspace arm dropped Go's marker: {body}"
    );
}

/// The refusal identity is what a caller tells apart, and nothing is written
/// before it is decided.
#[test]
fn a_refused_default_leaves_the_settings_file_byte_identical() {
    let state = tempdir();
    let workspace = tempdir();
    let store = Store::new(state.path(), Some(workspace.path().to_path_buf()));
    plant_user_declaration(state.path(), "alpha", "user:alpha");
    // Go asks `Get` first, so a project identity has to be readable for the
    // scope guard to be the refusal the caller sees.
    plant_project_declaration(workspace.path(), "beta", "project:beta");
    store
        .set_default("user:alpha", false)
        .expect("baseline written");
    let before = fs::read(settings_path(state.path())).expect("baseline bytes");

    let unknown = store
        .set_default("user:ghost", false)
        .expect_err("no such identity");
    assert!(matches!(unknown, PresetError::NotFound), "{unknown}");
    let unknown_builtin = store
        .set_default("builtin:none", false)
        .expect_err("no such built-in");
    assert!(
        matches!(unknown_builtin, PresetError::NotFound),
        "{unknown_builtin}"
    );
    let project_global = store
        .set_default("project:beta", false)
        .expect_err("a project preset has no global standing");
    assert!(
        matches!(
            project_global,
            PresetError::Composition(composition::CompositionError::Invalid { .. })
        ),
        "{project_global}"
    );
    let unbound_workspace = Store::new(state.path(), None)
        .set_default("user:alpha", true)
        .expect_err("no workspace to key the choice on");
    assert!(
        matches!(
            unbound_workspace,
            PresetError::Composition(composition::CompositionError::Invalid { .. })
        ),
        "{unbound_workspace}"
    );

    assert_eq!(
        fs::read(settings_path(state.path())).expect("read back"),
        before,
        "a refusal edited the choice"
    );
}

/// A shipped built-in answers `Get`, so it is a legal default; only an identity
/// nothing answers is refused. A store that never wrote one creates nothing.
#[test]
fn a_shipped_builtin_is_a_legal_default_and_a_refusal_creates_no_file() {
    let state = tempdir();
    let store = Store::new(state.path(), None);

    store
        .set_default("builtin:general", false)
        .expect("built-in default written");
    assert_eq!(store.default_id().expect("read back"), "builtin:general");

    let fresh = tempdir();
    let untouched = Store::new(fresh.path(), None);
    let error = untouched
        .set_default("user:ghost", false)
        .expect_err("nothing answers this identity");
    assert!(matches!(error, PresetError::NotFound), "{error}");
    assert!(
        !settings_path(fresh.path()).exists(),
        "the refusal wrote the settings file"
    );
    assert!(
        !fresh.path().join("agent-presets").exists(),
        "the refusal wrote or prepared the user scope"
    );
}

/// A project identity is a legal default only for the workspace that holds it,
/// keyed by that root's own spelling; the catalog must then answer it.
#[test]
fn a_project_preset_is_a_workspace_default_and_survives_the_round_trip() {
    let state = tempdir();
    let workspace = tempdir();
    plant_project_declaration(workspace.path(), "beta", "project:beta");
    let store = Store::new(state.path(), Some(workspace.path().to_path_buf()));

    store
        .set_default("project:beta", true)
        .expect("workspace default written");

    assert_eq!(store.default_id().expect("read back"), "project:beta");
    let listed = store.list().expect("catalog");
    assert_eq!(listed.default, "project:beta");
    assert!(
        listed
            .presets
            .iter()
            .any(|version| version.definition.id == "project:beta"),
        "the catalog does not list the default it records: {:?}",
        listed.presets
    );
    assert!(
        listed
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code != composition::UNAVAILABLE_CODE),
        "the chosen default reads unavailable: {:?}",
        listed.diagnostics
    );
}
