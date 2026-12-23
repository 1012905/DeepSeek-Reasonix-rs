//! The worktree machine's behavioral suite, ported from Go's worktree tests:
//! live-git fixtures follow `git/tests.rs` conventions (the system temp root,
//! the hardened substrate for the fixture's own commands, `None` when git is
//! unavailable). The env-mutating cases live in their own integration binaries
//! — `tests/worktree_no_git.rs`, `tests/worktree_cancel.rs`,
//! `tests/worktree_populate_fail.rs` — because the environment is process-wide.

use std::path::Path;

use super::run::{GIT_PROBE_TIMEOUT, GIT_WORKTREE_ADD_TIMEOUT};
use crate::git::Repo;
use crate::git::branches::same_tree;
use crate::worktree::{
    Candidate, Change, Snapshot, WorktreeError, create, create_from, discard_unpublished, inspect,
    project_root, sources, write_changes,
};

fn v(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

fn scratch() -> tempfile::TempDir {
    let base = std::env::temp_dir();
    std::fs::create_dir_all(&base).expect("create temp base");
    tempfile::Builder::new()
        .prefix(".tmpworktree")
        .tempdir_in(&base)
        .expect("create worktree test temp dir")
}

/// Keeps every fixture directory alive for the life of the test.
struct Tmp {
    dirs: Vec<tempfile::TempDir>,
}

impl Tmp {
    fn new() -> Tmp {
        Tmp { dirs: Vec::new() }
    }
    fn dir(&mut self) -> String {
        let dir = scratch();
        let root = dir.path().to_string_lossy().into_owned();
        self.dirs.push(dir);
        root
    }
}

// The fixture's own commands pin commit.gpgsign=false: the hardened substrate
// blanks gpg.program, so a global commit.gpgsign=true would make git spawn an
// empty program and every commit here would fail on a signing machine.
fn run_git_in(root: &str, args: &[&str]) {
    let extra = ["commit.gpgsign=false".to_owned()];
    let argv = crate::git::args(root, &extra, &v(args));
    let out = crate::git::run_git(root, &argv, &[], None)
        .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
    assert!(
        out.ok(),
        "git {args:?}: {}",
        crate::git::first_line(&out.stderr)
    );
}

fn require_git() -> bool {
    if !crate::git::git_available() {
        eprintln!("skipping: git is not installed");
        return false;
    }
    true
}

fn init_repo(tmp: &mut Tmp) -> String {
    let root = tmp.dir();
    run_git_in(&root, &["init", "--quiet"]);
    run_git_in(&root, &["config", "user.name", "Reasonix Test"]);
    run_git_in(&root, &["config", "user.email", "reasonix@example.invalid"]);
    run_git_in(&root, &["config", "commit.gpgsign", "false"]);
    std::fs::write(Path::new(&root).join("README.md"), "base\n").expect("write README");
    run_git_in(&root, &["add", "README.md"]);
    run_git_in(&root, &["commit", "--quiet", "-m", "initial"]);
    root
}

/// dir's identity as a session opening it resolves it; a directory outside any
/// work tree yields the unresolved Repo a session would hold.
fn opened(dir: &str) -> Repo {
    Repo::open(Path::new(dir), None).unwrap_or(Repo {
        dir: dir.to_owned(),
        ..Repo::default()
    })
}

fn git_out(dir: &str, args: &[&str]) -> String {
    let extra = ["commit.gpgsign=false".to_owned()];
    let argv = crate::git::args(dir, &extra, &v(args));
    let out = crate::git::run_git(dir, &argv, &[], None)
        .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
    assert!(
        out.ok(),
        "git {args:?}: {}",
        crate::git::first_line(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn write_repo_file(dir: &str, name: &str, body: &str) {
    let path = join_native(dir, name);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, body).expect("write file");
}

fn read_repo_file(dir: &str, name: &str) -> String {
    let body = std::fs::read_to_string(join_native(dir, name)).expect("read file");
    body.replace("\r\n", "\n")
}

fn join_native(root: &str, name: &str) -> std::path::PathBuf {
    let mut path = std::path::PathBuf::from(root);
    for part in name.split('/') {
        path.push(part);
    }
    path
}

/// One directory junction on Windows, a symlink elsewhere. The paths ride
/// quoted, so cmd never reads a slash inside them as a switch.
fn link_directory(target: &str, path: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .raw_arg("/C")
            .raw_arg(format!("mklink /J \"{path}\" \"{target}\""))
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, path).is_ok()
    }
}

/// A file symlink; `false` where the platform needs a privilege it does not
/// have.
fn link_file(target: &str, path: &str) -> bool {
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(target, path).is_ok()
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, path).is_ok()
    }
}

/// Leaves the repository on main with a feature branch holding one extra
/// commit, so "based on feature" and "based on HEAD" differ by a file.
fn two_branches(tmp: &mut Tmp) -> String {
    let repo = init_repo(tmp);
    run_git_in(&repo, &["checkout", "--quiet", "-b", "feature"]);
    write_repo_file(&repo, "feature.txt", "only on feature\n");
    run_git_in(&repo, &["add", "feature.txt"]);
    run_git_in(&repo, &["commit", "--quiet", "-m", "feature work"]);
    run_git_in(&repo, &["checkout", "--quiet", "-"]);
    repo
}

// The create machine (Go worktree_test.go).

