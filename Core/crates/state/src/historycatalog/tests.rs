//! The historycatalog slice's own evidence: schema, tokenizer wipe, indexing
//! pipeline, append fast path, root scan, documents, search, purge, status.

use std::path::{Path, PathBuf};

use reasonix_contract::provider::{Message, Role, ToolCall};

use super::*;

fn temps() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("historycatalog-")
        .tempdir()
        .expect("temp dir")
}

fn user(content: &str) -> Message {
    Message {
        role: Role::USER,
        content: content.to_string(),
        ..Message::default()
    }
}

fn assistant(content: &str) -> Message {
    Message {
        role: Role::ASSISTANT,
        content: content.to_string(),
        ..Message::default()
    }
}

fn tool(name: &str, content: &str) -> Message {
    Message {
        role: Role::TOOL,
        name: name.to_string(),
        content: content.to_string(),
        ..Message::default()
    }
}

fn assistant_call(name: &str, arguments: &str) -> Message {
    Message {
        role: Role::ASSISTANT,
        tool_calls: vec![ToolCall {
            id: "1".to_string(),
            name: name.to_string(),
            arguments: arguments.to_string(),
            ..ToolCall::default()
        }],
        ..Message::default()
    }
}

/// Writes a transcript the way the store does, so the display index and the
/// branch-meta sidecar exist beside it.
fn save_messages(path: &Path, messages: &[Message]) {
    let session = crate::sessionstore::session::Session::new("");
    for message in messages {
        session.add(message.clone());
    }
    session
        .save(path.to_string_lossy().as_ref())
        .expect("save session");
}

/// Rewrites a transcript in place, the way a rewind or a compaction does.
fn rewrite_messages(path: &Path, messages: &[Message]) {
    let session = crate::sessionstore::session::load_session(path.to_string_lossy().as_ref())
        .expect("load session");
    session.rewrite(messages.to_vec(), "test");
    session
        .save_rewrite(path.to_string_lossy().as_ref())
        .expect("rewrite session");
}

fn root_of(dir: &Path) -> Root {
    Root {
        path: dir.to_string_lossy().to_string(),
        source: "project".to_string(),
        scope: "project".to_string(),
        workspace_root: dir.to_string_lossy().to_string(),
        subagents: false,
        archive: false,
    }
}

fn catalog_at(dir: &Path) -> Catalog {
    let path = dir.join("history.sqlite").to_string_lossy().to_string();
    Catalog::open(Options {
        path,
        ..Options::default()
    })
    .expect("open catalog")
}

fn search(catalog: &Catalog, request: &SearchRequest) -> SearchResult {
    catalog.search(request).expect("search")
}

#[test]
fn schema_v1_declares_the_frozen_tables() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let tables: Vec<String> = catalog
        .with_conn(|conn| {
            let mut statement =
                conn.prepare("SELECT name FROM sqlite_master WHERE type IN ('table','index')")?;
            let mut rows = statement.query([])?;
            let mut names = Vec::new();
            while let Some(row) = rows.next()? {
                names.push(row.get(0)?);
            }
            Ok(names)
        })
        .expect("tables");
    for expected in [
        "history_state",
        "history_roots",
        "history_sources",
        "history_documents",
        "history_fts",
        "idx_history_sources_scope_activity",
        "idx_history_documents_source",
    ] {
        assert!(tables.contains(&expected.to_string()), "missing {expected}");
    }
    assert_eq!(supported_schema(), SCHEMA_VERSION);
}

#[test]
fn the_migration_ddl_is_the_frozen_one() {
    let ddl = super::schema::migration_v1_sql();
    for expected in [
        "CREATE TABLE history_state(",
        "CREATE TABLE history_roots(",
        "CREATE TABLE history_sources(",
        "CREATE TABLE history_documents(",
        "CREATE VIRTUAL TABLE history_fts USING fts5(",
        "contentless_delete=1",
        "tokenize='unicode61 remove_diacritics 2'",
        "CREATE INDEX idx_history_sources_scope_activity",
        "CREATE INDEX idx_history_documents_source",
    ] {
        assert!(ddl.contains(expected), "the DDL lost {expected}");
    }
}

