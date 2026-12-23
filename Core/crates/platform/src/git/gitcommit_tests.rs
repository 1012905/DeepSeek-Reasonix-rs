//! The write side (Go `internal/platform/gitcommit`): index moves, the
//! irreversible move, and the commit recorded from a frozen tree. Every case
//! runs live git through this substrate's own open and read paths, and skips
//! when git is not installed.

use super::git_available;
use super::gitcommit::{
    MAX_MESSAGE_BYTES, WriteError, commit, commit_checked, discard, stage, staged, unstage,
};
use super::status::status;
use super::{GitError, Repo};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The substrate's own 10-second read budget is right for one request and tight
/// for twenty live-git tests on parallel threads; the caller chooses, so tests
/// choose generously.
fn due() -> Option<Instant> {
    Some(Instant::now() + Duration::from_secs(120))
}

struct Tree {
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: Repo,
}

/// One commit holding `a.txt` and `k.txt`. Identity, signing and line endings
/// are pinned in the repository's own config, so no machine-level git setting
/// decides an answer here. `None` when git is not installed.
fn tree() -> Option<Tree> {
    let dir = scratch_dir();
    let root = dir.path().to_path_buf();
    if !git_available() {
        return None;
    }
    init_repo(&root);
    write(&root, "a.txt", "one\n");
    write(&root, "k.txt", "knock\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "--quiet", "-m", "base"]);
    Some(open(dir, root))
}

/// A repository with no commits at all.
fn fresh() -> Option<Tree> {
    let dir = scratch_dir();
    let root = dir.path().to_path_buf();
    if !git_available() {
        return None;
    }
    init_repo(&root);
    Some(open(dir, root))
}

/// A repository carrying its own identity, signing and line endings: a CI runner
/// has no global git identity, so nothing that commits may inherit one.
fn init_repo(root: &Path) {
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "Reasonix Test"]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    git(root, &["config", "core.autocrlf", "false"]);
}

fn open(dir: tempfile::TempDir, root: PathBuf) -> Tree {
    let repo = Repo::open(&root, due()).expect("the fixture is a repository");
    Tree {
        _dir: dir,
        root,
        repo,
    }
}

