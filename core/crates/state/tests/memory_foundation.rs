use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{TimeZone, Utc};
use reasonix_state::memory::{
    Activation, ArchivedMemory, Error, FactScope, FactType, ListFilter, Memory, SaveOptions, Store,
    Volatility, default_importance, html_escape, legacy_memory_id, normalize_activation,
    normalize_fact_scope, normalize_galaxy, normalize_importance, normalize_subject_key,
    normalize_type, normalize_volatility, one_line, parse_memory, render, render_index_line,
    resolve_activation, slug, workspace_slug,
};
use tempfile::TempDir;

fn store_at(root: &Path) -> Store {
    Store::new(root.join("memory"))
}

fn fact(name: &str, body: &str) -> Memory {
    Memory {
        name: name.to_owned(),
        description: format!("description for {name}"),
        body: body.into(),
        ..Memory::default()
    }
}

fn save(store: &Store, memory: Memory) -> reasonix_state::memory::SaveResult {
    store
        .save_with_options(memory, SaveOptions::default())
        .unwrap()
}

fn render_text(memory: &Memory, name: &str) -> String {
    String::from_utf8(render(memory, name)).unwrap()
}

#[test]
fn paths_are_project_first_and_scope_qualified() {
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    save(&store, fact("global/shared.md", "global"));
    save(&store, fact("project/shared.md", "project"));

    assert_eq!(store.read("shared").unwrap().unwrap().body, "project");
    assert_eq!(
        store.read("project/shared").unwrap().unwrap().body,
        "project"
    );
    assert_eq!(
        store.read("global/shared.md").unwrap().unwrap().body,
        "global"
    );
    assert_eq!(store.path("shared").unwrap(), store.dir.join("shared.md"));
    assert_eq!(
        store.path("global/shared").unwrap(),
        store.global_dir.join("shared.md")
    );
    assert_eq!(
        store.path("new-name").unwrap(),
        store.dir.join("new-name.md")
    );
}

#[test]
fn path_fallback_prefers_global_without_changing_legacy_list_dedup() {
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    fs::create_dir_all(&store.global_dir).unwrap();
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(
        store.global_dir.join("shared.md"),
        b"---\nname: global-label\n---\nglobal",
    )
    .unwrap();
    fs::write(
        store.dir.join("shared.md"),
        b"---\nname: project-label\n---\nproject",
    )
    .unwrap();

    assert_eq!(
        store.path("shared").unwrap(),
        store.global_dir.join("shared.md")
    );
    let names = store
        .list()
        .unwrap()
        .into_iter()
        .map(|memory| memory.name)
        .collect::<Vec<_>>();
    assert_eq!(names, ["global-label", "project-label"]);
}

#[test]
fn store_for_resolves_workspace_and_zero_store_stays_disabled() {
    let tmp = TempDir::new().unwrap();
    let cwd = tmp.path().join("Work Space");
    fs::create_dir(&cwd).unwrap();
    let store = Store::store_for(tmp.path(), &cwd);
    assert_eq!(
        store.dir,
        tmp.path()
            .join("projects")
            .join(workspace_slug(&cwd.to_string_lossy()))
            .join("memory")
    );
    assert_eq!(store.global_dir, tmp.path().join("memory/global"));

    let zero = Store::store_for(Path::new(""), &cwd);
    assert_eq!(zero.dir, PathBuf::new());
    assert_eq!(zero.global_dir, PathBuf::new());
    assert!(zero.read("missing").unwrap().is_none());
    assert!(zero.list().unwrap().is_empty());
    assert!(zero.list_all().unwrap().is_empty());
    assert!(zero.list_archived().unwrap().is_empty());
    assert!(zero.revisions("missing").unwrap().is_empty());
    assert_eq!(
        zero.archive("missing").unwrap_err().code(),
        "memory.store_unavailable"
    );
    assert_eq!(
        zero.save(fact("x", "b")).unwrap_err().code(),
        "memory.store_unavailable"
    );
}

#[test]
fn workspace_slug_matches_go_path_and_hash_fixtures() {
    let unix_expected = if cfg!(windows) {
        "-users-alice-work space-project"
    } else {
        "-Users-alice-Work Space-project"
    };
    assert_eq!(
        workspace_slug("/Users/alice/Work Space/project"),
        unix_expected
    );
    let windows_expected = if cfg!(windows) {
        "c--users-alice-work space-project"
    } else {
        "C--Users-Alice-Work Space-project"
    };
    assert_eq!(
        workspace_slug("C:\\Users\\Alice\\Work Space\\project"),
        windows_expected
    );

    let long = format!(
        "/{}",
        "always-verify-the-desktop-session-lease-before-rebuild/".repeat(8)
    );
    let long_expected = "-always-verify-the-desktop-session-lease-before-rebuild-always-verify-the-desktop-session-lease-before-rebuild-always-verify-the-desktop-session-lease-before-rebuild-always-verify-the-desktop-session-lease-before-rebuild-always-verify-the-79eca718e9093dc0";
    assert_eq!(workspace_slug(&long), long_expected);
    assert_eq!(long_expected.len(), 255);
}

#[test]
fn global_dir_falls_back_to_project_directory() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    let saved = save(
        &store,
        Memory {
            scope: Some(FactScope::Global),
            ..fact("x", "b")
        },
    );
    assert_eq!(saved.path, store.dir.join("x.md"));
    assert_eq!(store.dir_for(FactScope::Global), store.dir);
}

#[test]
fn frontmatter_and_body_round_trip_schema_v2_and_metacharacters() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    let memory = Memory {
        name: "escaped".into(),
        title: "My plan: step one #42".into(),
        description: "The \"golden\" path: don't drop it".into(),
        fact_type: FactType::Constraint,
        scope: Some(FactScope::Global),
        activation: Some(Activation::Pinned),
        volatility: Some(Volatility::Stable),
        subject_key: "project.Release_Branch".into(),
        keywords: "ship,  release".into(),
        galaxy: "  delivery   railway  ".into(),
        importance: 3,
        created_at: Some(Utc.timestamp_opt(1_700_000_000, 123_456_789).unwrap()),
        updated_at: Some(Utc.timestamp_opt(1_700_000_001, 987_654_321).unwrap()),
        expires_at: Some(Utc.timestamp_opt(1_800_000_000, 0).unwrap()),
        last_verified_at: Some(Utc.timestamp_opt(1_700_000_002, 0).unwrap()),
        body: "  first line\nsecond line  ".into(),
        ..Memory::default()
    };
    let saved = save(&store, memory.clone());
    let raw = fs::read(&saved.path).unwrap();
    let text = String::from_utf8(raw.clone()).unwrap();
    assert!(text.starts_with("---\nid: mem-"));
    assert!(text.contains("revision: 1\n"));
    assert!(text.contains("metadata:\n  type: user\n  fact_type: constraint\n  scope: global\n"));
    assert!(text.ends_with("---\n\nfirst line\nsecond line\n"));
    let loaded = store.read("escaped").unwrap().unwrap();
    assert_eq!(loaded.id, saved.memory.id);
    assert_eq!(loaded.title, memory.title);
    assert_eq!(loaded.description, memory.description);
    assert_eq!(loaded.fact_type, FactType::Constraint);
    assert_eq!(loaded.scope, Some(FactScope::Global));
    assert_eq!(loaded.activation, Some(Activation::Pinned));
    assert_eq!(loaded.volatility, Some(Volatility::Stable));
    assert_eq!(loaded.subject_key, "project.release_branch");
    assert_eq!(loaded.keywords, "ship, release");
    assert_eq!(loaded.galaxy, "delivery railway");
    assert_eq!(loaded.importance, 3);
    assert_eq!(loaded.created_at, saved.memory.created_at);
    assert_eq!(loaded.updated_at, saved.memory.updated_at);
    assert_eq!(loaded.expires_at, memory.expires_at);
    assert_eq!(loaded.last_verified_at, memory.last_verified_at);
    assert_eq!(loaded.body, "first line\nsecond line");
    assert_eq!(loaded.strength, 0.0);
    assert_eq!(loaded.uses, 0);
    assert_eq!(loaded.last_used_at, None);
    assert_eq!(loaded.reviewed_at, None);
}

