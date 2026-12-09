use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Barrier, mpsc};
use std::thread;
use std::time::Duration;

use chrono::{TimeZone, Timelike, Utc};

use super::usage::{encode_usage, links, read_usage, sanitize_links};
use super::{
    Error, FactScope, FactType, Memory, RetentionState, SaveOptions, Store, UsageData, UsageRecord,
    neighbors_of, retention_state, retention_weight,
};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target/test-tmp");
    fs::create_dir_all(&base).expect("create worktree test temp root");
    tempfile::Builder::new()
        .prefix(".tmpmemoryusage")
        .tempdir_in(&base)
        .expect("create memory usage test directory")
}

fn store_at(root: &Path) -> Store {
    Store::new(root.join("memory"))
}

fn scoped_store(root: &Path) -> Store {
    let mut store = store_at(root);
    store.global_dir = root.join("global");
    store
}

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0)
        .single()
        .expect("valid fixed time")
}

fn save_fact(store: &Store, name: &str, body: &str) -> super::SaveResult {
    store
        .save(Memory {
            name: name.to_owned(),
            description: format!("description for {name}"),
            body: body.into(),
            ..Memory::default()
        })
        .expect("save fact")
}

fn memory(id: &str, scope: FactScope) -> Memory {
    Memory {
        id: id.to_owned(),
        name: id.to_owned(),
        description: format!("  description for {id}  "),
        scope: Some(scope),
        ..Memory::default()
    }
}

fn denied() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected usage fault")
}

#[test]
fn usage_missing_or_corrupt_sidecar_is_empty() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    save_fact(&store, "alpha", "body");
    let sidecar = store.dir.join(".usage.json");

    let missing = store.list_active().unwrap().facts.remove(0);
    assert_eq!(missing.strength, 0.0);
    assert_eq!(missing.uses, 0);
    assert_eq!(missing.last_used_at, None);

    fs::write(&sidecar, b"{not json").unwrap();
    let corrupt = store.list_active().unwrap().facts.remove(0);
    assert_eq!(corrupt.strength, 0.0);
    assert_eq!(corrupt.uses, 0);
    assert_eq!(corrupt.last_used_at, None);

    fs::remove_file(&sidecar).unwrap();
    fs::create_dir(&sidecar).unwrap();
    let unreadable = store.list_active().unwrap().facts.remove(0);
    assert_eq!(unreadable.strength, 0.0);
    assert_eq!(unreadable.uses, 0);
    assert_eq!(read_usage(&store.dir), UsageData::default());
}

#[test]
fn plain_store_read_does_not_load_or_reinforce_usage() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    save_fact(&store, "alpha", "body");
    let fact = store.read("alpha").unwrap().unwrap();
    store.record_use(&[fact], false, now()).unwrap();
    let sidecar = store.dir.join(".usage.json");
    let before = fs::read(&sidecar).unwrap();
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = std::rc::Rc::clone(&reads);
    let fault_sidecar = sidecar.clone();
    {
        let _fault = super::fault::with_fault(Box::new(move |op, path| {
            if op == "read-usage" && path == fault_sidecar {
                seen.set(seen.get() + 1);
            }
            None
        }));
        let plain = store.read("alpha").unwrap().unwrap();
        assert_eq!(plain.strength, 0.0);
        assert_eq!(plain.uses, 0);
        assert_eq!(plain.last_used_at, None);
        assert_eq!(reads.get(), 0);
    }
    assert_eq!(fs::read(&sidecar).unwrap(), before);
    assert_eq!(store.list_active().unwrap().facts[0].uses, 1);
}

#[test]
fn record_use_reinforces_without_rewriting_fact_or_revision() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let saved = save_fact(&store, "alpha", "original body");
    let path = saved.path.clone();
    let before = fs::read(&path).unwrap();
    let fact = store.read("alpha").unwrap().unwrap();
    let used_at = now();

    store
        .record_use(std::slice::from_ref(&fact), false, used_at)
        .unwrap();

    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(store.list_active().unwrap().facts[0].revision, 1);
    let enriched = store.list_active().unwrap().facts.remove(0);
    assert_eq!(enriched.strength, 54.0);
    assert_eq!(enriched.uses, 1);
    assert_eq!(enriched.last_used_at, Some(used_at));
    assert_eq!(fact.strength, 0.0);
    assert_eq!(fact.uses, 0);
}

