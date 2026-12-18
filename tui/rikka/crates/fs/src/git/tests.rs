//! 需要真 `git` 的落地测试：临时仓库里跑 checkout、worktree 与分支派生

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::branch::{BranchRef, BranchTarget, WorktreeChoice, resolve};
use super::catalog::catalog;
use super::error::GitError;
use super::proc::run;
use super::repo::branch;
use super::worktree::{WorktreeError, create_branch_worktree};

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn git(dir: &Path, args: &[&str]) {
    run(dir, args, Duration::from_secs(10))
        .unwrap_or_else(|error| panic!("git {args:?} failed in {}: {error:?}", dir.display()));
}

/// 临时仓库：一次提交 + 一个 feat/x 分支；git 不可用时跳过
fn repo_fixture() -> Option<(tempfile::TempDir, PathBuf, PathBuf)> {
    if !git_available() {
        return None;
    }
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    let worktrees = root.path().join("worktrees");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "probe@example.com"]);
    git(&repo, &["config", "user.name", "probe"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git(&repo, &["branch", "feat/x"]);
    Some((root, repo, worktrees))
}

#[test]
fn catalog_reports_local_branches_and_worktrees() {
    let Some((_root, repo, _worktrees)) = repo_fixture() else {
        return;
    };
    let timeout = Duration::from_secs(10);
    let catalog = catalog(&repo, timeout).unwrap();
    let current = catalog.current.clone().expect("当前分支");
    assert!(catalog.local.contains(&current));
    assert!(catalog.local.iter().any(|name| name == "feat/x"));
    assert_eq!(catalog.worktrees.len(), 1);
    assert!(catalog.worktrees[0].main);
    assert_eq!(
        catalog.worktrees[0].branch.as_deref(),
        Some(current.as_str())
    );
    assert!(catalog.remote.is_empty());
}

#[test]
fn resolve_checks_out_branches_and_creates_derived_worktrees() {
    let Some((_root, repo, worktrees)) = repo_fixture() else {
        return;
    };
    let timeout = Duration::from_secs(10);
    git(&repo, &["branch", "feat/y"]);
    let switched = resolve(
        &repo,
        &BranchTarget {
            branch: BranchRef::Local("feat/y".to_owned()),
            target: WorktreeChoice::Current,
        },
        &worktrees,
        timeout,
    )
    .unwrap();
    assert_eq!(switched.branch, "feat/y");
    assert!(!switched.worktree);
    assert_eq!(branch(&repo).as_deref(), Some("feat/y"));

    let created = resolve(
        &repo,
        &BranchTarget {
            branch: BranchRef::Local("feat/x".to_owned()),
            target: WorktreeChoice::New,
        },
        &worktrees,
        timeout,
    )
    .unwrap();
    assert_eq!(created.branch, "feat/x");
    assert!(created.worktree);
    assert!(created.cwd.starts_with(&worktrees));
    assert_eq!(branch(&created.cwd).as_deref(), Some("feat/x"));

    // 同一个分支已被 worktree 检出：新建改为派生
    let derived = resolve(
        &repo,
        &BranchTarget {
            branch: BranchRef::Local("feat/x".to_owned()),
            target: WorktreeChoice::New,
        },
        &worktrees,
        timeout,
    )
    .unwrap();
    assert_eq!(derived.branch, "feat/x-wt-1");
    assert_ne!(derived.cwd, created.cwd);
    assert_eq!(branch(&derived.cwd).as_deref(), Some("feat/x-wt-1"));

    let reused = resolve(
        &repo,
        &BranchTarget {
            branch: BranchRef::Local("feat/x".to_owned()),
            target: WorktreeChoice::Existing(created.cwd.clone()),
        },
        &worktrees,
        timeout,
    )
    .unwrap();
    assert_eq!(reused.cwd, created.cwd);
    assert_eq!(reused.branch, "feat/x");
    assert!(reused.worktree);
}

#[test]
fn a_remote_branch_creates_a_local_tracking_branch_and_worktree() {
    let Some((root, repo, worktrees)) = repo_fixture() else {
        return;
    };
    let timeout = Duration::from_secs(10);
    let bare = root.path().join("origin.git");
    let bare_arg = crate::path::display_slash(&bare);
    git(root.path(), &["init", "-q", "--bare", &bare_arg]);
    git(&repo, &["remote", "add", "origin", &bare_arg]);
    git(&repo, &["branch", "feat/remote"]);
    git(
        &repo,
        &["push", "-q", "origin", "feat/remote:refs/heads/feat/remote"],
    );
    git(&repo, &["fetch", "-q", "origin"]);
    git(&repo, &["branch", "-D", "feat/remote"]);

    let catalog = catalog(&repo, timeout).unwrap();
    assert!(
        catalog
            .remote
            .iter()
            .any(|entry| { entry.remote == "origin" && entry.name == "feat/remote" })
    );
    let main = catalog.current.clone().expect("主分支");

    let switched = resolve(
        &repo,
        &BranchTarget {
            branch: BranchRef::Remote {
                remote: "origin".to_owned(),
                name: "feat/remote".to_owned(),
            },
            target: WorktreeChoice::Current,
        },
        &worktrees,
        timeout,
    )
    .unwrap();
    assert_eq!(switched.branch, "feat/remote");
    assert_eq!(branch(&repo).as_deref(), Some("feat/remote"));

    // 删掉本地分支回主分支，再从远程建 worktree
    git(&repo, &["checkout", "-q", &main]);
    git(&repo, &["branch", "-D", "feat/remote"]);
    let created = resolve(
        &repo,
        &BranchTarget {
            branch: BranchRef::Remote {
                remote: "origin".to_owned(),
                name: "feat/remote".to_owned(),
            },
            target: WorktreeChoice::New,
        },
        &worktrees,
        timeout,
    )
    .unwrap();
    assert_eq!(created.branch, "feat/remote");
    assert!(created.cwd.starts_with(&worktrees));
    assert_eq!(branch(&created.cwd).as_deref(), Some("feat/remote"));
}

#[test]
fn a_new_branch_worktree_starts_from_head_or_a_base() {
    let Some((_root, repo, worktrees)) = repo_fixture() else {
        return;
    };
    let timeout = Duration::from_secs(10);

    let created = create_branch_worktree(&repo, &worktrees, "agent/one", None, timeout).unwrap();
    assert_eq!(created.branch, "agent/one");
    assert!(created.worktree);
    assert!(created.cwd.starts_with(&worktrees));
    assert_eq!(branch(&created.cwd).as_deref(), Some("agent/one"));

    let from_base =
        create_branch_worktree(&repo, &worktrees, "agent/two", Some("feat/x"), timeout).unwrap();
    assert_eq!(from_base.branch, "agent/two");
    assert_eq!(branch(&from_base.cwd).as_deref(), Some("agent/two"));
    let created_head = run(&from_base.cwd, &["rev-parse", "HEAD"], timeout).unwrap();
    let base_head = run(&repo, &["rev-parse", "feat/x"], timeout).unwrap();
    assert_eq!(created_head, base_head, "新分支要落在起点提交上");
}

#[test]
fn a_new_branch_worktree_rejects_existing_branches_and_missing_bases() {
    let Some((_root, repo, worktrees)) = repo_fixture() else {
        return;
    };
    let timeout = Duration::from_secs(10);

    assert!(matches!(
        create_branch_worktree(&repo, &worktrees, "feat/x", None, timeout),
        Err(WorktreeError::BranchExists(name)) if name == "feat/x"
    ));
    assert!(matches!(
        create_branch_worktree(&repo, &worktrees, "agent/three", Some("missing"), timeout),
        Err(WorktreeError::BaseMissing(name)) if name == "missing"
    ));
    assert!(matches!(
        create_branch_worktree(&repo, &worktrees, "agent/four", Some("origin/nope"), timeout),
        Err(WorktreeError::BaseMissing(name)) if name == "origin/nope"
    ));
}

#[test]
fn a_new_branch_worktree_rejects_non_repositories() {
    let dir = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    match create_branch_worktree(
        dir.path(),
        root.path(),
        "agent/one",
        None,
        Duration::from_secs(3),
    ) {
        Err(WorktreeError::Failed(GitError::NotRepo | GitError::Unavailable)) => {}
        other => panic!("expected NotRepo or Unavailable, got {other:?}"),
    }
}

/// 树根经软链指向仓库时，条目仍要能从树根裁下来：按 git 的物理顶层拼绝对路径
/// 会让两侧词法不同源，UI 逐段裁剪整批落空，改动标记与「只看改动」一起变空
#[cfg(unix)]
#[test]
fn status_entries_follow_the_root_through_a_symlink() {
    use super::status::status;
    let Some((root, repo, _worktrees)) = repo_fixture() else {
        return;
    };
    std::fs::write(repo.join("dirty.txt"), b"dirty\n").unwrap();
    std::fs::create_dir(repo.join("sub")).unwrap();
    std::fs::write(repo.join("sub").join("new.txt"), b"new\n").unwrap();
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&repo, &link).unwrap();
    let snapshot = status(&link, Duration::from_secs(10), 200).expect("仓库状态");
    assert!(!snapshot.entries.is_empty());
    for entry in &snapshot.entries {
        assert!(
            crate::relative_to(&link, &entry.path).is_some(),
            "条目 {} 裁不出 {}",
            entry.path.display(),
            link.display()
        );
    }
}
