//! The hub read side for the history projection (Go serve `historySearch`,
//! internal/frontend/serve/history_search.go, and `history.SearchIndexStatus` /
//! `history.SearchIndexProgress`): one search over the disposable FTS
//! projection, answered beside the counters that say whether it reached every
//! transcript the kernel lists.

use std::path::{Path, PathBuf};

use reasonix_contract::provider::{Message, Role, ToolCall};
use reasonix_session::hub::Hub;
use reasonix_session::hub::history::{
    HistoryHit, HistoryIndex, HistorySearch, HistorySearchRefusal, SESSION_POOL,
};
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

fn assistant(content: &str) -> Message {
    Message {
        role: Role::ASSISTANT,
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

fn tool(name: &str, content: &str) -> Message {
    Message {
        role: Role::TOOL,
        name: name.to_string(),
        content: content.to_string(),
        ..Message::default()
    }
}

fn save_transcript(dir: &Path, name: &str, messages: &[Message]) -> PathBuf {
    let path = dir.join(name);
    let session = reasonix_state::sessionstore::session::Session::new("");
    for message in messages {
        session.add(message.clone());
    }
    session
        .save(path.to_string_lossy().as_ref())
        .expect("save transcript");
    path
}

/// Several transcripts in one project root, and the projection that indexed them.
fn catalog_over(
    cache_dir: &Path,
    root_dir: &Path,
    named: &[(&str, Vec<Message>)],
) -> (Catalog, Root) {
    for (name, messages) in named {
        save_transcript(root_dir, name, messages);
    }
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
    (catalog, root)
}

/// Go `SearchSessions`' input: words and a count of conversations, not of rows.
fn hit_request(words: &str, limit: usize) -> SearchRequest {
    SearchRequest {
        query: words.to_string(),
        limit,
        ..SearchRequest::default()
    }
}

#[test]
fn the_hit_wears_the_shells_history_search_field_set() {
    let hit = HistoryHit {
        path: "C:/sessions/alpha.jsonl".to_string(),
        id: "alpha".to_string(),
        title: "Alpha".to_string(),
        workspace: "C:/work".to_string(),
        snippet: "the alpha decision".to_string(),
        role: "user".to_string(),
        message_index: 3,
        score: 1.5,
    };
    let value = serde_json::to_value(&hit).expect("serialize hit");
    let mut fields: Vec<String> = value.as_object().expect("object").keys().cloned().collect();
    fields.sort();
    assert_eq!(
        fields,
        vec![
            "id",
            "messageIndex",
            "path",
            "role",
            "score",
            "snippet",
            "title",
            "workspace"
        ],
        "the shell's HistoryHit is the wire authority: Go historySearchHit's names, camelCased"
    );

    let mut bare = hit;
    bare.title.clear();
    bare.workspace.clear();
    let bare = serde_json::to_value(bare).expect("serialize bare hit");
    assert!(bare.get("title").is_none(), "Go omits an empty title");
    assert!(
        bare.get("workspace").is_none(),
        "Go omits an empty workspace"
    );
    for required in ["path", "id", "snippet", "role", "messageIndex", "score"] {
        assert!(
            bare.get(required).is_some(),
            "{required} is marshalled even when it holds the zero value"
        );
    }

    let search = serde_json::to_value(HistorySearch {
        hits: Vec::new(),
        index: HistoryIndex::default(),
    })
    .expect("serialize search");
    assert_eq!(
        search,
        json!({"hits": [], "index": {
            "state": "ready", "indexed": 0, "total": 0, "failed": 0, "partial": false
        }}),
        "Go builds hits from a make slice, so an empty answer is [] and never null"
    );
}

#[test]
fn two_matches_in_one_transcript_answer_one_hit_at_the_better_rank() {
    let dir = tempdir();
    let cache = tempdir();
    let (catalog, root) = catalog_over(
        cache.path(),
        dir.path(),
        &[
            (
                "dense.jsonl",
                vec![
                    user("zebraword aside"),
                    user("zebraword zebraword credentials"),
                ],
            ),
            (
                "sparse.jsonl",
                vec![user("zebraword stripes are unrelated")],
            ),
            (
                "replied.jsonl",
                vec![
                    user("an unrelated line"),
                    assistant("the zebraword credentials rotate monthly"),
                ],
            ),
        ],
    );
    let hub = hub_in(dir.path());
    hub.set_history_catalog(std::sync::Arc::new(catalog));

    let answer = hub
        .history_hits(&hit_request("zebraword zebraword credentials", 5))
        .expect("the installed projection answers the hit view");
    assert_eq!(
        answer.hits.len(),
        3,
        "one hit per conversation, not one per matching passage"
    );
    let dense = answer
        .hits
        .iter()
        .filter(|hit| hit.id == "dense")
        .collect::<Vec<_>>();
    assert_eq!(
        dense.len(),
        1,
        "the transcript matched twice and answered once"
    );
    assert_eq!(
        dense[0].message_index, 1,
        "Go session_search.go:54-62 keeps the first candidate of a transcript in rank order"
    );
    assert_eq!(
        dense[0].path,
        dir.path().join("dense.jsonl").to_string_lossy()
    );
    assert_eq!(
        dense[0].id, "dense",
        "the id is the transcript stem, as Go names it"
    );
    assert_eq!(dense[0].workspace, root.workspace_root);
    assert!(
        dense[0].snippet.contains("zebraword"),
        "the passage is the message that matched"
    );
    let replied = answer
        .hits
        .iter()
        .find(|hit| hit.id == "replied")
        .expect("the reply matched too");
    assert_eq!(
        replied.role, "assistant",
        "Go session_search.go:45 searches user and assistant text, so the reply is a hit"
    );
    assert_eq!(replied.message_index, 1);

    let pool = hub
        .history_search(&SearchRequest {
            limit: 5 * SESSION_POOL,
            ..hit_request("zebraword zebraword credentials", 1)
        })
        .expect("the candidate page the view walks");
    assert_eq!(
        pool.items.len(),
        4,
        "four passages matched in three conversations, and the view answered all three"
    );
}

#[test]
fn the_page_walks_the_widened_pool_rather_than_one_candidate_per_hit() {
    let dir = tempdir();
    let cache = tempdir();
    let (catalog, _root) = catalog_over(
        cache.path(),
        dir.path(),
        &[
            (
                "many.jsonl",
                vec![
                    user("poolword alpha"),
                    user("poolword beta"),
                    user("poolword gamma"),
                    user("poolword delta"),
                ],
            ),
            ("one.jsonl", vec![user("poolword once")]),
        ],
    );
    let hub = hub_in(dir.path());
    hub.set_history_catalog(std::sync::Arc::new(catalog));

    let asked = 2;
    let pool = hub
        .history_search(&SearchRequest {
            limit: asked * SESSION_POOL,
            ..hit_request("poolword", 1)
        })
        .expect("the page a two-conversation answer reads");
    assert_eq!(
        pool.items.len(),
        5,
        "five passages matched in the two conversations"
    );

    let answer = hub
        .history_hits(&hit_request("poolword", asked))
        .expect("two conversations");
    assert_eq!(
        answer.hits.len(),
        asked,
        "Go session_search.go:46 widens the page to limit*sessionSearchPool, so one transcript's rows cannot crowd the other out"
    );
    for id in ["many", "one"] {
        assert!(
            answer.hits.iter().any(|hit| hit.id == id),
            "{id} matched and the dedup keeps one hit per conversation"
        );
    }

    let capped = hub
        .history_hits(&hit_request("poolword", 1))
        .expect("a one-conversation page");
    assert_eq!(
        capped.hits[0].path, answer.hits[0].path,
        "the walk stops at the cap on the best-ranked conversation, not an arbitrary one"
    );
}

#[test]
fn an_archived_copy_and_a_subagent_transcript_are_not_conversations() {
    let dir = tempdir();
    let cache = tempdir();
    let (catalog, _root) = catalog_over(
        cache.path(),
        dir.path(),
        &[("said.jsonl", vec![user("archiveword here")])],
    );
    let archive = tempdir();
    save_transcript(archive.path(), "copy.jsonl", &[user("archiveword copied")]);
    catalog
        .reconcile_root(Root {
            path: archive.path().to_string_lossy().to_string(),
            source: "archive".to_string(),
            scope: "global".to_string(),
            archive: true,
            ..Root::default()
        })
        .expect("reconcile the archive");
    let subagents = dir.path().join("subagents");
    std::fs::create_dir_all(&subagents).expect("create the subagent folder");
    save_transcript(&subagents, "kid.jsonl", &[user("archiveword by a worker")]);
    catalog
        .reconcile_root(Root {
            path: subagents.to_string_lossy().to_string(),
            source: "subagent".to_string(),
            scope: "global".to_string(),
            ..Root::default()
        })
        .expect("reconcile the subagent folder");

    let hub = hub_in(dir.path());
    hub.set_history_catalog(std::sync::Arc::new(catalog));
    let page = hub
        .history_search(&hit_request("archiveword", 20))
        .expect("the candidate page");
    assert_eq!(
        page.items.len(),
        3,
        "the projection indexes every one of them; the view is what leaves two out"
    );

    let answer = hub
        .history_hits(&hit_request("archiveword", 20))
        .expect("the hit view");
    assert_eq!(
        answer.hits.len(),
        1,
        "Go session_search.go:55 skips an archive copy and a subagent transcript"
    );
    assert_eq!(
        answer.hits[0].path,
        dir.path().join("said.jsonl").to_string_lossy()
    );
}

#[test]
fn the_hit_title_is_the_custom_name_and_falls_back_to_the_topic() {
    let dir = tempdir();
    let cache = tempdir();
    for name in ["named.jsonl", "topic.jsonl", "bare.jsonl"] {
        save_transcript(dir.path(), name, &[user("titleword said")]);
    }
    reasonix_state::sessionstore::branch::rename_session(
        &dir.path().join("named.jsonl"),
        "Renamed",
    )
    .expect("rename the conversation");
    reasonix_state::sessionstore::branch::update_branch_meta(
        &dir.path().join("topic.jsonl"),
        false,
        |meta| {
            meta.topic_title = "The topic title".to_string();
            Ok(())
        },
    )
    .expect("stamp the topic");
    let (catalog, _root) = catalog_over(cache.path(), dir.path(), &[]);

    let hub = hub_in(dir.path());
    hub.set_history_catalog(std::sync::Arc::new(catalog));
    let answer = hub
        .history_hits(&hit_request("titleword", 20))
        .expect("the hit view");
    let title_of = |id: &str| {
        answer
            .hits
            .iter()
            .find(|hit| hit.id == id)
            .unwrap_or_else(|| panic!("{id} answered no hit"))
            .title
            .clone()
    };
    assert_eq!(title_of("named"), "Renamed");
    assert_eq!(
        title_of("topic"),
        "The topic title",
        "Go session_search.go:63-66 falls back to the topic title only when no custom name exists"
    );
    assert_eq!(title_of("bare"), "");
    let wire = serde_json::to_value(&answer.hits).expect("serialize hits");
    let untitled = wire
        .as_array()
        .expect("array")
        .iter()
        .find(|hit| hit["id"] == "bare")
        .expect("the untitled conversation");
    assert!(
        untitled.get("title").is_none(),
        "an untitled conversation carries no title field, as Go's omitempty says"
    );
}

#[test]
fn a_transcript_the_projection_no_longer_describes_is_dropped_and_requeued() {
    let dir = tempdir();
    let cache = tempdir();
    let (catalog, _root) = catalog_over(
        cache.path(),
        dir.path(),
        &[
            ("gone.jsonl", vec![user("droppedword vanished")]),
            ("changed.jsonl", vec![user("droppedword rewritten")]),
        ],
    );
    std::fs::remove_file(dir.path().join("gone.jsonl")).expect("remove the transcript");
    std::fs::write(dir.path().join("changed.jsonl"), "not the transcript\n").expect("rewrite");
    let catalog = std::sync::Arc::new(catalog);
    let hub = hub_in(dir.path());
    hub.set_history_catalog(std::sync::Arc::clone(&catalog));

    let answer = hub
        .history_hits(&hit_request("droppedword", 5))
        .expect("a stale row is an answer, not a failure");
    assert!(
        answer.hits.is_empty(),
        "Go candidateTexts.of refuses a row that no longer describes its file"
    );
    assert_eq!(
        catalog.queued_len(),
        2,
        "each dropped row requeues its source, so the projection cannot certify itself complete"
    );
    assert!(
        !answer.index.partial,
        "the identity arm requeues; it does not record a read failure"
    );
}

#[test]
fn the_hit_view_refuses_the_same_typed_causes_as_the_page() {
    let dir = tempdir();
    let hub = hub_in(dir.path());
    assert_eq!(
        hub.history_hits(&hit_request("anything", 5)).unwrap_err(),
        HistorySearchRefusal::NoProjection,
        "no projection is a different fact from a query that matched nothing"
    );

    let cache = tempdir();
    let (catalog, _root) = catalog_over(
        cache.path(),
        dir.path(),
        &[("said.jsonl", vec![user("wordmark here")])],
    );
    hub.set_history_catalog(std::sync::Arc::new(catalog));
    assert_eq!(
        hub.history_hits(&hit_request("   ", 5)).unwrap_err(),
        HistorySearchRefusal::QueryRefused,
        "words with no term are refused before the index is read, as the page refuses them"
    );
}

#[test]
fn the_hit_view_honours_the_scope_roots_and_limit_arms() {
    let project = tempdir();
    let global = tempdir();
    let cache = tempdir();
    let (catalog, project_root) = catalog_over(
        cache.path(),
        project.path(),
        &[("here.jsonl", vec![user("scopeword spoken here")])],
    );
    save_transcript(
        global.path(),
        "there.jsonl",
        &[user("scopeword spoken there")],
    );
    catalog
        .reconcile_root(Root {
            path: global.path().to_string_lossy().to_string(),
            source: "global".to_string(),
            ..Root::default()
        })
        .expect("reconcile the global root");
    let hub = hub_in(project.path());
    hub.set_history_catalog(std::sync::Arc::new(catalog));

    let both = hub
        .history_hits(&hit_request("scopeword", 20))
        .expect("both workspaces are searched");
    assert_eq!(both.hits.len(), 2);

    let scoped = hub
        .history_hits(&SearchRequest {
            scope: "project".to_string(),
            workspace_root: project_root.workspace_root.clone(),
            ..hit_request("scopeword", 20)
        })
        .expect("the scope arm reaches the hit view");
    assert_eq!(
        scoped.hits.len(),
        1,
        "a project-scoped view answers only the project's conversations"
    );

    let rooted = hub
        .history_hits(&SearchRequest {
            roots: vec![global.path().to_string_lossy().to_string()],
            ..hit_request("scopeword", 20)
        })
        .expect("the roots arm reaches the hit view");
    assert_eq!(rooted.hits.len(), 1);
    assert_eq!(rooted.hits[0].id, "there");

    let capped = hub
        .history_hits(&hit_request("scopeword", 1))
        .expect("the limit counts conversations");
    assert_eq!(capped.hits.len(), 1);
    assert_eq!(
        capped.hits[0].path, both.hits[0].path,
        "Go session_search.go:72 stops the walk at limit conversations, on the best-ranked one"
    );
}

#[test]
fn a_tool_call_hit_is_the_call_the_projection_indexed() {
    let dir = tempdir();
    let cache = tempdir();
    let (catalog, _root) = catalog_over(
        cache.path(),
        dir.path(),
        &[(
            "ran.jsonl",
            vec![
                user("prose without the marker"),
                assistant_call("bash", "echo toolwordmarker"),
                tool("bash", "toolwordmarker printed"),
            ],
        )],
    );
    let hub = hub_in(dir.path());
    hub.set_history_catalog(std::sync::Arc::new(catalog));

    let answer = hub
        .history_hits(&SearchRequest {
            kinds: vec!["tool_input".to_string()],
            tool_name: "bash".to_string(),
            ..hit_request("toolwordmarker", 5)
        })
        .expect("the kinds and tool_name arms reach the hit view");
    assert_eq!(answer.hits.len(), 1, "one conversation, one hit");
    assert_eq!(
        answer.hits[0].role, "assistant",
        "the surviving row is the call, not the result it produced"
    );
    assert_eq!(answer.hits[0].message_index, 1);
    assert!(
        answer.hits[0].snippet.contains("toolwordmarker"),
        "the passage is the call's own text"
    );
}