#[test]
fn render_plain_values_is_byte_identical_to_go() {
    let memory = Memory {
        title: "Prefers tabs".into(),
        description: "User prefers tabs over spaces".into(),
        fact_type: FactType::User,
        body: "Always indent with tabs.".into(),
        ..Memory::default()
    };
    let expected = "---\nname: prefers-tabs\ntitle: Prefers tabs\ndescription: User prefers tabs over spaces\nmetadata:\n  type: project\n  fact_type: user\n  scope: project\n---\n\nAlways indent with tabs.\n";
    assert_eq!(render_text(&memory, "prefers-tabs"), expected);
}

#[test]
fn render_scalar_styles_match_go_yaml_v3() {
    let cases = [
        ("My plan: step one", "'My plan: step one'"),
        ("Ship #42", "'Ship #42'"),
        ("- looks like a list", "'- looks like a list'"),
        ("Don't: drop", "'Don''t: drop'"),
        ("The \"golden\" path", "The \"golden\" path"),
        ("Don't drop this", "Don't drop this"),
        ("x:y", "x:y"),
        ("a,b", "a,b"),
        ("true", "\"true\""),
        ("yes", "\"yes\""),
        ("001", "\"001\""),
        ("null", "\"null\""),
        ("2026-11-28", "\"2026-11-28\""),
        ("2026-1-2", "\"2026-1-2\""),
        ("2026-1-2T3:4:5Z", "\"2026-1-2T3:4:5Z\""),
        ("2026-1-2t3:4:5Z", "\"2026-1-2t3:4:5Z\""),
        ("2026-1-2 3:4:5", "\"2026-1-2 3:4:5\""),
        ("2026-1-2T03:04:05.123Z", "\"2026-1-2T03:04:05.123Z\""),
        ("2026-1-2T3:4:5,123Z", "\"2026-1-2T3:4:5,123Z\""),
        ("2026-1-2T3:4:5+24:60", "\"2026-1-2T3:4:5+24:60\""),
        ("0001-1-1T0:0:0Z", "\"0001-1-1T0:0:0Z\""),
        ("2026-13-2", "2026-13-2"),
        ("2026-1-2T3:4:60Z", "2026-1-2T3:4:60Z"),
        ("2026-1-2T3:4:5+4:00", "2026-1-2T3:4:5+4:00"),
        ("1.20", "\"1.20\""),
        ("0X2A", "\"0X2A\""),
        ("+0O77", "\"+0O77\""),
        ("-0B101", "\"-0B101\""),
        ("+0xFFFFFFFFFFFFFFFF", "+0xFFFFFFFFFFFFFFFF"),
        ("0xFFFFFFFFFFFFFFFF", "\"0xFFFFFFFFFFFFFFFF\""),
        ("0x10000000000000000", "0x10000000000000000"),
        ("18446744073709551615", "\"18446744073709551615\""),
        ("18446744073709551616", "\"18446744073709551616\""),
        ("1e400", "1e400"),
        ("1:02", "\"1:02\""),
        ("1:02.", "\"1:02.\""),
        ("1:2:03", "\"1:2:03\""),
        ("1:002", "1:002"),
        ("1:02:03.4_5", "\"1:02:03.4_5\""),
        ("_1:02", "_1:02"),
        ("0:60", "0:60"),
        ("---foo", "'---foo'"),
        ("...foo", "'...foo'"),
        ("x:\ty", "\"x:\\ty\""),
        ("x:#y", "x:#y"),
        ("x: #y", "'x: #y'"),
        ("x:\u{a0}y", "x:\u{a0}y"),
        ("line\rbreak", "\"line\\rbreak\""),
        ("line\u{85}break", "\"line\\Nbreak\""),
        ("line\u{2028}break", "'line\u{2028}  break'"),
        ("line\u{2029}break", "'line\u{2029}  break'"),
        ("line\u{2028} break", "\"line\\L break\""),
        ("line \u{2028}break", "\"line \\Lbreak\""),
        ("\u{a0}edge\u{a0}", "\u{a0}edge\u{a0}"),
        ("😀", "\"\\U0001F600\""),
        ("\u{feff}", "\"\\uFEFF\""),
        ("\u{fffe}", "\"\\uFFFE\""),
        ("\u{ffff}", "\"\\uFFFF\""),
    ];
    for (title, expected) in cases {
        let memory = Memory {
            id: "mem-fixed".into(),
            revision: 2,
            created_at: Some(Utc.timestamp_opt(1_700_000_000, 123_456_789).unwrap()),
            title: title.into(),
            description: "description".into(),
            body: "body".into(),
            ..Memory::default()
        };
        let rendered = render_text(&memory, title);
        assert!(
            rendered
                .lines()
                .any(|line| line == format!("name: {expected}")),
            "{title:?} rendered as:\n{rendered}"
        );
        assert!(
            rendered
                .lines()
                .any(|line| { line == "created_at: \"2023-11-14T22:13:20.123456789Z\"" })
        );
    }
}

#[test]
fn render_multiline_names_match_go_yaml_v3_blocks() {
    let cases = [
        ("line\nbreak", "name: |-\n  line\n  break\n"),
        (" line\nbreak", "name: |2-\n   line\n  break\n"),
        ("line \nbreak", "name: \"line \\nbreak\"\n"),
        ("line\n break", "name: |-\n  line\n   break\n"),
        ("line\n\nbreak", "name: |-\n  line\n\n  break\n"),
        ("line\nbreak\n", "name: |\n  line\n  break\n"),
        ("line\nbreak\n\n", "name: |+\n  line\n  break\n\n"),
        ("line\n\tbreak", "name: |-\n  line\n  \tbreak\n"),
    ];
    for (name, scalar) in cases {
        let memory = Memory {
            description: "description".into(),
            body: "body".into(),
            ..Memory::default()
        };
        let expected = format!(
            "---\n{scalar}description: description\nmetadata:\n  type: project\n  scope: project\n---\n\nbody\n"
        );
        assert_eq!(render_text(&memory, name), expected, "name {name:?}");
    }
}

