use std::fs;
use std::sync::Arc;

use reasonix_agent::compose::DefaultComposer;
use reasonix_agent::seams::{RequestBase, RequestComposer};
use reasonix_agent::sink::Sink as AgentSink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_contract::provider::{Message, Role};
use reasonix_state::memory::{Memory, MemoryBody, Options, Store};
use reasonix_tools::Registry;

use crate::memory::FilesystemMemoryStore;
use crate::memory_prompt::MemoryComposer;

fn user(text: &str, created_at: i64) -> Message {
    Message {
        role: Role::USER,
        content: text.to_owned(),
        raw_content: text.to_owned(),
        created_at,
        ..Message::default()
    }
}

#[derive(Default)]
struct RecallSink {
    audits: std::sync::Mutex<Vec<MemoryRecallAudit>>,
}

impl AgentSink for RecallSink {
    fn emit(&self, _: Event) {}

    fn record_memory_recall(&self, audit: MemoryRecallAudit) {
        self.audits.lock().expect("audits").push(audit);
    }
}

impl RecallSink {
    fn audits(&self) -> Vec<MemoryRecallAudit> {
        self.audits.lock().expect("audits").clone()
    }
}

fn loaded(root: &std::path::Path) -> (Arc<FilesystemMemoryStore>, Store) {
    let user_dir = root.join("user");
    let workspace = root.join("workspace");
    fs::create_dir_all(&user_dir).expect("user dir");
    fs::create_dir_all(&workspace).expect("workspace");
    let store = Store::store_for(&user_dir, &workspace);
    store
        .save(Memory {
            name: "quartz-cache".into(),
            description: "quartz cache description".into(),
            body: "quartz cache body".into(),
            ..Memory::default()
        })
        .expect("save memory");
    let adapter = Arc::new(FilesystemMemoryStore::loaded(Options {
        cwd: workspace,
        user_dir,
        recall_limit: 4,
        recall_max_chars: 2400,
        ..Options::default()
    }));
    (adapter, store)
}

#[test]
fn memory_background_is_prefix_state_and_turn_projections_surround_only_the_user_text() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, store) = loaded(tmp.path());
    fs::write(tmp.path().join("workspace/AGENTS.md"), "Use tabs.").expect("instructions");
    let composer = MemoryComposer::new(adapter.clone());
    let registry = Registry::new();
    let messages = vec![user("Explain the quartz cache", 7)];

    let request = composer
        .compose(
            &adapter.system_prompt("BASE"),
            &messages,
            &registry,
            &RequestBase::default(),
        )
        .expect("compose");
    assert!(request.messages[0].content.starts_with("BASE\n\n# Memory"));
    assert!(!request.messages[0].content.contains("Use tabs."));
    let projected = &request.messages[1].content;
    assert!(
        projected.find("<project-instructions>").unwrap() < projected.find("Use tabs.").unwrap()
    );
    assert!(
        projected.find("Use tabs.").unwrap() < projected.find("Explain the quartz cache").unwrap()
    );
    assert!(
        projected
            .find("<memory-recall>")
            .unwrap_or_else(|| panic!("missing recall block:\n{projected}"))
            > projected.find("Explain the quartz cache").unwrap()
    );
    assert!(projected.contains("quartz cache body"), "{projected}");

    let replay = composer
        .compose(
            &adapter.system_prompt("BASE"),
            &messages,
            &registry,
            &RequestBase::default(),
        )
        .expect("replay");
    assert_eq!(
        replay.messages[1]
            .content
            .matches("<project-instructions>")
            .count(),
        1
    );
    let listed = store.list_active().expect("list").facts;
    assert_eq!(
        listed
            .iter()
            .find(|fact| fact.name == "quartz-cache")
            .expect("fact")
            .uses,
        1
    );
}

#[test]
fn standing_instructions_and_recall_remain_in_later_provider_requests() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    fs::write(tmp.path().join("workspace/AGENTS.md"), "Use tabs.").expect("instructions");
    let composer = MemoryComposer::new(adapter);
    let registry = Registry::new();
    composer
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 1)],
            &registry,
            &RequestBase::default(),
        )
        .expect("first");

    let next = composer
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 1), user("A follow-up", 2)],
            &registry,
            &RequestBase::default(),
        )
        .expect("next");
    let contents = next
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        contents
            .iter()
            .filter(|text| text.contains("Use tabs."))
            .count(),
        1
    );
    assert_eq!(
        contents
            .iter()
            .filter(|text| text.contains("quartz cache body"))
            .count(),
        1
    );
}