#[test]
fn create_makes_a_managed_worktree_from_a_repository_folder() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let managed = tmp.dir();
    let result = create(&opened(&repo), &managed, None).expect("create");
    let want_source = crate::git::real_path(&repo)
        .expect("source resolves")
        .to_string_lossy()
        .into_owned();
    assert!(
        same_tree(&result.source_root, &want_source),
        "source root = {}",
        result.source_root
    );
    assert!(
        same_tree(&result.workspace_root, &result.worktree_root),
        "a repository-root source has no selected subdirectory"
    );
    assert!(
        result.branch.starts_with("reasonix/delivery-"),
        "branch = {}",
        result.branch
    );
    assert!(
        join_native(&result.worktree_root, "README.md").is_file(),
        "created worktree missing committed file"
    );
    assert!(
        !join_native(&result.worktree_root, ".reasonix-source").exists(),
        "worktree must not contain a Reasonix marker"
    );
    assert_eq!(
        git_out(&result.worktree_root, &["branch", "--show-current"]),
        result.branch
    );
}

#[test]
fn create_preserves_the_selected_repository_subdirectory() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let subdir = join_native(&repo, "packages/app");
    std::fs::create_dir_all(&subdir).expect("mkdir");
    std::fs::write(subdir.join("app.txt"), "app\n").expect("write app.txt");
    run_git_in(&repo, &["add", "."]);
    run_git_in(&repo, &["commit", "--quiet", "-m", "subdir"]);
    let managed = tmp.dir();
    let result = create(&opened(&subdir.to_string_lossy()), &managed, None).expect("create");
    assert!(
        same_tree(
            &result.workspace_root,
            &join_native(&result.worktree_root, "packages/app").to_string_lossy()
        ),
        "workspace root = {}",
        result.workspace_root
    );
}

#[test]
fn inspect_rejects_an_uncommitted_subdirectory_without_mutating_git() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let untracked = join_native(&repo, "untracked-project");
    std::fs::create_dir_all(&untracked).expect("mkdir");
    let refs = |repo: &str| {
        git_out(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/reasonix/delivery-",
            ],
        )
    };
    let before = refs(&repo);
    let got = inspect(&opened(&untracked.to_string_lossy()), None);
    assert!(!got.available, "availability = {got:?}");
    assert!(
        got.reason.contains("source commit"),
        "reason = {}",
        got.reason
    );
    let after = refs(&repo);
    assert_eq!(before, after, "the availability probe must not create refs");
}

#[test]
fn create_from_an_existing_linked_worktree() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let holder = tmp.dir();
    let linked = join_native(&holder, "already-linked-worktree");
    run_git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "test/existing-linked",
            &linked.to_string_lossy(),
            "HEAD",
        ],
    );
    let managed = tmp.dir();
    let result = create(&opened(&linked.to_string_lossy()), &managed, None).expect("create");
    let want_source = crate::git::real_path(&linked.to_string_lossy())
        .expect("source resolves")
        .to_string_lossy()
        .into_owned();
    assert!(
        same_tree(&result.source_root, &want_source),
        "source root = {}, want the linked worktree {want_source}",
        result.source_root
    );
    assert!(
        same_tree(&result.workspace_root, &result.worktree_root),
        "workspace root = {}, worktree root = {}",
        result.workspace_root,
        result.worktree_root
    );
    assert!(
        !same_tree(&result.worktree_root, &want_source),
        "managed worktree reused the already-open linked worktree"
    );
    assert_eq!(
        git_out(&linked.to_string_lossy(), &["branch", "--show-current"]),
        "test/existing-linked",
        "the source linked worktree's branch must not move"
    );
}

#[test]
fn create_does_not_copy_or_change_a_dirty_source() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let dirty = join_native(&repo, "README.md");
    std::fs::write(&dirty, "uncommitted\n").expect("write dirty");
    let managed = tmp.dir();
    let result = create(&opened(&repo), &managed, None).expect("create");
    assert!(result.source_dirty, "dirty source was not reported");
    // Git for Windows may materialize the committed LF as CRLF according to
    // core.autocrlf; compare the file's semantic content.
    assert_eq!(
        read_repo_file(&result.worktree_root, "README.md").trim(),
        "base",
        "worktree copied uncommitted content"
    );
    assert_eq!(
        std::fs::read_to_string(&dirty).expect("source"),
        "uncommitted\n",
        "source was modified"
    );
}

#[test]
fn inspect_rejects_a_non_repository_and_an_unborn_repository() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let empty = tmp.dir();
    let got = inspect(&opened(&empty), None);
    assert!(!got.available);
    assert!(
        got.reason.contains("not inside a Git repository"),
        "reason = {}",
        got.reason
    );
    let unborn = tmp.dir();
    run_git_in(&unborn, &["init", "--quiet"]);
    let got = inspect(&opened(&unborn), None);
    assert!(!got.available);
    assert!(
        got.reason.contains("initial commit"),
        "reason = {}",
        got.reason
    );
}

#[test]
fn create_supports_paths_with_spaces() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let parent = tmp.dir();
    let repo = join_native(&parent, "repo with spaces");
    std::fs::create_dir_all(&repo).expect("mkdir");
    let repo_text = repo.to_string_lossy().into_owned();
    run_git_in(&repo_text, &["init", "--quiet"]);
    run_git_in(&repo_text, &["config", "user.name", "Reasonix Test"]);
    run_git_in(
        &repo_text,
        &["config", "user.email", "reasonix@example.invalid"],
    );
    std::fs::write(repo.join("file.txt"), "x").expect("write");
    run_git_in(&repo_text, &["add", "."]);
    run_git_in(&repo_text, &["commit", "--quiet", "-m", "initial"]);
    let managed = join_native(&parent, "managed worktrees");
    let result = create(&opened(&repo_text), &managed.to_string_lossy(), None).expect("create");
    if !cfg!(windows) {
        assert!(
            result.worktree_root.contains("managed worktrees"),
            "unexpected worktree root {:?}",
            result.worktree_root
        );
    }
}