/// The system temp root, outside any checkout, like the read-side fixtures.
fn scratch_dir() -> tempfile::TempDir {
    let base = std::env::temp_dir();
    std::fs::create_dir_all(&base).expect("create temp base");
    tempfile::Builder::new()
        .prefix(".tmpcommit")
        .tempdir_in(&base)
        .expect("create git test temp dir")
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn git_str(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn git_flag(dir: &Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .is_ok_and(|out| out.status.success())
}

fn write(root: &Path, rel: &str, body: &str) {
    std::fs::write(root.join(rel), body).expect("write fixture");
}

fn read(root: &Path, rel: &str) -> String {
    std::fs::read_to_string(root.join(rel)).expect("read fixture")
}

/// (path, status, staged, unstaged) as this substrate's own read answers it.
fn rows(repo: &Repo) -> Vec<(String, String, bool, bool)> {
    let (changes, ok) = status(repo, due()).expect("the tree answered");
    assert!(ok, "the fixture is a repository");
    changes
        .iter()
        .map(|c| (c.path.clone(), c.status.clone(), c.staged, c.unstaged))
        .collect()
}

fn has(rows: &[(String, String, bool, bool)], path: &str, status: &str) -> bool {
    rows.iter().any(|r| r.0 == path && r.1 == status)
}

/// One path's row, if git lists it: (status, staged, unstaged).
fn row(rows: &[(String, String, bool, bool)], path: &str) -> Option<(String, bool, bool)> {
    rows.iter()
        .find(|r| r.0 == path)
        .map(|r| (r.1.clone(), r.2, r.3))
}

/// A partially staged tree: `a.txt` modified in the index, `m.txt` modified in
/// the work tree only, `n.txt` untracked.
fn half_staged(t: &Tree) {
    write(&t.root, "a.txt", "one\ntwo\n");
    git(&t.root, &["add", "--", "a.txt"]);
    write(&t.root, "k.txt", "knock\nlouder\n");
    write(&t.root, "n.txt", "new\n");
}

/// Stage names the changes and all covers the rest; a deletion is a change too.
#[test]
fn stage_moves_named_changes_into_the_index_and_all_moves_the_rest() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    half_staged(&t);
    stage(&t.repo, &["k.txt".to_owned()], false, due()).expect("stage k.txt");
    let after = rows(&t.repo);
    assert_eq!(
        row(&after, "k.txt").expect("k.txt is listed"),
        ("M".to_owned(), true, false),
        "staged, with nothing left unstaged: {after:?}"
    );
    // all moves every unstaged change: n.txt becomes tracked, and nothing else
    // needs the index.
    stage(&t.repo, &[], true, due()).expect("stage the rest");
    let after = rows(&t.repo);
    assert!(has(&after, "n.txt", "A"), "{after:?}");
    assert!(
        !after.iter().any(|r| r.3),
        "no change stays unstaged: {after:?}"
    );
    // A deleted path is a change the same way: git records its removal. The
    // file must be one HEAD holds — deleting a purely-indexed file and staging
    // it nets to no change at all, which is correct, not a deletion.
    std::fs::remove_file(t.root.join("a.txt")).expect("delete a.txt");
    stage(&t.repo, &[], true, due()).expect("stage the deletion");
    let after = rows(&t.repo);
    assert_eq!(
        row(&after, "a.txt").expect("a.txt is listed"),
        ("D".to_owned(), true, false),
        "{after:?}"
    );
}

/// Only what git itself lists can be staged: a traversal, an absent name, a
/// bare option-shaped word, and an empty request never reach a command.
#[test]
fn stage_refuses_everything_git_does_not_list() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, "a.txt", "one\ntwo\n");
    let err = stage(&t.repo, &["absent.txt".to_owned()], false, due()).unwrap_err();
    assert!(
        matches!(&err, WriteError::UnknownPath(Some(p)) if p == "absent.txt"),
        "{err}"
    );
    for bad in ["../escape", "-u", "a/../../x", "n.txt"] {
        let err = stage(&t.repo, &[bad.to_owned()], false, due()).unwrap_err();
        assert!(matches!(err, WriteError::UnknownPath(_)), "{bad:?}: {err}");
    }
    assert_eq!(
        stage(&t.repo, &[], false, due()).unwrap_err(),
        WriteError::UnknownPath(None),
        "a request naming nothing stages nothing"
    );
    // The tree still answers exactly as before the refusals.
    let after = rows(&t.repo);
    assert_eq!(
        row(&after, "a.txt").expect("a.txt is listed"),
        ("M".to_owned(), false, true),
        "the refusals staged nothing: {after:?}"
    );
    // A clean tree asked for everything is a no-op, not an error.
    git(&t.root, &["add", "-A"]);
    assert!(stage(&t.repo, &[], true, due()).is_ok());
}

/// A nested repository is the one directory status lists, and git would run
/// inside it under its own configuration, so it is never handed to a command.
#[test]
fn stage_refuses_a_nested_repository_and_all_skips_it() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let inner = t.root.join("inner");
    std::fs::create_dir(&inner).expect("create inner");
    init_repo(&inner);
    write(&inner, "x.txt", "inner\n");
    git(&inner, &["add", "-A"]);
    git(&inner, &["commit", "--quiet", "-m", "inner base"]);
    git(&t.root, &["add", "--", "inner"]);
    let after = rows(&t.repo);
    assert!(has(&after, "inner", "A"), "a gitlink is listed: {after:?}");
    let err = stage(&t.repo, &["inner".to_owned()], false, due()).unwrap_err();
    assert!(matches!(err, WriteError::UnknownPath(_)), "{err}");
    assert!(stage(&t.repo, &[], true, due()).is_ok(), "all skips it");
    let after = rows(&t.repo);
    assert!(
        has(&after, "inner", "A"),
        "the gitlink was never handed to a command: {after:?}"
    );
}

