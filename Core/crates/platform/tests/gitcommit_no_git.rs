//! git missing, the write side answers: every op carries git's own non-answer
//! as its identity instead of panicking or claiming "no repository". The PATH
//! surgery is process-wide, so the case lives in its own binary.
//!
//! Every op starts from a read through `Repo`, whose first command is the
//! driver-free `rev-parse --show-prefix`, so what reaches the caller everywhere
//! is `Unavailable` — "nothing answered", never the plain refusal a non-repository
//! gets, and never the absence answer `Repo::default()` gets.

use std::path::Path;

use reasonix_platform::git::gitcommit::{WriteError, commit, discard, stage, staged, unstage};
use reasonix_platform::git::{GitError, Repo, git_available};

#[test]
fn writes_answer_with_git_not_running() {
    let scratch = tempfile::Builder::new()
        .prefix(".tmpnogit")
        .tempdir()
        .expect("create test temp dir");
    let empty = scratch.path().join("empty");
    std::fs::create_dir_all(&empty).expect("create the PATH-less folder");
    // SAFETY: one test in a dedicated binary; the environment is process-wide
    // and git children resolve through PATH.
    unsafe {
        std::env::set_var("PATH", &empty);
    }
    assert!(!git_available(), "git must be out of reach for this case");

    let work = scratch.path().join("tree");
    let git_dir = work.join(".git");
    std::fs::create_dir_all(&git_dir).expect("create the marked folder");
    let text = |p: &Path| p.to_string_lossy().into_owned();
    // An identity that was resolved while git stood, then the binary died: the
    // ops must face the non-answer, not the short-circuit for an unresolved one.
    let repo = Repo {
        dir: text(&work),
        git_dir: text(&git_dir),
        common_dir: text(&git_dir),
        work_tree: text(&work),
        ..Repo::default()
    };
    for err in [
        stage(&repo, &[], true, None).unwrap_err(),
        unstage(&repo, &[], true, None).unwrap_err(),
        discard(&repo, "f.txt", None).unwrap_err(),
        staged(&repo, None).unwrap_err(),
        commit(&repo, "feat: x", "head:tree", false, None).unwrap_err(),
    ] {
        assert!(
            matches!(err, WriteError::Git(GitError::Unavailable(_))),
            "the first hardened probe says git did not answer: {err}"
        );
    }
    assert!(
        matches!(
            Repo::open(Path::new(&work), None),
            Err(GitError::Unavailable(_))
        ),
        "even resolving an identity says git did not answer"
    );
}