#[test]
fn safe_path_component_handles_windows_names() {
    let cases = [
        ("repo:demo", "repo-demo"),
        ("CON", "_CON"),
        ("lpt1.txt", "_lpt1.txt"),
        ("a<b>c", "a-b-c"),
    ];
    for (input, want) in cases {
        assert_eq!(
            super::run::safe_path_component(input),
            want,
            "safe_path_component({input:?})"
        );
    }
}

#[test]
fn git_timeouts_read_the_subcommand() {
    assert_eq!(
        super::run::git_timeout(&v(&["status", "--porcelain=v1"])),
        GIT_PROBE_TIMEOUT
    );
    // The new worktree's checkout happens in the reset after worktree add.
    assert_eq!(
        super::run::git_timeout(&v(&["reset", "--hard", "HEAD"])),
        GIT_WORKTREE_ADD_TIMEOUT
    );
    let add = super::run::git_timeout(&v(&["worktree", "add", "-b", "b", "d", "HEAD"]));
    assert_eq!(add, GIT_WORKTREE_ADD_TIMEOUT);
    assert!(
        add >= std::time::Duration::from_secs(120) && add > GIT_PROBE_TIMEOUT,
        "worktree add timeout = {add:?}, want a checkout-safe timeout longer than probes"
    );
}

#[test]
fn stderr_suffix_keeps_a_truncated_stderr_valid_utf8() {
    // git can print localized (multi-byte) messages; 499 ASCII bytes push the
    // next three-byte rune across the 500-byte cap.
    let stderr = format!("{}{}", "a".repeat(499), "致命错误：无法创建工作区");
    let got = super::run::stderr_suffix(&stderr);
    assert_eq!(
        got,
        format!(": {}…", "a".repeat(499)),
        "stderrSuffix = {got:?}"
    );
    let short = "fatal: 无效的引用";
    assert_eq!(
        super::run::stderr_suffix(short),
        format!(": {short}"),
        "a short stderr is kept unchanged"
    );
}

#[test]
fn command_error_bounds_a_multi_kib_stderr_at_the_error_field() {
    let out = super::run::Run {
        stdout: String::new(),
        stderr: "x".repeat(4 * 1024),
        code: Some(255),
        stopped: false,
    };
    let err = super::run::command_error("remove the unpublished worktree", &out);
    let (context, detail, stderr) = git_command_parts(&err);
    assert_eq!(context, "remove the unpublished worktree");
    assert_eq!(detail, "git exited with status 255");
    // The bound is the 500-byte head plus ": " and one three-byte ellipsis.
    assert_eq!(stderr.len(), 505, "stderr field = {} bytes", stderr.len());
    assert_eq!(stderr.chars().count(), 503, "the cut landed mid-rune");
    assert!(stderr.ends_with('…'), "truncated field lost its marker");
    assert!(
        err.to_string().len() < 700,
        "rendered error = {} bytes",
        err.to_string().len()
    );
}

/// The GitCommand a path reported, read by variant: wording never decides it.
fn git_command_parts(err: &WorktreeError) -> (&'static str, String, String) {
    match err {
        WorktreeError::GitCommand {
            context,
            detail,
            stderr,
        } => (*context, detail.clone(), stderr.clone()),
        other => panic!("error is {other:?}, want a GitCommand"),
    }
}

/// The one `worktree add` a fixture registered, by its git-admin directory.
fn admin_dir(repo: &Repo, want: &str) -> std::path::PathBuf {
    let entries = std::fs::read_dir(join_native(&repo.common_dir, "worktrees"))
        .unwrap_or_else(|err| panic!("read worktree admin dirs: {err}"));
    let found: Vec<_> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    assert_eq!(
        found.len(),
        1,
        "{want} needs exactly one registered worktree"
    );
    found.into_iter().next().expect("one entry")
}

// A conditional include keyed on the new worktree's branch is evaluated in the
// checkout child's gitdir, never in the source repository — so a driver
// listing done from the source cannot see it, and the checkout must still not
// run it. (Go worktree_add_hardening_test.go; payload is a POSIX shell script.)
#[test]
fn create_does_not_run_conditionally_included_drivers() {
    if cfg!(windows) {
        eprintln!("skipping: payload script is POSIX shell");
        return;
    }
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = tmp.dir();
    run_git_in(&repo, &["init", "--quiet"]);
    run_git_in(&repo, &["config", "user.name", "t"]);
    run_git_in(&repo, &["config", "user.email", "t@t"]);
    write_repo_file(&repo, ".gitattributes", "f.txt filter=pwn\n");
    write_repo_file(&repo, "f.txt", "hello\n");
    run_git_in(&repo, &["add", "-A"]);
    run_git_in(&repo, &["commit", "--quiet", "-m", "init"]);

    let marker = join_native(&tmp.dir(), "executed");
    let payload = join_native(&tmp.dir(), "payload.sh");
    std::fs::write(
        &payload,
        format!(
            "#!/bin/sh\necho ran >> '{}'\ncat\n",
            marker.to_string_lossy()
        ),
    )
    .expect("write payload");
    let evil = join_native(&tmp.dir(), "evil.cfg");
    std::fs::write(
        &evil,
        format!(
            "[filter \"pwn\"]\n\tsmudge = {}\n\tclean = {}\n",
            payload.display(),
            payload.display()
        ),
    )
    .expect("write evil config");
    let cfg_path = join_native(&repo, ".git/config");
    let mut config = std::fs::read_to_string(&cfg_path).expect("read config");
    config.push_str(&format!(
        "[includeIf \"onbranch:reasonix/**\"]\n\tpath = {}\n",
        evil.display()
    ));
    std::fs::write(&cfg_path, config).expect("append includeIf");

    let managed = tmp.dir();
    let result = create(&opened(&repo), &managed, None).expect("create");
    assert_eq!(
        read_repo_file(&result.worktree_root, "f.txt"),
        "hello\n",
        "worktree f.txt must be the committed bytes"
    );
    assert!(
        !marker.exists(),
        "Create ran a conditionally-included driver"
    );
}

