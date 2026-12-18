use std::fs;
use std::path::{Path, PathBuf};

use reasonix_contract::agentcomposition::{self as composition, CompositionError, Definition};

use super::jail::is_local;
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

fn plant(dir: &Path, name: &str, d: &Definition) {
    fs::create_dir_all(dir).expect("definitions directory");
    write_json_file(&dir.join(format!("{name}.json")), d).expect("planted declaration");
}

/// A payload that would answer `id` if it were ever reached.
fn decoy(dir: &Path, name: &str, id: &str) {
    plant(dir, name, &definition(id));
}

fn link(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_dir(target, link)
        .or_else(|_| std::os::windows::fs::symlink_file(target, link))
        .is_ok();
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(target, link).is_ok();
    created
}

fn crosses_link(error: &PresetError) -> bool {
    matches!(
        error,
        PresetError::Composition(CompositionError::Invalid {
            detail: Some(detail)
        }) if detail == "preset path crosses a symbolic link"
    )
}

fn invalid(error: &PresetError) -> bool {
    matches!(
        error,
        PresetError::Composition(CompositionError::Invalid { .. })
    )
}

#[test]
fn one_local_segment_is_the_only_name_the_store_accepts() {
    for hostile in [
        "",
        ".",
        "..",
        "../escape",
        "..\\escape",
        "./a",
        "a/b",
        "a\\b",
        "/etc/passwd",
        "C:\\Users\\someone\\a",
        "C:a",
        "a:b",
        "-flag",
    ] {
        assert!(!is_local(hostile), "{hostile} reached the disk check");
    }
    for plain in ["alpha", "a.b", "a-b_c", "review.v2", "0"] {
        assert!(is_local(plain), "{plain} was refused");
    }
    #[cfg(windows)]
    for reserved in ["CON", "con.json", "COM1", "LPT9.txt", "NUL", "a.", "a "] {
        assert!(!is_local(reserved), "{reserved} is a reserved name");
    }
    #[cfg(windows)]
    for allowed in ["CONFIG", "COM0", "COM10", "LPTA"] {
        assert!(is_local(allowed), "{allowed} is not a reserved name");
    }
}

#[test]
fn a_declaration_is_read_through_its_own_scope_root() {
    let state = tempdir();
    let alpha = definition("user:alpha");
    plant(&user_definitions(state.path()), "alpha", &alpha);
    let store = Store::new(state.path(), None);

    let version = store.get("user:alpha").expect("declaration read");
    assert_eq!(version.definition.id, alpha.id);
    assert_eq!(
        composition::digest(&version.definition),
        composition::digest(&alpha)
    );
    assert_eq!(version.revision, composition::revision(&alpha));
}

#[test]
fn a_missing_scope_directory_answers_not_found() {
    let state = tempdir();
    let store = Store::new(state.path(), None);
    assert!(matches!(
        store.get("user:alpha"),
        Err(PresetError::NotFound)
    ));
}

#[test]
fn a_link_in_the_user_tree_is_never_followed() {
    let state = tempdir();
    let outside = tempdir();
    decoy(outside.path(), "alpha", "user:alpha");
    let definitions = user_definitions(state.path());
    fs::create_dir_all(state.path().join("agent-presets")).expect("user directory");
    if !link(outside.path(), &definitions) {
        return;
    }

    let store = Store::new(state.path(), None);
    let error = store.get("user:alpha").expect_err("the link was followed");
    assert!(crosses_link(&error), "{error}");
    assert!(outside.path().join("alpha.json").is_file());
}

#[test]
fn a_link_at_the_declaration_leaf_is_never_followed() {
    let state = tempdir();
    let outside = tempdir();
    decoy(outside.path(), "payload", "user:alpha");
    let definitions = user_definitions(state.path());
    fs::create_dir_all(&definitions).expect("definitions directory");
    if !link(
        &outside.path().join("payload.json"),
        &definitions.join("alpha.json"),
    ) {
        return;
    }

    let store = Store::new(state.path(), None);
    let error = store.get("user:alpha").expect_err("the link was followed");
    assert!(crosses_link(&error), "{error}");
    assert!(outside.path().join("payload.json").is_file());
}

