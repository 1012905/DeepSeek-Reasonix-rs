//! SESS-082: the Session filesystem adapter over the State memory Store.

use std::sync::Arc;

use chrono::{TimeZone, Timelike, Utc};
use reasonix_session::memory::FilesystemMemoryStore;
use reasonix_state::memory::{Error, Memory, Store};
use reasonix_tools::abi::{CallContext, Tool};
use reasonix_tools::builtin::memory::{ForgetTool, MemoryStore, MemoryTool, RememberTool};
use serde_json::{Value, json};

struct Fixture {
    _tmp: tempfile::TempDir,
    store: Store,
    adapter: Arc<FilesystemMemoryStore>,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().expect("temporary state root");
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace directory");
    let store = Store::store_for(tmp.path(), &workspace);
    let adapter = Arc::new(FilesystemMemoryStore::new(store.clone()));
    Fixture {
        _tmp: tmp,
        store,
        adapter,
    }
}

fn execute(tool: &dyn Tool, args: Value) -> reasonix_tools::abi::ToolResult {
    tool.execute(&CallContext::new(), &args)
}

fn remember_args() -> Value {
    json!({
        "name": "project/durable-fact.md",
        "title": "Durable   fact",
        "description": "A durable\n background fact",
        "type": " FEEDBACK ",
        "scope": " PROJECT ",
        "activation": " RELEVANT ",
        "volatility": " STABLE ",
        "subject_key": " Project.Release_Branch ",
        "expires_at": "2027-01-02T03:04:05.123456789+02:30",
        "verified": true,
        "keywords": "release durable",
        "galaxy": " release   process ",
        "importance": 3,
        "body": " **Why:** it survives.\n\n**How to apply:** read it. "
    })
}

#[test]
fn remember_search_read_list_and_forget_round_trip_on_the_real_store() {
    let f = fixture();
    let remember = RememberTool::new(f.adapter.clone());
    let memory = MemoryTool::new(f.adapter.clone());
    let forget = ForgetTool::new(f.adapter.clone());

    let saved = execute(&remember, remember_args()).unwrap();
    assert!(saved.starts_with("Saved memory id=mem-"));
    assert!(saved.contains(" revision=1 (project background) as project/durable-fact.md "));
    assert!(saved.ends_with(
        "(it applies now and its derived index loads automatically in future sessions)."
    ));

    let fact = f
        .store
        .read("project/durable-fact.md")
        .expect("read saved fact")
        .expect("saved fact exists");
    assert_eq!(fact.name, "durable-fact");
    assert_eq!(fact.revision, 1);
    assert_eq!(fact.fact_type.as_str(), "feedback");
    assert_eq!(fact.resolved_scope().as_str(), "project");
    assert_eq!(fact.activation.unwrap().as_str(), "relevant");
    assert_eq!(fact.volatility.unwrap().as_str(), "stable");
    assert_eq!(fact.subject_key, "project.release_branch");
    assert_eq!(fact.galaxy, "release process");
    assert_eq!(fact.resolved_importance(), 3);
    assert_eq!(
        fact.expires_at,
        Some(
            Utc.with_ymd_and_hms(2027, 1, 2, 0, 34, 5)
                .unwrap()
                .with_nanosecond(123_456_789)
                .unwrap()
        )
    );
    assert!(fact.last_verified_at.is_some());
    assert_eq!(
        fact.body.as_bytes(),
        b"**Why:** it survives.\n\n**How to apply:** read it."
    );

    let search = execute(
        &memory,
        json!({"operation": "search", "query": "durable survives", "type": "feedback", "scope": "project"}),
    )
    .unwrap();
    assert!(search.starts_with("Memory search results for \"durable survives\":"));
    assert!(search.contains("1. score="));
    assert!(search.contains(&format!("id={} revision=1 name=durable-fact", fact.id)));
    assert!(search.contains("scope=project type=feedback state=clear title=Durable fact"));
    assert!(search.contains("reference: project/durable-fact.md"));
    assert!(search.contains("description: A durable background fact"));
    assert!(search.ends_with(
        "Use operation=\"read\" with a stable memory id to inspect the full saved fact."
    ));

    let read = execute(
        &memory,
        json!({"operation": "read", "name": "project/durable-fact.md"}),
    )
    .unwrap();
    assert!(read.starts_with("Memory durable-fact\n"));
    assert!(read.contains("title: Durable fact\nscope: project\ntype: feedback\n"));
    assert!(read.contains("galaxy: release process\nimportance: 3\nstate: clear\n"));
    assert!(read.ends_with("**Why:** it survives.\n\n**How to apply:** read it."));
    let plain = f.store.read(&fact.id).unwrap().unwrap();
    assert_eq!(plain.uses, 0);
    let after_read = f
        .store
        .list_active()
        .unwrap()
        .facts
        .into_iter()
        .find(|memory| memory.id == fact.id)
        .unwrap();
    assert_eq!(after_read.uses, 1);
    assert!(after_read.last_used_at.is_some());

    let list = execute(
        &memory,
        json!({"operation": "list", "type": " FEEDBACK ", "scope": " PROJECT "}),
    )
    .unwrap();
    assert_eq!(
        list,
        format!(
            "Saved memories:\n- [Durable fact](durable-fact.md) reference=project/durable-fact.md id={} revision=1 scope=project type=feedback - A durable background fact",
            fact.id
        )
    );

    let forgot = execute(&forget, json!({"name": "project/durable-fact.md"})).unwrap();
    assert_eq!(
        forgot,
        "Forgot memory \"project/durable-fact.md\" (it no longer applies and will not load in future sessions; archived from project/durable-fact.md)."
    );
    assert!(f.store.read("project/durable-fact.md").unwrap().is_none());
    assert_eq!(
        execute(&memory, json!({"operation": "list"})).unwrap(),
        "No saved memories found."
    );
}