#[test]
fn render_omits_go_zero_timestamps() {
    let zero = Utc.timestamp_opt(-62_135_596_800, 0).unwrap();
    let memory = Memory {
        created_at: Some(zero),
        updated_at: Some(zero),
        expires_at: Some(zero),
        last_verified_at: Some(zero),
        ..fact("alpha", "body")
    };
    let rendered = render_text(&memory, "alpha");
    for field in ["created_at", "updated_at", "expires_at", "last_verified_at"] {
        assert!(!rendered.contains(&format!("{field}:")), "{rendered}");
    }
}

#[test]
fn legacy_parser_handles_fences_crlf_quotes_nested_metadata_and_sequences() {
    let raw = b"---\r\nNAME: ignored\r\nname: 'quoted name'\r\ndescription: \"quoted desc\"\r\nmetadata:\r\n  type: reference\r\n  scope: global\r\nkeywords:\r\n  - alpha\r\n  - \"beta two\"\r\nempty:\r\n---\r\n\r\n body here \r\n";
    let memory = parse_memory("fallback.md", raw);
    assert_eq!(memory.name, "quoted name");
    assert_eq!(memory.description, "quoted desc");
    assert_eq!(memory.fact_type, FactType::Reference);
    assert_eq!(memory.scope, Some(FactScope::Global));
    assert_eq!(memory.keywords, "alpha, beta two");
    assert_eq!(memory.body, "body here");
    assert_eq!(memory.revision, 1);
    assert!(memory.id.starts_with("legacy-"));

    let unclosed = parse_memory("whole.md", b"---\nname: x\nbody");
    assert_eq!(unclosed.name, "whole");
    assert_eq!(unclosed.body, "---\nname: x\nbody");
    let malformed = parse_memory("broken.md", b"---\nname: \"unterminated\n---\nbody");
    assert_eq!(malformed.name, "broken");
    assert_eq!(malformed.body, "body");
    let non_mapping = parse_memory("sequence.md", b"---\n- one\n- two\n---\nbody");
    assert_eq!(non_mapping.name, "sequence");
    assert_eq!(non_mapping.body, "body");
}

#[test]
fn memory_timestamp_parsing_matches_go_rfc3339nano() {
    let cases = [
        ("0001-01-01T00:00:00Z", None),
        ("2023-11-14T22:13:20Z", Some((1_700_000_000, 0))),
        (
            "2023-11-14T22:13:20,123Z",
            Some((1_700_000_000, 123_000_000)),
        ),
        (
            "2023-11-14T22:13:20.123456789123Z",
            Some((1_700_000_000, 123_456_789)),
        ),
        ("2023-11-14T22:13:20+24:00", Some((1_699_913_600, 0))),
        ("2023-11-14T22:13:20-24:00", Some((1_700_086_400, 0))),
        ("2023-11-14T22:13:20+24:60", Some((1_699_910_000, 0))),
        ("2023-11-14T22:13:20+00:60", Some((1_699_996_400, 0))),
        ("2023-11-14T22:13:20+23:60", Some((1_699_913_600, 0))),
        ("2023-11-14t22:13:20z", None),
        ("2023-11-14 22:13:20Z", None),
        ("2023-11-14T22:13:20+25:00", None),
        ("2023-11-14T22:13:20+24:61", None),
        ("2023-11-14T22:13:20.Z", None),
        ("2023-11-14T22:13:20,Z", None),
        ("2023-11-14T22:13:60Z", None),
        ("2023-11-14", None),
    ];
    for (value, expected) in cases {
        let raw = format!("---\ncreated_at: {value}\n---\nbody");
        let actual = parse_memory("alpha.md", raw.as_bytes())
            .created_at
            .map(|time| (time.timestamp(), time.timestamp_subsec_nanos()));
        assert_eq!(actual, expected, "Go RFC3339Nano input {value:?}");
    }
}

#[test]
fn legacy_identity_scope_and_hash_are_deterministic() {
    let legacy_user = Memory {
        fact_type: FactType::User,
        ..Memory::default()
    };
    let legacy_project = Memory {
        fact_type: FactType::Project,
        ..Memory::default()
    };
    assert_eq!(
        parse_memory("prefers-tabs.md", b"body").id,
        legacy_memory_id("prefers-tabs", FactScope::Project)
    );
    let mut explicit = legacy_user.clone();
    explicit.scope = Some(FactScope::Project);
    assert_eq!(
        parse_memory(
            "prefers-tabs.md",
            b"---\nmetadata:\n  type: user\n  scope: project\n---\nbody"
        )
        .id,
        legacy_memory_id("prefers-tabs", FactScope::Project)
    );
    assert_ne!(
        legacy_memory_id("prefers-tabs", FactScope::Global),
        legacy_memory_id("prefers-tabs", FactScope::Project)
    );
    assert_eq!(legacy_project.revision, 0);
    assert_eq!(
        legacy_memory_id("My Setting: prefer 中文", FactScope::Project),
        legacy_memory_id("my-setting-prefer-中文", FactScope::Project)
    );
}

#[test]
fn malformed_or_missing_metadata_keeps_fact_and_filename_identities() {
    let cases = [
        (
            "missing.md",
            b"body only".as_slice(),
            "missing",
            FactType::Project,
            None,
        ),
        (
            "typed.md",
            b"---\nname: ''\nmetadata:\n  type: nonsense\n  scope: nowhere\n---\nbody".as_slice(),
            "typed",
            FactType::Project,
            None,
        ),
        (
            "legacy-user.md",
            b"---\nmetadata:\n  type: user\n---\nbody".as_slice(),
            "legacy-user",
            FactType::User,
            None,
        ),
    ];
    for (filename, raw, name, fact_type, scope) in cases {
        let memory = parse_memory(filename, raw);
        assert_eq!(memory.name, name);
        assert_eq!(memory.fact_type, fact_type);
        assert_eq!(memory.scope, scope);
        assert_eq!(memory.revision, 1);
        assert!(!memory.id.is_empty());
    }
}

#[test]
fn activation_resolution_and_legacy_global_pinning_match_go() {
    assert_eq!(normalize_activation(" PINNED "), Some(Activation::Pinned));
    assert_eq!(normalize_activation("unknown"), None);
    assert_eq!(resolve_activation(&Memory::default()), Activation::Relevant);
    assert_eq!(
        resolve_activation(&Memory {
            fact_type: FactType::User,
            scope: Some(FactScope::Global),
            ..Memory::default()
        }),
        Activation::Pinned
    );
    assert_eq!(
        resolve_activation(&Memory {
            fact_type: FactType::User,
            scope: Some(FactScope::Global),
            activation: Some(Activation::Relevant),
            ..Memory::default()
        }),
        Activation::Relevant
    );
    assert_eq!(normalize_fact_scope(" GLOBAL "), FactScope::Global);
    assert_eq!(normalize_fact_scope("invalid"), FactScope::Project);
    assert_eq!(normalize_type(" CONSTRAINT "), FactType::Constraint);
    assert_eq!(normalize_type("invalid"), FactType::Project);
}