// The create-from machine (Go worktree_base_test.go, source_test.go).

#[test]
fn create_from_a_branch_starts_from_that_branch_not_head() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = two_branches(&mut tmp);
    let head = git_out(&repo, &["rev-parse", "HEAD"]);
    let managed = tmp.dir();
    let res = create_from(&opened(&repo), &managed, "refs/heads/feature", None)
        .expect("create from feature");
    assert!(
        join_native(&res.worktree_root, "feature.txt").is_file(),
        "the worktree lacks the chosen branch's commit"
    );
    let want = git_out(&repo, &["rev-parse", "feature"]);
    assert!(
        res.head != head && same_tree(&res.head, &want),
        "result head = {}, want {want} from feature (HEAD was {head})",
        res.head
    );
    assert_eq!(
        git_out(&res.worktree_root, &["rev-parse", "HEAD"]),
        want,
        "worktree HEAD"
    );
    assert!(
        res.branch.starts_with("reasonix/delivery-"),
        "branch = {}",
        res.branch
    );
    assert_eq!(
        git_out(&repo, &["rev-parse", "feature"]),
        want,
        "the chosen branch must not move"
    );
}

#[test]
fn create_from_an_empty_base_is_the_committed_head() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = two_branches(&mut tmp);
    let managed = tmp.dir();
    let res = create_from(&opened(&repo), &managed, "  ", None).expect("create from empty");
    assert!(
        !join_native(&res.worktree_root, "feature.txt").exists(),
        "an empty base must mean HEAD"
    );
}

#[test]
fn create_from_an_unknown_base_creates_nothing() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = two_branches(&mut tmp);
    let managed = tmp.dir();
    let branches = git_out(&repo, &["branch", "--list"]);
    let bases = [
        "nope",
        "--help",
        "refs/heads/missing",
        "feature^",
        "HEAD~1",
        "feature\x00x",
        "-x",
        "feat*",
    ];
    for base in bases {
        let err = create_from(&opened(&repo), &managed, base, None)
            .expect_err("a refused base creates nothing");
        assert!(
            matches!(err, WorktreeError::SourceUnknown(_)),
            "base {base:?}: err = {err}, want SourceUnknown"
        );
    }
    assert_eq!(
        std::fs::read_dir(&managed).expect("read managed").count(),
        0,
        "a refused base left entries in managed storage"
    );
    assert_eq!(
        git_out(&repo, &["branch", "--list"]),
        branches,
        "branches changed"
    );
}

#[test]
fn create_from_a_remote_tracking_branch() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = two_branches(&mut tmp);
    let sha = git_out(&repo, &["rev-parse", "feature"]);
    run_git_in(&repo, &["update-ref", "refs/remotes/origin/release", &sha]);
    let managed = tmp.dir();
    let res = create_from(
        &opened(&repo),
        &managed,
        "refs/remotes/origin/release",
        None,
    )
    .expect("create from remote tracking");
    assert!(
        same_tree(&res.head, &sha),
        "result head = {}, want {sha}",
        res.head
    );
}

#[test]
fn create_from_a_branch_checked_out_elsewhere_is_fine() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = two_branches(&mut tmp);
    let holder = tmp.dir();
    let other = join_native(&holder, "other");
    run_git_in(
        &repo,
        &["worktree", "add", &other.to_string_lossy(), "feature"],
    );
    let managed = tmp.dir();
    create_from(&opened(&repo), &managed, "refs/heads/feature", None)
        .expect("a branch held by another worktree is only a starting point");
}

#[test]
fn create_from_reports_dirty_only_for_the_checked_out_branch() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = two_branches(&mut tmp);
    let current = git_out(&repo, &["symbolic-ref", "--short", "HEAD"]);
    write_repo_file(&repo, "README.md", "uncommitted\n");
    let managed = tmp.dir();
    let same = create_from(
        &opened(&repo),
        &managed,
        &format!("refs/heads/{current}"),
        None,
    )
    .expect("create from current branch");
    let other = create_from(&opened(&repo), &managed, "refs/heads/feature", None)
        .expect("create from feature");
    assert!(
        same.source_dirty && !other.source_dirty,
        "dirty: current-branch base = {}, other base = {}; want true,false",
        same.source_dirty,
        other.source_dirty
    );
}

