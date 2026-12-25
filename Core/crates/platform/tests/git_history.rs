//! The commit-graph page (Go `gitstatus.History`): the newest commits of every
//! branch, newest first, and whether the history goes on past them.

use std::path::Path;

use reasonix_platform::git::Repo;
use reasonix_platform::git::git_available;
use reasonix_platform::git::history::{
    HistoryPage, MAX_HISTORY, bounded_limit, history, parse_log,
};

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

/// One commit holding one file, authored at `date` so the graph's order is a
/// fixture's fact rather than the machine clock's.
fn record(dir: &Path, name: &str, date: &str) {
    std::fs::write(dir.join(name), format!("{name}\n")).expect("write fixture");
    git(dir, &["add", "--", name]);
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
            "commit",
            "-q",
            "--no-verify",
            "-m",
            name,
        ])
        .output()
        .expect("git commit");
    assert!(
        out.status.success(),
        "git commit: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init(dir: &Path) {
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

fn page(raw: &str) -> Vec<u8> {
    format!("{raw}\n").into_bytes()
}

#[test]
fn parse_log_decodes_one_nul_separated_record_per_commit() {
    let raw = page(
        "1111111111111111111111111111111111111111\u{0}aaa2222 bbb3333\u{0}Ann Example\u{0}1700000000\u{0}HEAD -> main, tag: v1\u{0}first subject",
    );
    let got = parse_log(&raw, 100);
    assert_eq!(got.commits.len(), 1, "one record is one commit");
    let commit = &got.commits[0];
    assert_eq!(commit.id, "1111111111111111111111111111111111111111");
    assert_eq!(commit.parents, ["aaa2222", "bbb3333"]);
    assert_eq!(commit.author, "Ann Example");
    assert_eq!(commit.at, 1_700_000_000);
    assert_eq!(commit.refs, ["HEAD -> main", "tag: v1"]);
    assert_eq!(commit.subject, "first subject");
    assert!(!got.truncated);
}

#[test]
fn parse_log_keeps_a_parentless_and_unrefd_record() {
    let raw = page(
        "2222222222222222222222222222222222222222\u{0}\u{0}Bob\u{0}1700000001\u{0}\u{0}root commit",
    );
    let got = parse_log(&raw, 100);
    assert_eq!(got.commits.len(), 1);
    assert!(got.commits[0].parents.is_empty());
    assert!(got.commits[0].refs.is_empty());
}

#[test]
fn parse_log_bounds_author_text_and_drops_controls() {
    let long = "x".repeat(200);
    let raw = page(&format!(
        "3333333333333333333333333333333333333333\u{0}\u{0}{long}\u{0}1700000002\u{0}\u{0}keep\u{1b}ansi"
    ));
    let got = parse_log(&raw, 100);
    let subject = &got.commits[0].subject;
    assert_eq!(subject, "keepansi", "a control byte renders nothing");
    assert_eq!(got.commits[0].author.chars().count(), 160);
    assert!(got.commits[0].author.ends_with('…'));
}

#[test]
fn parse_log_truncates_only_past_the_requested_page() {
    let mut raw = String::new();
    for n in 0..3 {
        raw.push_str(&format!(
            "{n:0>40}\u{0}\u{0}Ann\u{0}170000000{n}\u{0}\u{0}subject {n}\n"
        ));
    }
    let whole = parse_log(raw.as_bytes(), 3);
    assert_eq!(whole.commits.len(), 3);
    assert!(!whole.truncated, "an exact page is not a cut one");
    let cut = parse_log(raw.as_bytes(), 2);
    assert_eq!(cut.commits.len(), 2);
    assert!(cut.truncated);
}

#[test]
fn bounded_limit_keeps_a_page_within_the_substrate_bound() {
    assert_eq!(bounded_limit(0), 1);
    assert_eq!(bounded_limit(25), 25);
    assert_eq!(bounded_limit(MAX_HISTORY + 500), MAX_HISTORY);
}

#[test]
fn history_of_no_repository_is_absence_rather_than_failure() {
    let (page, ok) = history(&Repo::default(), 20, None).expect("nothing was asked of git");
    assert!(!ok, "an unresolved identity names no repository");
    assert_eq!(page, HistoryPage::default());
}

#[test]
fn history_of_an_unborn_repository_is_a_quiet_page() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmphistory")
        .tempdir()
        .expect("create test temp dir");
    init(scratch.path());
    let repo = Repo::open(scratch.path(), None).expect("the fixture is a repository");
    let (page, ok) = history(&repo, 20, None).expect("an empty history answers");
    assert!(ok);
    assert!(page.commits.is_empty());
    assert!(!page.truncated);
}

#[test]
fn history_lists_newest_first_across_every_branch_and_pages() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmphistory")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    init(dir);
    record(dir, "one", "2024-01-01T00:00:00+00:00");
    git(dir, &["branch", "topic", "HEAD"]);
    git(dir, &["checkout", "-q", "topic"]);
    record(dir, "two", "2024-03-01T00:00:00+00:00");
    git(dir, &["checkout", "-q", "main"]);
    record(dir, "three", "2024-02-01T00:00:00+00:00");

    let repo = Repo::open(dir, None).expect("the fixture is a repository");
    let (page, ok) = history(&repo, 20, None).expect("the graph is readable");
    assert!(ok);
    assert_eq!(page.commits.len(), 3, "every branch is listed");
    assert_eq!(
        page.commits
            .iter()
            .map(|c| c.subject.clone())
            .collect::<Vec<_>>(),
        ["two", "three", "one"],
        "newest first, across refs"
    );
    assert_eq!(page.commits[0].id, head_at(dir, "topic"));
    assert!(
        page.commits[0].refs.iter().any(|r| r == "topic"),
        "git's decoration names where the branch points"
    );
    assert!(!page.commits[0].parents.is_empty());

    let (first, _) = history(&repo, 1, None).expect("a one-commit page is a page");
    assert_eq!(first.commits.len(), 1);
    assert!(first.truncated, "the history goes on past it");
    assert_eq!(first.commits[0].subject, "two");
}

fn head_at(dir: &Path, reference: &str) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", reference])
        .output()
        .expect("git rev-parse");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn history_of_a_full_page_leaves_the_bound_unmoved() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmphistory")
        .tempdir()
        .expect("create test temp dir");
    let dir = scratch.path();
    init(dir);
    record(dir, "one", "2024-01-01T00:00:00+00:00");
    let repo = Repo::open(dir, None).expect("the fixture is a repository");
    let (page, ok) = history(&repo, MAX_HISTORY + 500, None).expect("an oversized limit answers");
    assert!(ok);
    assert_eq!(page.commits.len(), 1);
    assert!(!page.truncated);
    assert_eq!(page.commits[0].id, head(dir));
}