#[test]
fn galaxy_importance_strength_and_no_decay_are_derived() {
    assert_eq!(normalize_galaxy("  one\n two\tthree  "), "one two three");
    assert_eq!(normalize_galaxy(&"界".repeat(50)).chars().count(), 40);
    assert_eq!(normalize_importance(0), 0);
    assert_eq!(normalize_importance(4), 0);
    assert_eq!(normalize_importance(2), 2);
    assert_eq!(default_importance(FactType::Constraint), 3);
    assert_eq!(default_importance(FactType::Reference), 1);
    assert_eq!(default_importance(FactType::Project), 2);

    let stable = Memory {
        volatility: Some(Volatility::Stable),
        ..Memory::default()
    };
    assert_eq!(stable.initial_strength_days(), 120.0);
    assert!(!stable.no_decay());
    let volatile = Memory {
        volatility: Some(Volatility::Volatile),
        ..Memory::default()
    };
    assert_eq!(volatile.initial_strength_days(), 14.0);
    let low = Memory {
        fact_type: FactType::Reference,
        ..Memory::default()
    };
    assert_eq!(low.initial_strength_days(), 7.0);
    let high = Memory {
        fact_type: FactType::Constraint,
        ..Memory::default()
    };
    assert_eq!(high.initial_strength_days(), 120.0);
    assert!(high.no_decay());
    assert!(
        Memory {
            activation: Some(Activation::Pinned),
            ..Memory::default()
        }
        .no_decay()
    );
    assert!(
        Memory {
            volatility: Some(Volatility::Evergreen),
            ..Memory::default()
        }
        .no_decay()
    );
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -1.0] {
        let memory = Memory {
            strength: invalid,
            ..stable.clone()
        };
        assert_eq!(memory.strength_days(), 120.0);
    }
    let explicit = Memory {
        strength: 42.5,
        ..stable.clone()
    };
    assert_eq!(explicit.strength_days(), 42.5);
    assert_eq!(
        normalize_volatility(" EVERGREEN "),
        Some(Volatility::Evergreen)
    );
    assert_eq!(normalize_volatility("other"), None);
}

#[test]
fn subject_keys_normalize_and_are_unique_per_scope() {
    assert_eq!(
        normalize_subject_key(" Project..Release_Branch "),
        "project.release_branch"
    );
    assert_eq!(normalize_subject_key("a___b--c"), "a___b--c");
    assert_eq!(normalize_subject_key("中文 !!!"), "");
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    let first = save(
        &store,
        Memory {
            subject_key: "project.tool".into(),
            ..fact("first", "one")
        },
    );
    let err = store
        .save(Memory {
            subject_key: "PROJECT.TOOL".into(),
            ..fact("second", "two")
        })
        .unwrap_err();
    assert_eq!(err.code(), "memory.subject_conflict");
    assert_eq!(
        err.to_string(),
        format!(
            "subject \"project.tool\" is already tracked by memory id={} revision=1 name=first (current: description for first); if this is the new value of the same fact, update that id instead of creating a second one",
            first.memory.id
        )
    );
    match err {
        Error::SubjectConflict {
            holder_id,
            holder_name,
            ..
        } => {
            assert_eq!(holder_id, first.memory.id);
            assert_eq!(holder_name, "first");
        }
        other => panic!("unexpected error: {other:?}"),
    }
    save(
        &store,
        Memory {
            subject_key: "project.tool".into(),
            scope: Some(FactScope::Global),
            ..fact("global-first", "global")
        },
    );
    save(
        &store,
        Memory {
            id: first.memory.id.clone(),
            subject_key: "project.tool".into(),
            ..fact("first", "updated")
        },
    );
    assert_eq!(store.read("first").unwrap().unwrap().revision, 2);
}

#[test]
fn pinned_budget_counts_trimmed_runes_and_excludes_self() {
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    store.pinned_budget_chars = 5;
    save(
        &store,
        Memory {
            activation: Some(Activation::Pinned),
            ..fact("a", "1234")
        },
    );
    let err = store
        .save(Memory {
            activation: Some(Activation::Pinned),
            ..fact("b", "12")
        })
        .unwrap_err();
    assert_eq!(err.code(), "memory.pinned_budget_chars");
    assert_eq!(
        err.to_string(),
        "pinning this fact would put pinned guidance at 6 chars, over the 5 budget you configured (memory.pinned_budget_chars): unpin or consolidate existing pinned facts, raise the budget, or move rules that must always hold into REASONIX.md/AGENTS.md instructions"
    );
    match err {
        Error::PinnedBudget { total, budget } => {
            assert_eq!(total, 6);
            assert_eq!(budget, 5);
        }
        other => panic!("unexpected error: {other:?}"),
    }
    let updated = save(
        &store,
        Memory {
            id: store.read("a").unwrap().unwrap().id,
            activation: Some(Activation::Pinned),
            ..fact("a", " 12345 ")
        },
    );
    assert_eq!(updated.memory.revision, 2);
    let unicode = Memory {
        activation: Some(Activation::Pinned),
        ..fact("unicode", "界界界")
    };
    assert_eq!(
        store.save(unicode).unwrap_err().code(),
        "memory.pinned_budget_chars"
    );
}

#[test]
fn save_refusals_match_go_diagnostics() {
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");

    let scope = store
        .save(Memory {
            name: "global/shared".into(),
            scope: Some(FactScope::Project),
            ..fact("unused", "body")
        })
        .unwrap_err();
    assert_eq!(scope.code(), "memory.scope_conflict");
    assert_eq!(
        scope.to_string(),
        "memory reference scope \"global\" conflicts with explicit scope \"project\""
    );

    let missing = store.restore("missing", 1).unwrap_err();
    assert_eq!(missing.to_string(), "memory \"missing\" not found");

    let global = save(
        &store,
        Memory {
            name: "global/shared.md".into(),
            scope: Some(FactScope::Global),
            ..fact("unused", "global body")
        },
    );
    let project = save(
        &store,
        Memory {
            name: "project/shared.md".into(),
            scope: Some(FactScope::Project),
            ..fact("unused", "project body")
        },
    );
    let duplicate = store.save(fact("shared", "updated")).unwrap_err();
    assert_eq!(duplicate.code(), "memory.name_active_in_two_scopes");
    assert_eq!(
        duplicate.to_string(),
        format!(
            "memory name \"shared\" is active in two scopes: id \"{}\" (scope project) and id \"{}\" (scope global) (memory.name_active_in_two_scopes); update the fact you meant by its stable id, or save with a scope-qualified name such as \"project/shared\"",
            project.memory.id, global.memory.id
        )
    );
}