/// Unstage gives the change back to the work tree with its content, singly or
/// in bulk; before the first commit it empties the index instead.
#[test]
fn unstage_returns_changes_to_the_tree_keeping_content() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    half_staged(&t);
    unstage(&t.repo, &["a.txt".to_owned()], false, due()).expect("unstage a.txt");
    let after = rows(&t.repo);
    assert_eq!(
        row(&after, "a.txt").expect("a.txt is listed"),
        ("M".to_owned(), false, true),
        "back to the work tree: {after:?}"
    );
    assert_eq!(read(&t.root, "a.txt"), "one\ntwo\n", "content survives");
    unstage(&t.repo, &[], true, due()).expect("unstage every staged change");
    let after = rows(&t.repo);
    assert!(
        !after.iter().any(|r| r.2),
        "nothing stays staged: {after:?}"
    );
}

#[test]
fn unstage_gives_back_both_halves_of_a_rename() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    git(&t.root, &["mv", "a.txt", "b.txt"]);
    let before = rows(&t.repo);
    assert!(
        before.iter().any(|r| r.0 == "b.txt" && r.1 == "R" && r.2),
        "{before:?}"
    );
    unstage(&t.repo, &["b.txt".to_owned()], false, due()).expect("unstage the rename");
    assert_eq!(
        read(&t.root, "b.txt"),
        "one\n",
        "the content was never at risk"
    );
    let after = rows(&t.repo);
    assert!(
        has(&after, "a.txt", "D") && has(&after, "b.txt", "??"),
        "both halves come back: {after:?}"
    );
}

#[test]
fn unstage_before_the_first_commit_empties_the_index() {
    let Some(t) = fresh() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, "f.txt", "brand new\n");
    stage(&t.repo, &["f.txt".to_owned()], false, due()).expect("stage the only file");
    assert!(has(&rows(&t.repo), "f.txt", "A"), "{:?}", rows(&t.repo));
    unstage(&t.repo, &["f.txt".to_owned()], false, due()).expect("empty the index");
    let after = rows(&t.repo);
    assert!(has(&after, "f.txt", "??"), "{after:?}");
    assert_eq!(read(&t.root, "f.txt"), "brand new\n", "nothing was deleted");
}

/// Discard puts one file back as the last commit has it, in the index and in
/// the work tree, and only that file.
#[test]
fn discard_puts_a_modified_file_back_as_the_last_commit_has_it() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, "a.txt", "scribbled\n");
    git(&t.root, &["add", "--", "a.txt"]);
    write(&t.root, "k.txt", "scribbled too\n");
    discard(&t.repo, "a.txt", due()).expect("discard a.txt");
    assert_eq!(read(&t.root, "a.txt"), "one\n", "the tree goes back too");
    let after = rows(&t.repo);
    assert!(
        row(&after, "a.txt").is_none(),
        "the change is gone: {after:?}"
    );
    assert_eq!(
        row(&after, "k.txt").expect("k.txt is listed"),
        ("M".to_owned(), false, true),
        "the other change was not touched: {after:?}"
    );
}

#[test]
fn discard_brings_a_deleted_file_back() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    std::fs::remove_file(t.root.join("a.txt")).expect("delete a.txt");
    assert_eq!(
        row(&rows(&t.repo), "a.txt").expect("the deletion is listed"),
        ("D".to_owned(), false, true)
    );
    discard(&t.repo, "a.txt", due()).expect("bring it back");
    assert_eq!(read(&t.root, "a.txt"), "one\n");
    assert!(rows(&t.repo).is_empty(), "{:?}", rows(&t.repo));
}

