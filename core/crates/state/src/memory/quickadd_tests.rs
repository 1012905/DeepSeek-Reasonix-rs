use std::fs;
use std::path::Path;

use super::Error;
use super::quickadd::append_doc;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target/test-tmp");
    fs::create_dir_all(&base).expect("create worktree test temp root");
    tempfile::Builder::new()
        .prefix(".tmpquickadd")
        .tempdir_in(&base)
        .expect("create quick-add test directory")
}

fn read(path: &Path) -> String {
    String::from_utf8(
        reasonix_core::fileencoding::read_file_utf8(path).expect("read UTF-8 document"),
    )
    .expect("decode UTF-8 document")
}

#[test]
fn append_doc_creates_the_exact_fresh_scaffold_and_appends_in_order() {
    let tmp = tempdir();
    let path = tmp.path().join("REASONIX.md");
    append_doc(&path, "first note").expect("first append");
    assert_eq!(
        read(&path),
        "# Project memory\n\n## Notes\n\n- first note\n"
    );
    append_doc(&path, "second note").expect("second append");
    assert_eq!(
        read(&path),
        "# Project memory\n\n## Notes\n\n- first note\n- second note\n"
    );
}

#[test]
fn append_doc_normalizes_the_note_to_one_line() {
    let tmp = tempdir();
    let path = tmp.path().join("REASONIX.md");
    append_doc(&path, " line one\nline two\t with   spaces ").expect("append normalized note");
    assert_eq!(
        read(&path),
        "# Project memory\n\n## Notes\n\n- line one line two with spaces\n"
    );
}

#[test]
fn append_doc_empty_note_is_a_noop_without_creating_paths() {
    let tmp = tempdir();
    let path = tmp.path().join("missing/REASONIX.md");
    append_doc(&path, " \n\t ").expect("empty append");
    assert!(!path.exists());
    assert!(!path.parent().expect("parent").exists());
}

#[test]
fn append_doc_preserves_existing_content_and_adds_a_missing_notes_section() {
    let tmp = tempdir();
    let path = tmp.path().join("REASONIX.md");
    fs::write(
        &path,
        b"# My project\n\nSome existing guidance the user wrote.\n",
    )
    .expect("write original");
    append_doc(&path, "added via hash").expect("append");
    assert_eq!(
        read(&path),
        "# My project\n\nSome existing guidance the user wrote.\n\n## Notes\n\n- added via hash\n"
    );
}

#[test]
fn append_doc_inserts_at_the_end_of_the_first_notes_section_before_the_next_heading() {
    let tmp = tempdir();
    let path = tmp.path().join("REASONIX.md");
    fs::write(
        &path,
        b"# Project\n\n## Notes\n\n- old\n\n\n## Next\nkeep\n",
    )
    .expect("write original");
    append_doc(&path, "new").expect("append");
    assert_eq!(
        read(&path),
        "# Project\n\n## Notes\n\n- old\n- new\n\n\n## Next\nkeep\n"
    );
}

#[test]
fn append_doc_recognizes_trimmed_headings_and_any_later_heading_level() {
    let tmp = tempdir();
    let path = tmp.path().join("REASONIX.md");
    fs::write(
        &path,
        b"# Project\n\n  ## Notes  \n- old\n\n### Child\nkeep\n",
    )
    .expect("write original");
    append_doc(&path, "new").expect("append");
    assert_eq!(
        read(&path),
        "# Project\n\n  ## Notes  \n- old\n- new\n\n### Child\nkeep\n"
    );
}

#[test]
fn append_doc_heading_substring_without_a_heading_line_uses_go_fallback() {
    let tmp = tempdir();
    let path = tmp.path().join("REASONIX.md");
    fs::write(&path, b"# Project\n\nSee ## Notes in this sentence.\n").expect("write original");
    append_doc(&path, "new").expect("append");
    assert_eq!(
        read(&path),
        "# Project\n\nSee ## Notes in this sentence.\n\n- new\n"
    );
}