#[test]
fn save_cas_create_only_and_stable_id_rename() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "v1"));
    let conflict = store
        .save_with_options(
            Memory {
                id: first.memory.id.clone(),
                ..fact("alpha", "v2")
            },
            SaveOptions {
                expected_revision: 0,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .unwrap_err();
    assert_eq!(conflict.code(), "memory.revision_conflict");
    let create = store
        .save_with_options(
            fact("alpha", "v2"),
            SaveOptions {
                require_create: true,
                ..SaveOptions::default()
            },
        )
        .unwrap_err();
    assert_eq!(create.code(), "memory.already_exists");
    let renamed = store
        .save_with_options(
            Memory {
                id: first.memory.id.clone(),
                name: "beta".into(),
                body: "v2".into(),
                ..Memory::default()
            },
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .unwrap();
    assert_eq!(renamed.memory.id, first.memory.id);
    assert_eq!(renamed.memory.revision, 2);
    assert_eq!(renamed.previous.unwrap().revision, 1);
    assert!(store.read("alpha").unwrap().is_none());
    assert_eq!(store.read("beta").unwrap().unwrap().body, "v2");
    assert_eq!(store.read(&first.memory.id).unwrap().unwrap().name, "beta");
}

#[test]
fn updates_inherit_omitted_fields_and_clear_expiry_explicitly() {
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    let expiry = Utc.timestamp_opt(1_900_000_000, 0).unwrap();
    let first = save(
        &store,
        Memory {
            scope: Some(FactScope::Global),
            activation: Some(Activation::Pinned),
            volatility: Some(Volatility::Stable),
            subject_key: "project.topic".into(),
            expires_at: Some(expiry),
            last_verified_at: Some(expiry),
            keywords: "alias".into(),
            galaxy: "galaxy".into(),
            importance: 3,
            ..fact("topic", "one")
        },
    );
    store.global_dir = store.dir.clone();
    let inherited = save(
        &store,
        Memory {
            id: first.memory.id.clone(),
            body: "two".into(),
            ..Memory::default()
        },
    );
    assert_eq!(inherited.memory.scope, Some(FactScope::Global));
    assert_eq!(inherited.memory.activation, Some(Activation::Pinned));
    assert_eq!(inherited.memory.volatility, Some(Volatility::Stable));
    assert_eq!(inherited.memory.subject_key, "project.topic");
    assert_eq!(inherited.memory.expires_at, Some(expiry));
    assert_eq!(inherited.memory.last_verified_at, Some(expiry));
    assert_eq!(inherited.memory.keywords, "alias");
    assert_eq!(inherited.memory.galaxy, "galaxy");
    assert_eq!(inherited.memory.importance, 3);
    let cleared = store
        .save_with_options(
            Memory {
                id: first.memory.id,
                body: "three".into(),
                ..Memory::default()
            },
            SaveOptions {
                clear_expiry: true,
                ..SaveOptions::default()
            },
        )
        .unwrap();
    assert_eq!(cleared.memory.expires_at, None);
}

#[test]
fn save_treats_explicit_go_zero_times_as_omitted() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    let expiry = Utc.timestamp_opt(1_900_000_000, 0).unwrap();
    let first = save(
        &store,
        Memory {
            expires_at: Some(expiry),
            last_verified_at: Some(expiry),
            ..fact("alpha", "one")
        },
    );
    let zero = Utc.timestamp_opt(-62_135_596_800, 0).unwrap();
    let updated = save(
        &store,
        Memory {
            id: first.memory.id,
            created_at: Some(zero),
            updated_at: Some(zero),
            expires_at: Some(zero),
            last_verified_at: Some(zero),
            ..fact("alpha", "two")
        },
    );
    assert_eq!(updated.memory.created_at, first.memory.created_at);
    assert_ne!(updated.memory.updated_at, Some(zero));
    assert_eq!(updated.memory.expires_at, Some(expiry));
    assert_eq!(updated.memory.last_verified_at, Some(expiry));
}

#[test]
fn name_collisions_and_scope_conflicts_have_typed_identities() {
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    let global = save(&store, fact("global/shared", "global"));
    let project = save(&store, fact("project/shared", "project"));
    let err = store.save(fact("shared", "unqualified")).unwrap_err();
    assert_eq!(err.code(), "memory.name_active_in_two_scopes");
    let err = store
        .save(Memory {
            scope: Some(FactScope::Global),
            ..fact("project/x", "x")
        })
        .unwrap_err();
    assert_eq!(err.code(), "memory.scope_conflict");
    assert_eq!(
        store.read(&global.memory.id).unwrap().unwrap().scope,
        Some(FactScope::Global)
    );
    assert_eq!(
        store.read(&project.memory.id).unwrap().unwrap().scope,
        Some(FactScope::Project)
    );
    assert_eq!(
        store
            .save(Memory {
                id: "missing-id".into(),
                ..fact("x", "x")
            })
            .unwrap_err()
            .code(),
        "memory.id_not_found"
    );
    assert_eq!(
        store.save(fact("---", "x")).unwrap_err().code(),
        "memory.invalid_name"
    );
    assert_eq!(
        store
            .save(Memory {
                id: global.memory.id,
                ..Memory::default()
            })
            .unwrap()
            .memory
            .name,
        "shared"
    );
}

#[test]
fn revision_snapshots_restore_as_new_cas_revisions() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    let first = save(&store, fact("alpha", "v1"));
    save(
        &store,
        Memory {
            id: first.memory.id.clone(),
            body: "v2".into(),
            ..Memory::default()
        },
    );
    let third = save(
        &store,
        Memory {
            id: first.memory.id.clone(),
            body: "v3".into(),
            ..Memory::default()
        },
    );
    let revisions = store.revisions(&first.memory.id).unwrap();
    assert_eq!(
        revisions.iter().map(|m| m.revision).collect::<Vec<_>>(),
        vec![2, 1]
    );
    assert_eq!(revisions[1].body, "v1");
    let snapshot = store
        .dir
        .join(".revisions")
        .join(&first.memory.id)
        .join("000000001.md");
    assert_eq!(
        fs::read(snapshot).unwrap(),
        render_text(&first.memory, "alpha").as_bytes()
    );
    let restored = store.restore(&first.memory.id, 1).unwrap();
    assert_eq!(restored.memory.id, first.memory.id);
    assert_eq!(restored.memory.revision, third.memory.revision + 1);
    assert_eq!(restored.memory.body, "v1");
    assert_eq!(
        store
            .restore(&first.memory.id, restored.memory.revision)
            .unwrap()
            .memory
            .body,
        "v1"
    );
    assert_eq!(
        store.restore(&first.memory.id, 999).unwrap_err().code(),
        "memory.revision_not_found"
    );
}