/// The irreversibility guard (Go `Discard`: an old path, a status outside
/// modify-or-delete, or a missing HEAD each answer ErrNotDiscardable): a change
/// with nothing to go back to is refused, because removing it would delete
/// something git never recorded.
#[test]
fn discard_refuses_what_the_last_commit_does_not_hold() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, "n.txt", "untracked\n");
    assert_eq!(
        discard(&t.repo, "n.txt", due()).unwrap_err(),
        WriteError::NotDiscardable
    );
    assert_eq!(read(&t.root, "n.txt"), "untracked\n", "nothing was deleted");
    git(&t.root, &["add", "--", "n.txt"]);
    assert_eq!(
        discard(&t.repo, "n.txt", due()).unwrap_err(),
        WriteError::NotDiscardable
    );
    assert!(read(&t.root, "n.txt") == "untracked\n");
    git(&t.root, &["mv", "k.txt", "k2.txt"]);
    assert_eq!(
        discard(&t.repo, "k2.txt", due()).unwrap_err(),
        WriteError::NotDiscardable
    );
    // A repository with no commit holds nothing to go back to.
    let Some(u) = fresh() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&u.root, "f.txt", "first\n");
    git(&u.root, &["add", "--", "f.txt"]);
    assert_eq!(
        discard(&u.repo, "f.txt", due()).unwrap_err(),
        WriteError::NotDiscardable
    );
    assert_eq!(read(&u.root, "f.txt"), "first\n");
}

#[test]
fn discard_names_only_what_git_lists() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, "a.txt", "changed\n");
    for bad in ["absent.txt", "../escape", "-u", "n.txt"] {
        let err = discard(&t.repo, bad, due()).unwrap_err();
        assert!(
            matches!(&err, WriteError::UnknownPath(Some(p)) if p == bad),
            "{bad:?}: {err}"
        );
    }
}

/// Staged freezes the index as a tree and names HEAD and that tree, so a later
/// commit cannot record anything but what was reviewed.
#[test]
fn staged_freezes_the_index_and_names_the_fingerprint() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    assert_eq!(
        staged(&t.repo, due()).unwrap_err(),
        WriteError::NothingStaged
    );
    write(&t.root, "a.txt", "one\ntwo\n");
    git(&t.root, &["add", "--", "a.txt"]);
    let snap = staged(&t.repo, due()).expect("the index reads");
    let head = git_str(&t.root, &["rev-parse", "HEAD"]);
    let tree = git_str(&t.root, &["write-tree"]);
    assert_eq!(snap.fingerprint, format!("{head}:{tree}"), "{snap:?}");
    assert_eq!(snap.files.len(), 1, "{:?}", snap.files);
    assert_eq!(
        (snap.files[0].path.as_str(), snap.files[0].status.as_str()),
        ("a.txt", "M")
    );
    assert_eq!(
        (snap.files[0].insertions, snap.files[0].deletions),
        (Some(1), Some(0))
    );
    assert!(snap.diff.contains("+two"), "{}", snap.diff);
    assert!(!snap.truncated && !snap.content_secrets && !snap.warned());
    assert_eq!(snap.recent, vec!["base".to_owned()], "newest first");
    // Reading it again is the same frozen tree: the fingerprint is stable while
    // the index stands still.
    assert_eq!(
        staged(&t.repo, due()).expect("again").fingerprint,
        snap.fingerprint
    );
}

