//! Checking out another local branch (Go `gitstatus.SwitchBranch`): the refusals
//! are decided structurally, from facts the tree states outright, before git is
//! asked to move anything.

use std::path::Path;

use reasonix_platform::git::Repo;
use reasonix_platform::git::branches::{SwitchError, switch_branch, valid_branch_name};
use reasonix_platform::git::git_available;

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

fn record(dir: &Path, name: &str) {
    std::fs::write(dir.join(name), format!("{name}\n")).expect("write fixture");
    git(dir, &["add", "--", name]);
    git(
        dir,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--no-verify",
            "-m",
            name,
        ],
    );
}

/// A repository with one commit on `main` and a `topic` branch that holds
/// `extra.txt`, which `main` does not.
fn fixture(dir: &Path) {
    git(
        dir,
        &[
            "init",
            "--quiet",
            "--initial-branch=main",
            "--",
            &dir.to_string_lossy(),
        ],
    );
    git(dir, &["config", "core.autocrlf", "false"]);
    record(dir, "base.txt");
    git(dir, &["branch", "topic"]);
    git(dir, &["checkout", "-q", "topic"]);
    record(dir, "extra.txt");
    git(dir, &["checkout", "-q", "main"]);
}

/// The branch HEAD names, read from the ref itself: an unborn branch has no commit
/// to abbreviate, and `rev-parse --abbrev-ref` calls that "HEAD".
fn branch_of(dir: &Path) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["symbolic-ref", "--short", "HEAD"])
        .output()
        .expect("git symbolic-ref");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn only_a_name_git_could_hold_is_sent() {
    for good in ["main", "feature/x", "v1.0", "release-2", "  padded  "] {
        assert!(valid_branch_name(good), "{good} is a branch name");
    }
    for bad in ["", "   ", "-c", "--", "two words", "mid\ndl", "nul\0name"] {
        assert!(!valid_branch_name(bad), "{bad:?} is not a branch name");
    }
}

#[test]
fn a_folder_that_is_no_repository_has_no_branch_to_move() {
    let err = switch_branch(&Repo::default(), "main", None).unwrap_err();
    assert_eq!(err, SwitchError::NotRepository);
}

#[test]
fn an_unusable_name_is_refused_before_anything_is_listed() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmpswitch")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    git(
        dir,
        &[
            "init",
            "--quiet",
            "--initial-branch=main",
            "--",
            &dir.to_string_lossy(),
        ],
    );
    let repo = Repo::open(dir, None).expect("the fixture is a repository");
    assert_eq!(
        switch_branch(&repo, "-c core.fsmonitor=x", None).unwrap_err(),
        SwitchError::InvalidName {
            name: "-c core.fsmonitor=x".to_owned()
        }
    );
    assert_eq!(branch_of(dir), "main", "nothing moved");
}

#[test]
fn a_name_that_is_not_a_local_branch_is_refused() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmpswitch")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    fixture(dir);
    let repo = Repo::open(dir, None).expect("the fixture is a repository");
    assert_eq!(
        switch_branch(&repo, "nope", None).unwrap_err(),
        SwitchError::Unknown("nope".to_owned())
    );
    assert_eq!(branch_of(dir), "main");
}

#[test]
fn a_tree_with_work_in_it_is_not_switched() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmpswitch")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    fixture(dir);
    std::fs::write(dir.join("base.txt"), "edited\n").expect("write fixture");
    let repo = Repo::open(dir, None).expect("the fixture is a repository");
    let err = switch_branch(&repo, "topic", None).unwrap_err();
    let SwitchError::LocalChanges(detail) = err else {
        panic!("a modified tracked file is work the switch would overwrite, got {err:?}");
    };
    assert!(detail.contains("base.txt"), "{detail}");
    assert_eq!(branch_of(dir), "main", "the refusal moved nothing");

    // A staged addition is the same fact: work the target would carry over.
    std::fs::write(dir.join("staged.txt"), "new\n").expect("write fixture");
    git(
        dir,
        &[
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "--",
            "base.txt",
        ],
    );
    git(dir, &["add", "--", "staged.txt"]);
    let err = switch_branch(&repo, "topic", None).unwrap_err();
    assert!(
        matches!(err, SwitchError::LocalChanges(_)),
        "a staged change is refused too, got {err:?}"
    );
}

#[test]
fn an_untracked_file_the_target_holds_blocks_the_switch() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmpswitch")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    fixture(dir);
    // `main` does not hold extra.txt, so writing it leaves an untracked file the
    // target branch would overwrite.
    std::fs::write(dir.join("extra.txt"), "local\n").expect("write fixture");
    let repo = Repo::open(dir, None).expect("the fixture is a repository");
    let err = switch_branch(&repo, "topic", None).unwrap_err();
    let SwitchError::LocalChanges(detail) = err else {
        panic!("an untracked collision is refused by name, got {err:?}");
    };
    assert!(detail.contains("extra.txt"), "{detail}");
    assert_eq!(branch_of(dir), "main");
    assert_eq!(
        std::fs::read_to_string(dir.join("extra.txt")).expect("read fixture"),
        "local\n",
        "the refusal kept the local file"
    );
}

#[test]
fn an_unrelated_local_file_still_rides_along() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmpswitch")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    fixture(dir);
    std::fs::write(dir.join("notes.txt"), "mine\n").expect("write fixture");
    let repo = Repo::open(dir, None).expect("the fixture is a repository");
    switch_branch(&repo, "topic", None).expect("nothing on the target collides");
    assert_eq!(branch_of(dir), "topic");
    assert!(dir.join("notes.txt").exists(), "unrelated work survives");
}

#[test]
fn a_clean_switch_moves_head_and_the_current_branch_is_a_no_op() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmpswitch")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    fixture(dir);
    let repo = Repo::open(dir, None).expect("the fixture is a repository");
    switch_branch(&repo, "  topic  ", None).expect("the name is trimmed, as Go trims it");
    assert_eq!(branch_of(dir), "topic");
    assert!(dir.join("extra.txt").exists());
    let at = branch_of(dir);
    switch_branch(&repo, "topic", None).expect("switching to the branch HEAD names succeeds");
    assert_eq!(branch_of(dir), at);
}

#[test]
fn a_branch_another_worktree_holds_is_refused() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmpswitch")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    fixture(dir);
    let other = scratch.path().join("linked");
    git(
        dir,
        &[
            "worktree",
            "add",
            "--quiet",
            "-f",
            &other.to_string_lossy(),
            "topic",
        ],
    );
    let repo = Repo::open(dir, None).expect("the fixture is a repository");
    let err = switch_branch(&repo, "topic", None).unwrap_err();
    let SwitchError::Busy { worktree, name } = err else {
        panic!("a held branch is refused as held, got {err:?}");
    };
    assert_eq!(name, "topic");
    assert!(
        worktree.to_lowercase().contains("linked"),
        "{worktree} names the holder"
    );
    assert_eq!(branch_of(dir), "main");
    git(
        dir,
        &["worktree", "remove", "--force", &other.to_string_lossy()],
    );
}
