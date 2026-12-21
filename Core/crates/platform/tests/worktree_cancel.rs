//! Go `TestCreateCancellationStopsCheckoutDescendantsAndAllowsRollback`: when
//! the operation's deadline stops a checkout mid-filter, the descendant it
//! spawned dies with it, the partial result carries cleanup ownership, and the
//! rollback still completes. The filter's config rides GIT_CONFIG_GLOBAL, which
//! is process-wide, so the case lives in its own binary. The fixture script is
//! POSIX shell (Go skips it on Windows for the same reason).

#[cfg(not(windows))]
mod posix_only {
    use std::path::Path;
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use reasonix_platform::git::Repo;
    use reasonix_platform::worktree::{CreateError, create_from_progress, discard_unpublished};

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Reasonix Test")
            .env("GIT_AUTHOR_EMAIL", "reasonix@example.invalid")
            .env("GIT_COMMITTER_NAME", "Reasonix Test")
            .env("GIT_COMMITTER_EMAIL", "reasonix@example.invalid")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_cancelled_checkout_stops_its_descendants_and_allows_rollback() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("skipping: git is not installed");
            return;
        }
        let scratch = tempfile::Builder::new()
            .prefix(".tmpworktree")
            .tempdir()
            .expect("create test temp dir");
        let fixture = scratch.path().join("fixture");
        std::fs::create_dir_all(&fixture).expect("create fixture");
        let repo = scratch.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo");
        git(&repo, &["init"]);
        std::fs::write(repo.join("README.md"), "base\n").expect("write README");
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-m", "initial"]);
        std::fs::write(repo.join(".gitattributes"), "README.md filter=wait\n")
            .expect("write gitattributes");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "filter"]);

        let started = fixture.join("started");
        let survived = fixture.join("survived");
        let script = fixture.join("smudge.sh");
        std::fs::write(
            &script,
            "printf ready > \"$1\"\nsleep 30\nprintf survived > \"$2\"\ncat\n",
        )
        .expect("write smudge script");
        let global = fixture.join("gitconfig");
        let smudge = format!(
            "sh \"{}\" \"{}\" \"{}\"",
            script.display(),
            started.display(),
            survived.display()
        );
        std::fs::write(
            &global,
            format!("[filter \"wait\"]\n\tclean = cat\n\tsmudge = {smudge}\n\trequired = true\n"),
        )
        .expect("write global gitconfig");
        // SAFETY: one test in a dedicated binary; the environment is
        // process-wide and the git children inherit it.
        unsafe {
            std::env::set_var("GIT_CONFIG_GLOBAL", &global);
        }

        let repo_repo = Repo::open(&repo, None).expect("open repo");
        let managed = scratch.path().join("managed");
        let managed_text = managed.to_string_lossy().into_owned();
        let deadline = Instant::now() + Duration::from_secs(6);
        let (tx, rx) = mpsc::channel();
        let worker_repo = repo_repo.clone();
        let worker_managed = managed_text.clone();
        std::thread::spawn(move || {
            let outcome =
                create_from_progress(&worker_repo, &worker_managed, "HEAD", None, Some(deadline));
            tx.send(outcome).expect("send the creation outcome");
        });
        let poll_until = Instant::now() + Duration::from_secs(30);
        loop {
            if started.exists() {
                break;
            }
            if let Ok(got) = rx.try_recv() {
                panic!("creation exited before the filter ran: {got:?}");
            }
            assert!(Instant::now() < poll_until, "the filter never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        let got: Result<_, CreateError> = rx.recv().expect("the creation outcome");
        let err = got.expect_err("the deadline stopped the checkout");
        let cause = err.cause.to_string();
        assert!(
            cause.contains("populate Git worktree") && cause.contains("deadline"),
            "cause = {cause}, want the stopped checkout's identity"
        );
        let partial = err
            .partial
            .expect("cleanup ownership rides the partial result");
        assert!(
            !partial.worktree_root.is_empty(),
            "cancelled checkout did not return cleanup ownership"
        );
        assert!(
            !survived.exists(),
            "checkout descendant survived the deadline"
        );
        discard_unpublished(&repo_repo, &managed_text, &partial, None).expect("discard");
        assert!(
            !Path::new(&partial.worktree_root).exists(),
            "partial checkout retained"
        );
    }
}
