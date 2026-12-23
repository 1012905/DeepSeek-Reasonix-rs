//! Go `TestCommitNeedsAnIdentity`, on this substrate: when git has no identity
//! anywhere, the commit says so as its own answer rather than failing the write
//! as "git did not run" — the spawn worked and git answered. The isolation
//! (empty global config, no system config, no ambient identity) is process-wide,
//! so the case lives in its own binary.

use reasonix_platform::git::gitcommit::{WriteError, commit, stage, staged};
use reasonix_platform::git::{DEV_NULL, Repo, git_available};

fn raw(dir: &std::path::Path, args: &[&str]) {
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

fn head_exists(dir: &std::path::Path) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "-q", "--verify", "HEAD"])
        .output()
        .is_ok_and(|out| out.status.success())
}

#[test]
fn commit_without_an_identity_says_so_instead_of_blaming_git() {
    // SAFETY: one test in a dedicated binary; the environment is process-wide
    // and git children inherit it.
    unsafe {
        std::env::set_var("GIT_CONFIG_GLOBAL", DEV_NULL);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        for name in [
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "GIT_CONFIG_COUNT",
        ] {
            std::env::remove_var(name);
        }
    }
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".tmpidentity")
        .tempdir()
        .expect("create test temp dir");
    let root = scratch.path();
    raw(root, &["init", "--quiet"]);
    // With no config to infer an identity from, git refuses to guess.
    raw(root, &["config", "user.useConfigOnly", "true"]);
    raw(root, &["config", "core.autocrlf", "false"]);
    std::fs::write(root.join("f.txt"), "content\n").expect("write fixture");

    let repo = Repo::open(root, None).expect("the fixture is a repository");
    stage(&repo, &["f.txt".to_owned()], false, None).expect("moving the index needs no identity");
    let snap = staged(&repo, None).expect("freezing the index needs no identity");
    assert!(
        matches!(
            commit(&repo, "feat: first", "dead:beef", false, None).unwrap_err(),
            WriteError::StagedChanged
        ),
        "what was confirmed is judged before who would sign it"
    );
    assert_eq!(
        commit(&repo, "feat: first", &snap.fingerprint, false, None).unwrap_err(),
        WriteError::IdentityMissing
    );
    assert!(!head_exists(root), "nothing was written");
}