#[test]
fn rewinding_to_an_earlier_turn_restores_its_standing_projection() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    fs::write(tmp.path().join("workspace/AGENTS.md"), "Use tabs.").expect("instructions");
    let composer = MemoryComposer::new(adapter);
    let registry = Registry::new();
    composer
        .compose(
            "BASE",
            &[user("first", 1)],
            &registry,
            &RequestBase::default(),
        )
        .expect("first");
    composer
        .compose(
            "BASE",
            &[user("first", 1), user("second", 2)],
            &registry,
            &RequestBase::default(),
        )
        .expect("second");

    let rewound = composer
        .compose(
            "BASE",
            &[user("first", 1)],
            &registry,
            &RequestBase::default(),
        )
        .expect("rewound");
    assert!(rewound.messages[1].content.contains("Use tabs."));
}

#[test]
fn a_fold_that_removes_the_projected_turn_reowes_instructions() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    fs::write(tmp.path().join("workspace/AGENTS.md"), "Use tabs.").expect("instructions");
    let composer = MemoryComposer::new(adapter);
    let registry = Registry::new();
    composer
        .compose(
            "BASE",
            &[user("first", 1)],
            &registry,
            &RequestBase::default(),
        )
        .expect("first");

    let folded = composer
        .compose(
            "BASE",
            &[user("after the fold", 2)],
            &registry,
            &RequestBase::default(),
        )
        .expect("folded");
    assert!(folded.messages[1].content.contains("Use tabs."));
}

#[test]
fn a_note_queued_during_a_turn_reaches_the_next_round_without_repeating_recall() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, store) = loaded(tmp.path());
    let composer = MemoryComposer::new(adapter.clone());
    let messages = vec![user("Explain the quartz cache", 1)];
    composer
        .compose("BASE", &messages, &Registry::new(), &RequestBase::default())
        .expect("first");
    adapter.queue_memory_note("external change");
    let next = composer
        .compose("BASE", &messages, &Registry::new(), &RequestBase::default())
        .expect("next");
    assert_eq!(
        next.messages[1].content.matches("<memory-update>").count(),
        1
    );
    assert!(next.messages[1].content.contains("external change"));
    assert_eq!(
        next.messages[1].content.matches("<memory-recall>").count(),
        1
    );
    assert_eq!(
        store
            .list_active()
            .expect("list")
            .facts
            .iter()
            .find(|fact| fact.name == "quartz-cache")
            .expect("fact")
            .uses,
        1
    );
}

#[test]
fn removing_visible_instructions_projects_the_cleared_block_once() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    let path = tmp.path().join("workspace/AGENTS.md");
    fs::write(&path, "Use tabs.").expect("instructions");
    let composer = MemoryComposer::new(adapter);
    let registry = Registry::new();
    let first = composer
        .compose(
            "BASE",
            &[user("first question", 1)],
            &registry,
            &RequestBase::default(),
        )
        .expect("first");
    assert!(first.messages[1].content.contains("Use tabs."));
    fs::remove_file(path).expect("remove");

    let cleared = composer
        .compose(
            "BASE",
            &[user("first question", 1), user("second question", 2)],
            &registry,
            &RequestBase::default(),
        )
        .expect("cleared");
    assert_eq!(
        cleared
            .messages
            .iter()
            .filter(|message| message
                .content
                .contains("standing instructions have been removed"))
            .count(),
        1
    );
    assert!(
        cleared.messages[2]
            .content
            .contains("standing instructions have been removed")
    );
    let settled = composer
        .compose(
            "BASE",
            &[
                user("first question", 1),
                user("second question", 2),
                user("third question", 3),
            ],
            &registry,
            &RequestBase::default(),
        )
        .expect("settled");
    assert_eq!(
        settled
            .messages
            .iter()
            .filter(|message| message
                .content
                .contains("standing instructions have been removed"))
            .count(),
        1
    );
}

#[test]
fn an_external_memory_update_rides_before_the_text_and_suppresses_recall() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    adapter.queue_memory_note(
        "Saved memory \"quartz-cache\": quartz cache description\nquartz cache body",
    );
    let composer = MemoryComposer::new(adapter);
    let request = composer
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 2)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("compose");

    let projected = &request.messages[1].content;
    assert!(
        projected.find("<memory-update>").unwrap()
            < projected.find("Explain the quartz cache").unwrap()
    );
    assert!(projected.contains("quartz cache body"));
    assert!(!projected.contains("<memory-recall>"));
}

#[test]
fn synthetic_user_messages_neither_drain_notes_nor_settle_instruction_debt() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    adapter.queue_memory_note("external change");
    let composer = MemoryComposer::new(adapter.clone());
    let synthetic = vec![Message {
        role: Role::USER,
        content: "Generate a title".to_owned(),
        ..Message::default()
    }];
    let request = composer
        .compose(
            "BASE",
            &synthetic,
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("synthetic");
    assert_eq!(request.messages[1].content, "Generate a title");
    assert_eq!(adapter.drain_pending_notes(), ["external change"]);
}