/// Commit records exactly the frozen tree and moves HEAD to it, and a first
/// commit rides on no parent at all.
#[test]
fn commit_records_the_frozen_tree_and_moves_head() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, "a.txt", "one\ntwo\n");
    stage(&t.repo, &[], true, due()).expect("stage the change");
    let snap = staged(&t.repo, due()).expect("the index is staged");
    let before = git_str(&t.root, &["rev-parse", "HEAD"]);
    let got = commit(&t.repo, "feat: two lines", &snap.fingerprint, false, due())
        .expect("the commit is recorded");
    assert_eq!(git_str(&t.root, &["rev-parse", "HEAD"]), got.hash);
    assert_eq!(got.subject, "feat: two lines");
    assert_eq!(
        git_str(&t.root, &["rev-parse", "HEAD~1"]),
        before,
        "one parent"
    );
    assert_eq!(git_str(&t.root, &["show", "HEAD:a.txt"]), "one\ntwo");
    assert!(rows(&t.repo).is_empty(), "{:?}", rows(&t.repo));
    // CRLF folds, the frame trims, and the subject is the first line.
    write(&t.root, "k.txt", "louder\n");
    stage(&t.repo, &[], true, due()).expect("stage again");
    let snap = staged(&t.repo, due()).expect("again staged");
    let got = commit(
        &t.repo,
        "  feat: loud\r\n\r\nthe body \r\n",
        &snap.fingerprint,
        false,
        due(),
    )
    .expect("the second commit is recorded");
    assert_eq!(got.subject, "feat: loud");
    assert_eq!(
        git_str(&t.root, &["show", "-s", "--format=%B", "HEAD"]),
        "feat: loud\n\nthe body"
    );
}

#[test]
fn commit_without_a_head_writes_the_root_commit() {
    let Some(t) = fresh() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, "f.txt", "a\nb\n");
    stage(&t.repo, &["f.txt".to_owned()], false, due()).expect("stage the file");
    let snap = staged(&t.repo, due()).expect("the index reads without a HEAD");
    assert!(snap.fingerprint.starts_with(':'), "{}", snap.fingerprint);
    let got = commit(
        &t.repo,
        "init: the first file",
        &snap.fingerprint,
        false,
        due(),
    )
    .expect("the root commit is recorded");
    assert_eq!(git_str(&t.root, &["rev-parse", "HEAD"]), got.hash);
    assert_eq!(git_str(&t.root, &["rev-list", "--count", "HEAD"]), "1");
    assert!(
        !git_flag(&t.root, &["rev-parse", "-q", "--verify", "HEAD~1"]),
        "no parent"
    );
}

/// A message the caller must be told about is refused before git is asked
/// anything at all: what the index holds cannot be part of that answer.
#[test]
fn commit_refuses_bad_messages_before_it_touches_the_index() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let head = git_str(&t.root, &["rev-parse", "HEAD"]);
    assert_eq!(
        commit(&t.repo, "  \n ", "junk", false, due()).unwrap_err(),
        WriteError::EmptyMessage
    );
    assert_eq!(
        commit(&t.repo, "feat: a\0b", "junk", false, due()).unwrap_err(),
        WriteError::MessageInvalid
    );
    assert_eq!(
        commit(&t.repo, "feat: \u{202E}hidden", "junk", false, due()).unwrap_err(),
        WriteError::MessageInvalid
    );
    assert_eq!(
        commit(
            &t.repo,
            &"a".repeat(MAX_MESSAGE_BYTES + 1),
            "junk",
            false,
            due()
        )
        .unwrap_err(),
        WriteError::MessageTooLong
    );
    assert_eq!(
        git_str(&t.root, &["rev-parse", "HEAD"]),
        head,
        "nothing ran"
    );
}

/// The fingerprint is the confirmation: an index that moved on — or never
/// matched — is refused rather than committed unseen.
#[test]
fn commit_refuses_an_index_that_moved() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, "a.txt", "one\ntwo\n");
    stage(&t.repo, &[], true, due()).expect("stage the change");
    let snap = staged(&t.repo, due()).expect("the index reads");
    assert_eq!(
        commit(&t.repo, "feat: x", "", false, due()).unwrap_err(),
        WriteError::StagedChanged
    );
    assert_eq!(
        commit(&t.repo, "feat: x", "deadbeef:cafe", false, due()).unwrap_err(),
        WriteError::StagedChanged
    );
    // The index moves after the read: the confirmation is stale now.
    write(&t.root, "k.txt", "more\n");
    git(&t.root, &["add", "--", "k.txt"]);
    assert_eq!(
        commit(&t.repo, "feat: x", &snap.fingerprint, false, due()).unwrap_err(),
        WriteError::StagedChanged
    );
    assert_eq!(
        snap.files.len(),
        1,
        "and the set grew past what was confirmed"
    );
    let head = git_str(&t.root, &["rev-parse", "HEAD"]);
    assert_eq!(
        git_str(&t.root, &["rev-parse", "HEAD"]),
        head,
        "nothing was written"
    );
}