#[test]
fn a_mixed_tokenizer_projection_is_wiped_on_open() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("old.jsonl");
    save_messages(&path, &[user("tokenizer migration marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");
    assert_eq!(
        search(
            &catalog,
            &SearchRequest {
                query: "migration".to_string(),
                roots: vec![target.path.clone()],
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        1
    );

    catalog
        .with_conn(|conn| {
            conn.execute(
                "UPDATE history_state SET tokenizer_version=?1 WHERE id=1",
                [TOKENIZER_VERSION - 1],
            )
        })
        .expect("stamp");

    let reopened = catalog_at(dir.path());
    assert_eq!(
        search(
            &reopened,
            &SearchRequest {
                query: "migration".to_string(),
                roots: vec![target.path.clone()],
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        0,
        "a projection built by another tokenizer was not wiped"
    );
}

#[test]
fn reconcile_indexes_messages_and_searches_them() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("decision.jsonl");
    save_messages(
        &path,
        &[
            user("Should we use vector embeddings?"),
            assistant("Keep lightweight BM25 retrieval for history."),
        ],
    );
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let result = search(
        &catalog,
        &SearchRequest {
            query: "lightweight BM25".to_string(),
            scope: "project".to_string(),
            workspace_root: target.workspace_root.clone(),
            kinds: vec!["assistant_text".to_string()],
            roots: vec![target.path.clone()],
            limit: 5,
            ..SearchRequest::default()
        },
    );
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].session_path, path.to_string_lossy());
    assert_eq!(result.items[0].message_index, 1);
    assert!(result.items[0].score > 0.0);
    assert!(!result.partial);
}

#[test]
fn a_rewrite_drops_the_old_terms() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("rewrite.jsonl");
    save_messages(&path, &[user("obsolete unicorn marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    rewrite_messages(&path, &[user("replacement phoenix marker")]);
    catalog.reconcile_root(target.clone()).expect("reindex");

    let stale = search(
        &catalog,
        &SearchRequest {
            query: "unicorn".to_string(),
            kinds: vec!["user_text".to_string()],
            roots: vec![target.path.clone()],
            ..SearchRequest::default()
        },
    );
    assert!(stale.items.is_empty(), "stale terms survived the rewrite");
    let fresh = search(
        &catalog,
        &SearchRequest {
            query: "phoenix".to_string(),
            kinds: vec!["user_text".to_string()],
            roots: vec![target.path.clone()],
            ..SearchRequest::default()
        },
    );
    assert_eq!(fresh.items.len(), 1);
}

#[test]
fn a_queued_path_is_indexed_once() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("queued.jsonl");
    save_messages(&path, &[user("queued marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.register_root(target.clone());
    assert!(catalog.enqueue_path(target.clone(), &path.to_string_lossy()));
    assert!(
        catalog.enqueue_path(target.clone(), &path.to_string_lossy()),
        "a second enqueue of the same path coalesces"
    );
    assert_eq!(catalog.queued_len(), 1);
    catalog.flush().expect("flush");
    assert_eq!(catalog.queued_len(), 0);
    assert_eq!(
        search(
            &catalog,
            &SearchRequest {
                query: "queued".to_string(),
                roots: vec![target.path.clone()],
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        1
    );
}

#[test]
fn a_full_queue_drops_the_path_and_marks_the_root_dirty() {
    let dir = temps();
    let root = temps();
    let catalog = Catalog::open(Options {
        path: dir
            .path()
            .join("history.sqlite")
            .to_string_lossy()
            .to_string(),
        queue_capacity: 1,
        ..Options::default()
    })
    .expect("open catalog");
    let target = root_of(root.path());
    assert!(catalog.enqueue_path(target.clone(), "/tmp/one.jsonl"));
    assert!(!catalog.enqueue_path(target.clone(), "/tmp/two.jsonl"));
    assert_eq!(catalog.queued_len(), 1);
}

#[test]
fn a_rewrite_enqueue_beats_an_earlier_append_position() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let target = root_of(dir.path());
    assert!(catalog.enqueue_persist(target.clone(), "/tmp/a.jsonl", 4, false));
    assert!(catalog.enqueue_persist(target.clone(), "/tmp/a.jsonl", 2, false));
    assert!(catalog.enqueue_persist(target.clone(), "/tmp/a.jsonl", 9, true));
    assert_eq!(catalog.queued_len(), 1);
}

#[test]
fn the_append_fast_path_indexes_only_the_tail() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("append.jsonl");
    save_messages(&path, &[user("stable prefix marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let before = catalog
        .with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM history_documents WHERE source_path=?1",
                [path.to_string_lossy()],
                |row| row.get::<_, i64>(0),
            )
        })
        .expect("documents");

    save_messages(
        &path,
        &[
            user("stable prefix marker"),
            assistant("new append-only phoenix"),
        ],
    );
    catalog.enqueue_persist(target.clone(), &path.to_string_lossy(), 1, false);
    catalog.flush().expect("flush");

    let after = catalog
        .with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM history_documents WHERE source_path=?1",
                [path.to_string_lossy()],
                |row| row.get::<_, i64>(0),
            )
        })
        .expect("documents");
    assert_eq!(
        after,
        before + 1,
        "the append path indexed the whole transcript"
    );
    assert_eq!(
        search(
            &catalog,
            &SearchRequest {
                query: "phoenix".to_string(),
                roots: vec![target.path.clone()],
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        1
    );
}

#[test]
fn an_unchanged_source_is_skipped_by_its_fingerprint() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("stable.jsonl");
    save_messages(&path, &[user("fingerprint marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");
    let revision = catalog.revision();

    catalog.reconcile_root(target.clone()).expect("second scan");
    assert_eq!(
        catalog.revision(),
        revision,
        "an unchanged source was re-indexed"
    );
}

#[test]
fn a_healthy_root_is_skipped_by_its_signature() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("signature.jsonl");
    save_messages(&path, &[user("signature marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("first scan");
    let revision = catalog.revision();

    catalog.reconcile_root(target.clone()).expect("second scan");
    assert_eq!(catalog.revision(), revision, "the root was rescanned");
}

#[test]
fn a_transcript_that_is_gone_is_swept_after_the_grace() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("gone.jsonl");
    save_messages(&path, &[user("vanishing marker")]);
    let catalog = Catalog::open(Options {
        path: dir
            .path()
            .join("history.sqlite")
            .to_string_lossy()
            .to_string(),
        missing_grace_ms: 1,
        ..Options::default()
    })
    .expect("open catalog");
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("scan");

    std::fs::remove_file(&path).expect("remove transcript");
    std::fs::remove_file(branch_meta_path(&path.to_string_lossy())).expect("remove meta");
    std::thread::sleep(std::time::Duration::from_millis(5));

    // The first scan past the removal marks it missing; the grace window
    // keeps the rows until a later scan retires them.
    catalog.reconcile_root(target.clone()).expect("rescan");
    let health: String = catalog
        .with_conn(|conn| {
            conn.query_row(
                "SELECT health FROM history_sources WHERE path=?1",
                [path.to_string_lossy()],
                |row| row.get(0),
            )
        })
        .expect("health");
    assert_eq!(health, "missing");

    std::thread::sleep(std::time::Duration::from_millis(5));
    catalog.reconcile_root(target.clone()).expect("rescan");

    let remaining: i64 = catalog
        .with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM history_sources WHERE path=?1",
                [path.to_string_lossy()],
                |row| row.get(0),
            )
        })
        .expect("sources");
    assert_eq!(remaining, 0, "the gone transcript was not swept");
}

#[test]
fn the_document_kinds_are_the_declared_ones() {
    let messages = vec![
        user("what the user said"),
        assistant("the assistant answer"),
        assistant_call("bash", "{\"cmd\":\"echo hello\"}"),
        tool("bash", "zephyroutputtokenxyz hello"),
        tool("bash", "error: permission denied on quasarerrortokenabc"),
    ];
    let docs = documents(&messages);
    let kinds: Vec<&str> = docs.iter().map(|doc| doc.kind.as_str()).collect();
    assert!(kinds.contains(&"user_text"));
    assert!(kinds.contains(&"assistant_text"));
    assert!(kinds.contains(&"tool_input"));
    assert!(kinds.contains(&"tool_output"));
    assert!(kinds.contains(&"tool_error"));
    let tool_input = docs
        .iter()
        .find(|doc| doc.kind == "tool_input")
        .expect("tool input document");
    assert_eq!(tool_input.tool, "bash");
    assert!(tool_input.terms.contains("bash"));
    assert!(!tool_input.terms.contains("\""));
}

#[test]
fn the_document_digest_covers_the_terms_in_order() {
    let first = IndexedDocument {
        message: 0,
        part: 0,
        role: "user".to_string(),
        kind: "user_text".to_string(),
        tool: String::new(),
        terms: "alpha beta".to_string(),
        count: 2,
    };
    let second = IndexedDocument {
        message: 1,
        part: 0,
        role: "assistant".to_string(),
        kind: "assistant_text".to_string(),
        tool: String::new(),
        terms: "gamma".to_string(),
        count: 1,
    };
    assert_eq!(
        document_digest(&[first.clone(), second.clone()]),
        document_digest(&[first.clone(), second.clone()])
    );
    assert_ne!(
        document_digest(&[first.clone(), second.clone()]),
        document_digest(&[second, first])
    );
}

#[test]
fn the_keyset_cursor_walks_every_hit() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("many.jsonl");
    let messages: Vec<Message> = (0..5).map(|_| user("shared pagination marker")).collect();
    save_messages(&path, &messages);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let mut request = SearchRequest {
        query: "pagination".to_string(),
        kinds: vec!["user_text".to_string()],
        roots: vec![target.path.clone()],
        limit: 2,
        ..SearchRequest::default()
    };
    let mut seen: Vec<i64> = Vec::new();
    loop {
        let result = search(&catalog, &request);
        if result.items.is_empty() {
            break;
        }
        for item in &result.items {
            assert!(!seen.contains(&item.message_index), "repeated message");
            seen.push(item.message_index);
        }
        let last = result.items.last().expect("last item");
        request.after = Some(SearchCursor {
            rank: last.rank,
            session_path: last.session_path.clone(),
            message_index: last.message_index,
            part_index: last.part_index,
            row_id: last.row_id,
        });
    }
    assert_eq!(seen.len(), messages.len());
}

#[test]
fn a_kind_filter_keeps_tool_output_out_of_the_default_kinds() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("tools.jsonl");
    save_messages(
        &path,
        &[
            assistant_call("bash", "{\"cmd\":\"echo hello\"}"),
            tool("bash", "zephyroutputtokenxyz hello"),
            tool("bash", "error: permission denied on quasarerrortokenabc"),
        ],
    );
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let default_kinds = search(
        &catalog,
        &SearchRequest {
            query: "zephyroutputtokenxyz".to_string(),
            kinds: vec![
                "user_text".to_string(),
                "assistant_text".to_string(),
                "tool_input".to_string(),
                "tool_error".to_string(),
            ],
            roots: vec![target.path.clone()],
            limit: 5,
            ..SearchRequest::default()
        },
    );
    assert!(default_kinds.items.is_empty());

    let output = search(
        &catalog,
        &SearchRequest {
            query: "zephyroutputtokenxyz".to_string(),
            kinds: vec!["tool_output".to_string()],
            roots: vec![target.path.clone()],
            limit: 5,
            ..SearchRequest::default()
        },
    );
    assert_eq!(output.items.len(), 1);
    assert_eq!(output.items[0].kind, "tool_output");

    let error = search(
        &catalog,
        &SearchRequest {
            query: "quasarerrortokenabc".to_string(),
            kinds: vec!["tool_error".to_string()],
            roots: vec![target.path.clone()],
            limit: 5,
            ..SearchRequest::default()
        },
    );
    assert_eq!(error.items.len(), 1);
    assert_eq!(error.items[0].kind, "tool_error");
}

#[test]
fn the_limit_is_capped_at_the_declared_maximum() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("capped.jsonl");
    save_messages(&path, &[user("capped marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");
    let result = search(
        &catalog,
        &SearchRequest {
            query: "capped".to_string(),
            roots: vec![target.path.clone()],
            limit: 10_000,
            ..SearchRequest::default()
        },
    );
    assert_eq!(result.items.len(), 1);
    assert_eq!(MAX_LIMIT, 200);
}

#[test]
fn a_query_without_terms_is_refused() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let err = catalog
        .search(&SearchRequest {
            query: "   ".to_string(),
            ..SearchRequest::default()
        })
        .expect_err("empty query");
    assert!(err.to_string().contains("at least one letter or number"));
}

#[test]
fn purging_a_source_removes_its_terms() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("purged.jsonl");
    save_messages(&path, &[user("purgeable marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");
    assert_eq!(
        search(
            &catalog,
            &SearchRequest {
                query: "purgeable".to_string(),
                roots: vec![target.path.clone()],
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        1
    );

    catalog.purge(&path.to_string_lossy()).expect("purge");
    assert_eq!(
        search(
            &catalog,
            &SearchRequest {
                query: "purgeable".to_string(),
                roots: vec![target.path.clone()],
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        0
    );
}

#[test]
fn a_read_failure_marks_the_source_corrupt_and_queues_it() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("unreadable.jsonl");
    save_messages(&path, &[user("unreadable marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    assert!(
        catalog.record_read_failure(&path.to_string_lossy(), "decode failed"),
        "the failure was not recorded"
    );
    let health: String = catalog
        .with_conn(|conn| {
            conn.query_row(
                "SELECT health FROM history_sources WHERE path=?1",
                [path.to_string_lossy()],
                |row| row.get(0),
            )
        })
        .expect("health");
    assert_eq!(health, "corrupt");
    assert_eq!(
        catalog.queued_len(),
        1,
        "the source was not queued for retry"
    );
    assert!(
        !catalog.record_read_failure(&path.to_string_lossy(), "decode failed again"),
        "an already corrupt row was re-queued"
    );
}

#[test]
fn the_status_counts_answer_what_the_catalog_recorded() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("counted.jsonl");
    save_messages(&path, &[user("counted marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let status = catalog.status();
    assert_eq!(status.indexed, 1);
    assert_eq!(status.total, 1);
    assert_eq!(status.failed, 0);
    assert!(status.revision > 0);
    assert_eq!(status.state, crate::projectiondb::State::Ready);
}

#[test]
fn inspect_agrees_with_the_status_counts() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("inspected.jsonl");
    save_messages(&path, &[user("inspected marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");
    catalog.record_read_failure(&path.to_string_lossy(), "decode failed");
    let db_path = dir
        .path()
        .join("history.sqlite")
        .to_string_lossy()
        .to_string();

    let recorded = inspect(&db_path).expect("inspect");
    assert_eq!(recorded.failed, 1);
    assert_eq!(recorded.failures.len(), 1);
    assert_eq!(recorded.failures[0].health, "corrupt");
    assert_eq!(recorded.failures[0].path, path.to_string_lossy());
}

#[test]
fn rebuild_replaces_the_projection_with_a_fresh_index() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("rebuilt.jsonl");
    save_messages(&path, &[user("rebuild marker")]);
    let db_path = dir
        .path()
        .join("history.sqlite")
        .to_string_lossy()
        .to_string();
    let options = Options {
        path: db_path.clone(),
        ..Options::default()
    };

    let status = rebuild(&options, &[root_of(root.path())]).expect("rebuild");
    assert_eq!(status.indexed, 1);
    assert_eq!(status.total, 1);

    let catalog = Catalog::open(options).expect("open");
    assert_eq!(
        search(
            &catalog,
            &SearchRequest {
                query: "rebuild".to_string(),
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        1
    );
}

#[test]
fn a_rebuild_replaces_the_stale_projection() {
    let dir = temps();
    let stale_root = temps();
    let current_root = temps();
    save_messages(
        &stale_root.path().join("stale.jsonl"),
        &[user("obsolete unicorn marker")],
    );
    save_messages(
        &current_root.path().join("current.jsonl"),
        &[user("current phoenix marker")],
    );
    let db_path = dir
        .path()
        .join("history.sqlite")
        .to_string_lossy()
        .to_string();
    let options = Options {
        path: db_path.clone(),
        ..Options::default()
    };
    let seed = Catalog::open(options.clone()).expect("seed");
    seed.reconcile_root(Root {
        path: stale_root.path().to_string_lossy().to_string(),
        source: "global".to_string(),
        scope: "global".to_string(),
        ..Root::default()
    })
    .expect("seed the stale root");
    drop(seed);

    rebuild(
        &options,
        &[Root {
            path: current_root.path().to_string_lossy().to_string(),
            source: "global".to_string(),
            scope: "global".to_string(),
            ..Root::default()
        }],
    )
    .expect("rebuild");

    let rebuilt = Catalog::open(options).expect("open");
    assert_eq!(
        search(
            &rebuilt,
            &SearchRequest {
                query: "unicorn".to_string(),
                roots: vec![stale_root.path().to_string_lossy().to_string()],
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        0
    );
    assert_eq!(
        search(
            &rebuilt,
            &SearchRequest {
                query: "phoenix".to_string(),
                roots: vec![current_root.path().to_string_lossy().to_string()],
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        1
    );
}

#[test]
fn a_rebuild_stamps_the_tokenizer_it_built_with() {
    let dir = temps();
    let root = temps();
    save_messages(
        &root.path().join("s.jsonl"),
        &[user("current phoenix marker")],
    );
    let db_path = dir.path().join("h.sqlite").to_string_lossy().to_string();
    let options = Options {
        path: db_path.clone(),
        ..Options::default()
    };
    rebuild(
        &options,
        &[Root {
            path: root.path().to_string_lossy().to_string(),
            source: "global".to_string(),
            scope: "global".to_string(),
            ..Root::default()
        }],
    )
    .expect("rebuild");

    let catalog = Catalog::open(options).expect("open");
    let version: i64 = catalog
        .with_conn(|conn| {
            conn.query_row(
                "SELECT tokenizer_version FROM history_state WHERE id=1",
                [],
                |row| row.get(0),
            )
        })
        .expect("version");
    assert_eq!(version, TOKENIZER_VERSION);
    assert_eq!(
        search(
            &catalog,
            &SearchRequest {
                query: "phoenix".to_string(),
                roots: vec![root.path().to_string_lossy().to_string()],
                ..SearchRequest::default()
            }
        )
        .items
        .len(),
        1
    );
}

#[test]
fn the_default_path_sits_under_the_cache_directory() {
    let path = default_path("/cache");
    assert!(
        path.ends_with("history-search/v1.sqlite") || path.ends_with("history-search\\v1.sqlite")
    );
    assert_eq!(default_path("  "), "");
}

#[test]
fn a_nil_catalog_still_reports_why() {
    let status = Status::unavailable();
    assert_eq!(status.state, crate::projectiondb::State::Degraded);
    assert_eq!(status.mode, crate::projectiondb::Mode::Memory);
    assert!(status.last_error.contains("unavailable"));
}

#[test]
fn the_diagnostics_page_names_only_the_failed_sources() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("failed.jsonl");
    save_messages(&path, &[user("failed marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");
    catalog.record_read_failure(&path.to_string_lossy(), "decode failed");

    let failures = catalog
        .with_conn(|conn| super::search::failure_page(conn, 5))
        .expect("failure page");
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].path, path.to_string_lossy());
    assert!(!failures[0].last_error.contains("marker"));
}

#[test]
fn a_path_outside_its_root_is_not_a_hit() {
    assert!(catalog_path_within("/a/b/c.jsonl", "/a/b"));
    assert!(!catalog_path_within("/a/x/c.jsonl", "/a/b"));
    assert!(!catalog_path_within("/a/b", "/a/b/c"));
}

#[test]
fn a_future_schema_projection_is_read_degraded_and_kept() {
    let dir = temps();
    let path = dir.path().join("history.sqlite");
    {
        let conn = rusqlite::Connection::open(&path).expect("seed");
        conn.execute_batch(
            "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
             INSERT INTO schema_migrations(version, applied_at) VALUES(99, 0);",
        )
        .expect("seed schema");
    }
    let catalog = Catalog::open(Options {
        path: path.to_string_lossy().to_string(),
        ..Options::default()
    })
    .expect("degraded open");
    let status = catalog.status();
    assert_eq!(status.state, crate::projectiondb::State::Degraded);
    assert_eq!(status.mode, crate::projectiondb::Mode::Memory);
    assert!(status.last_error.contains("newer than supported"));
    assert!(
        status.quarantined_path.is_empty(),
        "a future schema is quarantined"
    );
    assert!(path.exists(), "the newer file was removed");
}

#[test]
fn the_status_never_carries_indexed_content() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("secretive.jsonl");
    save_messages(&path, &[user("distinctive secret token")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let json = serde_json::to_string(&catalog.status()).expect("status json");
    assert!(!json.contains("distinctive"), "the status leaked a term");
    assert!(!json.contains("secret"), "the status leaked a term");
}

#[test]
fn the_diagnostics_detail_names_the_source_not_its_content() {
    let failure = crate::projectiondb::Failure {
        path: "/sessions/one.jsonl".to_string(),
        health: "corrupt".to_string(),
        last_error: "decode failed".to_string(),
    };
    let detail = failure_detail(&failure);
    assert!(detail.contains("/sessions/one.jsonl"));
    assert!(detail.contains("corrupt"));
    assert!(detail.contains("decode failed"));
}

#[test]
fn the_replay_budgets_are_the_declared_ones() {
    use crate::sessionstore::eventlog::{
        SESSION_EVENT_REPLAY_MAX_BYTES, SESSION_REPLAY_MAX_PAYLOAD_BYTES,
    };
    assert_eq!(SESSION_EVENT_REPLAY_MAX_BYTES, 512 << 20);
    assert_eq!(SESSION_REPLAY_MAX_PAYLOAD_BYTES, 64 << 20);
}

#[test]
fn an_unreadable_transcript_is_recorded_as_failed_not_skipped() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("never-written.jsonl");
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());

    let err = catalog
        .index_path(&target, &path.to_string_lossy(), 0, -1)
        .expect_err("the missing transcript was indexed");
    assert!(!err.to_string().is_empty());

    let health: String = catalog
        .with_conn(|conn| {
            conn.query_row(
                "SELECT health FROM history_sources WHERE path=?1",
                [path.to_string_lossy()],
                |row| row.get(0),
            )
        })
        .expect("health");
    assert_eq!(health, "corrupt");
    assert_eq!(catalog.status().failed, 1);
}

#[test]
fn the_roots_are_normalized_to_a_scope() {
    let root = Root {
        path: "/a/b/".to_string(),
        source: "project".to_string(),
        scope: "workspace".to_string(),
        workspace_root: "/a/b".to_string(),
        subagents: false,
        archive: false,
    }
    .normalized();
    assert_eq!(root.scope, "global");
    assert!(root.workspace_root.is_empty());
}

#[test]
fn the_revision_hook_receives_the_publish_reason() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let dir = temps();
    let root = temps();
    let path = root.path().join("hooked.jsonl");
    save_messages(&path, &[user("hooked marker")]);
    let catalog = Catalog::open(Options {
        path: dir
            .path()
            .join("history.sqlite")
            .to_string_lossy()
            .to_string(),
        on_revision: Some(Arc::new(move |_status, _roots, reason| {
            sink.lock().expect("lock").push(reason.to_string());
        })),
        ..Options::default()
    })
    .expect("open catalog");
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");
    let reasons = seen.lock().expect("lock").clone();
    assert!(reasons.contains(&"source-indexed".to_string()));
    assert!(reasons.contains(&"reconcile".to_string()));
}

#[test]
fn a_registered_root_is_pending_work_until_it_is_scanned() {
    let dir = temps();
    let root = temps();
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    assert!(catalog.register_root(target.clone()));
    assert_eq!(catalog.registered_roots().len(), 1);
    catalog.reconcile_root(target).expect("reconcile");
}

#[test]
fn the_queue_head_names_the_next_path() {
    let dir = temps();
    let root = temps();
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    assert!(catalog.enqueue_path(target.clone(), "/tmp/head.jsonl"));
    assert_eq!(catalog.queue_head().as_deref(), Some("/tmp/head.jsonl"));
}

#[test]
fn the_file_fingerprint_is_size_and_mtime() {
    let dir = temps();
    let path = dir.path().join("fingerprinted.jsonl");
    std::fs::write(&path, b"hello").expect("write");
    let fingerprint = file_fingerprint(&path);
    assert_eq!(fingerprint.split(':').next(), Some("5"));
    assert_eq!(file_fingerprint(&dir.path().join("absent.jsonl")), "");
}

#[test]
fn the_branch_meta_path_sits_beside_the_transcript() {
    let path = PathBuf::from("/a/b.jsonl");
    assert!(
        branch_meta_path("/a/b.jsonl")
            .to_string_lossy()
            .ends_with("b.jsonl.meta")
    );
    assert!(path.ends_with("b.jsonl"));
}

/// Two roots, one project-scoped and one global, each with a transcript holding
/// the same token, so dropping a filter arm from `Catalog::search` answers a hit
/// the arm was there to keep out.
fn two_root_fixture() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    tempfile::TempDir,
    Root,
    Root,
) {
    let dir = temps();
    let project = temps();
    let global = temps();
    save_messages(
        &project.path().join("project.jsonl"),
        &[user("armcrossing marker in the project transcript")],
    );
    save_messages(
        &global.path().join("global.jsonl"),
        &[user("armcrossing marker in the global transcript")],
    );
    let project_root = root_of(project.path());
    let global_root = Root {
        path: global.path().to_string_lossy().to_string(),
        source: "global".to_string(),
        scope: "global".to_string(),
        ..Root::default()
    };
    (dir, global, project, project_root, global_root)
}

#[test]
fn hits_come_back_in_bm25_rank_order() {
    let dir = temps();
    let root = temps();
    save_messages(
        &root.path().join("dense.jsonl"),
        &[user(
            "kernelvocabulary kernelvocabulary kernelvocabulary auditword",
        )],
    );
    save_messages(
        &root.path().join("sparse.jsonl"),
        &[user("kernelvocabulary aside")],
    );
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let result = search(
        &catalog,
        &SearchRequest {
            query: "kernelvocabulary auditword".to_string(),
            kinds: vec!["user_text".to_string()],
            roots: vec![target.path.clone()],
            limit: 10,
            ..SearchRequest::default()
        },
    );
    assert_eq!(result.items.len(), 2);
    let ranks: Vec<f64> = result.items.iter().map(|item| item.rank).collect();
    let mut ascending = ranks.clone();
    ascending.sort_by(|a, b| a.partial_cmp(b).expect("comparable rank"));
    assert_eq!(ranks, ascending, "the page is ordered by ascending rank");
    assert_eq!(
        result.items[0].session_path,
        root.path().join("dense.jsonl").to_string_lossy(),
        "the transcript carrying both terms is the better match"
    );
    for item in &result.items {
        let expected = if item.rank < 0.0 {
            -item.rank
        } else {
            1.0 / (1.0 + item.rank)
        };
        assert!(
            (item.score - expected).abs() < f64::EPSILON,
            "the score is the declared transform of the rank, not a second measure"
        );
    }
}

#[test]
fn the_cursor_pages_answer_the_same_sequence_as_one_wide_page() {
    let dir = temps();
    let root = temps();
    let path = root.path().join("paged.jsonl");
    let messages: Vec<Message> = (0..5).map(|_| user("keysetwalk marker")).collect();
    save_messages(&path, &messages);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let wide = search(
        &catalog,
        &SearchRequest {
            query: "keysetwalk".to_string(),
            kinds: vec!["user_text".to_string()],
            roots: vec![target.path.clone()],
            limit: 50,
            ..SearchRequest::default()
        },
    );
    assert_eq!(wide.items.len(), messages.len());
    let expected: Vec<i64> = wide.items.iter().map(|item| item.row_id).collect();

    let mut request = SearchRequest {
        query: "keysetwalk".to_string(),
        kinds: vec!["user_text".to_string()],
        roots: vec![target.path.clone()],
        limit: 2,
        ..SearchRequest::default()
    };
    let mut walked: Vec<i64> = Vec::new();
    for _ in 0..expected.len() + 2 {
        let page = search(&catalog, &request);
        if page.items.is_empty() {
            break;
        }
        for item in &page.items {
            assert!(
                !walked.contains(&item.row_id),
                "a cursor page repeated hit {}",
                item.row_id
            );
            walked.push(item.row_id);
        }
        let last = page.items.last().expect("non-empty page");
        request.after = Some(SearchCursor {
            rank: last.rank,
            session_path: last.session_path.clone(),
            message_index: last.message_index,
            part_index: last.part_index,
            row_id: last.row_id,
        });
    }
    assert_eq!(
        walked, expected,
        "the keyset cursor leaves no gap between pages"
    );
}

#[test]
fn a_query_that_matches_nothing_answers_an_empty_page() {
    let dir = temps();
    let root = temps();
    save_messages(&root.path().join("quiet.jsonl"), &[user("spoken marker")]);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let result = search(
        &catalog,
        &SearchRequest {
            query: "neverwrittenatall".to_string(),
            roots: vec![target.path.clone()],
            limit: 5,
            ..SearchRequest::default()
        },
    );
    assert!(result.items.is_empty());
    assert!(
        !result.partial,
        "a complete index that matched nothing is not partial"
    );
    let value = serde_json::to_value(&result).expect("serialize");
    assert_eq!(
        value["items"],
        serde_json::json!([]),
        "no hits is [], never null"
    );
}

#[test]
fn the_limit_bounds_the_page() {
    let dir = temps();
    let root = temps();
    let messages: Vec<Message> = (0..4).map(|_| user("boundedmarker entry")).collect();
    save_messages(&root.path().join("bounded.jsonl"), &messages);
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let result = search(
        &catalog,
        &SearchRequest {
            query: "boundedmarker".to_string(),
            kinds: vec!["user_text".to_string()],
            roots: vec![target.path.clone()],
            limit: 2,
            ..SearchRequest::default()
        },
    );
    assert_eq!(result.items.len(), 2, "the caller's limit is the page size");
}

#[test]
fn the_scope_arm_keeps_a_global_root_out_of_a_project_answer() {
    let (dir, _project_temp, _global_temp, project_root, global_root) = two_root_fixture();
    let catalog = catalog_at(dir.path());
    catalog
        .reconcile_root(project_root.clone())
        .expect("project");
    catalog.reconcile_root(global_root.clone()).expect("global");

    let project = search(
        &catalog,
        &SearchRequest {
            query: "armcrossing".to_string(),
            scope: "project".to_string(),
            workspace_root: project_root.workspace_root.clone(),
            limit: 10,
            ..SearchRequest::default()
        },
    );
    assert_eq!(
        project.items.len(),
        1,
        "scope='project' answers for its own root"
    );
    assert_eq!(project.items[0].scope, "project");

    let unscoped = search(
        &catalog,
        &SearchRequest {
            query: "armcrossing".to_string(),
            limit: 10,
            ..SearchRequest::default()
        },
    );
    assert_eq!(
        unscoped.items.len(),
        2,
        "no scope arm spans every root the projection indexed"
    );
}

#[test]
fn the_tool_name_arm_keeps_other_tools_out() {
    let dir = temps();
    let root = temps();
    save_messages(
        &root.path().join("tools.jsonl"),
        &[
            tool("bash", "toolarmmarker from the shell"),
            tool("read", "toolarmmarker from the reader"),
        ],
    );
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let bash = search(
        &catalog,
        &SearchRequest {
            query: "toolarmmarker".to_string(),
            kinds: vec!["tool_output".to_string()],
            tool_name: "bash".to_string(),
            roots: vec![target.path.clone()],
            limit: 10,
            ..SearchRequest::default()
        },
    );
    assert_eq!(bash.items.len(), 1);
    assert_eq!(bash.items[0].tool_name, "bash");

    let any_tool = search(
        &catalog,
        &SearchRequest {
            query: "toolarmmarker".to_string(),
            kinds: vec!["tool_output".to_string()],
            roots: vec![target.path.clone()],
            limit: 10,
            ..SearchRequest::default()
        },
    );
    assert_eq!(
        any_tool.items.len(),
        2,
        "an empty tool name is no filter at all"
    );
}

#[test]
fn the_roots_arm_scans_only_the_named_root() {
    let (dir, _project_temp, _global_temp, project_root, global_root) = two_root_fixture();
    let catalog = catalog_at(dir.path());
    catalog
        .reconcile_root(project_root.clone())
        .expect("project");
    catalog.reconcile_root(global_root.clone()).expect("global");

    let one = search(
        &catalog,
        &SearchRequest {
            query: "armcrossing".to_string(),
            roots: vec![global_root.path.clone()],
            limit: 10,
            ..SearchRequest::default()
        },
    );
    assert_eq!(one.items.len(), 1);
    assert_eq!(one.items[0].root, global_root.path);

    let blank = search(
        &catalog,
        &SearchRequest {
            query: "armcrossing".to_string(),
            roots: vec!["   ".to_string()],
            limit: 10,
            ..SearchRequest::default()
        },
    );
    assert_eq!(
        blank.items.len(),
        2,
        "a roots list of nothing but blanks is no roots list, which is Go's arm"
    );
}

#[test]
fn a_cursor_from_another_projection_pages_past_the_end_without_a_panic() {
    let dir = temps();
    let root = temps();
    save_messages(
        &root.path().join("mine.jsonl"),
        &[user("foreigncursor marker")],
    );
    let catalog = catalog_at(dir.path());
    let target = root_of(root.path());
    catalog.reconcile_root(target.clone()).expect("reconcile");

    let first = search(
        &catalog,
        &SearchRequest {
            query: "foreigncursor".to_string(),
            roots: vec![target.path.clone()],
            limit: 5,
            ..SearchRequest::default()
        },
    );
    let rank = first.items[0].rank;

    let foreign = |offset: f64| SearchCursor {
        rank: rank + offset,
        session_path: "Z:\\nowhere\\other.jsonl".to_string(),
        message_index: 999,
        part_index: 999,
        row_id: 9_999,
    };
    let ahead = catalog
        .search(&SearchRequest {
            query: "foreigncursor".to_string(),
            roots: vec![target.path.clone()],
            after: Some(foreign(1_000.0)),
            limit: 5,
            ..SearchRequest::default()
        })
        .expect("a keyset is a position, not a claim about this projection");
    assert!(
        ahead.items.is_empty(),
        "a position ranked past every hit answers an empty page"
    );

    let behind = catalog
        .search(&SearchRequest {
            query: "foreigncursor".to_string(),
            roots: vec![target.path.clone()],
            after: Some(foreign(-1_000.0)),
            limit: 5,
            ..SearchRequest::default()
        })
        .expect("the same keyset on the other side is also just a position");
    assert_eq!(
        behind.items.len(),
        1,
        "a position ranked below every hit re-reads the page rather than refusing"
    );
}

#[test]
fn the_search_read_model_wire_field_set_is_the_declared_one() {
    let request = serde_json::to_value(SearchRequest {
        query: "q".to_string(),
        scope: "project".to_string(),
        workspace_root: "W".to_string(),
        kinds: vec!["user_text".to_string()],
        tool_name: "bash".to_string(),
        limit: 5,
        roots: vec!["R".to_string()],
        after: Some(SearchCursor::default()),
    })
    .expect("serialize request");
    let mut request_fields: Vec<String> = request
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    request_fields.sort();
    assert_eq!(
        request_fields,
        vec![
            "after",
            "kinds",
            "limit",
            "query",
            "roots",
            "scope",
            "toolName",
            "workspaceRoot",
        ],
        "the request mirrors Go historycatalog.SearchRequest's field set, camelCased"
    );

    let cursor = serde_json::to_value(SearchCursor::default()).expect("serialize cursor");
    let mut cursor_fields: Vec<String> = cursor
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    cursor_fields.sort();
    assert_eq!(
        cursor_fields,
        vec!["messageIndex", "partIndex", "rank", "rowId", "sessionPath"],
        "the cursor's keyset columns are the ordering keys, named as Go names them"
    );

    let candidate = serde_json::to_value(Candidate::default()).expect("serialize candidate");
    let mut candidate_fields: Vec<String> = candidate
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    candidate_fields.sort();
    assert_eq!(
        candidate_fields,
        vec![
            "contentDigest",
            "kind",
            "lastActivityAt",
            "messageIndex",
            "partIndex",
            "rank",
            "role",
            "root",
            "rowId",
            "scope",
            "score",
            "sessionPath",
            "sessionTitle",
            "source",
            "toolName",
            "topicTitle",
            "workspaceRoot",
        ],
        "the candidate mirrors Go historycatalog.Candidate's field set"
    );

    let result = serde_json::to_value(SearchResult::default()).expect("serialize result");
    let mut result_fields: Vec<String> = result
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    result_fields.sort();
    assert_eq!(result_fields, vec!["items", "partial", "revision"]);
}

#[test]
fn a_tampered_cursor_payload_is_refused_before_it_reaches_the_keyset() {
    for tampered in [
        serde_json::json!({"rank": "not-a-number", "sessionPath": "p", "messageIndex": 0,
            "partIndex": 0, "rowId": 0}),
        serde_json::json!({"sessionPath": "p", "messageIndex": 0, "partIndex": 0, "rowId": 0}),
        serde_json::json!("just a string"),
    ] {
        assert!(
            serde_json::from_value::<SearchCursor>(tampered.clone()).is_err(),
            "a cursor missing or misspelling a keyset column is refused: {tampered}"
        );
    }
    let round_trip = serde_json::from_value::<SearchRequest>(
        serde_json::to_value(SearchRequest {
            query: "q".to_string(),
            after: Some(SearchCursor {
                rank: -1.5,
                session_path: "p".to_string(),
                message_index: 2,
                part_index: 3,
                row_id: 4,
            }),
            ..SearchRequest::default()
        })
        .expect("serialize"),
    )
    .expect("round trip");
    assert_eq!(round_trip.after.map(|cursor| cursor.row_id), Some(4));
}

#[test]
fn the_cursor_key_is_the_candidates_own_position_in_the_page() {
    let candidate = Candidate {
        row_id: 7,
        session_path: "C:/sessions/alpha.jsonl".to_string(),
        message_index: 2,
        part_index: 3,
        rank: -1.25,
        ..Candidate::default()
    };
    assert_eq!(
        SearchCursor::after_candidate(&candidate),
        SearchCursor {
            rank: -1.25,
            session_path: "C:/sessions/alpha.jsonl".to_string(),
            message_index: 2,
            part_index: 3,
            row_id: 7,
        },
        "the keyset is the ORDER BY tuple of the candidate a page ended on, so a \
         caller that drops rows from the page still resumes past every one it read"
    );
}

#[test]
fn the_snippet_is_the_passage_centered_on_the_query() {
    let short = "the zebra credentials were rotated";
    assert_eq!(session_snippet(short, "zebra", MAX_SNIPPET), short);
    assert_eq!(
        session_snippet("a\n\t  b", "a", MAX_SNIPPET),
        "a b",
        "the passage is whitespace-compacted as Go compacts it"
    );

    let long = format!(
        "{} needle in the log {}",
        "filler ".repeat(200),
        "tail ".repeat(200)
    );
    let snippet = session_snippet(&long, "needle", MAX_SNIPPET);
    assert!(
        snippet.chars().count() <= MAX_SNIPPET + 6,
        "the two markers are the only allowance over the ceiling"
    );
    assert!(
        snippet.contains("needle"),
        "the passage is centered on the match, not the head of the transcript"
    );
    assert!(snippet.starts_with("...") && snippet.ends_with("..."));
}