#[test]
fn an_external_fact_rewrite_reaches_the_next_recall_from_a_reloaded_snapshot() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, store) = loaded(tmp.path());
    let composer = MemoryComposer::new(adapter.clone());
    let first = composer
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 1)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("first");
    assert!(first.messages[1].content.contains("quartz cache body"));

    let mut changed = store.read("quartz-cache").expect("read").expect("fact");
    changed.body = "the corrected quartz cache body".into();
    store.save(changed).expect("rewrite");

    let next = composer
        .compose(
            "BASE",
            &[user("Explain the quartz cache again", 2)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("next");
    assert!(
        next.messages[1]
            .content
            .contains("the corrected quartz cache body")
    );
    assert!(!next.messages[1].content.contains("<memory-update>"));
    assert_eq!(
        adapter.delivered_facts()[0].body,
        MemoryBody::from("the corrected quartz cache body")
    );
}

#[test]
fn a_deleted_fact_is_dropped_from_the_delivered_baseline() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, store) = loaded(tmp.path());
    let composer = MemoryComposer::new(adapter.clone());
    composer
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 1)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("first");
    store.archive("quartz-cache").expect("archive");

    composer
        .compose(
            "BASE",
            &[user("An unrelated question", 2)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("next");
    assert!(adapter.delivered_facts().is_empty());
}

#[test]
fn a_recall_with_no_hits_keeps_the_previous_delivered_baseline() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    let composer = MemoryComposer::new(adapter.clone());
    composer
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 1)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("first");
    composer
        .compose(
            "BASE",
            &[user("An unrelated question", 2)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("next");
    assert_eq!(adapter.delivered_facts().len(), 1);
    assert_eq!(adapter.delivered_facts()[0].name, "quartz-cache");
}

#[test]
fn local_only_and_compaction_messages_do_not_own_turn_projections() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, store) = loaded(tmp.path());
    fs::write(tmp.path().join("workspace/AGENTS.md"), "Use tabs.").expect("instructions");
    adapter.queue_memory_note("external change");
    let composer = MemoryComposer::new(adapter);
    let local = Message {
        role: Role::USER,
        content: "local display only".to_owned(),
        raw_content: "local display only".to_owned(),
        local_only: true,
        created_at: 1,
        ..Message::default()
    };
    let summary = Message {
        role: Role::USER,
        content: "<compaction-summary>older turns</compaction-summary>".to_owned(),
        raw_content: "<compaction-summary>older turns</compaction-summary>".to_owned(),
        created_at: 2,
        ..Message::default()
    };
    let request = composer
        .compose(
            "BASE",
            &[local, summary, user("Explain the quartz cache", 3)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("compose");
    assert_eq!(request.messages.len(), 3, "local-only stays off the wire");
    assert!(
        request
            .messages
            .iter()
            .all(|message| !message.content.contains("local display only"))
    );
    assert!(
        request.messages[1]
            .content
            .contains("<compaction-summary>older turns</compaction-summary>")
    );
    let projected = &request.messages[2].content;
    assert!(projected.contains("Use tabs."), "{projected}");
    assert!(projected.contains("external change"), "{projected}");
    assert!(!projected.contains("<memory-recall>"));
    assert_eq!(
        store
            .list_active()
            .expect("list")
            .facts
            .iter()
            .find(|fact| fact.name == "quartz-cache")
            .expect("fact")
            .uses,
        0
    );
}

#[test]
fn identical_turn_timestamps_and_text_keep_distinct_projections() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    fs::write(tmp.path().join("workspace/AGENTS.md"), "Use tabs.").expect("instructions");
    let composer = MemoryComposer::new(adapter);
    let request = composer
        .compose(
            "BASE",
            &[
                user("Explain the quartz cache", 7),
                user("Explain the quartz cache", 7),
            ],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("compose");
    assert_eq!(
        request
            .messages
            .iter()
            .filter(|message| message.content.contains("Use tabs."))
            .count(),
        1
    );
    assert!(request.messages[2].content.contains("Use tabs."));
    assert_eq!(
        request
            .messages
            .iter()
            .filter(|message| message.content.contains("<memory-recall>"))
            .count(),
        1
    );
    assert!(!request.messages[1].content.contains("<memory-recall>"));
}

#[test]
fn a_resumed_composed_turn_is_not_projected_twice() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, store) = loaded(tmp.path());
    fs::write(tmp.path().join("workspace/AGENTS.md"), "Use tabs.").expect("instructions");
    let original = MemoryComposer::new(adapter);
    let composed = original
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 1)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("compose");
    let resumed_message = Message {
        content: composed.messages[1].content.clone(),
        raw_content: "Explain the quartz cache".to_owned(),
        ..user("Explain the quartz cache", 1)
    };
    let (resumed, _) = loaded(tmp.path());
    let request = MemoryComposer::new(resumed)
        .compose(
            "BASE",
            &[resumed_message],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("resume");
    let projected = &request.messages[1].content;
    assert_eq!(projected.matches("<project-instructions>").count(), 1);
    assert_eq!(projected.matches("<memory-recall>").count(), 1);
    assert_eq!(
        store
            .list_active()
            .expect("list")
            .facts
            .iter()
            .find(|fact| fact.name == "quartz-cache")
            .expect("fact")
            .uses,
        1
    );
}