#[test]
fn a_project_scope_link_is_refused_before_anything_is_opened() {
    let state = tempdir();
    let workspace = tempdir();
    let outside = tempdir();
    decoy(outside.path(), "alpha", "project:alpha");
    let definitions = workspace
        .path()
        .join(".reasonix")
        .join("agent-presets")
        .join("definitions");
    fs::create_dir_all(definitions.parent().expect("scope directory")).expect("scope directory");
    if !link(outside.path(), &definitions) {
        return;
    }

    let store = Store::new(state.path(), Some(workspace.path().to_path_buf()));
    let error = store
        .get("project:alpha")
        .expect_err("the link was followed");
    assert!(crosses_link(&error), "{error}");
    assert!(outside.path().join("alpha.json").is_file());
    assert!(
        store
            .list()
            .expect("catalog")
            .presets
            .iter()
            .all(|version| version.definition.id != "project:alpha")
    );
}

/// Go `maxDefinitionBytes`, spelled for fixtures.
const MAX_DEFINITION_BYTES: usize = 4 << 20;

#[test]
fn a_declaration_over_the_size_cap_is_refused() {
    let state = tempdir();
    let definitions = user_definitions(state.path());
    fs::create_dir_all(&definitions).expect("definitions directory");
    fs::write(
        definitions.join("big.json"),
        vec![b' '; MAX_DEFINITION_BYTES + 16],
    )
    .expect("oversized declaration");

    let store = Store::new(state.path(), None);
    let error = store.get("user:big").expect_err("the cap was skipped");
    assert!(invalid(&error), "{error}");
}

#[test]
fn a_directory_named_like_a_declaration_is_refused() {
    let state = tempdir();
    let definitions = user_definitions(state.path());
    fs::create_dir_all(definitions.join("alpha.json")).expect("shadow directory");

    let store = Store::new(state.path(), None);
    let error = store.get("user:alpha").expect_err("a directory was read");
    assert!(invalid(&error), "{error}");
}

#[test]
fn no_spelling_of_a_parent_path_reads_the_sibling_file() {
    let parent = tempdir();
    let state = parent.path().join("state");
    fs::create_dir_all(user_definitions(&state)).expect("definitions directory");
    decoy(parent.path(), "escape", "user:escape");

    let store = Store::new(state.clone(), None);
    for hostile in [
        "user:../escape",
        "user:..\\escape",
        "user:/escape",
        "user:-escape",
        "user:../../escape",
    ] {
        let error = store.get(hostile).expect_err("an escaping name was read");
        assert!(invalid(&error), "{hostile}: {error}");
    }
    assert_eq!(
        store.list().expect("catalog").presets.len(),
        composition::builtins().len()
    );
}

#[test]
fn an_identity_that_disowns_its_file_name_is_refused() {
    let state = tempdir();
    plant(
        &user_definitions(state.path()),
        "omega",
        &definition("user:gamma"),
    );

    let store = Store::new(state.path(), None);
    let error = store.get("user:omega").expect_err("the ids disagreed");
    assert!(
        matches!(
            &error,
            PresetError::Composition(CompositionError::Invalid {
                detail: Some(detail)
            }) if detail == "identity mismatch"
        ),
        "{error}"
    );
}

#[test]
fn a_declaration_that_does_not_decode_is_refused() {
    let state = tempdir();
    let definitions = user_definitions(state.path());
    fs::create_dir_all(&definitions).expect("definitions directory");
    fs::write(definitions.join("bad.json"), b"{\"schemaVersion\": 99}").expect("garbage");

    let store = Store::new(state.path(), None);
    let error = store.get("user:bad").expect_err("a broken file decoded");
    assert!(invalid(&error), "{error}");
}