#[test]
fn remember_name_derivation_uses_explicit_then_title_then_description() {
    let f = fixture();
    let remember = RememberTool::new(f.adapter.clone());
    for (extra, want) in [
        (
            json!({"name": " Explicit/Name.md ", "title": "Ignored title"}),
            "explicit-name",
        ),
        (
            json!({"title": "Title   Derived Name"}),
            "title-derived-name",
        ),
        (json!({}), "description-derived-name"),
    ] {
        let mut args = json!({"description": "Description Derived Name", "body": "body"});
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        execute(&remember, args).unwrap();
        assert!(f.store.read(want).unwrap().is_some(), "{want} must exist");
    }
}

#[test]
fn id_updates_keep_the_name_and_preserve_typed_revision_conflicts() {
    let f = fixture();
    let remember = RememberTool::new(f.adapter.clone());
    execute(
        &remember,
        json!({
            "name": "global/kept-name.md",
            "title": "Original title",
            "description": "original",
            "body": "original body",
            "expires_at": "2027-01-02"
        }),
    )
    .unwrap();
    let original = f.store.read("global/kept-name.md").unwrap().unwrap();
    assert_eq!(original.resolved_scope().as_str(), "global");

    let updated = execute(
        &remember,
        json!({
            "id": original.id,
            "expected_revision": 1,
            "title": "A new title that must not rename the fact",
            "description": "updated",
            "body": "updated body",
            "expires_at": " NeVeR "
        }),
    )
    .unwrap();
    assert!(updated.contains("revision=2 (global background) as global/kept-name.md"));
    let updated = f.store.read("global/kept-name.md").unwrap().unwrap();
    assert_eq!(updated.name, "kept-name");
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.expires_at, None);

    let error = execute(
        &remember,
        json!({
            "id": original.id,
            "expected_revision": 1,
            "description": "stale",
            "body": "stale body"
        }),
    )
    .unwrap_err();
    let state_error = error
        .downcast_ref::<Error>()
        .expect("the State error identity survives the port");
    assert_eq!(state_error.code(), "memory.revision_conflict");
    assert!(matches!(
        state_error,
        Error::RevisionConflict {
            expected: 1,
            found: 2
        }
    ));
}

#[test]
fn date_only_expiry_and_state_normalization_are_applied_by_the_adapter() {
    let f = fixture();
    let remember = RememberTool::new(f.adapter.clone());
    execute(
        &remember,
        json!({
            "description": "normalized fact",
            "body": "body",
            "type": "CONSTRAINT",
            "activation": " PINNED ",
            "volatility": " EVERGREEN ",
            "subject_key": " User..Response__Style ",
            "galaxy": " a   very long galaxy name ",
            "importance": 99,
            "expires_at": "2028-02-29"
        }),
    )
    .unwrap();
    let fact = f.store.read("normalized-fact").unwrap().unwrap();
    assert_eq!(fact.fact_type.as_str(), "constraint");
    assert_eq!(fact.activation.unwrap().as_str(), "pinned");
    assert_eq!(fact.volatility.unwrap().as_str(), "evergreen");
    assert_eq!(fact.subject_key, "user.response__style");
    assert_eq!(fact.galaxy, "a very long galaxy name");
    assert_eq!(fact.resolved_importance(), 3);
    assert_eq!(
        fact.expires_at,
        Some(Utc.with_ymd_and_hms(2028, 2, 29, 0, 0, 0).unwrap())
    );
}