#[test]
fn record_use_deduplicates_ids_and_caps_strength() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let strong = Memory {
        strength: 100.0,
        ..memory("fact", FactScope::Project)
    };
    let duplicate = Memory {
        strength: 1.0,
        ..memory("fact", FactScope::Project)
    };
    let blank = memory("", FactScope::Project);
    for _ in 0..5 {
        store
            .record_use(
                &[strong.clone(), duplicate.clone(), blank.clone()],
                false,
                now(),
            )
            .unwrap();
    }

    let data = read_usage(&store.dir);
    assert_eq!(data.facts.len(), 1);
    assert_eq!(data.facts["fact"].strength, 365.0);
    assert_eq!(data.facts["fact"].uses, 5);
    assert!(data.links.is_empty());

    let weak = Memory {
        strength: 10.0,
        ..memory("weak", FactScope::Project)
    };
    store.record_use(&[weak], true, now()).unwrap();
    assert_eq!(read_usage(&store.dir).facts["weak"].strength, 12.0);
}

#[test]
fn no_decay_counts_uses_without_strength_gain() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let fact = Memory {
        fact_type: FactType::Constraint,
        strength: 10.0,
        ..memory("rule", FactScope::Project)
    };
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(
        store.dir.join(".usage.json"),
        encode_usage(&UsageData {
            facts: BTreeMap::from([(
                "rule".to_owned(),
                UsageRecord {
                    strength: 10.0,
                    ..UsageRecord::default()
                },
            )]),
            links: BTreeMap::new(),
        })
        .unwrap(),
    )
    .unwrap();

    store
        .record_use(std::slice::from_ref(&fact), false, now())
        .unwrap();
    store.record_use(&[fact], false, now()).unwrap();

    let record = read_usage(&store.dir).facts["rule"].clone();
    assert_eq!(record.strength, 10.0);
    assert_eq!(record.uses, 2);
    assert_eq!(record.last_used_at, Some(now()));
}

#[test]
fn new_no_decay_usage_counts_without_creating_strength() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let fact = Memory {
        fact_type: FactType::Constraint,
        ..memory("rule", FactScope::Project)
    };

    store
        .record_use(std::slice::from_ref(&fact), false, now())
        .unwrap();

    let record = read_usage(&store.dir).facts["rule"].clone();
    assert_eq!(record.strength, 0.0);
    assert_eq!(record.uses, 1);
    assert_eq!(record.last_used_at, Some(now()));
}

#[test]
fn co_use_links_are_sorted_pairwise_and_scope_local() {
    let tmp = tempdir();
    let store = scoped_store(tmp.path());
    let global_z = memory("z", FactScope::Global);
    let project_a = memory("a", FactScope::Project);
    let global_m = memory("m", FactScope::Global);

    store
        .record_use(&[global_z, project_a, global_m], false, now())
        .unwrap();

    let mut global = read_usage(&store.global_dir);
    let project = read_usage(&store.dir);
    assert_eq!(global.facts.len(), 2);
    assert!(global.facts.contains_key("z"));
    assert!(global.facts.contains_key("m"));
    assert!(global.links.is_empty());
    assert_eq!(project.facts.len(), 1);
    assert!(project.facts.contains_key("a"));
    assert_eq!(
        project.links,
        BTreeMap::from([
            ("a|m".to_owned(), 1.0),
            ("a|z".to_owned(), 1.0),
            ("m|z".to_owned(), 1.0)
        ])
    );

    global.links.insert("a|m".to_owned(), 4.5);
    fs::write(
        store.global_dir.join(".usage.json"),
        encode_usage(&global).unwrap(),
    )
    .unwrap();
    assert_eq!(
        links(&store),
        BTreeMap::from([
            ("a|m".to_owned(), 5.5),
            ("a|z".to_owned(), 1.0),
            ("m|z".to_owned(), 1.0)
        ])
    );
}

