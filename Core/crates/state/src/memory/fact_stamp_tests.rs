use std::fs;

use super::{FactStamp, Memory, Store, fact_at, stamp_of_fact, stamp_of_path};

#[test]
fn fact_stamps_compare_bytes_instead_of_metadata() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = Store::new(tmp.path().join("memory"));
    let fact = store
        .save(Memory {
            name: "quartz".into(),
            description: "cache".into(),
            body: "first".into(),
            ..Memory::default()
        })
        .expect("save")
        .memory;
    let (stamp, ok) = stamp_of_fact(&store, &fact);
    assert!(ok);
    assert!(stamp.same_content());

    let path = tmp.path().join("memory/quartz.md");
    let metadata = fs::metadata(&path).expect("metadata");
    fs::write(
        &path,
        fs::read_to_string(&path)
            .expect("read")
            .replacen("first", "other", 1),
    )
    .expect("rewrite");
    let times = fs::FileTimes::new().set_modified(metadata.modified().expect("mtime"));
    fs::File::options()
        .write(true)
        .open(&path)
        .expect("open")
        .set_times(times)
        .expect("restore mtime");
    assert!(!stamp.same_content());
}

#[test]
fn fact_stamp_reads_only_the_facts_canonical_scope_path() {
    let tmp = tempfile::tempdir().expect("tmp");
    let store = Store::store_for(tmp.path(), tmp.path().join("workspace"));
    let fact = Memory {
        name: "global-note".into(),
        scope: Some(super::FactScope::Global),
        body: "global".into(),
        ..Memory::default()
    };
    let saved = store.save(fact).expect("save").memory;
    let (stamp, ok) = stamp_of_fact(&store, &saved);
    assert!(ok);
    assert_eq!(stamp.path, store.global_dir.join("global-note.md"));
    assert!(fact_at(&stamp.path).1);
}

#[test]
fn missing_and_non_regular_fact_paths_have_no_stamp() {
    let tmp = tempfile::tempdir().expect("tmp");
    let directory = tmp.path().join("directory.md");
    fs::create_dir(&directory).expect("directory");
    assert!(!stamp_of_path(&directory).is_some());
    assert!(!stamp_of_path(&tmp.path().join("missing.md")).is_some());
    assert_eq!(FactStamp::default(), FactStamp::default());
}