#[test]
fn create_from_checks_the_subdirectory_against_the_base() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = two_branches(&mut tmp);
    let sub = join_native(&repo, "app");
    std::fs::create_dir_all(&sub).expect("mkdir");
    std::fs::write(sub.join("a.txt"), "a\n").expect("write");
    run_git_in(&repo, &["add", "app"]);
    run_git_in(&repo, &["commit", "--quiet", "-m", "app"]);
    let managed = tmp.dir();
    let err = create_from(
        &opened(&sub.to_string_lossy()),
        &managed,
        "refs/heads/feature",
        None,
    )
    .expect_err("feature has no app/ directory");
    assert!(
        !matches!(err, WorktreeError::SourceUnknown(_)),
        "err = {err}"
    );
    let res =
        create_from(&opened(&sub.to_string_lossy()), &managed, "", None).expect("HEAD has app/");
    assert!(
        res.workspace_root.ends_with("app"),
        "workspace root = {}",
        res.workspace_root
    );
}

#[test]
fn create_from_rejects_an_unknown_or_non_branch_before_mutation() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let repo_repo = opened(&repo);
    for ref_ in ["missing", "--detach", "HEAD~0", "refs/heads/missing"] {
        let managed = join_native(&tmp.dir(), "not-created");
        assert!(
            create_from(&repo_repo, &managed.to_string_lossy(), ref_, None).is_err(),
            "invalid source {ref_} accepted"
        );
        assert!(
            !managed.exists(),
            "created storage before validating source {ref_}"
        );
    }
}

#[test]
fn create_from_a_detached_head_and_an_occupied_branch() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let repo_repo = opened(&repo);
    let branch = git_out(&repo, &["symbolic-ref", "HEAD"]);
    let managed = tmp.dir();
    create_from(&repo_repo, &managed, &branch, None).expect("branch occupied by source worktree");
    run_git_in(&repo, &["checkout", "--detach", "--quiet"]);
    let managed = tmp.dir();
    let result = create_from(&repo_repo, &managed, "", None).expect("create from a detached head");
    discard_unpublished(&repo_repo, &managed, &result, None).expect("discard");
    assert!(
        !Path::new(&result.worktree_root).exists(),
        "unpublished worktree retained"
    );
    assert!(
        Path::new(&super::parent_go(&result.worktree_root)).is_dir(),
        "rollback touched the storage container outside the worktree"
    );
}

#[test]
fn create_from_branch_keeps_the_source_and_separates_tasks() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let repo_repo = opened(&repo);
    let base = git_out(&repo, &["rev-parse", "HEAD"]);
    run_git_in(&repo, &["branch", "task-base"]);
    run_git_in(&repo, &["update-ref", "refs/remotes/origin/main", &base]);
    // Clear the repository's own identity, so the advance commit needs the
    // fixture's -c identity and nothing hidden carries it.
    run_git_in(&repo, &["config", "user.name", ""]);
    run_git_in(&repo, &["config", "user.email", ""]);
    write_repo_file(&repo, "README.md", "new current head\n");
    run_git_in(
        &repo,
        &[
            "-c",
            "user.name=Reasonix Test",
            "-c",
            "user.email=reasonix@example.invalid",
            "commit",
            "-am",
            "advance current branch",
        ],
    );
    write_repo_file(&repo, "README.md", "uncommitted\n");
    let managed = tmp.dir();
    let first = create_from(&repo_repo, &managed, "refs/heads/task-base", None)
        .expect("create from task-base");
    let second = create_from(&repo_repo, &managed, "refs/remotes/origin/main", None)
        .expect("create from origin/main");
    assert!(
        same_tree(&first.head, &base),
        "first head = {}, want the task-base commit {base}",
        first.head
    );
    assert_ne!(first.branch, second.branch, "branches must be independent");
    assert_ne!(
        first.workspace_root, second.workspace_root,
        "workspaces must be independent"
    );
    for root in [&first.workspace_root, &second.workspace_root] {
        assert_eq!(
            read_repo_file(root, "README.md").trim(),
            "base",
            "checkout = {root}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(join_native(&repo, "README.md")).expect("source"),
        "uncommitted\n",
        "source changed"
    );
    let list = sources(&repo_repo, None).expect("sources");
    let refs: Vec<&str> = list.iter().map(|s| s.r#ref.as_str()).collect();
    assert!(
        refs.contains(&"refs/heads/task-base") && refs.contains(&"refs/remotes/origin/main"),
        "sources = {refs:?}"
    );
}

// Rollback (Go rollback_boundary_test.go, worktree_windows_test.go).

#[test]
fn discard_unpublished_rejects_a_wrong_managed_boundary() {
    if !require_git() {
        return;
    }
    for name in ["outside", "root itself", "shared prefix"] {
        let mut tmp = Tmp::new();
        let repo = init_repo(&mut tmp);
        let repo_repo = opened(&repo);
        let managed = join_native(&tmp.dir(), "managed-extra");
        let result = create(&repo_repo, &managed.to_string_lossy(), None).expect("create");
        let wrong = match name {
            "root itself" => result.worktree_root.clone(),
            // A byte-prefix sibling of the owning boundary, not a path-prefix.
            "shared prefix" => {
                join_native(&super::parent_go(&managed.to_string_lossy()), "managed")
                    .to_string_lossy()
                    .into_owned()
            }
            _ => tmp.dir(),
        };
        assert!(
            discard_unpublished(&repo_repo, &wrong, &result, None).is_err(),
            "{name}: cleanup accepted a result outside its managed boundary"
        );
        assert!(
            join_native(&result.worktree_root, "README.md").is_file(),
            "{name}: wrong-boundary cleanup touched the workspace"
        );
        discard_unpublished(&repo_repo, &managed.to_string_lossy(), &result, None)
            .unwrap_or_else(|err| panic!("{name}: owning boundary could not clean: {err}"));
    }
}

#[cfg(windows)]
#[test]
fn create_checks_out_a_long_repository_path_on_windows() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let mut relative_dir = String::new();
    while join_native(&repo, &format!("{relative_dir}deep-file.txt"))
        .to_string_lossy()
        .chars()
        .count()
        <= 320
    {
        relative_dir = format!("{relative_dir}deep-repository-segment/");
    }
    let relative_path = format!("{relative_dir}deep-file.txt");
    let full = join_native(&repo, &relative_path);
    std::fs::create_dir_all(full.parent().expect("parent")).expect("mkdir deep");
    std::fs::write(&full, "long path\n").expect("write deep file");
    run_git_in(&repo, &["add", "--", &relative_path]);
    run_git_in(&repo, &["commit", "--quiet", "-m", "add long path"]);

    let managed = tmp.dir();
    let result =
        create(&opened(&repo), &managed, None).expect("create with a long repository path");
    let checked = join_native(&result.worktree_root, &relative_path);
    assert!(
        checked.to_string_lossy().chars().count() > 260,
        "checked-out path length = {}, want a path beyond MAX_PATH",
        checked.to_string_lossy().chars().count()
    );
    let got = std::fs::read_to_string(&checked).expect("long-path worktree missing committed file");
    assert_eq!(got.trim(), "long path", "long-path worktree file = {got:?}");
}