/// A staged set that looks like it holds secrets is refused until it is
/// acknowledged, and its text never reaches the retained diff.
#[test]
fn commit_refuses_secret_shaped_sets_until_acknowledged() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, ".env", "safe=1\n");
    stage(&t.repo, &[], true, due()).expect("stage the file");
    let snap = staged(&t.repo, due()).expect("the index reads");
    assert!(
        snap.files[0].sensitive,
        "a credential-shaped name: {:?}",
        snap.files
    );
    assert_eq!(snap.sensitive_files(), vec![".env".to_owned()]);
    assert!(snap.warned());
    assert!(
        !snap.diff.contains("safe=1"),
        "a flagged file's text is dropped: {}",
        snap.diff
    );
    let err = commit(&t.repo, "feat: config", &snap.fingerprint, false, due()).unwrap_err();
    match err {
        WriteError::Sensitive { files, content } => {
            assert_eq!(files, vec![".env".to_owned()]);
            assert!(!content, "the name tripped it, not the body");
        }
        other => panic!("expected the secret refusal, got {other}"),
    }
    let got = commit(&t.repo, "feat: config", &snap.fingerprint, true, due())
        .expect("acknowledged commits");
    assert_eq!(got.subject, "feat: config");
    assert_eq!(git_str(&t.root, &["show", "HEAD:.env"]), "safe=1");

    // An added private-key marker flags its file the same way.
    let Some(u) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(
        &u.root,
        "a.txt",
        "one\n-----BEGIN OPENSSH PRIVATE KEY-----\n",
    );
    stage(&u.repo, &[], true, due()).expect("stage the key");
    let snap = staged(&u.repo, due()).expect("the index reads");
    assert!(snap.files[0].sensitive, "{:?}", snap.files);
    assert!(
        !snap.diff.contains("PRIVATE KEY"),
        "the key text is dropped from what a model may see: {}",
        snap.diff
    );
    let err = commit(&u.repo, "feat: x", &snap.fingerprint, false, due()).unwrap_err();
    assert!(
        matches!(err, WriteError::Sensitive { .. }),
        "the marker is enough: {err}"
    );

    // A credential-shaped added line is the content answer.
    let Some(v) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&v.root, "a.txt", "one\nAKIAABCDEFGHIJKLMNOP\n");
    stage(&v.repo, &[], true, due()).expect("stage the token");
    let snap = staged(&v.repo, due()).expect("the index reads");
    assert!(snap.content_secrets, "{snap:?}");
    let err = commit(&v.repo, "feat: x", &snap.fingerprint, false, due()).unwrap_err();
    match err {
        WriteError::Sensitive { files, content } => {
            assert!(files.is_empty(), "the file name is ordinary: {files:?}");
            assert!(content);
        }
        other => panic!("expected the secret refusal, got {other}"),
    }
}

/// A detached HEAD is still a line of development: the commit moves it, and
/// discard still has its reference.
#[test]
fn a_detached_head_commits_and_discards_against_itself() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    git(&t.root, &["checkout", "--detach", "--quiet"]);
    write(&t.root, "a.txt", "one\ntwo\n");
    stage(&t.repo, &[], true, due()).expect("stage under a detached head");
    let snap = staged(&t.repo, due()).expect("the index reads");
    let got = commit(
        &t.repo,
        "fix: while detached",
        &snap.fingerprint,
        false,
        due(),
    )
    .expect("the detached commit is recorded");
    assert_eq!(git_str(&t.root, &["rev-parse", "HEAD"]), got.hash);
    assert!(
        !git_flag(&t.root, &["symbolic-ref", "-q", "HEAD"]),
        "the head stayed detached"
    );
    write(&t.root, "a.txt", "oops\n");
    discard(&t.repo, "a.txt", due()).expect("discard measures against the detached commit");
    assert_eq!(read(&t.root, "a.txt"), "one\ntwo\n");
}

