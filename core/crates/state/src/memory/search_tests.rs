use std::fs;
use std::path::Path;

use chrono::{TimeZone, Utc};

use super::search::{
    MemoryHit, SearchError, SearchOptions, clamp_search_limit, count_omitted, format_memory_hits,
    parse_search_scope, parse_search_type, search_memories,
};
use super::{
    FactScope, FactType, Memory, SaveOptions, Store, format_memory_hits as exported_format,
};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target/test-tmp");
    fs::create_dir_all(&base).expect("create worktree test temp root");
    tempfile::Builder::new()
        .prefix(".tmpmemorysearch")
        .tempdir_in(&base)
        .expect("create memory search test directory")
}

fn store_at(root: &Path) -> Store {
    Store::new(root.join("memory"))
}

fn save(store: &Store, memory: Memory) {
    store
        .save_with_options(memory, SaveOptions::default())
        .expect("save memory fixture");
}

fn fact(name: &str, body: &str) -> Memory {
    Memory {
        name: name.to_owned(),
        description: format!("description for {name}"),
        body: body.into(),
        ..Memory::default()
    }
}

fn hit(memory: Memory, score: f64, snippet: &str) -> MemoryHit {
    MemoryHit {
        memory,
        score,
        snippet: snippet.to_owned(),
    }
}

#[test]
fn explicit_search_indexes_every_go_corpus_field() {
    let cases = [
        (
            "nameonlytoken",
            Memory {
                name: "nameonlytoken".into(),
                ..fact("filler", "filler")
            },
            "nameonlytoken",
        ),
        (
            "title",
            Memory {
                title: "titleonlytoken".into(),
                ..fact("filler", "filler")
            },
            "titleonlytoken",
        ),
        (
            "type",
            Memory {
                fact_type: FactType::Reference,
                ..fact("filler", "filler")
            },
            "reference",
        ),
        (
            "scope",
            Memory {
                scope: Some(FactScope::Global),
                ..fact("filler", "filler")
            },
            "global",
        ),
        (
            "description",
            Memory {
                description: "descriptiononlytoken".into(),
                ..fact("filler", "filler")
            },
            "descriptiononlytoken",
        ),
        (
            "keywords",
            Memory {
                keywords: "keywordsonlytoken".into(),
                ..fact("filler", "filler")
            },
            "keywordsonlytoken",
        ),
        ("body", fact("filler", "bodyonlytoken"), "bodyonlytoken"),
    ];
    for (label, memory, query) in cases {
        let tmp = tempdir();
        let mut store = store_at(tmp.path());
        store.global_dir = tmp.path().join("global");
        save(&store, memory);
        let report = search_memories(&store, query, SearchOptions::default())
            .unwrap_or_else(|error| panic!("{label} search: {error}"));
        assert_eq!(report.hits.len(), 1, "{label} must be searchable");
        assert_eq!(report.omitted, 0, "{label}");
    }
}

#[test]
fn explicit_search_orders_ties_by_name_and_excludes_archived_facts() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    save(&store, fact("zeta", "sharedtoken"));
    save(&store, fact("alpha", "sharedtoken"));
    save(&store, fact("archived", "sharedtoken"));
    store.archive("archived").expect("archive fixture");

    let report = search_memories(&store, "sharedtoken", SearchOptions::default()).expect("search");
    let names = report
        .hits
        .iter()
        .map(|hit| hit.memory.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["alpha", "zeta"]);
    assert_eq!(report.hits[0].score, report.hits[1].score);
}

#[test]
fn explicit_search_clamps_default_and_maximum_limits_and_counts_tail() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    for index in 0..25 {
        save(&store, fact(&format!("note-{index:02}"), "sharedtoken"));
    }
    assert_eq!(clamp_search_limit(0), 8);
    assert_eq!(clamp_search_limit(-4), 8);
    assert_eq!(clamp_search_limit(99), 20);

    let default =
        search_memories(&store, "sharedtoken", SearchOptions::default()).expect("default search");
    assert_eq!(default.hits.len(), 8);
    assert_eq!(default.omitted, 17);
    let maximum = search_memories(
        &store,
        "sharedtoken",
        SearchOptions {
            limit: 99,
            ..SearchOptions::default()
        },
    )
    .expect("maximum search");
    assert_eq!(maximum.hits.len(), 20);
    assert_eq!(maximum.omitted, 5);
}