#[test]
fn list_order_dedup_filter_and_unreadable_reporting() {
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    save(&store, fact("global/zulu", "global"));
    save(&store, fact("project/alpha", "project"));
    save(
        &store,
        Memory {
            fact_type: FactType::Reference,
            ..fact("global/shared", "global")
        },
    );
    save(
        &store,
        Memory {
            fact_type: FactType::Reference,
            ..fact("project/shared", "project")
        },
    );
    let legacy = store.list().unwrap();
    assert_eq!(
        legacy.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        vec!["alpha", "shared", "zulu"]
    );
    assert_eq!(legacy[1].scope, Some(FactScope::Global));
    let all = store.list_all().unwrap();
    assert_eq!(all.len(), 4);
    assert_eq!(
        all.iter()
            .map(|m| (m.name.as_str(), m.scope.unwrap()))
            .collect::<Vec<_>>(),
        vec![
            ("alpha", FactScope::Project),
            ("shared", FactScope::Global),
            ("shared", FactScope::Project),
            ("zulu", FactScope::Global),
        ]
    );
    let filtered = store
        .list_filtered(&ListFilter {
            fact_type: Some(FactType::Reference),
            scope: Some(FactScope::Project),
            ..ListFilter::default()
        })
        .unwrap();
    assert_eq!(filtered.facts.len(), 1);
    assert_eq!(filtered.facts[0].name, "shared");

    fs::write(store.global_dir.join("broken.md"), b"unreadable identity").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            store.global_dir.join("broken.md"),
            fs::Permissions::from_mode(0o0),
        )
        .unwrap();
    }
    let report = store.list_active().unwrap();
    assert_eq!(report.facts.len(), if cfg!(unix) { 4 } else { 5 });
    #[cfg(unix)]
    assert_eq!(report.unreadable.len(), 1);
    let unrelated = store.read("alpha").unwrap();
    assert!(unrelated.is_some());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        assert_eq!(store.read("broken").unwrap_err().code(), "memory.fact_read");
        assert_eq!(
            store
                .save(fact("broken", "replacement"))
                .unwrap_err()
                .code(),
            "memory.fact_read"
        );
        let err = store.list_active().unwrap().unreadable.pop().unwrap();
        assert_eq!(err.name(), "broken");
        fs::set_permissions(
            store.global_dir.join("broken.md"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
    }
}

#[test]
fn missing_directories_and_non_directory_roots_are_distinct() {
    let tmp = TempDir::new().unwrap();
    let missing = store_at(&tmp.path().join("absent"));
    assert!(missing.list_active().unwrap().facts.is_empty());
    assert!(missing.read("x").unwrap().is_none());
    let file = tmp.path().join("not-a-directory");
    fs::write(&file, b"x").unwrap();
    let store = Store::new(&file);
    assert_eq!(store.list().unwrap_err().code(), "memory.directory_read");
    assert_eq!(store.read("x").unwrap_err().code(), "memory.directory_read");
    assert_eq!(
        store.revisions("x").unwrap_err().code(),
        "memory.directory_read"
    );
}

#[test]
fn index_updates_preserve_handwritten_lines_and_normalize_crlf() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(
        store.dir.join("MEMORY.md"),
        b"# Memory\r\n\r\nHand-written note.\r\n",
    )
    .unwrap();
    save(&store, fact("alpha", "body"));
    save(
        &store,
        Memory {
            activation: Some(Activation::Pinned),
            ..fact("beta", "body")
        },
    );
    let raw = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(!raw.contains('\r'));
    assert!(raw.contains("Hand-written note.\n"));
    assert!(raw.contains("- [alpha](alpha.md) — [project/project] description for alpha\n"));
    assert!(raw.contains("- [beta](beta.md) — [project/project pinned] description for beta\n"));
    assert_eq!(
        render_index_line("alpha", &fact("alpha", "body")),
        "- [alpha](alpha.md) — [project/project] description for alpha"
    );
    let second = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert_eq!(second.matches("alpha.md").count(), 1);
}

#[test]
fn index_rewrites_trim_every_trailing_carriage_return() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(
        store.dir.join("MEMORY.md"),
        b"hand-written\r\r\n- [old](old.md) \xe2\x80\x94 stale\r\r\n",
    )
    .unwrap();

    save(&store, fact("alpha", "body"));

    assert_eq!(
        fs::read(store.dir.join("MEMORY.md")).unwrap(),
        b"hand-written\n- [old](old.md) \xe2\x80\x94 stale\n\n- [alpha](alpha.md) \xe2\x80\x94 [project/project] description for alpha\n"
    );
}

#[test]
fn index_rewrites_preserve_invalid_bytes_in_handwritten_and_managed_lines() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    let existing = b"# Memory\n\nhand-\xff\n- [keep](keep.md) \xe2\x80\x94 stale \x80\n- [odd](k\xff.md) \xe2\x80\x94 stale \x81\n";
    fs::write(store.dir.join("MEMORY.md"), existing).unwrap();

    save(&store, fact("alpha", "body"));

    let mut expected = existing.to_vec();
    expected.extend_from_slice(
        b"\n- [alpha](alpha.md) \xe2\x80\x94 [project/project] description for alpha\n",
    );
    assert_eq!(fs::read(store.dir.join("MEMORY.md")).unwrap(), expected);
}

#[test]
fn index_managed_line_whitespace_matches_go_ascii_class() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    let handwritten = "\u{00a0}- [keep](alpha.md)\u{00a0}—\u{00a0}note\n\u{b}- [also keep](alpha.md)\u{b}—\u{b}note\n";
    fs::write(store.dir.join("MEMORY.md"), handwritten.as_bytes()).unwrap();

    save(&store, fact("alpha", "body"));

    let raw = fs::read_to_string(store.dir.join("MEMORY.md")).unwrap();
    assert!(raw.contains(handwritten));
    assert!(raw.contains("- [alpha](alpha.md) — [project/project] description for alpha\n"));
}

#[test]
fn failed_index_publication_rolls_back_new_and_existing_fact_bytes() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    fs::create_dir(store.dir.join("MEMORY.md")).unwrap();
    assert!(store.save(fact("alpha", "v1")).is_err());
    assert!(!store.dir.join("alpha.md").exists());

    fs::remove_dir(store.dir.join("MEMORY.md")).unwrap();
    let first = save(&store, fact("alpha", "v1"));
    let hand_written = format!(
        "---\nid: {}\nname: alpha\nrevision: 1\ncustom_field: keep me\n---\n\nv1 kept exactly\n",
        first.memory.id
    );
    fs::write(&first.path, hand_written.as_bytes()).unwrap();
    fs::remove_file(store.dir.join("MEMORY.md")).unwrap();
    fs::create_dir(store.dir.join("MEMORY.md")).unwrap();
    assert!(
        store
            .save(Memory {
                id: first.memory.id.clone(),
                body: "v2".into(),
                ..Memory::default()
            })
            .is_err()
    );
    assert_eq!(fs::read(&first.path).unwrap(), hand_written.as_bytes());
    fs::remove_dir(store.dir.join("MEMORY.md")).unwrap();
    let retried = save(
        &store,
        Memory {
            id: first.memory.id,
            body: "v2".into(),
            ..Memory::default()
        },
    );
    assert_eq!(retried.memory.revision, 2);
}