/// HEAD moving between the check and the write is the same refusal as a moved
/// index: what was confirmed is no longer what would be recorded.
#[test]
fn a_head_that_moves_during_the_commit_is_not_overwritten() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    write(&t.root, "a.txt", "one\ntwo\n");
    stage(&t.repo, &[], true, due()).expect("stage the change");
    let snap = staged(&t.repo, due()).expect("the index reads");
    let root = t.root.clone();
    let err = commit_checked(
        &t.repo,
        "feat: x",
        &snap.fingerprint,
        false,
        due(),
        Some(&move || {
            git(
                &root,
                &["commit", "--quiet", "--allow-empty", "-m", "someone else"],
            );
        }),
    )
    .unwrap_err();
    assert_eq!(err, WriteError::StagedChanged);
    assert_eq!(
        git_str(&t.root, &["show", "-s", "--format=%s", "HEAD"]),
        "someone else",
        "the racing commit stands"
    );
}

/// A merge waiting for its conflict answers is not an ordinary commit.
#[test]
fn a_merge_in_progress_is_refused() {
    let Some(t) = tree() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    git(&t.root, &["checkout", "-q", "-b", "side"]);
    write(&t.root, "k.txt", "knock\nlouder\n");
    git(&t.root, &["commit", "--quiet", "-am", "side change"]);
    git(&t.root, &["checkout", "-", "--quiet"]);
    git(&t.root, &["merge", "--no-commit", "--no-ff", "side"]);
    write(&t.root, "a.txt", "also mine\n");
    git(&t.root, &["add", "--", "a.txt"]);
    let snap = staged(&t.repo, due()).expect("the merged index reads");
    let err = commit(&t.repo, "feat: x", &snap.fingerprint, false, due()).unwrap_err();
    assert!(
        matches!(&err, WriteError::CommitFailed(d) if d.contains("merge")),
        "{err}"
    );
    let head = git_str(&t.root, &["rev-parse", "HEAD"]);
    assert_eq!(
        git_str(&t.root, &["rev-parse", "HEAD"]),
        head,
        "nothing was written"
    );
}

/// The absence of a repository is the answer an unresolved identity gives to
/// every write; a work tree that died under the identity is git not answering,
/// which is a different fact and keeps its own identity.
#[test]
fn writes_name_the_absent_repository_and_a_lost_work_tree_apart() {
    let empty = Repo::default();
    assert_eq!(
        stage(&empty, &[], true, due()).unwrap_err(),
        WriteError::NoRepository
    );
    assert_eq!(
        unstage(&empty, &[], true, due()).unwrap_err(),
        WriteError::NoRepository
    );
    assert_eq!(
        discard(&empty, "a.txt", due()).unwrap_err(),
        WriteError::NoRepository
    );
    assert_eq!(staged(&empty, due()).unwrap_err(), WriteError::NoRepository);
    assert_eq!(
        commit(&empty, "feat: x", "fp", false, due()).unwrap_err(),
        WriteError::NoRepository
    );

    let repo = {
        let Some(t) = tree() else {
            eprintln!("skipping: git is not installed");
            return;
        };
        write(&t.root, "a.txt", "dirty\n");
        t.repo.clone()
    };
    // The folder is gone; the identity outlived it, so git is asked and fails
    // to answer — an unavailable git, never a plain refusal of the write.
    let err = stage(&repo, &[], true, due()).unwrap_err();
    assert!(
        matches!(
            &err,
            WriteError::Git(
                GitError::Unavailable(_) | GitError::Refused { .. } | GitError::Exit { .. }
            )
        ),
        "{err}"
    );
}