#[test]
fn retention_curve_states_weights_and_clear_for_days_match_go() {
    let now = now();
    let fact = Memory {
        strength: 30.0,
        created_at: Some(now - chrono::Duration::days(40)),
        updated_at: Some(now - chrono::Duration::days(3)),
        last_verified_at: Some(now - chrono::Duration::days(5)),
        last_used_at: Some(now - chrono::Duration::days(10)),
        ..Memory::default()
    };
    assert!((fact.retention(now) - (-3.0_f64 / 30.0).exp()).abs() < 1e-12);
    assert_eq!(fact.retention_state(now), RetentionState::Clear);
    assert_eq!(fact.clear_for_days(now), 13);

    let fuzzy = Memory {
        strength: 30.0,
        created_at: Some(now - chrono::Duration::days(30)),
        ..Memory::default()
    };
    assert!((fuzzy.retention(now) - (-1.0_f64).exp()).abs() < 1e-12);
    assert_eq!(fuzzy.retention_state(now), RetentionState::Fuzzy);
    assert_eq!(fuzzy.clear_for_days(now), 0);

    assert_eq!(retention_state(0.6), RetentionState::Clear);
    assert_eq!(retention_state(0.2), RetentionState::Fuzzy);
    assert_eq!(retention_state(0.199), RetentionState::Faded);
    assert_eq!(retention_weight(0.6), 1.0);
    assert_eq!(retention_weight(0.2), 0.35);
    assert_eq!(retention_weight(0.3), 0.5);
    assert_eq!(retention_weight(0.0), 0.35);

    let zero_anchor = Memory {
        strength: 30.0,
        ..Memory::default()
    };
    assert_eq!(zero_anchor.retention(now), 1.0);
    assert_eq!(zero_anchor.clear_for_days(now), 16);

    let future_anchor = Memory {
        strength: 30.0,
        created_at: Some(now + chrono::Duration::days(1)),
        ..Memory::default()
    };
    assert_eq!(future_anchor.retention(now), 1.0);
    assert_eq!(future_anchor.clear_for_days(now), 17);

    let no_decay = Memory {
        fact_type: FactType::Constraint,
        created_at: Some(now - chrono::Duration::days(1000)),
        ..Memory::default()
    };
    assert_eq!(no_decay.retention(now), 1.0);
    assert_eq!(no_decay.clear_for_days(now), 0);
}

#[test]
fn retention_age_days_matches_go_duration_arithmetic() {
    let now = now();
    for (nanos, expected) in [(1, 1.1574074074074075e-14), (i64::MAX, 106751.99116730066)] {
        let duration = chrono::Duration::nanoseconds(nanos);
        assert_eq!(super::retention::go_age_days(now, now - duration), expected);
        assert_eq!(
            super::retention::go_age_days(now, now + duration),
            -expected
        );
    }
}

#[test]
fn neighbor_expansion_excludes_expired_seeds_and_caps_at_two() {
    let now = now();
    let seeds = vec![
        memory("s1", FactScope::Project),
        memory("s2", FactScope::Project),
        memory("s3", FactScope::Project),
        memory("s4", FactScope::Project),
    ];
    let c1 = memory("c1", FactScope::Project);
    let c2 = memory("c2", FactScope::Project);
    let c3 = memory("c3", FactScope::Project);
    let weak = memory("weak", FactScope::Project);
    let expired = Memory {
        expires_at: Some(now - chrono::Duration::seconds(1)),
        ..memory("expired", FactScope::Project)
    };
    let later_seed_only = memory("later", FactScope::Project);
    let docs = vec![
        c3,
        expired,
        c1,
        later_seed_only,
        weak,
        memory("s1", FactScope::Project),
        c2,
    ];
    let link_data = BTreeMap::from([
        ("c1|s1".to_owned(), 2.0),
        ("c2|s1".to_owned(), 3.0),
        ("c3|s1".to_owned(), 3.0),
        ("expired|s1".to_owned(), 9.0),
        ("later|s4".to_owned(), 9.0),
        ("s1|weak".to_owned(), 1.99),
    ]);

    let hits = neighbors_of(&seeds, &docs, &link_data, now);

    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].memory.id, "c2");
    assert_eq!(hits[1].memory.id, "c3");
    assert_eq!(hits[0].reason, "often used together");
    assert_eq!(hits[0].snippet, "description for c2");
    assert_eq!(hits[0].score, 0.0);
    assert_eq!(hits[0].freshness, super::Freshness::Current);
}