#[test]
fn archive_delete_list_archived_and_restore_archived() {
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    store.global_dir = tmp.path().join("global");
    let first = save(
        &store,
        Memory {
            subject_key: "project.topic".into(),
            ..fact("alpha", "v1")
        },
    );
    save(
        &store,
        Memory {
            id: first.memory.id.clone(),
            body: "v2".into(),
            ..Memory::default()
        },
    );
    let archive_path = store.archive(&first.memory.id).unwrap();
    assert!(store.read("alpha").unwrap().is_none());
    assert!(archive_path.starts_with(store.dir.join(".archive")));
    let archived = store.list_archived().unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].memory.id, first.memory.id);
    assert_eq!(archived[0].memory.revision, 2);
    assert!(archived[0].archived_at.is_some());
    assert_eq!(store.archive("missing").unwrap(), PathBuf::new());
    store.delete("missing").unwrap();

    let restored = store.restore_archived(&archive_path).unwrap();
    assert_eq!(restored.memory.id, first.memory.id);
    assert_eq!(restored.memory.revision, 3);
    assert_eq!(restored.memory.body, "v2");
    assert_eq!(restored.memory.scope, Some(FactScope::Project));
    assert!(!archive_path.exists());
    assert!(store.list_archived().unwrap().is_empty());
    assert_eq!(store.read("alpha").unwrap().unwrap().body, "v2");
    assert_eq!(
        store
            .revisions(&first.memory.id)
            .unwrap()
            .iter()
            .map(|m| m.revision)
            .collect::<Vec<_>>(),
        vec![2, 1]
    );
}

#[test]
fn archive_repairs_a_padded_stable_id_and_its_stale_index_line() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    let saved = save(&store, fact("alpha", "body"));
    let archive_dir = store.dir.join(".archive");
    fs::create_dir(&archive_dir).unwrap();
    let moved = archive_dir.join("20260101-000000.000-alpha.md");
    fs::rename(&saved.path, &moved).unwrap();

    let repaired = store.archive(&format!("  {}  ", saved.memory.id)).unwrap();

    assert_eq!(repaired, moved);
    assert!(
        !fs::read_to_string(store.dir.join("MEMORY.md"))
            .unwrap()
            .contains("alpha.md")
    );
}

#[cfg(unix)]
#[test]
fn archived_timestamp_fallback_uses_the_link_not_its_target() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    let archive_dir = store.dir.join(".archive");
    fs::create_dir_all(&archive_dir).unwrap();
    let target = tmp.path().join("target.md");
    fs::write(&target, b"body").unwrap();
    let times = fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH);
    fs::File::options()
        .write(true)
        .open(&target)
        .unwrap()
        .set_times(times)
        .unwrap();
    let link = archive_dir.join("alpha.md");
    symlink(&target, &link).unwrap();
    let link_modified = fs::symlink_metadata(&link).unwrap().modified().unwrap();

    let archived = store.list_archived().unwrap();

    assert_eq!(archived.len(), 1);
    assert_eq!(
        archived[0].archived_at,
        Some(chrono::DateTime::<Utc>::from(link_modified))
    );
}

#[test]
fn restore_archived_trims_surrounding_path_whitespace() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    save(&store, fact("alpha", "body"));
    let archived = store.archive("alpha").unwrap();
    let padded = PathBuf::from(format!("  {}  ", archived.display()));

    let restored = store.restore_archived(&padded).unwrap();

    assert_eq!(restored.memory.name, "alpha");
    assert_eq!(store.read("alpha").unwrap().unwrap().body, "body");
}

#[test]
fn restore_archived_rejects_collisions_outside_paths_and_unreadable_index() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    save(&store, fact("alpha", "v1"));
    let archived = store.archive("alpha").unwrap();
    save(&store, fact("alpha", "other"));
    assert_eq!(
        store.restore_archived(&archived).unwrap_err().code(),
        "memory.active_name"
    );
    store.archive("alpha").unwrap();
    let outside = tmp.path().join("outside.md");
    fs::write(&outside, b"outside").unwrap();
    assert_eq!(
        store.restore_archived(&outside).unwrap_err().code(),
        "memory.archive_not_found"
    );

    fs::remove_file(store.dir.join("MEMORY.md")).unwrap();
    fs::create_dir(store.dir.join("MEMORY.md")).unwrap();
    let err = store.restore_archived(&archived).unwrap_err();
    assert_eq!(err.code(), "memory.index_not_regular");
    assert!(store.read("alpha").unwrap().is_none());
    assert!(archived.exists());
}

#[test]
fn long_and_unicode_names_are_bounded_without_collapsing() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    assert_eq!(slug("My Setting: prefer 中文"), "my-setting-prefer-中文");
    assert_eq!(slug("HÉLLO 日本語123"), "héllo-日本語123");
    assert_eq!(slug("½ ² Ⅳ ①"), "½-²-ⅳ-①");
    let base = "always-verify-the-desktop-session-lease-before-rebuild-".repeat(8);
    let first = save(&store, fact(&format!("{base}end"), "one"));
    let second = save(&store, fact(&format!("{base}other"), "two"));
    let unicode_base = "验证-".repeat(100);
    let third = save(&store, fact(&format!("{unicode_base}end"), "three"));
    let fourth = save(&store, fact(&format!("{unicode_base}other"), "four"));
    assert_ne!(first.path, second.path);
    assert_ne!(third.path, fourth.path);
    for path in [&first.path, &second.path, &third.path, &fourth.path] {
        assert!(path.file_name().unwrap().to_string_lossy().len() <= 255);
    }
    assert_eq!(store.list().unwrap().len(), 4);
}

#[test]
fn qualified_references_reject_nested_and_absolute_paths() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    for name in [
        "../escape",
        "/absolute",
        "project/../escape",
        "global/nested/name",
        "project\\escape-two",
    ] {
        assert!(
            store.save(fact(name, "x")).is_ok(),
            "reference is data, not a path: {name}"
        );
    }
    let outside = tmp.path().join("outside.md");
    assert!(!outside.exists());
    assert_eq!(
        store.path("../escape").unwrap(),
        store.dir.join("escape.md")
    );
}

#[cfg(unix)]
#[test]
fn archive_rejects_symlinked_directory_and_leaf() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    save(&store, fact("alpha", "body"));
    let archived = store.archive("alpha").unwrap();
    let external = tmp.path().join("external");
    fs::create_dir(&external).unwrap();
    fs::write(external.join("entry.md"), b"external").unwrap();
    fs::remove_dir_all(store.dir.join(".archive")).unwrap();
    symlink(&external, store.dir.join(".archive")).unwrap();
    assert_eq!(
        store.restore_archived(&archived).unwrap_err().code(),
        "memory.archive_not_found"
    );
    fs::remove_file(store.dir.join(".archive")).unwrap();
    fs::create_dir(store.dir.join(".archive")).unwrap();
    symlink(
        external.join("entry.md"),
        store.dir.join(".archive/link.md"),
    )
    .unwrap();
    let listed = store.list_archived().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].memory.name, "link");
    assert_eq!(
        store
            .restore_archived(&store.dir.join(".archive/link.md"))
            .unwrap_err()
            .code(),
        "memory.archive_not_found"
    );
}

