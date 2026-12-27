//! The producer side of a capability scope: `identity_at` runs the owning
//! crate's git-identity walk and fills `WorkspaceIdentity` from real files. The
//! hand-built identities in `capability_scope_wire.rs` prove the projection onto
//! the wire; only a real repository proves the seam a frontend will call is
//! reachable and answers with the key the picker deduplicates on.

use reasonix_platform::git::{args, first_line, git_available, run_git};
use reasonix_session::capability_scope::{WorkspaceIdentity, describe_scopes, identity_at};

fn scratch() -> tempfile::TempDir {
    let base = std::env::temp_dir();
    std::fs::create_dir_all(&base).expect("create temp base");
    tempfile::Builder::new()
        .prefix(".tmpwsid")
        .tempdir_in(&base)
        .expect("create workspace-identity test dir")
}

/// git through the same hardened substrate the worktree machine runs it through.
fn git(dir: &str, argv: &[&str]) {
    let extra: Vec<String> = Vec::new();
    let argv: Vec<String> = argv.iter().map(|arg| (*arg).to_owned()).collect();
    let command = args(dir, &extra, &argv);
    let out = run_git(dir, &command, &[], None).unwrap_or_else(|err| panic!("git {argv:?}: {err}"));
    assert!(out.ok(), "git {argv:?}: {}", first_line(&out.stderr));
}

fn text(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

// A source checkout and a linked worktree of it are one project: the walk reads
// the shared git directory out of both markers, so the keys converge and the
// tree count says two. An injected override count rides through untouched —
// reading it is a `reasonix-config` question this crate may not ask.
#[test]
fn a_linked_worktree_shares_its_repositories_identity() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let base = scratch();
    let repo = base.path().join("repo");
    std::fs::create_dir_all(&repo).expect("create the repository folder");
    let repo = text(&repo);
    git(&repo, &["init", "--quiet", "--initial-branch", "main"]);
    git(&repo, &["config", "user.name", "Reasonix Test"]);
    git(&repo, &["config", "user.email", "reasonix@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(std::path::Path::new(&repo).join("README.md"), "base\n").expect("write README");
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "--quiet", "-m", "initial"]);

    let linked = base.path().join("linked");
    git(
        &repo,
        &["worktree", "add", "--quiet", "-b", "topic", &text(&linked)],
    );
    let linked = text(&linked);

    let source = identity_at(&repo, 2);
    assert!(source.repo, "a repository root reads as a repository");
    assert!(source.key.starts_with("repo:"), "key = {}", source.key);
    assert!(source.trees >= 2, "trees = {}", source.trees);
    assert_eq!(source.branch.as_deref(), Some("main"));
    assert_eq!(source.overrides, 2, "the walk invents no activation count");

    let other = identity_at(&linked, 2);
    assert_eq!(
        other.key, source.key,
        "worktrees of one repository converge"
    );
    assert_eq!(other.trees, source.trees);
    assert_eq!(other.branch.as_deref(), Some("topic"));

    // The walk spells "no branch" as an empty string; the projection translates
    // it before it leaves the owning crate, so a detached tree keeps its
    // repository identity and reports no branch rather than a blank label.
    git(&linked, &["checkout", "--detach", "--quiet"]);
    let detached = identity_at(&linked, 2);
    assert_eq!(detached.key, source.key);
    assert_eq!(detached.trees, source.trees);
    assert_eq!(detached.branch, None, "detached HEAD names no branch");

    // A folder inside a checkout walks up to the same repository.
    let nested = std::path::Path::new(&repo).join("sub");
    std::fs::create_dir_all(&nested).expect("create the subfolder");
    assert_eq!(identity_at(&text(&nested), 0).key, source.key);

    let scopes = describe_scopes(std::slice::from_ref(&linked), &repo, |root| {
        identity_at(root, 2)
    });
    assert_eq!(scopes.len(), 1, "two worktrees are one project: {scopes:?}");
    assert_eq!(scopes[0].root, repo);
    assert!(scopes[0].current);
    assert_eq!(scopes[0].key, source.key);
    assert_eq!(scopes[0].overrides, 2);

    git(&repo, &["worktree", "remove", "--force", &linked]);
}

// Outside a repository the folder itself is the identity: a `path:` key, one
// tree, no branch. The walk reads files only, so this arm needs no git binary.
#[test]
fn a_plain_folder_is_a_path_identity() {
    let base = scratch();
    let root = text(base.path());
    if identity_at(&root, 0).repo {
        eprintln!("skipping: the temp root sits inside a repository");
        return;
    }
    let plain = base.path().join("plain");
    std::fs::create_dir_all(&plain).expect("create the project folder");
    let got: WorkspaceIdentity = identity_at(&text(&plain), 0);
    assert!(
        got.key.starts_with("path:"),
        "a folder outside any repository keys on itself: {}",
        got.key
    );
    assert!(!got.repo);
    assert_eq!(got.trees, 1);
    assert_eq!(got.branch, None);
}

// A root that resolves to nothing carries no key, which is the state the
// listing's `scope.key.is_empty()` guard drops rather than offering.
#[test]
fn a_blank_root_resolves_to_no_key() {
    let blank = identity_at("", 0);
    assert!(blank.key.is_empty(), "key = {}", blank.key);
    assert!(!blank.repo);
    assert_eq!(blank.trees, 1);
    assert_eq!(blank.branch, None);
    assert!(
        describe_scopes(&[], "", |_| blank.clone()).is_empty(),
        "an unkeyed root is never offered"
    );
}