#[test]
fn mark_reviewed_clears_new_state() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let fact = memory("fact", FactScope::Project);
    store
        .record_use(std::slice::from_ref(&fact), false, now())
        .unwrap();
    let reviewed_at = now() + chrono::Duration::hours(1);

    store.mark_reviewed(&fact, reviewed_at).unwrap();

    let record = read_usage(&store.dir).facts["fact"].clone();
    assert_eq!(record.strength, 54.0);
    assert_eq!(record.uses, 1);
    assert_eq!(record.last_used_at, Some(now()));
    assert_eq!(record.reviewed_at, Some(reviewed_at));

    let created = Memory {
        created_at: Some(now()),
        ..fact
    };
    assert!(created.awaiting_review(now()));
    assert!(!created.awaiting_review(now() + chrono::Duration::days(14)));
    let mut reviewed = created.clone();
    reviewed.reviewed_at = Some(now());
    assert!(!reviewed.awaiting_review(now()));
    let mut future = created;
    future.created_at = Some(now() + chrono::Duration::days(1));
    assert!(future.awaiting_review(now()));

    store
        .mark_reviewed(&memory("not-on-disk", FactScope::Project), reviewed_at)
        .unwrap();
    assert_eq!(
        read_usage(&store.dir).facts["not-on-disk"].reviewed_at,
        Some(reviewed_at)
    );
}

#[test]
fn fact_read_reinforces_without_breaking_revision_cas() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let saved = save_fact(&store, "alpha", "original body");
    let path = saved.path.clone();
    let before = fs::read(&path).unwrap();

    let read = store.read_and_record_use("alpha", now()).unwrap().unwrap();
    assert_eq!(read.revision, 1);
    assert_eq!(fs::read(&path).unwrap(), before);
    let enriched = store.list_active().unwrap().facts.remove(0);
    assert_eq!(enriched.revision, 1);
    assert_eq!(enriched.uses, 1);
    assert_eq!(enriched.strength, 54.0);

    let mut update = enriched;
    update.body = "changed body".into();
    let saved = store
        .save_with_options(
            update,
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .unwrap();
    assert_eq!(saved.memory.revision, 2);
    assert_eq!(saved.previous.unwrap().revision, 1);
    assert!(!fs::read_to_string(&path).unwrap().contains("last_used_at"));

    let stale = store.read("alpha").unwrap().unwrap();
    let error = store
        .save_with_options(
            stale,
            SaveOptions {
                expected_revision: 1,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
        .unwrap_err();
    assert!(matches!(
        error,
        Error::RevisionConflict {
            expected: 1,
            found: 2
        }
    ));
}

#[test]
fn read_and_list_enrichment_is_scope_local() {
    let tmp = tempdir();
    let store = scoped_store(tmp.path());
    let project = save_fact(&store, "project", "project body");
    let global = store
        .save(Memory {
            name: "global".to_owned(),
            description: "global description".to_owned(),
            body: "global body".into(),
            scope: Some(FactScope::Global),
            ..Memory::default()
        })
        .unwrap();
    let project_before = fs::read(&project.path).unwrap();
    let global_before = fs::read(&global.path).unwrap();
    let used_at = now();
    store
        .record_use(
            &[
                store.read("project").unwrap().unwrap(),
                store.read("global").unwrap().unwrap(),
            ],
            false,
            used_at,
        )
        .unwrap();
    let reviewed_at = used_at + chrono::Duration::hours(1);
    store.mark_reviewed(&global.memory, reviewed_at).unwrap();

    let read = store
        .list_active()
        .unwrap()
        .facts
        .into_iter()
        .find(|fact| fact.name == "global")
        .unwrap();
    assert_eq!(read.scope, Some(FactScope::Global));
    assert_eq!(read.strength, 54.0);
    assert_eq!(read.uses, 1);
    assert_eq!(read.last_used_at, Some(used_at));
    assert_eq!(read.reviewed_at, Some(reviewed_at));
    assert_eq!(fs::read(&project.path).unwrap(), project_before);
    assert_eq!(fs::read(&global.path).unwrap(), global_before);

    for facts in [store.list_active().unwrap().facts, store.list().unwrap()] {
        let project = facts.iter().find(|fact| fact.name == "project").unwrap();
        let global = facts.iter().find(|fact| fact.name == "global").unwrap();
        assert_eq!(project.uses, 1);
        assert_eq!(project.reviewed_at, None);
        assert_eq!(global.uses, 1);
        assert_eq!(global.reviewed_at, Some(reviewed_at));
    }
}

#[test]
fn fact_read_ignores_reinforcement_failure() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let saved = save_fact(&store, "alpha", "original body");
    let before = fs::read(&saved.path).unwrap();
    let fault_path = store.dir.join(".usage.json");
    {
        let _fault = super::fault::with_fault(Box::new(move |op, path| {
            if op == "write-usage" && path == fault_path {
                Some(denied())
            } else {
                None
            }
        }));
        let read = store.read_and_record_use("alpha", now()).unwrap().unwrap();
        assert_eq!(read.name, "alpha");
        assert_eq!(read.revision, 1);
        assert_eq!(read.uses, 0);
    }
    assert_eq!(fs::read(&saved.path).unwrap(), before);
    assert_eq!(read_usage(&store.dir), UsageData::default());
}

#[test]
fn usage_rename_failure_leaves_temporary_and_retry_succeeds() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let sidecar = store.dir.join(".usage.json");
    fs::create_dir_all(&sidecar).unwrap();

    let error = store
        .record_use(&[memory("fact", FactScope::Project)], false, now())
        .unwrap_err();
    assert!(matches!(error, Error::Io { .. }));
    assert!(sidecar.is_dir());
    let temporaries = fs::read_dir(&store.dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".usage."))
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .collect::<Vec<_>>();
    assert_eq!(temporaries.len(), 1);

    fs::remove_dir(&sidecar).unwrap();
    store
        .record_use(&[memory("fact", FactScope::Project)], false, now())
        .unwrap();
    assert_eq!(read_usage(&store.dir).facts["fact"].uses, 1);
}