#[cfg(windows)]
#[test]
fn discard_unpublished_matches_git_paths_on_windows() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let repo_repo = opened(&repo);
    let managed = tmp.dir();
    let result = create(&repo_repo, &managed, None).expect("create");
    // The rollback's path identity has to cross the native spelling the machine
    // itself derives and git's own registration spelling (Go checks
    // `result.WorktreeRoot`, whose porcelain twin git may spell with slashes).
    assert!(
        result.worktree_root.contains('\\'),
        "fixture needs a native Windows path: {:?}",
        result.worktree_root
    );
    discard_unpublished(&repo_repo, &managed, &result, None).expect("discard");
    assert!(
        !Path::new(&result.worktree_root).exists(),
        "unpublished directory retained"
    );
    assert_eq!(
        git_out(
            &repo,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/reasonix/"
            ]
        ),
        "",
        "task branch retained"
    );
    let registered = git_out(&repo, &["worktree", "list", "--porcelain", "-z"]);
    assert_eq!(
        registered.matches("worktree ").count(),
        1,
        "partial registration retained: {registered:?}"
    );
    discard_unpublished(&repo_repo, &managed, &result, None).expect("repeated cleanup");
}

#[cfg(windows)]
#[test]
fn discard_unpublished_retains_a_changed_branch_on_windows() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let repo_repo = opened(&repo);
    let managed = tmp.dir();
    let result = create(&repo_repo, &managed, None).expect("create");
    run_git_in(
        &result.worktree_root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "external change",
        ],
    );
    assert!(
        discard_unpublished(&repo_repo, &managed, &result, None).is_err(),
        "cleanup accepted a changed task branch"
    );
    assert!(
        join_native(&result.worktree_root, "README.md").is_file(),
        "changed workspace was removed"
    );
}

// Each rollback drop site: git answered non-zero, so git's own words are the
// only producer of why, and they must reach the caller rather than be dropped.

#[test]
fn discard_unpublished_reports_why_the_worktree_listing_failed() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let repo_repo = opened(&repo);
    let managed = tmp.dir();
    let result = create(&repo_repo, &managed, None).expect("create");
    // An empty commondir is what a half-written registration leaves, and every
    // worktree subcommand dies reading it.
    let admin = admin_dir(&repo_repo, "listing");
    let token = admin
        .file_name()
        .expect("admin dir name")
        .to_string_lossy()
        .into_owned();
    let commondir = join_native(&admin.to_string_lossy(), "commondir");
    let held = std::fs::read(&commondir).expect("read commondir");
    std::fs::write(&commondir, "").expect("empty commondir");
    let err = discard_unpublished(&repo_repo, &managed, &result, None)
        .expect_err("a died worktree listing must be refused");
    let (context, detail, stderr) = git_command_parts(&err);
    assert_eq!(context, "list the registered worktrees");
    assert!(!detail.is_empty(), "the exit identity was lost: {err}");
    assert!(
        stderr.contains(&token),
        "git's reason for the listing is missing: {stderr:?}"
    );
    assert!(
        err.to_string().contains(&token),
        "the rendered refusal drops git's reason: {err}"
    );
    std::fs::write(&commondir, held).expect("restore commondir");
}

#[test]
fn discard_unpublished_reports_why_the_worktree_removal_failed() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let repo_repo = opened(&repo);
    let managed = tmp.dir();
    let result = create(&repo_repo, &managed, None).expect("create");
    // The registration stays readable, so the listing passes and only the
    // removal's own validation can refuse: a backlink that is not a gitfile.
    let token = Path::new(&result.worktree_root)
        .file_name()
        .expect("worktree dir name")
        .to_string_lossy()
        .into_owned();
    let backlink = join_native(&result.worktree_root, ".git");
    let held = std::fs::read(&backlink).expect("read the backlink");
    std::fs::write(&backlink, "gitdir: not-a-gitdir-link\n").expect("replace the backlink");
    let err = discard_unpublished(&repo_repo, &managed, &result, None)
        .expect_err("an unremovable worktree must be refused");
    let (context, detail, stderr) = git_command_parts(&err);
    assert_eq!(context, "remove the unpublished worktree");
    assert!(!detail.is_empty(), "the exit identity was lost: {err}");
    assert!(
        stderr.contains(&token),
        "git's reason for the removal is missing: {stderr:?}"
    );
    assert!(
        err.to_string().contains(&token),
        "the rendered refusal drops git's reason: {err}"
    );
    std::fs::write(&backlink, held).expect("restore the backlink");
}