#[test]
fn a_recall_decision_is_retained_audited_once_and_contains_no_fact_content() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    let sink = Arc::new(RecallSink::default());
    let composer = MemoryComposer::with_sink(adapter.clone(), sink.clone());
    let messages = vec![user("Explain the quartz cache", 1)];
    composer
        .compose("BASE", &messages, &Registry::new(), &RequestBase::default())
        .expect("first");
    let audits = sink.audits();
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].hits.len(), 1);
    assert_eq!(audits[0].hits[0].kind, "project");
    assert_eq!(audits[0].hits[0].scope, "project");
    assert_eq!(audits[0].hits[0].freshness, "fresh");
    assert!(audits[0].suppression_code.is_empty());
    assert!(!format!("{:?}", audits).contains("quartz cache"));
    let retained = adapter.last_memory_recall().expect("retained recall");
    assert_eq!(retained.hits.len(), 1);
    assert_eq!(retained.hits[0].memory.name, "quartz-cache");

    composer
        .compose("BASE", &messages, &Registry::new(), &RequestBase::default())
        .expect("replay");
    assert_eq!(sink.audits().len(), 1);
}

#[test]
fn suppression_audits_keep_carried_note_ahead_of_retrieval_off() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    adapter.queue_memory_note("private note body");
    let sink = Arc::new(RecallSink::default());
    let composer = MemoryComposer::with_sink(adapter.clone(), sink.clone());
    composer
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 1)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("compose");
    let audits = sink.audits();
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].suppression_code, "carried-note");
    assert!(audits[0].hits.is_empty());
    assert_eq!(audits[0].char_budget, 0);
    assert_eq!(audits[0].used_chars, 0);
    assert!(!format!("{:?}", audits).contains("private note body"));
    assert_eq!(
        adapter
            .last_memory_recall()
            .expect("retained")
            .suppression_code
            .expect("code")
            .as_str(),
        "carried-note"
    );

    let (off, _) = loaded(tmp.path());
    let sink = Arc::new(RecallSink::default());
    off.set_retrieval(false);
    let composer = MemoryComposer::with_sink(off.clone(), sink.clone());
    composer
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 2)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("compose");
    assert_eq!(sink.audits()[0].suppression_code, "retrieval-off");
    assert_eq!(
        off.last_memory_recall()
            .expect("retained")
            .suppression_code
            .expect("code")
            .as_str(),
        "retrieval-off"
    );
}

#[test]
fn a_resumed_composed_turn_preserves_recall_without_another_audit() {
    let tmp = tempfile::tempdir().expect("tmp");
    let (adapter, _) = loaded(tmp.path());
    let sink = Arc::new(RecallSink::default());
    MemoryComposer::with_sink(adapter, sink.clone())
        .compose(
            "BASE",
            &[user("Explain the quartz cache", 1)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("original");
    let resumed = Message {
        content: format!(
            "Explain the quartz cache\n\n<memory-recall>\n{}\n</memory-recall>",
            "saved recall"
        ),
        raw_content: "Explain the quartz cache".to_owned(),
        ..user("Explain the quartz cache", 1)
    };
    let sink = Arc::new(RecallSink::default());
    let (adapter, _) = loaded(tmp.path());
    let request = MemoryComposer::with_sink(adapter.clone(), sink.clone())
        .compose(
            "BASE",
            &[resumed],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("resumed");
    assert_eq!(
        request.messages[1]
            .content
            .matches("<memory-recall>")
            .count(),
        1
    );
    assert!(sink.audits().is_empty());
    assert!(adapter.last_memory_recall().is_none());
}

#[test]
fn the_default_composer_remains_the_fallthrough_shape() {
    let composer = DefaultComposer::default();
    let request = composer
        .compose(
            "BASE",
            &[user("hello", 1)],
            &Registry::new(),
            &RequestBase::default(),
        )
        .expect("compose");
    assert_eq!(request.messages[1].content, "hello");
}
