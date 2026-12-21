//! Go `TestInspectWithoutGitExplainsSafeFallback`: with git unreachable, the
//! availability probe explains the safe fallback instead of failing a route.
//! The PATH change is process-wide, so the case lives in its own binary.

use std::path::Path;

use reasonix_platform::git::Repo;
use reasonix_platform::worktree::inspect;

#[test]
fn inspect_without_git_explains_the_safe_fallback() {
    let scratch = tempfile::Builder::new()
        .prefix(".tmpworktree")
        .tempdir()
        .expect("create test temp dir");
    let empty = scratch.path().join("empty");
    std::fs::create_dir_all(&empty).expect("create the project folder");
    // SAFETY: one test in a dedicated binary; the environment is process-wide
    // and git children resolve through PATH.
    unsafe {
        std::env::set_var("PATH", scratch.path());
    }
    let repo = Repo::open(Path::new(&empty), None).unwrap_or(Repo {
        dir: empty.to_string_lossy().into_owned(),
        ..Repo::default()
    });
    let got = inspect(&repo, None);
    assert!(!got.available, "availability = {got:?}");
    assert!(
        got.reason.contains("Git is not installed"),
        "reason = {}",
        got.reason
    );
    assert!(
        got.reason.contains("serialize writes"),
        "reason = {}",
        got.reason
    );
}