#[test]
fn memory_availability_checks_only_the_project_store_directory() {
    let tmp = tempfile::tempdir().expect("temporary global memory");
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut store = Store::new(tmp.path().join("memory/project"));
    store.dir.clear();
    store.global_dir = tmp.path().join("memory/global");
    let adapter = Arc::new(FilesystemMemoryStore::new(store.clone()));
    assert!(!adapter.project_store_available());
    let memory = MemoryTool::new(adapter.clone());
    assert_eq!(
        execute(&memory, json!({"operation": "search", "query": "anything"})).unwrap(),
        "Memory store is unavailable."
    );
    assert_eq!(
        execute(&memory, json!({"operation": "list"})).unwrap(),
        "Memory store is unavailable."
    );

    let remember = RememberTool::new(adapter);
    let output = execute(
        &remember,
        json!({
            "name": "global/global-only.md",
            "description": "global despite no project directory",
            "body": "body",
            "scope": "global"
        }),
    )
    .unwrap();
    assert!(output.contains("(global background) as global/global-only.md"));
    assert!(store.read("global/global-only.md").unwrap().is_some());
}

#[test]
fn zero_store_keeps_recall_unavailable_and_preserves_state_write_errors() {
    let adapter = Arc::new(FilesystemMemoryStore::new(Store::default()));
    assert!(!adapter.project_store_available());
    let memory = MemoryTool::new(adapter.clone());
    assert_eq!(
        execute(&memory, json!({"operation": "list"})).unwrap(),
        "Memory store is unavailable."
    );

    let remember = RememberTool::new(adapter.clone());
    let forget = ForgetTool::new(adapter);
    let errors = [
        execute(
            &remember,
            json!({"name": "disabled.md", "description": "disabled", "body": "body"}),
        )
        .unwrap_err(),
        execute(&forget, json!({"name": "disabled.md"})).unwrap_err(),
    ];
    for error in errors {
        let state_error = error
            .downcast_ref::<Error>()
            .expect("the State error identity survives the port");
        assert!(matches!(state_error, Error::StoreUnavailable));
        assert_eq!(
            state_error.to_string(),
            "memory store unavailable (no user config dir)"
        );
    }
}

#[test]
fn adapter_keeps_body_bytes_until_the_string_tool_boundary() {
    let f = fixture();
    let saved = f
        .store
        .save(Memory {
            name: "binary-body".to_owned(),
            description: "invalid UTF-8 body".to_owned(),
            body: b"body\xfftail".to_vec().into(),
            ..Memory::default()
        })
        .expect("save arbitrary body bytes");
    assert_eq!(saved.memory.body.as_bytes(), b"body\xfftail");

    let record = f
        .adapter
        .read_and_record_use("binary-body")
        .expect("adapter read")
        .expect("fact exists");
    assert_eq!(record.body, b"body\xfftail");

    let memory = MemoryTool::new(f.adapter);
    let output = execute(&memory, json!({"operation": "read", "name": "binary-body"})).unwrap();
    assert!(output.ends_with("\n\nbody\u{fffd}tail"));
}

#[test]
fn adapter_uses_state_slugging_and_authoritative_no_hit_rendering() {
    let f = fixture();
    assert_eq!(f.adapter.slug("Prefers Tabs!"), "prefers-tabs");
    let memory = MemoryTool::new(f.adapter);
    let output = execute(&memory, json!({"operation": "search", "query": "missing"})).unwrap();
    assert_eq!(
        output,
        "No saved memories matched \"missing\".\n\n0 results does not prove the fact was never recorded. Try:\n1. Retry with 1-3 distinctive terms (function name, task id, rare phrase) instead of a long generic sentence.\n2. For exact literals that punctuation splits (URLs, ports, file paths, command flags), search one distinctive token or inspect the memory directory directly.\n3. For verbatim original wording or exact command output, use the history tool; saved memories may paraphrase."
    );
    assert!(!output.contains("Use operation=\"read\""));
}

#[test]
fn forget_preliminary_read_does_not_record_usage() {
    let f = fixture();
    let remember = RememberTool::new(f.adapter.clone());
    let forget = ForgetTool::new(f.adapter);
    execute(
        &remember,
        json!({
            "name": "project/no-usage.md",
            "description": "forget without reinforcement",
            "body": "body"
        }),
    )
    .unwrap();

    execute(&forget, json!({"name": "project/no-usage.md"})).unwrap();

    assert!(f.store.read("project/no-usage.md").unwrap().is_none());
    assert!(!f.store.dir.join(".usage.json").exists());
}

#[test]
fn adapter_reports_archive_paths_and_read_failures_without_prose_classification() {
    let f = fixture();
    let remember = RememberTool::new(f.adapter.clone());
    execute(
        &remember,
        json!({"name": "project/archive-me.md", "description": "archive", "body": "body"}),
    )
    .unwrap();
    let outcome = f.adapter.archive("project/archive-me.md").unwrap();
    assert!(outcome.archived);
    assert!(!f.adapter.archive("project/archive-me.md").unwrap().archived);

    let project_file = f.store.dir.join("not-a-directory");
    std::fs::write(&project_file, b"file").unwrap();
    let mut broken = Store::new(project_file);
    broken.global_dir = f.store.global_dir.clone();
    let adapter = FilesystemMemoryStore::new(broken);
    let error = adapter.read_and_record_use("anything").unwrap_err();
    assert!(error.downcast_ref::<Error>().is_some());
}
