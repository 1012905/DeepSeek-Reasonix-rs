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
        let repo = found
            .find(dir)
            .map_err(|_| GitReadRefusal::NotListed)?;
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
