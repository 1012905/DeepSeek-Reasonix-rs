use super::*;

/// The workspace scratch convention: a repo-local target directory, so a test
/// that walks real roots writes nowhere inside a source tree.
fn scratch(tag: &str) -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(&format!(".tmpskilllock-{tag}"))
        .tempdir_in(&base)
        .expect("create test temp dir")
}

fn put_file(root: &Path, rel: &str, body: &str) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("put_file takes a parent")).expect("mkdir");
    fs::write(&path, body).expect("write");
    path
}

fn entry(name: &str, scope: &str, source: &str, mode: &str, digest: &str) -> Entry {
    Entry {
        name: name.into(),
        scope: scope.into(),
        source: source.into(),
        mode: mode.into(),
        digest: digest.into(),
        installed_at: go_time::zero(),
    }
}

#[test]
fn a_digest_is_the_same_for_a_copy_and_ignores_time_but_not_content_or_names() {
    let a = scratch("copy-a");
    let b = scratch("copy-b");
    for root in [a.path(), b.path()] {
        put_file(root, "SKILL.md", "---\ndescription: x\n---\nbody");
        put_file(root, "scripts/run.sh", "echo hi");
    }
    // Go sets an explicit old mtime; std has no stable utime, so the second
    // tree is rewritten instead and the claim is checked, not assumed.
    let touched = put_file(b.path(), "SKILL.md", "---\ndescription: x\n---\nbody");
    let older = a.path().join("SKILL.md");
    let moved = fs::metadata(&older)
        .and_then(|m| m.modified())
        .ok()
        .zip(fs::metadata(&touched).and_then(|m| m.modified()).ok())
        .is_some_and(|(x, y)| x != y);
    if !moved {
        eprintln!("mtime granularity hid the copy's time difference; content parity still holds");
    }
    let da = digest(a.path()).expect("digest a");
    let db = digest(b.path()).expect("digest b");
    assert!(!da.is_empty());
    assert_eq!(da, db, "a copy digests differently");

    put_file(b.path(), "scripts/run.sh", "echo bye");
    assert_ne!(da, digest(b.path()).expect("digest after edit"));

    put_file(b.path(), "scripts/run.sh", "echo hi");
    fs::rename(
        b.path().join("scripts/run.sh"),
        b.path().join("scripts/go.sh"),
    )
    .expect("rename");
    assert_ne!(da, digest(b.path()).expect("digest after rename"));
}

#[test]
fn record_replaces_and_forget_removes() {
    let home = scratch("record");
    record(home.path(), entry("a", "global", "/s/a", "copy", "d1")).expect("first record");
    record(home.path(), entry("a", "global", "/s/a", "copy", "d2")).expect("second record");
    let found = find(home.path(), "a", "global")
        .expect("find")
        .expect("hit");
    assert_eq!(found.digest, "d2");
    forget(home.path(), "a", "global").expect("forget");
    assert!(find(home.path(), "a", "global").expect("find").is_none());
}

#[test]
fn record_orders_by_scope_then_name_and_forget_writes_nothing_when_it_removed_nothing() {
    // A no-op forget over an absent lock must not create one: re-emitting the
    // default file is otherwise invisible, since the bytes would be identical.
    let fresh = scratch("order-absent");
    forget(fresh.path(), "gone", "global").expect("a no-op forget is a success");
    assert!(
        !path(fresh.path()).exists(),
        "forget invented a lock for a skill it never removed"
    );

    let home = scratch("order");
    record(home.path(), entry("b", "global", "/s/b", "copy", "d")).expect("record");
    record(home.path(), entry("a", "project", "/s/a", "copy", "d")).expect("record");
    record(home.path(), entry("a", "global", "/s/a", "copy", "d")).expect("record");
    let rows = entries(home.path()).expect("entries");
    let order: Vec<(&str, &str)> = rows
        .iter()
        .map(|e| (e.scope.as_str(), e.name.as_str()))
        .collect();
    assert_eq!(
        order,
        vec![("global", "a"), ("global", "b"), ("project", "a")]
    );
    let before_bytes = fs::read(path(home.path())).expect("read the lock");
    forget(home.path(), "gone", "global").expect("a no-op forget is a success");
    assert_eq!(entries(home.path()).expect("entries").len(), 3);
    assert_eq!(
        fs::read(path(home.path())).expect("read the lock"),
        before_bytes,
        "a forget that removed nothing rewrote the record"
    );
}