#[test]
fn usage_json_matches_go_zero_fields_order_and_escaping() {
    let data = UsageData {
        facts: BTreeMap::from([
            ("b".to_owned(), UsageRecord::default()),
            (
                "<&".to_owned(),
                UsageRecord {
                    strength: 54.0,
                    last_used_at: Some(
                        Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
                            .single()
                            .unwrap()
                            .with_nanosecond(123_456_789)
                            .unwrap(),
                    ),
                    uses: 1,
                    reviewed_at: None,
                },
            ),
        ]),
        links: BTreeMap::from([("a|b".to_owned(), 2.0)]),
    };

    assert_eq!(
        encode_usage(&data).unwrap(),
        concat!(
            "{\n",
            "  \"facts\": {\n",
            "    \"\\u003c\\u0026\": {\n",
            "      \"strength\": 54,\n",
            "      \"last_used_at\": \"2026-01-02T03:04:05.123456789Z\",\n",
            "      \"uses\": 1,\n",
            "      \"reviewed_at\": \"0001-01-01T00:00:00Z\"\n",
            "    },\n",
            "    \"b\": {\n",
            "      \"last_used_at\": \"0001-01-01T00:00:00Z\",\n",
            "      \"reviewed_at\": \"0001-01-01T00:00:00Z\"\n",
            "    }\n",
            "  },\n",
            "  \"links\": {\n",
            "    \"a|b\": 2\n",
            "  }\n",
            "}\n"
        )
        .as_bytes()
    );
    assert_eq!(encode_usage(&UsageData::default()).unwrap(), b"{}\n");
}

#[test]
fn usage_timestamp_parser_matches_go_relaxed_hour_and_rejects_space() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    let sidecar = store.dir.join(".usage.json");
    fs::write(
        &sidecar,
        br#"{"facts":{"fact":{"strength":1,"last_used_at":"2026-01-02T3:04:05,123Z","uses":1,"reviewed_at":"0001-01-01T00:00:00Z"}}}"#,
    )
    .unwrap();
    let accepted = read_usage(&store.dir);
    assert_eq!(accepted.facts["fact"].uses, 1);
    assert_eq!(
        accepted.facts["fact"].last_used_at,
        Some(
            Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5)
                .single()
                .unwrap()
                .with_nanosecond(123_000_000)
                .unwrap()
        )
    );

    fs::write(
        &sidecar,
        br#"{"facts":{"fact":{"last_used_at":" 2026-01-02T03:04:05Z ","uses":1}}}"#,
    )
    .unwrap();
    assert_eq!(read_usage(&store.dir), UsageData::default());
}

#[test]
fn usage_json_float_encoding_matches_go() {
    let data = UsageData {
        facts: BTreeMap::from([
            (
                "fixed-large".to_owned(),
                UsageRecord {
                    strength: 1e20,
                    ..UsageRecord::default()
                },
            ),
            (
                "scientific".to_owned(),
                UsageRecord {
                    strength: 1e21,
                    ..UsageRecord::default()
                },
            ),
            (
                "small".to_owned(),
                UsageRecord {
                    strength: 1e-7,
                    ..UsageRecord::default()
                },
            ),
            (
                "fraction".to_owned(),
                UsageRecord {
                    strength: 1.2e-5,
                    ..UsageRecord::default()
                },
            ),
        ]),
        links: BTreeMap::new(),
    };
    let encoded = String::from_utf8(encode_usage(&data).unwrap()).unwrap();
    assert!(
        encoded.contains("\"strength\": 100000000000000000000"),
        "{encoded}"
    );
    assert!(encoded.contains("\"strength\": 1e+21"));
    assert!(encoded.contains("\"strength\": 1e-7"));
    assert!(encoded.contains("\"strength\": 0.000012"));
}

