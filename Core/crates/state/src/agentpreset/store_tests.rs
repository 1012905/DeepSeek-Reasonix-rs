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
