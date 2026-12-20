//! The workspace git read side (Go `session/control`'s `git_repos.go` and
//! `workspace_repo.go`): which repository a git read answers for.
//!
//! The confinement is the point. A frontend supplies `repo=` as a name, and a
//! name is only ever resolved against a discovery this kernel ran over the
//! workspace's own folders, so the read cannot be turned into a probe for
//! whether some path outside the workspace holds a repository. An unlisted name
//! is [`GitReadRefusal::NotListed`]; nothing is opened for it.

use std::path::Path;
use std::sync::Mutex;

use reasonix_platform::git::repos::{Finder, Listing, Unrooted, discover};
use reasonix_platform::git::{Absence, Repo, absence_of};

use crate::model::GitReadRefusal;

/// One workspace's git read state: the cached repository search and the
/// workspace folder's own identity (Go `Controller.repos` and `Controller.repo`).
pub struct WorkspaceGit {
    root: String,
    finder: Finder,
    slot: Mutex<RepoSlot>,
}

/// The workspace folder's git identity, settled once (Go `repoSlot`). The one
/// exception is an open git never answered: a deadline or a git that would not
/// start says nothing about the folder, so it gets a single further attempt.
#[derive(Default)]
struct RepoSlot {
    repo: Repo,
    asked: bool,
    absence: Option<Absence>,
    retried: bool,
}

impl WorkspaceGit {
    /// State for the workspace at `root`. Nothing is read until a git read asks.
    pub fn new(root: String) -> Self {
        Self {
            root,
            finder: Finder::new(),
            slot: Mutex::new(RepoSlot::default()),
        }
    }

    /// The workspace's own root, as the search is bounded by it.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// The repositories of the workspace: the workspace itself when it is one,
    /// otherwise the repositories found below it within the search bounds
    /// (Go `Controller.GitRepos`).
    pub fn repos(&self) -> Result<Listing, GitReadRefusal> {
        self.finder
            .find(Path::new(&self.root), None)
            .map_err(|Unrooted| GitReadRefusal::Unrooted)
    }

    /// The repository a request names by its directory below the workspace, as
    /// [`WorkspaceGit::repos`] lists it; an empty name is the workspace's own
    /// (Go `Controller.RepoFor`).
    pub fn repo_for(&self, dir: &str) -> Result<Repo, GitReadRefusal> {
        if dir.is_empty() {
            return Ok(self.workspace_repo());
        }
        let found = self.repos()?;
        let repo = found.find(dir).map_err(|_| GitReadRefusal::NotListed)?;
        // A repository that was there when the answer was kept can have been
        // replaced in place; its identity is checked against the files before
        // it is used.
        if repo.verify().is_ok() {
            return Ok(repo);
        }
        let fresh = self.rediscover()?;
        fresh.find(dir).map_err(|_| GitReadRefusal::NotListed)
    }

    /// The git identity the session opened with, settled on first use. Host git
    /// reads use it rather than rediscovering from files the session's own
    /// commands may have written (Go `Controller.WorkspaceRepo`).
    pub fn workspace_repo(&self) -> Repo {
        let mut slot = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        if slot.asked
            && (slot.repo.valid() || slot.absence != Some(Absence::Unavailable) || slot.retried)
        {
            return slot.repo.clone();
        }
        if slot.asked {
            slot.retried = true;
        }
        slot.asked = true;
        // Go also requires the folder's marker to still be the one it first saw;
        // `environment.MarkerOf` has no Rust owner yet, so only the attempt bound
        // is ported.
        slot.repo = match Repo::open(Path::new(&self.root), None) {
            Ok(repo) => {
                slot.absence = None;
                repo
            }
            Err(err) => {
                let (absence, detail) = absence_of(&err);
                slot.absence = absence;
                Repo {
                    dir: self.root.clone(),
                    absent: absence,
                    absent_detail: detail,
                    ..Repo::default()
                }
            }
        };
        slot.repo.clone()
    }

    /// Discovers again, past the cache, for a name whose recorded identity no
    /// longer matches the files (Go `control.RepoFor`'s re-discovery).
    fn rediscover(&self) -> Result<Listing, GitReadRefusal> {
        discover(Path::new(&self.root), None).map_err(|Unrooted| GitReadRefusal::Unrooted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_platform::git::git_available;

    /// The system temp root, so no enclosing repository decides the answer.
    fn scratch() -> tempfile::TempDir {
        let base = std::env::temp_dir();
        std::fs::create_dir_all(&base).expect("create temp base");
        tempfile::Builder::new()
            .prefix(".tmpgitreads")
            .tempdir_in(&base)
            .expect("create git test temp dir")
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Reasonix Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .current_dir(dir)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }

    /// An empty root names no folder a search could start from: every read is
    /// refused with the root's own identity, and nothing is opened.
    #[test]
    fn an_unrooted_workspace_refuses_every_read() {
        let git = WorkspaceGit::new(String::new());
        assert_eq!(git.repos().unwrap_err(), GitReadRefusal::Unrooted);
        assert_eq!(git.repo_for("child").unwrap_err(), GitReadRefusal::Unrooted);
    }

    /// A folder that is not a repository settles as a refusal the first time it
    /// is asked and never asks git again; the empty name is that settled absence,
    /// not a repository.
    #[test]
    fn a_plain_folder_settles_as_a_refused_absence() {
        if !git_available() {
            eprintln!("skipping: git is not installed");
            return;
        }
        let dir = scratch();
        let git = WorkspaceGit::new(dir.path().to_string_lossy().into_owned());
        let repo = git.workspace_repo();
        assert!(!repo.valid());
        assert_eq!(repo.absent, Some(Absence::Refused), "{repo:?}");
        assert_eq!(
            git.workspace_repo(),
            repo,
            "the answer is settled, not re-asked"
        );
        assert_eq!(git.repo_for("").expect("empty is the workspace"), repo);
    }

    /// A name may only name what the discovery listed: the child repository
    /// resolves through the listing, and a traversal, a folder inside a listed
    /// repository, or a plain unlisted word is refused before anything opens.
    #[test]
    fn only_listed_names_resolve() {
        if !git_available() {
            eprintln!("skipping: git is not installed");
            return;
        }
        let root = scratch();
        let child = root.path().join("child");
        std::fs::create_dir_all(&child).expect("create child");
        git_in(&child, &["init", "--quiet"]);
        git_in(&child, &["commit", "--quiet", "--allow-empty", "-m", "one"]);
        let git = WorkspaceGit::new(root.path().to_string_lossy().into_owned());
        let listing = git.repos().expect("the search answered");
        assert!(
            listing.repos.iter().any(|f| f.dir == "child"),
            "{:?}",
            listing.repos
        );
        assert!(git.repo_for("child").expect("listed resolves").valid());
        assert_eq!(
            git.repo_for("."),
            Err(GitReadRefusal::NotListed),
            "dot is not the empty spelling the list keeps"
        );
        assert_eq!(git.repo_for("../outside"), Err(GitReadRefusal::NotListed));
        assert_eq!(
            git.repo_for("child/deeper"),
            Err(GitReadRefusal::NotListed),
            "a listed repository is not entered looking deeper"
        );
        assert_eq!(
            git.repo_for("nope"),
            Err(GitReadRefusal::NotListed),
            "nothing is opened for a name the search did not find"
        );
    }
}