#[test]
fn a_damaged_lock_is_reported_and_never_read_as_empty() {
    let home = scratch("damaged");
    put_file(home.path(), FILE_NAME, "{not json");
    assert!(matches!(
        entries(home.path()),
        Err(Error::Unreadable { .. })
    ));
    put_file(home.path(), FILE_NAME, r#"{"version":99,"entries":[]}"#);
    assert!(matches!(
        entries(home.path()),
        Err(Error::Unreadable { .. })
    ));
    let missing = scratch("missing");
    assert!(
        entries(missing.path())
            .expect("a missing lock is not an error")
            .is_empty()
    );
    record(home.path(), entry("a", "global", "", "copy", "d"))
        .expect("recording over a damaged lock");
    assert_eq!(entries(home.path()).expect("entries").len(), 1);
    forget(home.path(), "a", "global").expect("forgetting a damaged lock");
}

#[test]
fn assess_says_which_side_moved() {
    let src = scratch("assess-src");
    let installed = scratch("assess-installed");
    for root in [src.path(), installed.path()] {
        put_file(root, "SKILL.md", "v1");
    }
    let d = digest(src.path()).expect("source digest");
    let mut e = entry("a", "global", "", "copy", &d);
    e.source = src.path().to_string_lossy().into_owned();
    assert_eq!(assess(&e, installed.path()), State::Synced);

    put_file(src.path(), "SKILL.md", "v2");
    assert_eq!(assess(&e, installed.path()), State::SourceChanged);

    put_file(installed.path(), "SKILL.md", "local");
    assert_eq!(assess(&e, installed.path()), State::Diverged);

    put_file(src.path(), "SKILL.md", "v1");
    assert_eq!(assess(&e, installed.path()), State::LocalEdited);

    e.source = src.path().join("gone").to_string_lossy().into_owned();
    assert_eq!(assess(&e, installed.path()), State::SourceMissing);
}

#[test]
fn assess_never_reads_what_it_cannot_trust_as_in_step() {
    let installed = scratch("trust-installed");
    put_file(installed.path(), "SKILL.md", "v1");
    let remote = scratch("trust-remote");
    let cases = [
        (
            "no digest",
            entry("a", "global", &remote.path().to_string_lossy(), "copy", ""),
        ),
        ("no source", entry("a", "global", "", "copy", "d")),
        (
            "remote source",
            entry("a", "global", "https://example.com/skill", "copy", "d"),
        ),
    ];
    for (name, e) in cases {
        assert_eq!(assess(&e, installed.path()), State::Unknown, "{name}");
    }
    let d = digest(installed.path()).expect("digest");
    let e = entry(
        "a",
        "global",
        &installed.path().to_string_lossy(),
        "copy",
        &d,
    );
    let missing_copy = installed.path().join("missing");
    assert_eq!(assess(&e, &missing_copy), State::Unknown);
}

#[test]
fn a_digest_is_bounded_and_an_oversized_skill_reads_as_unknown() {
    let many = scratch("bound-many");
    for i in 0..=MAX_FILES {
        let letter = char::from(b'a' + (i % 26) as u8);
        put_file(many.path(), &format!("f/{letter}/{i}"), "x");
    }
    assert!(
        matches!(digest(many.path()), Err(Error::TooLarge)),
        "a folder of {} files digested",
        MAX_FILES + 1
    );

    let big = scratch("bound-big");
    put_file(big.path(), "SKILL.md", "small");
    let blob = big.path().join("blob");
    fs::write(&blob, []).expect("create");
    fs::File::options()
        .write(true)
        .open(&blob)
        .expect("open blob")
        .set_len(MAX_BYTES + 1)
        .expect("truncate");
    assert!(matches!(digest(big.path()), Err(Error::TooLarge)));

    let installed = scratch("bound-installed");
    put_file(installed.path(), "SKILL.md", "v1");
    let d = digest(installed.path()).expect("digest");
    for (name, src) in [
        ("too many files", many.path()),
        ("too many bytes", big.path()),
    ] {
        let e = entry("a", "global", &src.to_string_lossy(), "copy", &d);
        assert_eq!(assess(&e, installed.path()), State::Unknown, "{name}");
    }
    digest(installed.path()).expect("an ordinary skill is refused");
}

/// Go wrote this with `json.MarshalIndent(f, "", "  ")` plus one newline; a
/// Studio user imports exactly these bytes from the Go tree.
const GO_LOCK_BYTES: &[u8] = b"{\n  \"version\": 1,\n  \"entries\": [\n    {\n      \"name\": \"other\",\n      \"scope\": \"global\",\n      \"source\": \"/srv/skills/other\",\n      \"mode\": \"link\",\n      \"digest\": \"abc\",\n      \"installedAt\": \"2025-06-01T00:00:00Z\"\n    },\n    {\n      \"name\": \"demo\",\n      \"scope\": \"project\",\n      \"source\": \"C:\\\\skills\\\\demo\",\n      \"mode\": \"copy\",\n      \"digest\": \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\",\n      \"installedAt\": \"2026-12-16T10:20:30.123456Z\"\n    }\n  ]\n}\n";

#[test]
fn a_lock_written_by_go_is_read_and_re_emitted_byte_for_byte() {
    let home = scratch("go-bytes");
    fs::write(path(home.path()), GO_LOCK_BYTES).expect("import the go lock");
    let imported = entries(home.path()).expect("read the imported lock");
    assert_eq!(imported.len(), 2);
    assert_eq!(imported[0].name, "other");
    assert_eq!(imported[0].mode, "link");
    assert_eq!(imported[1].source, "C:\\skills\\demo");
    assert_eq!(
        go_time::rfc3339_nano(&imported[1].installed_at),
        "2026-12-16T10:20:30.123456Z"
    );

    let f = read(&path(home.path())).expect("the same lock as a file");
    let out = scratch("go-bytes-out");
    fs::create_dir_all(out.path()).expect("mkdir");
    let reissued = out.path().join(FILE_NAME);
    write(&reissued, &f).expect("re-emit");
    assert_eq!(fs::read(&reissued).expect("read back"), GO_LOCK_BYTES);
}

#[test]
fn go_writes_an_empty_lock_as_null_and_that_still_reads_as_empty() {
    let home = scratch("go-nil");
    fs::write(
        path(home.path()),
        b"{\n  \"version\": 1,\n  \"entries\": null\n}\n",
    )
    .expect("write");
    assert!(
        entries(home.path())
            .expect("a null list is an empty lock")
            .is_empty()
    );
    let f = read(&path(home.path())).expect("read");
    let reissued = home.path().join("reissued.lock");
    write(&reissued, &f).expect("re-emit");
    // Go's own write of an emptied lock is `[]`: `slices.DeleteFunc` leaves a
    // non-nil slice, and only a never-written nil one renders as null.
    assert_eq!(
        fs::read_to_string(&reissued).expect("read back"),
        "{\n  \"version\": 1,\n  \"entries\": []\n}\n"
    );
}

#[test]
fn go_escapes_html_in_names_and_the_import_still_decodes() {
    let home = scratch("go-html");
    let raw = b"{\n  \"version\": 1,\n  \"entries\": [\n    {\n      \"name\": \"a\\u0026b\",\n      \"scope\": \"global\",\n      \"source\": \"x\\u003cy\",\n      \"mode\": \"link\",\n      \"digest\": \"d\",\n      \"installedAt\": \"2026-01-02T03:04:05Z\"\n    }\n  ]\n}\n";
    fs::write(path(home.path()), raw).expect("write");
    let decoded = entries(home.path()).expect("decode the imported lock");
    assert_eq!(decoded[0].name, "a&b");
    assert_eq!(decoded[0].source, "x<y");
    // serde_json does not re-escape; Go's encoder does. The record survives the
    // round trip, only its bytes widen for these three characters.
    let f = read(&path(home.path())).expect("read");
    let reissued = home.path().join("reissued.lock");
    write(&reissued, &f).expect("re-emit");
    assert!(
        fs::read_to_string(&reissued)
            .expect("read back")
            .contains("\"a&b\"")
    );
}

// A copy materialises an in-folder link as the file it points at and leaves out
// `.git` and every other link, so the source and its copy must digest the same.
#[test]
fn tree_reads_a_folder_the_way_an_install_copies_it() {
    let root = scratch("tree-root");
    let outside = scratch("tree-outside");
    put_file(root.path(), "SKILL.md", "body");
    put_file(root.path(), "real.txt", "real");
    put_file(root.path(), ".git/HEAD", "ref");
    put_file(outside.path(), "secret", "secret");
    let linked = make_tree_links(root.path(), outside.path());

    let files = tree(root.path()).expect("tree");
    let got: Vec<&str> = files.iter().map(|f| f.rel.as_str()).collect();
    let want: Vec<&str> = if linked {
        vec!["SKILL.md", "alias.txt", "real.txt"]
    } else {
        vec!["SKILL.md", "real.txt"]
    };
    assert_eq!(got, want);

    let copied = scratch("tree-copied");
    put_file(copied.path(), "SKILL.md", "body");
    put_file(copied.path(), "real.txt", "real");
    if linked {
        put_file(copied.path(), "alias.txt", "real");
    }
    let a = digest(root.path()).expect("source digest");
    let b = digest(copied.path()).expect("copy digest");
    assert!(!a.is_empty());
    assert_eq!(
        a, b,
        "a source and its materialised copy digest differently"
    );
}

/// Builds the four links Go's case builds; on Windows a symlink needs a
/// privilege or Developer Mode, and the case degrades rather than passing false.
#[cfg(unix)]
fn make_tree_links(root: &Path, outside: &Path) -> bool {
    std::os::unix::fs::symlink("real.txt", root.join("alias.txt")).expect("in-folder link");
    std::os::unix::fs::symlink(outside.join("secret"), root.join("escape")).expect("escaping link");
    std::os::unix::fs::symlink(root.join("nowhere"), root.join("broken")).expect("broken link");
    std::os::unix::fs::symlink(".", root.join("loop")).expect("folder link");
    true
}

#[cfg(windows)]
fn make_tree_links(root: &Path, outside: &Path) -> bool {
    use std::os::windows::fs::symlink_file;
    let wanted = [
        ("real.txt".to_string(), "alias.txt".to_string()),
        (
            outside.join("secret").to_string_lossy().into_owned(),
            "escape".to_string(),
        ),
        (
            root.join("nowhere").to_string_lossy().into_owned(),
            "broken".to_string(),
        ),
    ];
    let mut made = Vec::new();
    for (target, name) in wanted {
        match symlink_file(&target, root.join(&name)) {
            Ok(()) => made.push(name),
            Err(err) => {
                for name in made {
                    let _ = fs::remove_file(root.join(name));
                }
                eprintln!("no symlink privilege here ({err}); the link cases do not run");
                return false;
            }
        }
    }
    symlink_file(".", root.join("loop")).expect("folder link");
    true
}

#[test]
fn the_public_surface_speaks_go_wire_names() {
    assert_eq!(
        path(Path::new("/rh")).to_string_lossy().replace('\\', "/"),
        "/rh/skills.lock"
    );
    assert_eq!(FILE_NAME, "skills.lock");
    assert_eq!(MAX_BYTES, 20 << 20);
    let e = entry("a", "global", "/s/a", "copy", "d");
    // Declaration order is the wire order Go wrote; `to_value` would sort the
    // map keys and hide it.
    assert_eq!(
        serde_json::to_string(&e).expect("encode"),
        r#"{"name":"a","scope":"global","source":"/s/a","mode":"copy","digest":"d","installedAt":"0001-01-01T00:00:00Z"}"#
    );
    let states = [
        State::Synced,
        State::SourceChanged,
        State::LocalEdited,
        State::Diverged,
        State::SourceMissing,
        State::Unknown,
    ];
    let spelled: Vec<&str> = states.iter().map(|s| s.as_str()).collect();
    assert_eq!(
        spelled,
        vec![
            "synced",
            "source_changed",
            "local_edited",
            "diverged",
            "source_missing",
            "unknown"
        ]
    );
    assert_eq!(State::SourceChanged.to_string(), "source_changed");
}

/// Go's own `skilllock.Digest`, `FileDigest` and `Tree` run over this exact
/// tree, so the composition (rel + 0x00 + per-file hex) is checked across the
/// two encoders rather than only against itself.
#[test]
fn digest_matches_the_go_reference_on_the_same_tree() {
    let root = scratch("go-oracle");
    put_file(root.path(), "SKILL.md", "---\ndescription: x\n---\nbody");
    put_file(root.path(), "scripts/run.sh", "echo hi");
    put_file(root.path(), ".git/HEAD", "ref");
    assert_eq!(
        digest(root.path()).expect("tree digest"),
        "81eebd3f349a83f5fd1855194eb71d2adc45d131a28aeebc71fa959b8f358305"
    );
    assert_eq!(
        file_digest(&root.path().join("SKILL.md")).expect("file digest"),
        "52e04bb88b5e71ca7c0ce38d4b0a23b870402f8186a4308a4295adc0baaa72ca"
    );
    let single = put_file(root.path(), "x.md", "abc");

    let files = tree(root.path()).expect("tree");
    let rels: Vec<&str> = files.iter().map(|f| f.rel.as_str()).collect();
    assert_eq!(rels, vec!["SKILL.md", "scripts/run.sh", "x.md"]);
    assert_eq!(
        digest(&single).expect("single-file digest"),
        "eb596bd30e9851e870e6986ffb2238c414bac336219af6ee931a09047f4d5e0f"
    );
}

#[test]
fn file_digest_is_the_lowercase_sha256_of_the_bytes() {
    let dir = scratch("fd");
    let written = put_file(dir.path(), "x", "abc");
    assert_eq!(
        file_digest(&written).expect("digest"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

/// Written by the real Go `skilllock.Record`: a hundred-nanosecond instant in a
/// +08:00 zone, a tenth-of-a-second UTC one, and a whole second.
const GO_RFC3339_BYTES: &[u8] = b"{\n  \"version\": 1,\n  \"entries\": [\n    {\n      \"name\": \"seven\",\n      \"scope\": \"global\",\n      \"source\": \"/s/seven\",\n      \"mode\": \"copy\",\n      \"digest\": \"d1\",\n      \"installedAt\": \"2026-12-16T17:25:13.1408579+08:00\"\n    },\n    {\n      \"name\": \"tenths\",\n      \"scope\": \"project\",\n      \"source\": \"/s/tenths\",\n      \"mode\": \"link\",\n      \"digest\": \"d2\",\n      \"installedAt\": \"2026-03-04T05:06:07.1Z\"\n    },\n    {\n      \"name\": \"zero\",\n      \"scope\": \"project\",\n      \"source\": \"/s/zero\",\n      \"mode\": \"copy\",\n      \"digest\": \"d3\",\n      \"installedAt\": \"2026-01-01T00:00:00Z\"\n    }\n  ]\n}\n";

#[test]
fn a_go_instant_keeps_its_significant_digits_and_zone() {
    let home = scratch("go-tz");
    fs::write(path(home.path()), GO_RFC3339_BYTES).expect("import the go lock");
    let imported = entries(home.path()).expect("read the imported lock");
    let spelled: Vec<String> = imported
        .iter()
        .map(|e| go_time::rfc3339_nano(&e.installed_at))
        .collect();
    assert_eq!(
        spelled,
        vec![
            "2026-12-16T17:25:13.1408579+08:00",
            "2026-03-04T05:06:07.1Z",
            "2026-01-01T00:00:00Z",
        ],
        "a trimmed fraction and the recorded offset, not a padded unit and Z"
    );

    let f = read(&path(home.path())).expect("the same lock as a file");
    let out = scratch("go-tz-out");
    fs::create_dir_all(out.path()).expect("mkdir");
    let reissued = out.path().join(FILE_NAME);
    write(&reissued, &f).expect("re-emit");
    assert_eq!(fs::read(&reissued).expect("read back"), GO_RFC3339_BYTES);

    record(
        home.path(),
        entry("added", "global", "/s/added", "copy", "d"),
    )
    .expect("record a fourth skill");
    let after = fs::read_to_string(path(home.path())).expect("read the rewritten lock");
    assert!(
        after.contains("\"installedAt\": \"2026-12-16T17:25:13.1408579+08:00\""),
        "recording one skill must not rewrite another's instant: {after}"
    );
    assert!(after.contains("\"installedAt\": \"0001-01-01T00:00:00Z\""));
}