#[test]
fn usage_filters_nonpositive_and_nonfinite_links() {
    let mut link_data = BTreeMap::from([
        ("negative".to_owned(), -1.0),
        ("zero".to_owned(), 0.0),
        ("nan".to_owned(), f64::NAN),
        ("inf".to_owned(), f64::INFINITY),
        ("negative-inf".to_owned(), f64::NEG_INFINITY),
        ("positive".to_owned(), 2.5),
    ]);
    sanitize_links(&mut link_data);
    assert_eq!(link_data, BTreeMap::from([("positive".to_owned(), 2.5)]));

    let tmp = tempdir();
    let store = store_at(tmp.path());
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(
        store.dir.join(".usage.json"),
        b"{\"facts\":null,\"links\":null}\n",
    )
    .unwrap();
    assert_eq!(read_usage(&store.dir), UsageData::default());
    fs::write(
        store.dir.join(".usage.json"),
        b"{\"links\":{\"bad\":1e999}}\n",
    )
    .unwrap();
    assert_eq!(read_usage(&store.dir), UsageData::default());
}

#[test]
fn usage_partial_failure_keeps_completed_scope_and_releases_locks() {
    let tmp = tempdir();
    let store = scoped_store(tmp.path());
    let project_sidecar = store.dir.join(".usage.json");
    let fault_path = project_sidecar.clone();
    let facts = vec![
        memory("global", FactScope::Global),
        memory("project", FactScope::Project),
    ];

    {
        let _fault = super::fault::with_fault(Box::new(move |op, path| {
            if op == "write-usage" && path == fault_path {
                Some(denied())
            } else {
                None
            }
        }));
        let error = store.record_use(&facts, false, now()).unwrap_err();
        assert!(matches!(error, Error::Io { .. }));
    }

    assert_eq!(read_usage(&store.global_dir).facts["global"].uses, 1);
    assert_eq!(read_usage(&store.dir), UsageData::default());
    assert!(!store.dir.read_dir().unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".usage.")
    }));

    store.record_use(&facts, false, now()).unwrap();
    assert_eq!(read_usage(&store.global_dir).facts["global"].uses, 2);
    assert_eq!(read_usage(&store.dir).facts["project"].uses, 1);
}

#[test]
fn concurrent_record_use_serializes_sidecar_updates() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let fact = memory("shared", FactScope::Project);
    let barrier = Arc::new(Barrier::new(6));
    let mut workers = Vec::new();
    for _ in 0..6 {
        let store = store.clone();
        let fact = fact.clone();
        let barrier = barrier.clone();
        workers.push(thread::spawn(move || {
            barrier.wait();
            store.record_use(&[fact], false, now())
        }));
    }
    for worker in workers {
        worker.join().unwrap().unwrap();
    }
    let record = read_usage(&store.dir).facts["shared"].clone();
    assert_eq!(record.uses, 6);
    assert_eq!(record.strength, 365.0);
}

#[test]
fn usage_mutation_does_not_take_the_process_mutation_mutex() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let fact = memory("fact", FactScope::Project);
    let process = super::MUTATIONS.lock().unwrap();
    let (sender, receiver) = mpsc::channel();
    let worker_store = store.clone();
    let worker = thread::spawn(move || {
        let recorded = worker_store.record_use(std::slice::from_ref(&fact), false, now());
        let reviewed = worker_store.mark_reviewed(&fact, now());
        sender.send((recorded, reviewed)).unwrap();
    });
    let early = receiver.recv_timeout(Duration::from_secs(3));
    let completed_early = early.is_ok();
    drop(process);
    let result = match early {
        Ok(result) => result,
        Err(_) => receiver.recv().unwrap(),
    };
    worker.join().unwrap();
    assert!(
        completed_early,
        "usage mutation waited for the process mutex"
    );
    let (recorded, reviewed) = result;
    recorded.unwrap();
    reviewed.unwrap();
    let record = read_usage(&store.dir).facts["fact"].clone();
    assert_eq!(record.uses, 1);
    assert_eq!(record.reviewed_at, Some(now()));
}