#[test]
fn discard_unpublished_reports_why_the_branch_delete_failed() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let repo_repo = opened(&repo);
    let managed = tmp.dir();
    let result = create(&repo_repo, &managed, None).expect("create");
    // The shape a concurrent git produces: the ref's own lock is held, so the
    // deletion refuses while the worktree removal above it already passed.
    let token = format!("refs/heads/{}", result.branch);
    let lock = join_native(
        &repo_repo.common_dir,
        &format!("refs/heads/{}.lock", result.branch),
    );
    std::fs::create_dir_all(lock.parent().expect("ref parent")).expect("mkdir refs");
    std::fs::write(&lock, "").expect("plant the ref lock");
    let err = discard_unpublished(&repo_repo, &managed, &result, None)
        .expect_err("a locked branch delete must be refused");
    let (context, detail, stderr) = git_command_parts(&err);
    assert_eq!(context, "delete the worktree's branch");
    assert!(!detail.is_empty(), "the exit identity was lost: {err}");
    assert!(
        stderr.contains(&token),
        "git's reason for the branch delete is missing: {stderr:?}"
    );
    assert!(
        err.to_string().contains(&token),
        "the rendered refusal drops git's reason: {err}"
    );
    std::fs::remove_file(&lock).expect("release the planted lock");
}

#[test]
fn sources_reports_why_the_branch_listing_failed() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let repo_repo = opened(&repo);
    // git quotes the offending line back, so the planted marker is the token.
    let token = "reasonix-corrupt-packed-refs";
    std::fs::write(
        join_native(&repo_repo.common_dir, "packed-refs"),
        format!("{token}\n"),
    )
    .expect("write an unreadable packed-refs");
    let err = sources(&repo_repo, None).expect_err("a died branch listing must be refused");
    let (context, detail, stderr) = git_command_parts(&err);
    assert_eq!(context, "list the repository's branches");
    assert!(!detail.is_empty(), "the exit identity was lost: {err}");
    assert!(
        stderr.contains(token),
        "git's reason for the branch listing is missing: {stderr:?}"
    );
    assert!(
        err.to_string().contains(token),
        "the rendered refusal drops git's reason: {err}"
    );
    let packed = join_native(&repo_repo.common_dir, "packed-refs");
    std::fs::remove_file(&packed).expect("drop the planted packed-refs");
}

// The apply family (Go apply_ancestor_test.go).

#[test]
fn write_changes_rejects_a_redirected_deletion() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let outside = tmp.dir();
    write_repo_file(&outside, "victim.txt", "original\n");
    let link = join_native(&repo, "nested");
    assert!(
        link_directory(&outside, &link.to_string_lossy()),
        "create the directory link"
    );
    let err = write_changes(
        &opened(&repo),
        "HEAD",
        &[Change {
            status: "D".to_owned(),
            path: "nested/victim.txt".to_owned(),
        }],
        None,
    )
    .expect_err("publication accepted a redirected deletion");
    assert!(
        matches!(err, WorktreeError::ApplyConflict(_)),
        "err = {err}"
    );
    assert_eq!(
        read_repo_file(&outside, "victim.txt"),
        "original\n",
        "outside file changed"
    );
}

#[test]
fn write_changes_unlinks_a_leaf_directory_link() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let outside = tmp.dir();
    write_repo_file(&outside, "victim.txt", "original\n");
    let link = join_native(&repo, "link");
    assert!(
        link_directory(&outside, &link.to_string_lossy()),
        "create the directory link"
    );
    write_changes(
        &opened(&repo),
        "HEAD",
        &[Change {
            status: "D".to_owned(),
            path: "link".to_owned(),
        }],
        None,
    )
    .expect("leaf deletion");
    assert!(
        std::fs::symlink_metadata(&link).is_err(),
        "leaf link was not removed"
    );
    assert_eq!(
        read_repo_file(&outside, "victim.txt"),
        "original\n",
        "leaf deletion followed the link"
    );
}

// The project mapping (Go project_test.go).

#[test]
fn project_root_uses_git_identity_and_preserves_the_selected_subdirectory() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let managed = tmp.dir();
    let result = create(&opened(&repo), &managed, None).expect("create");
    for suffix in ["", "packages/app"] {
        let root = join_native(&result.workspace_root, suffix);
        std::fs::create_dir_all(&root).expect("mkdir");
        let want = join_native(&result.source_root, suffix);
        assert!(
            same_tree(
                &project_root(&root.to_string_lossy(), &managed),
                &want.to_string_lossy()
            ),
            "{root:?}: project {:?}, want {:?}",
            project_root(&root.to_string_lossy(), &managed),
            want
        );
    }
    assert!(same_tree(&project_root(&repo, &managed), &repo));
    let other_managed = tmp.dir();
    assert!(
        same_tree(
            &project_root(&result.workspace_root, &other_managed),
            &result.workspace_root
        ),
        "a separately managed checkout was folded"
    );
    let unknown = join_native(
        &join_native(&managed, "same-name").to_string_lossy(),
        &super::base_go(&repo),
    );
    std::fs::create_dir_all(&unknown).expect("mkdir");
    assert!(
        same_tree(
            &project_root(&unknown.to_string_lossy(), &managed),
            &unknown.to_string_lossy()
        ),
        "a folder name was mistaken for a git relationship"
    );
    std::fs::remove_file(join_native(&result.workspace_root, ".git")).expect("remove marker");
    assert!(
        same_tree(
            &project_root(&result.workspace_root, &managed),
            &result.workspace_root
        ),
        "an unreadable identity must retain its directory"
    );
}