#[test]
fn explicit_search_applies_inclusive_relative_floor_and_counts_both_drop_reasons() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    save(
        &store,
        fact("rare-cache-rule", "rareterm common common common"),
    );
    for index in 0..12 {
        save(&store, fact(&format!("common-note-{index:02}"), "common"));
    }
    let report = search_memories(
        &store,
        "rareterm common",
        SearchOptions {
            limit: 20,
            ..SearchOptions::default()
        },
    )
    .expect("floor search");
    assert_eq!(report.hits.len(), 1);
    assert_eq!(report.hits[0].memory.name, "rare-cache-rule");
    assert_eq!(report.omitted, 12);
    assert_eq!(count_omitted(12, 5, 3), 9);
    assert_eq!(count_omitted(12, 4, 5), 8);
}

#[test]
fn explicit_search_filters_normalized_type_and_scope() {
    let tmp = tempdir();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    save(
        &store,
        Memory {
            fact_type: FactType::User,
            ..fact("local-user", "sharedtoken")
        },
    );
    save(
        &store,
        Memory {
            fact_type: FactType::User,
            scope: Some(FactScope::Global),
            ..fact("global-user", "sharedtoken")
        },
    );
    save(
        &store,
        Memory {
            fact_type: FactType::Project,
            ..fact("local-project", "sharedtoken")
        },
    );

    assert_eq!(
        parse_search_type(" USER ").expect("type"),
        Some(FactType::User)
    );
    assert_eq!(
        parse_search_scope(" GLOBAL ").expect("scope"),
        Some(FactScope::Global)
    );
    let report = search_memories(
        &store,
        "sharedtoken",
        SearchOptions {
            fact_type: parse_search_type("user").expect("type"),
            scope: parse_search_scope("global").expect("scope"),
            limit: 8,
        },
    )
    .expect("filtered search");
    assert_eq!(report.hits.len(), 1);
    assert_eq!(report.hits[0].memory.name, "global-user");
}

#[test]
fn explicit_search_rejects_missing_unsearchable_and_invalid_filters() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    assert!(matches!(
        search_memories(&store, " \t\n", SearchOptions::default()),
        Err(SearchError::QueryRequired)
    ));
    assert!(matches!(
        search_memories(&store, "://", SearchOptions::default()),
        Err(SearchError::NoSearchableTerms)
    ));
    assert!(matches!(
        parse_search_type("constraint"),
        Err(SearchError::InvalidType)
    ));
    assert!(matches!(
        parse_search_scope("workspace"),
        Err(SearchError::InvalidScope)
    ));
    assert_eq!(
        SearchError::InvalidType.to_string(),
        "type must be one of user, feedback, project, reference"
    );
    assert_eq!(
        SearchError::InvalidScope.to_string(),
        "scope must be one of project, global"
    );
}

#[test]
fn explicit_search_snippet_uses_a_260_rune_budget() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    save(&store, fact("long-cjk", &"界".repeat(400)));
    let report = search_memories(&store, "界界", SearchOptions::default()).expect("CJK search");
    assert_eq!(report.hits.len(), 1);
    let snippet = &report.hits[0].snippet;
    assert_eq!(snippet.chars().count(), 263);
    assert!(snippet.contains('界'));
    assert!(snippet.ends_with("..."));
}

#[test]
fn explicit_search_no_hit_text_is_exact_and_omits_the_read_reminder() {
    let output = format_memory_hits("missing <tag> & \"quote\"\nnext", &[], 0, Utc::now());
    let expected = "No saved memories matched \"missing \\u003ctag\\u003e \\u0026 \\\"quote\\\"\\nnext\".\n\n0 results does not prove the fact was never recorded. Try:\n1. Retry with 1-3 distinctive terms (function name, task id, rare phrase) instead of a long generic sentence.\n2. For exact literals that punctuation splits (URLs, ports, file paths, command flags), search one distinctive token or inspect the memory directory directly.\n3. For verbatim original wording or exact command output, use the history tool; saved memories may paraphrase.";
    assert_eq!(output, expected);
    assert!(!output.contains("Use operation="));
}

#[test]
fn explicit_search_hit_format_uses_stable_references_and_omission_note() {
    let now = Utc.timestamp_opt(1_800_000_000, 0).unwrap();
    let memory = Memory {
        id: "mem-1".into(),
        revision: 7,
        name: "release-target".into(),
        description: "Line one\nline two".into(),
        fact_type: FactType::Reference,
        scope: Some(FactScope::Global),
        created_at: Some(now),
        ..Memory::default()
    };
    let output = exported_format("release", &[hit(memory, 1.25, "release snippet")], 3, now);
    let expected = "Memory search results for \"release\":\n\n1. score=1.250 id=mem-1 revision=7 name=release-target scope=global type=reference state=clear title=release target\n   reference: global/release-target.md\n   description: Line one line two\n   snippet: release snippet\n\n- omitted=3 additional fact(s) because of the result limit or the relevance floor\n\nUse operation=\"read\" with a stable memory id to inspect the full saved fact.";
    assert_eq!(output, expected);
}
