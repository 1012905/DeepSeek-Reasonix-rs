//! The rollback's public boundary: when git answers non-zero, the refusal a
//! caller renders carries git's own reason, bounded by the crate's cap. Go
//! `runGit` appended `stderrSuffix` to every wrapped failure; a caller that
//! reads only an exit code invents a cause instead of citing one.

use std::path::{Path, PathBuf};
use std::process::Command;

use reasonix_platform::git::Repo;
use reasonix_platform::worktree::{WorktreeError, create, discard_unpublished};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Reasonix Test",
            "-c",
            "user.email=reasonix@example.invalid",
        ])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn one_registered_worktree(common_dir: &str) -> PathBuf {
    let root = Path::new(common_dir).join("worktrees");
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&root).expect("read the worktree admin dirs") {
        found.push(entry.expect("admin entry").path());
    }
    assert_eq!(
        found.len(),
        1,
        "fixture needs exactly one registered worktree"
    );
    found.into_iter().next().expect("one admin entry")
}

#[test]
fn a_refused_rollback_renders_git_reason_through_the_public_api() {
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmprollback")
        .tempdir()
        .expect("create test temp dir");
    let repo_dir = scratch.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    git(&repo_dir, &["init", "--quiet"]);
    std::fs::write(repo_dir.join("README.md"), "base\n").expect("write README");
    git(&repo_dir, &["add", "README.md"]);
    git(&repo_dir, &["commit", "--quiet", "-m", "initial"]);
    let repo = Repo::open(&repo_dir, None).expect("open the fixture repo");
    let managed = scratch.path().join("managed");
    std::fs::create_dir_all(&managed).expect("create managed dir");
    let managed_text = managed.to_string_lossy().into_owned();
    let result = create(&repo, &managed_text, None).expect("create a delivery worktree");

    // A half-written registration: every `worktree` subcommand dies reading it,
    // so the rollback refuses before it could remove anything.
    let admin = one_registered_worktree(&repo.common_dir);
    let token = admin
        .file_name()
        .expect("admin dir name")
        .to_string_lossy()
        .into_owned();
    std::fs::write(admin.join("commondir"), "").expect("empty the commondir");

    let err = discard_unpublished(&repo, &managed_text, &result, None)
        .expect_err("a worktree listing that died must be refused");
    let WorktreeError::GitCommand {
        context,
        detail,
        stderr,
    } = &err
    else {
        panic!("rollback refused with {err:?}, want a GitCommand");
    };
    assert_eq!(*context, "list the registered worktrees");
    assert!(
        detail.starts_with("git exited with status "),
        "the exit identity the caller branches on was replaced: {detail:?}"
    );
    assert!(
        stderr.contains(&token),
        "git's own reason never reached the field: {stderr:?}"
    );
    assert!(
        stderr.chars().count() <= 503,
        "the field crossed the boundary unbounded: {} chars",
        stderr.chars().count()
    );
    // The rendered sentence is what serve interpolates into a cause, and what a
    // person reads: the reason has to survive to it, not just to the struct.
    let rendered = err.to_string();
    assert!(
        rendered.contains(detail.as_str()) && rendered.contains(&token),
        "the rendered refusal carries only the symptom: {rendered}"
    );
}
