//! The push surface (Go `internal/platform/gitpush`): where a branch would go,
//! read without touching the network, and the refusals that keep a push to
//! exactly what a person confirmed. No case here reaches a remote.

use std::path::Path;

use reasonix_platform::git::Repo;
use reasonix_platform::git::git_available;
use reasonix_platform::git::gitpush::{Plan, PushError, classify, preview, push, ref_status};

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

/// A repository with one commit on `main`, no remote configured.
fn repo_at(dir: &Path) -> Repo {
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
    std::fs::write(dir.join("a.txt"), "a\n").expect("write fixture");
    git(dir, &["add", "--", "a.txt"]);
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
            "first",
        ],
    );
    Repo::open(dir, None).expect("the fixture is a repository")
}

#[test]
fn classify_accepts_only_the_transports_a_push_may_use() {
    let https = classify("https://github.com/o/r.git").expect("https is allowed");
    assert_eq!(
        (https.scheme.as_str(), https.host.as_str()),
        ("https", "github.com")
    );
    let scp = classify("git@github.com:o/r.git").expect("the scp spelling is ssh");
    assert_eq!(
        (scp.scheme.as_str(), scp.host.as_str()),
        ("ssh", "github.com")
    );
    let ssh = classify("ssh://git@github.com:22/o/r").expect("ssh is allowed");
    assert_eq!(
        (ssh.scheme.as_str(), ssh.host.as_str()),
        ("ssh", "github.com")
    );
    let git_ = classify("git://github.com/o/r").expect("git is allowed");
    assert_eq!(
        (git_.scheme.as_str(), git_.host.as_str()),
        ("git", "github.com")
    );
}

#[test]
fn classify_refuses_a_local_path_or_a_helper_transport() {
    for refused in [
        "/srv/git/repo",
        "C:/repos/x",
        "file:///srv/repo",
        "ext::sh -c whoami",
        "fd::3",
        "-https://example.com/x",
        "",
        "ftp://example.com/x",
        "https://",
    ] {
        assert_eq!(
            classify(refused).unwrap_err(),
            PushError::ProtocolNotAllowed,
            "{refused:?} is not a destination a push may use"
        );
    }
}

#[test]
fn classify_drops_a_password_from_what_it_shows() {
    let got = classify("https://user:sekret@github.com/o/r").expect("https is allowed");
    assert_eq!(got.display, "https://user@github.com/o/r");
    assert!(!got.display.contains("sekret"));
}

#[test]
fn ref_status_reads_the_one_character_flag_of_the_ref() {
    let line = |flag: char| format!("{flag}\trefs/heads/push:refs/heads/main\t000..111\n");
    assert_eq!(ref_status(line('*').as_bytes(), "refs/heads/main"), b'*');
    assert_eq!(ref_status(line(' ').as_bytes(), "refs/heads/main"), b' ');
    assert_eq!(ref_status(line('=').as_bytes(), "refs/heads/main"), b'=');
    assert_eq!(ref_status(line('!').as_bytes(), "refs/heads/main"), b'!');
    assert_eq!(
        ref_status(line('*').as_bytes(), "refs/heads/other"),
        0,
        "no line for that ref"
    );
    assert_eq!(ref_status(b"", "refs/heads/main"), 0);
}

#[test]
fn preview_names_the_plan_a_person_confirms() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmppush")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    let repo = repo_at(dir);
    git(
        dir,
        &["remote", "add", "origin", "https://example.invalid/o/r"],
    );
    git(dir, &["config", "branch.main.remote", "origin"]);
    git(dir, &["config", "branch.main.merge", "refs/heads/main"]);

    let plan = preview(&repo, None).expect("the recorded state answers");
    assert_eq!(plan.remote, "origin");
    assert_eq!(plan.branch, "main");
    assert_eq!(plan.upstream_branch, "main");
    assert_eq!(plan.scheme, "https");
    assert_eq!(plan.host, "example.invalid");
    assert_eq!(plan.url, "https://example.invalid/o/r");
    assert_eq!(plan.head, head(dir));
    assert_eq!(plan.ahead, 1, "the remote has nothing of this branch");
    assert_eq!(plan.behind, 0);
    assert!(plan.same_as(&plan));
}

#[test]
fn preview_says_there_is_nothing_to_name_when_there_is_no_upstream() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmppush")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    let repo = repo_at(dir);
    assert_eq!(
        preview(&repo, None).unwrap_err(),
        PushError::NoUpstream,
        "a branch with no recorded upstream is not pushable"
    );

    git(dir, &["remote", "add", "origin", "/srv/git/o/r"]);
    git(dir, &["config", "branch.main.remote", "origin"]);
    git(dir, &["config", "branch.main.merge", "refs/heads/main"]);
    assert_eq!(
        preview(&repo, None).unwrap_err(),
        PushError::ProtocolNotAllowed,
        "a local path is not a transport a push may use"
    );
}

#[test]
fn preview_refuses_a_detached_head_and_a_folder_that_is_no_repository() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmppush")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    let repo = repo_at(dir);
    git(dir, &["checkout", "-q", "--detach"]);
    assert_eq!(preview(&repo, None).unwrap_err(), PushError::DetachedHead);
    assert_eq!(
        preview(&Repo::default(), None).unwrap_err(),
        PushError::NotRepository
    );
}

#[test]
fn push_refuses_a_plan_that_is_not_the_live_one() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmppush")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    let repo = repo_at(dir);
    git(
        dir,
        &["remote", "add", "origin", "https://example.invalid/o/r"],
    );
    git(dir, &["config", "branch.main.remote", "origin"]);
    git(dir, &["config", "branch.main.merge", "refs/heads/main"]);

    assert_eq!(
        push(&repo, &Plan::default(), None).unwrap_err(),
        PushError::PlanChanged,
        "nothing was confirmed as the default plan"
    );
    let live = preview(&repo, None).expect("the fixture states its plan");
    let mut moved = live.clone();
    moved.branch = "elsewhere".to_owned();
    assert_eq!(
        push(&repo, &moved, None).unwrap_err(),
        PushError::PlanChanged
    );
    let mut stale = live.clone();
    stale.head = "0".repeat(40);
    assert_eq!(
        push(&repo, &stale, None).unwrap_err(),
        PushError::PlanChanged
    );
    assert_eq!(
        push(&Repo::default(), &live, None).unwrap_err(),
        PushError::NotRepository
    );
}

#[test]
fn push_refuses_when_the_upstream_already_has_every_commit() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmppush")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    let repo = repo_at(dir);
    git(
        dir,
        &["remote", "add", "origin", "https://example.invalid/o/r"],
    );
    git(dir, &["config", "branch.main.remote", "origin"]);
    git(dir, &["config", "branch.main.merge", "refs/heads/main"]);
    // The remote's branch is where this one stands: there is nothing to send.
    git(dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);

    let plan = preview(&repo, None).expect("the upstream is recorded");
    assert_eq!(plan.ahead, 0);
    assert_eq!(
        push(&repo, &plan, None).unwrap_err(),
        PushError::NothingToPush
    );
}

fn head(dir: &Path) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git rev-parse");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}
