//! The hub read side for the history projection (Go serve `historySearch`,
//! internal/frontend/serve/history_search.go, and `history.SearchIndexStatus` /
//! `history.SearchIndexProgress`): one search over the disposable FTS
//! projection, answered beside the counters that say whether it reached every
//! transcript the kernel lists.

use std::path::{Path, PathBuf};

use reasonix_contract::provider::{Message, Role};
use reasonix_session::hub::Hub;
use reasonix_session::hub::history::{HistoryIndex, HistorySearchRefusal};
use reasonix_state::historycatalog::{Catalog, Options, Root, SearchRequest, Status};
use reasonix_state::projectiondb::State;
use serde_json::{Value, json};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmphistory")
        .tempdir_in(&base)
        .expect("create history test temp dir")
}

fn hub_in(dir: &Path) -> Hub {
    Hub::new(reasonix_session::hub::HubPaths {
        state_root: dir.to_path_buf(),
    })
}

fn user(content: &str) -> Message {
    Message {
        role: Role::USER,
        content: content.to_string(),
        ..Message::default()
    }
}

/// One transcript in one root, and the projection that indexed it.
fn indexed_catalog(cache_dir: &Path, root_dir: &Path, word: &str) -> (Catalog, PathBuf, Root) {
    let path = root_dir.join("said-it.jsonl");
    let session = reasonix_state::sessionstore::session::Session::new("");
    session.add(user(&format!("the {word} decision was recorded here")));
    session
        .save(path.to_string_lossy().as_ref())
        .expect("save transcript");
    let root = Root {
        path: root_dir.to_string_lossy().to_string(),
        source: "project".to_string(),
        scope: "project".to_string(),
        workspace_root: root_dir.to_string_lossy().to_string(),
        ..Root::default()
    };
    let catalog = Catalog::open(Options {
        path: cache_dir
            .join("history.sqlite")
            .to_string_lossy()
            .to_string(),
        ..Options::default()
    })
    .expect("open catalog");
    catalog
        .reconcile_root(root.clone())
        .expect("reconcile the root");
    let catalog_path = path;
    (catalog, catalog_path, root)
}

fn request(word: &str, root: &Root) -> SearchRequest {
    SearchRequest {
        query: word.to_string(),
        kinds: vec!["user_text".to_string()],
        roots: vec![root.path.clone()],
        limit: 5,
        ..SearchRequest::default()
    }
}

#[test]
fn an_uninstalled_projection_refuses_and_says_the_answer_covers_nothing() {
    let dir = tempdir();
    let hub = hub_in(dir.path());

    assert_eq!(
        hub.history_search(&SearchRequest {
            query: "anything".to_string(),
            ..SearchRequest::default()
        })
        .unwrap_err(),
        HistorySearchRefusal::NoProjection,
        "Go's nil process catalog is a different fact from a query that matched nothing"
    );

    let index = hub.history_index();
    assert!(index.partial, "with no projection nothing was searched");
    assert_eq!(index.reason, "building");
    assert_eq!(index.state, State::Degraded);
}

#[test]
fn the_hub_search_answers_the_projection_candidates_beside_the_index_state() {
    let dir = tempdir();
    let cache = tempdir();
    let (catalog, transcript, root) = indexed_catalog(cache.path(), dir.path(), "hubwitness");
    let hub = hub_in(dir.path());
    hub.set_history_catalog(std::sync::Arc::new(catalog));

    let answer = hub
        .history_search(&request("hubwitness", &root))
        .expect("the installed projection answers");
    assert_eq!(answer.items.len(), 1);
    assert_eq!(
        answer.items[0].session_path,
        transcript.to_string_lossy(),
        "the candidate carries the transcript path the route turns into a hit"
    );
    assert_eq!(answer.items[0].role, "user");
    assert!(
        !answer.index.partial,
        "an indexed root is a complete answer"
    );
    assert_eq!(answer.index.reason, "");
    assert!(answer.revision > 0, "the projection published its revision");

    let missed = hub
        .history_search(&request("neverwrittenatall", &root))
        .expect("a miss is an answer, not a failure");
    assert!(missed.items.is_empty());
    assert!(
        !missed.index.partial,
        "a complete index that matched nothing is empty"
    );
}

#[test]
fn a_query_the_projection_cannot_parse_is_refused_before_the_index() {
    let dir = tempdir();
    let cache = tempdir();
    let (catalog, _transcript, root) = indexed_catalog(cache.path(), dir.path(), "termless");
    let hub = hub_in(dir.path());
    hub.set_history_catalog(std::sync::Arc::new(catalog));

    assert_eq!(
        hub.history_search(&request("   ", &root)).unwrap_err(),
        HistorySearchRefusal::QueryRefused,
        "Go's handler answers 400 history.query_required for words with no term"
    );
}

#[test]
fn the_index_reports_failed_when_a_source_could_not_be_read() {
    let index = HistoryIndex::of(&Status {
        failed: 2,
        pending: 4,
        ..Status::default()
    });
    assert!(index.partial);
    assert_eq!(
        index.reason, "failed",
        "a source the projection could not read outranks one it has not reached"
    );
}

#[test]
fn the_index_reports_building_while_the_projection_has_work_left() {
    let pending = HistoryIndex::of(&Status {
        state: State::Ready,
        pending: 1,
        indexed: 3,
        total: 3,
        ..Status::default()
    });
    assert!(pending.partial);
    assert_eq!(pending.reason, "building");

    let behind = HistoryIndex::of(&Status {
        state: State::Ready,
        indexed: 1,
        total: 4,
        ..Status::default()
    });
    assert!(
        behind.partial,
        "an index behind its own count is not the whole answer"
    );
    assert_eq!(behind.reason, "building");
}

#[test]
fn the_index_is_complete_once_the_counters_agree() {
    let index = HistoryIndex::of(&Status {
        state: State::Ready,
        indexed: 4,
        total: 4,
        ..Status::default()
    });
    assert!(!index.partial);
    assert_eq!(index.reason, "");

    let memory = HistoryIndex::of(&Status {
        state: State::Degraded,
        indexed: 2,
        total: 2,
        ..Status::default()
    });
    assert!(
        !memory.partial,
        "a projection living in memory answered for every source it knows"
    );
}

#[test]
fn the_history_index_wire_field_set_is_the_shells_mirror() {
    let complete = serde_json::to_value(HistoryIndex::of(&Status::default())).expect("serialize");
    let mut fields: Vec<String> = complete
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    fields.sort();
    assert_eq!(
        fields,
        vec!["failed", "indexed", "partial", "state", "total"],
        "Go omits an empty reason, so the field is absent rather than \"\""
    );

    let partial: Value = serde_json::to_value(HistoryIndex::of(&Status {
        failed: 1,
        ..Status::default()
    }))
    .expect("serialize");
    assert_eq!(partial["reason"], "failed");
    assert_eq!(partial["state"], "ready");
    assert_eq!(partial["partial"], true);

    let search = serde_json::to_value(reasonix_session::hub::history::HistoryProjection {
        items: Vec::new(),
        revision: 7,
        index: HistoryIndex::default(),
    })
    .expect("serialize");
    assert_eq!(
        search,
        json!({"items": [], "revision": 7, "index": {
            "state": "ready", "indexed": 0, "total": 0, "failed": 0, "partial": false
        }}),
        "an empty hit list is [] and never null, as Go's handler builds it"
    );
}