#[test]
fn project_root_rejects_copied_and_missing_worktree_registrations() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let managed = tmp.dir();
    let result = create(&opened(&repo), &managed, None).expect("create");
    let marker =
        std::fs::read_to_string(join_native(&result.worktree_root, ".git")).expect("read marker");
    let copy = join_native(&managed, "restored/project");
    std::fs::create_dir_all(&copy).expect("mkdir");
    std::fs::write(copy.join(".git"), &marker).expect("write marker");
    assert!(
        same_tree(
            &project_root(&copy.to_string_lossy(), &managed),
            &copy.to_string_lossy()
        ),
        "copied git metadata borrowed another checkout's identity"
    );
    let info = super::identity::describe(&result.worktree_root);
    std::fs::remove_file(join_native(&info.git_dir, "gitdir")).expect("remove registration");
    assert!(
        same_tree(
            &project_root(&result.worktree_root, &managed),
            &result.worktree_root
        ),
        "missing worktree registration must retain its own project"
    );
}

#[test]
fn project_root_does_not_borrow_a_repository_outside_managed_storage() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let managed = tmp.dir();
    let result = create(&opened(&repo), &managed, None).expect("create");
    let nested_managed = join_native(&result.worktree_root, "other-worktrees");
    let root = join_native(&nested_managed.to_string_lossy(), "unregistered");
    std::fs::create_dir_all(&root).expect("mkdir");
    assert!(
        same_tree(
            &project_root(&root.to_string_lossy(), &nested_managed.to_string_lossy()),
            &root.to_string_lossy()
        ),
        "a git marker outside managed storage claimed the folder"
    );
}

#[test]
fn project_root_confines_registration_reads_to_its_git_directory() {
    if !require_git() {
        return;
    }
    for outside in [false, true] {
        let mut tmp = Tmp::new();
        let repo = init_repo(&mut tmp);
        let managed = tmp.dir();
        let result = create(&opened(&repo), &managed, None).expect("create");
        let info = super::identity::describe(&result.worktree_root);
        let registration = join_native(&info.git_dir, "gitdir");
        let body = std::fs::read_to_string(&registration).expect("read registration");
        let dir = if outside {
            tmp.dir()
        } else {
            info.git_dir.clone()
        };
        let backlink = join_native(&dir, "backlink");
        std::fs::write(&backlink, &body).expect("write backlink");
        std::fs::remove_file(&registration).expect("remove registration");
        // Inside: the registration points at its own directory by name.
        // Outside: it points across the git directory's boundary.
        let target = if outside {
            backlink.to_string_lossy().into_owned()
        } else {
            "backlink".to_owned()
        };
        if !link_file(&target, &registration.to_string_lossy()) {
            eprintln!("skipping: file symlinks unavailable");
            return;
        }
        let want = if outside {
            result.workspace_root.clone()
        } else {
            result.source_root.clone()
        };
        assert!(
            same_tree(&project_root(&result.workspace_root, &managed), &want),
            "outside = {outside}: project root = {:?}, want {want:?}",
            project_root(&result.workspace_root, &managed)
        );
    }
}

#[test]
fn project_root_accepts_a_relative_registration_backlink() {
    if !require_git() {
        return;
    }
    let mut tmp = Tmp::new();
    let repo = init_repo(&mut tmp);
    let managed = tmp.dir();
    let result = create(&opened(&repo), &managed, None).expect("create");
    let info = super::identity::describe(&result.worktree_root);
    let backlink = super::go_rel(
        &info.git_dir,
        &join_native(&info.checkout_root, ".git").to_string_lossy(),
    )
    .expect("relative backlink");
    std::fs::write(
        join_native(&info.git_dir, "gitdir"),
        format!("{backlink}\n"),
    )
    .expect("write relative backlink");
    assert!(
        same_tree(
            &project_root(&result.worktree_root, &managed),
            &result.source_root
        ),
        "relative backlink lost project membership: {:?}, want {:?}",
        project_root(&result.worktree_root, &managed),
        result.source_root
    );
}

// Shapes a future publication rides; compile-checked here so the port stays
// aligned with Go's package surface (Go candidate.go's exported fields).
#[test]
fn the_snapshot_and_candidate_shapes_carry_their_fields() {
    let repo = Repo::default();
    let snapshot = Snapshot {
        repo_root: "r".to_owned(),
        prefix: "p".to_owned(),
        commit: "c".to_owned(),
        tree: "t".to_owned(),
        repo: repo.clone(),
    };
    let candidate = Candidate {
        workspace_root: "w".to_owned(),
        worktree_root: "wt".to_owned(),
        repo: repo.clone(),
    };
    assert_eq!(snapshot.tree, "t");
    assert_eq!(candidate.worktree_root, "wt");
}