#[test]
fn append_doc_decodes_legacy_utf16_before_appending() {
    let tmp = tempdir();
    let path = tmp.path().join("REASONIX.md");
    let mut bytes = vec![0xff, 0xfe];
    for unit in "# Project\n\n## Notes\n\n- ancien\n".encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    fs::write(&path, bytes).expect("write UTF-16 document");
    append_doc(&path, "nouveau").expect("append");
    assert_eq!(
        read(&path),
        "# Project\n\n## Notes\n\n- ancien\n- nouveau\n"
    );
}

#[test]
fn append_doc_surfaces_read_errors_and_preserves_an_unreadable_destination() {
    let tmp = tempdir();
    let path = tmp.path().join("REASONIX.md");
    fs::create_dir(&path).expect("create directory destination");
    let error = append_doc(&path, "new").expect_err("directory read must fail");
    assert!(
        matches!(
            error,
            Error::Io {
                op: "read memory doc",
                ..
            }
        ),
        "{error}"
    );
    assert!(error.to_string().contains("read memory doc"));
    assert!(path.is_dir());
}

#[test]
fn append_doc_surfaces_parent_creation_errors() {
    let tmp = tempdir();
    let blocker = tmp.path().join("blocker");
    fs::write(&blocker, b"not a directory").expect("write blocker");
    let error = append_doc(&blocker.join("REASONIX.md"), "new").expect_err("mkdir must fail");
    // Go's Lstat answers ENOTDIR on Unix and IsNotExist on Windows, so the
    // failing step is the destination inspect on one platform and the mkdir on
    // the other; both leave the blocker untouched.
    let expected_op = if cfg!(windows) {
        "create memory doc directory"
    } else {
        "inspect memory doc destination"
    };
    assert!(
        matches!(error, Error::Io { op, .. } if op == expected_op),
        "{error}"
    );
    assert_eq!(
        fs::read(&blocker).expect("read blocker"),
        b"not a directory"
    );
}

#[cfg(unix)]
#[test]
fn append_doc_rejects_a_final_symlink_without_touching_its_target() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir();
    let outside = tmp.path().join("outside.md");
    let link = tmp.path().join("REASONIX.md");
    fs::write(&outside, b"keep me").expect("write target");
    symlink(&outside, &link).expect("create symlink");
    let error = append_doc(&link, "must stay local").expect_err("symlink must be refused");
    assert!(
        matches!(
            error,
            Error::Io {
                op: "refuse memory doc symlink",
                ..
            }
        ),
        "{error}"
    );
    assert_eq!(fs::read(&outside).expect("read target"), b"keep me");
    append_doc(&link, " \n ").expect("empty note returns before symlink check");
}

#[cfg(unix)]
#[test]
fn append_doc_allows_an_ancestor_symlink() {
    use std::os::unix::fs::symlink;

    let tmp = tempdir();
    let real = tmp.path().join("real");
    let alias = tmp.path().join("alias");
    fs::create_dir(&real).expect("create real directory");
    symlink(&real, &alias).expect("create ancestor symlink");
    append_doc(&alias.join("REASONIX.md"), "new").expect("append through ancestor alias");
    assert_eq!(
        read(&real.join("REASONIX.md")),
        "# Project memory\n\n## Notes\n\n- new\n"
    );
}

#[cfg(unix)]
#[test]
fn append_doc_preserves_an_unreadable_file_and_writes_mode_0644() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = tempdir();
    let path = tmp.path().join("REASONIX.md");
    let original = "# Project memory\n\n- keep this line\n";
    fs::write(&path, original).expect("write original");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o200)).expect("make unreadable");
    let result = append_doc(&path, "new");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("restore permissions");
    assert!(result.is_err(), "unreadable file must not be overwritten");
    assert_eq!(read(&path), original);

    fs::remove_file(&path).expect("remove original");
    append_doc(&path, "new").expect("create mode fixture");
    assert_eq!(
        fs::metadata(&path).expect("metadata").permissions().mode() & 0o777,
        0o644
    );

    let outside = tmp.path().join("outside.md");
    fs::write(&outside, b"keep me").expect("write symlink target");
    fs::remove_file(&path).expect("remove mode fixture");
    symlink(&outside, &path).expect("replace fixture with symlink");
    assert!(append_doc(&path, "new").is_err());
    assert_eq!(fs::read(&outside).expect("read target"), b"keep me");
}
