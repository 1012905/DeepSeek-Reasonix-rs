//! Go `TestCreateCleansUpBranchWhenPopulateFails`: when populating the new
//! worktree fails (a user-scope required filter whose smudge fails), Create
//! leaves neither the worktree nor the branch its add created behind. The
//! filter's config rides GIT_CONFIG_GLOBAL, which is process-wide, so the case
//! lives in its own binary. Go skips it on Windows because `false` is a POSIX
//! binary.

#[cfg(not(windows))]
mod posix_only {
    use std::path::Path;
    use std::process::Command;

    use reasonix_platform::git::Repo;
    use reasonix_platform::worktree::create;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn create_cleans_up_the_branch_when_populate_fails() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("skipping: git is not installed");
            return;
        }
        let scratch = tempfile::Builder::new()
            .prefix(".tmpworktree")
            .tempdir()
            .expect("create test temp dir");
        let repo = scratch.path().join("repo");
        std::fs::create_dir_all(&repo).expect("create repo");
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join(".gitattributes"), "f.txt filter=req\n")
            .expect("write attributes");
        std::fs::write(repo.join("f.txt"), "hello\n").expect("write f.txt");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        // A user-scope required filter whose smudge fails: user scope stays
        // live, so the checkout inside the new worktree fails.
        let global = scratch.path().join("gitconfig");
        std::fs::write(
            &global,
            "[filter \"req\"]\n\tclean = cat\n\tsmudge = false\n\trequired = true\n",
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
        assert!(
            create(&repo_repo, &managed_text, None).is_err(),
            "Create succeeded with a failing required filter, want an error"
        );
        let refs = git(
            &repo,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/reasonix/",
            ],
        );
        assert!(refs.trim().is_empty(), "branches left behind: {refs}");
        let list = git(&repo, &["worktree", "list", "--porcelain"]);
        assert_eq!(
            list.matches("worktree ").count(),
            1,
            "worktrees left behind:\n{list}"
        );
    }
}