#[cfg(unix)]
#[test]
fn fact_and_index_permissions_match_source() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    let saved = save(&store, fact("alpha", "body"));
    assert_eq!(
        fs::metadata(&saved.path).unwrap().permissions().mode() & 0o777,
        0o644
    );
    assert_eq!(
        fs::metadata(store.dir.join("MEMORY.md"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o644
    );
    assert_eq!(
        fs::metadata(&store.dir).unwrap().permissions().mode() & 0o777,
        0o755
    );
    let snapshot = store
        .dir
        .join(".revisions")
        .join(&saved.memory.id)
        .join("000000001.md");
    save(
        &store,
        Memory {
            id: saved.memory.id,
            body: "two".into(),
            ..Memory::default()
        },
    );
    assert_eq!(
        fs::metadata(snapshot).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[test]
fn file_encoding_cascade_matches_shared_decoder() {
    use reasonix_core::fileencoding;

    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    let utf16 = "---\nname: unicode\ndescription: 界\n---\n\nbody 界\n"
        .encode_utf16()
        .collect::<Vec<_>>();
    let mut bom = vec![0xff, 0xfe];
    for unit in utf16 {
        bom.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(store.dir.join("encoded.md"), bom).unwrap();
    let memory = store.read("unicode").unwrap().unwrap();
    assert_eq!(memory.description, "界");
    assert_eq!(memory.body, "body 界");
    assert_eq!(
        parse_memory("x.md", fileencoding::decode_to_utf8(b"body").as_ref()).body,
        "body"
    );
}

#[test]
fn invalid_utf8_body_bytes_survive_the_complete_fact_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    let original = b"---\nname: alpha\ndescription: description\nmetadata:\n  type: project\n  scope: project\n---\n\n \t\xffbody\xfe\r\n";
    fs::write(store.dir.join("alpha.md"), original).unwrap();

    let loaded = store.read("alpha").unwrap().unwrap();
    let body: &[u8] = loaded.body.as_ref();
    assert_eq!(body, b"\xffbody\xfe");
    let mut updated = loaded;
    updated.description = "updated".into();
    let saved = save(&store, updated);
    assert!(!saved.path.as_os_str().is_empty());
    assert!(
        fs::read(&saved.path)
            .unwrap()
            .ends_with(b"\n\n\xffbody\xfe\n")
    );
    let snapshot = store
        .dir
        .join(".revisions")
        .join(&saved.memory.id)
        .join("000000001.md");
    assert_eq!(fs::read(snapshot).unwrap(), original);

    let current = store.read("alpha").unwrap().unwrap();
    save(&store, current);
    let revisions = store.revisions("alpha").unwrap();
    assert_eq!(revisions.len(), 2);
    for revision in revisions {
        let body: &[u8] = revision.body.as_ref();
        assert_eq!(body, b"\xffbody\xfe");
    }

    let archive_path = store.archive("alpha").unwrap();
    let archived = store.list_archived().unwrap().remove(0);
    assert_eq!(archived.path, archive_path);
    let body: &[u8] = archived.memory.body.as_ref();
    assert_eq!(body, b"\xffbody\xfe");
    let restored = store.restore_archived(&archived.path).unwrap();
    let body: &[u8] = restored.memory.body.as_ref();
    assert_eq!(body, b"\xffbody\xfe");
    assert!(
        fs::read(&restored.path)
            .unwrap()
            .ends_with(b"\n\n\xffbody\xfe\n")
    );
}

#[test]
fn invalid_utf8_frontmatter_drops_fields_without_dropping_body_bytes() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(
        store.dir.join("alpha.md"),
        b"---\nname: \xff\ndescription: ignored\n---\n\n\xffbody\xfe\n",
    )
    .unwrap();

    let memory = store.read("alpha").unwrap().unwrap();
    assert_eq!(memory.name, "alpha");
    assert_eq!(memory.description, "");
    let body: &[u8] = memory.body.as_ref();
    assert_eq!(body, b"\xffbody\xfe");
}

#[test]
fn pinned_budget_counts_each_invalid_utf8_byte_as_one_go_rune() {
    let tmp = TempDir::new().unwrap();
    let mut store = store_at(tmp.path());
    store.pinned_budget_chars = 2;
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(
        store.dir.join("existing.md"),
        b"---\nname: existing\nactivation: pinned\n---\n\n\xff\xfe\n",
    )
    .unwrap();

    let error = store
        .save(Memory {
            name: "new".into(),
            description: "new".into(),
            activation: Some(Activation::Pinned),
            body: "x".into(),
            ..Memory::default()
        })
        .expect_err("two invalid bytes plus one ASCII rune exceed the budget");
    match error {
        Error::PinnedBudget { total, budget } => {
            assert_eq!(total, 3);
            assert_eq!(budget, 2);
        }
        other => panic!("expected pinned budget error, got {other:?}"),
    }
}

#[test]
fn html_escape_utility_matches_go_without_changing_store_rendering() {
    assert_eq!(
        html_escape("<local> & \"quoted\" 'single'"),
        "&lt;local&gt; &amp; &#34;quoted&#34; &#39;single&#39;"
    );
    let memory = Memory {
        title: "<local>".into(),
        ..fact("x", "b")
    };
    assert!(render_index_line("x", &memory).contains("[<local>]"));
    assert!(!render_text(&memory, "x").contains("&lt;"));
}

#[test]
fn empty_and_zero_values_are_not_synthesized_on_load() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(store.dir.join("empty.md"), b"").unwrap();
    let memory = store.read("empty").unwrap().unwrap();
    assert_eq!(memory.name, "empty");
    assert_eq!(memory.revision, 1);
    assert_eq!(memory.fact_type, FactType::Project);
    assert_eq!(memory.scope, Some(FactScope::Project));
    assert_eq!(memory.body, "");
    assert!(memory.created_at.is_some());
    assert!(memory.updated_at.is_some());
    assert_eq!(one_line("  multiple\t spaces\n"), "multiple spaces");
    let duration = Duration::from_secs(1);
    assert_eq!(duration.as_secs(), 1);
}

#[test]
fn archived_memory_type_is_public_for_later_owners() {
    let tmp = TempDir::new().unwrap();
    let store = store_at(tmp.path());
    save(&store, fact("alpha", "body"));
    let path = store.archive("alpha").unwrap();
    let archived: Vec<ArchivedMemory> = store.list_archived().unwrap();
    assert_eq!(archived[0].path, path);
}
