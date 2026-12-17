//! The repositories inside one workspace (Go `internal/platform/gitrepos`): what
//! a `repo=` name may name, and the bound that keeps the answer cheap to hold.
//!
//! A workspace that is itself a repository is just that one: nothing inside it is
//! looked for. Otherwise directories below it are read breadth first to a bounded
//! depth, a directory that is the top of its own work tree is kept and not
//! entered, and symbolic links are not followed, so nothing outside the workspace
//! is read.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use crate::git::branches::same_tree;
use crate::git::repo::{Repo, real_path};
use crate::git::GIT_READ_TIMEOUT;

/// How far below the workspace a repository may sit: 1 is a direct child, 2 a
/// grandchild (Go `MaxDepth`).
pub const MAX_DEPTH: usize = 2;

/// Bounds the repositories kept (Go `MaxRepos`).
pub const MAX_REPOS: usize = 24;

/// Bounds the directories read while looking (Go `maxDirs`).
const MAX_DIRS: usize = 400;

/// Bounds how many directories a cached answer is guarded by; a search that met
/// more than this is not cached and is done again each time (Go `maxWatched`).
pub const MAX_WATCHED: usize = 2000;

/// A repository inside a workspace. `dir` is its path relative to the workspace,
/// slash-separated; empty when the workspace is itself the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub dir: String,
    pub repo: Repo,
}

/// What a search settled. `truncated` is true when a bound ended the search
/// before every directory was read, so the list may be incomplete (Go `Result`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    pub repos: Vec<Found>,
    pub truncated: bool,
    /// What a [`Finder`] compares to know the answer still holds: the directories
    /// whose entries decided it, by modification time.
    watch: Vec<String>,
    /// Each repository's `.git`, kept by being there. Work inside a repository
    /// changes neither, so a commit does not cost a re-discovery.
    present: Vec<String>,
}

impl Listing {
    /// The repository listed as `dir`. Nothing is built from the name: it is
    /// matched against what the search found (Go `Result.Find`).
    pub fn find(&self, dir: &str) -> Result<Repo, NotListed> {
        self.repos
            .iter()
            .find(|found| found.dir == dir)
            .map(|found| found.repo.clone())
            .ok_or(NotListed)
    }
}

/// A repository name the search did not find: outside the workspace, deeper than
/// [`MAX_DEPTH`], behind a link, not the top of its own work tree, or named when
/// the workspace is itself a repository (Go `ErrNotListed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotListed;

impl std::fmt::Display for NotListed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not a repository of this workspace")
    }
}

impl std::error::Error for NotListed {}

/// Why no search could start: the workspace root is not a folder the OS can name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unrooted;

impl std::fmt::Display for Unrooted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the workspace root names no folder")
    }
}

impl std::error::Error for Unrooted {}

/// Lists the repositories of the workspace at `root`.
pub fn discover(root: &Path, deadline: Option<Instant>) -> Result<Listing, Unrooted> {
    let deadline = deadline.unwrap_or_else(|| Instant::now() + GIT_READ_TIMEOUT);
    let abs = crate::git::repo::absolute(root).ok_or(Unrooted)?;
    if let Ok(repo) = Repo::open(&abs, Some(deadline)) {
        return Ok(Listing {
            repos: vec![Found {
                dir: String::new(),
                repo,
            }],
            truncated: false,
            watch: vec![abs.to_string_lossy().into_owned()],
            present: vec![git_marker(&abs).to_string_lossy().into_owned()],
        });
    }
    let mut out = Listing::default();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((abs.clone(), 0));
    let mut read = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        if depth >= MAX_DEPTH {
            continue;
        }
        // Past the deadline git can answer nothing, and a list assembled without
        // asking is not a complete answer (Go stops with the context error).
        if Instant::now() >= deadline {
            out.truncated = true;
            break;
        }
        out.watch.push(dir.to_string_lossy().into_owned());
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        read += 1;
        if read > MAX_DIRS {
            out.truncated = true;
            break;
        }
        // Go's ReadDir answers sorted by name; without the same order the kept
        // list would depend on the directory's own layout.
        let mut names: Vec<std::fs::DirEntry> = entries.filter_map(|e| e.ok()).collect();
        names.sort_by_key(|e| e.file_name());
        for entry in names {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() || file_type.is_symlink() {
                continue;
            }
            let child = dir.join(entry.file_name());
            if let Some(repo) = top_of_its_own_tree(&child, deadline) {
                out.present
                    .push(git_marker(&child).to_string_lossy().into_owned());
                if out.repos.len() >= MAX_REPOS {
                    out.truncated = true;
                    continue;
                }
                out.repos.push(Found {
                    dir: to_slash(&child.strip_prefix(abs.as_path()).unwrap_or(Path::new(""))),
                    repo,
                });
                continue;
            }
            out.watch.push(child.to_string_lossy().into_owned());
            queue.push_back((child, depth + 1));
        }
    }
    out.repos.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(out)
}

/// Opens `dir` and keeps it only when the work tree git resolved is `dir` itself:
/// a folder inside some other repository resolves to that one and is not a
/// repository of its own (Go `topOfItsOwnTree`).
fn top_of_its_own_tree(dir: &Path, deadline: Instant) -> Option<Repo> {
    std::fs::symlink_metadata(git_marker(dir)).ok()?;
    let repo = Repo::open(dir, Some(deadline)).ok()?;
    let real = real_path(&dir.to_string_lossy())?;
        same_tree(&real.to_string_lossy(), &repo.work_tree).then_some(repo)
}

fn git_marker(dir: &Path) -> PathBuf {
    dir.join(".git")
}

fn to_slash(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// What one path looked like when a search finished (Go `watch`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    exists: bool,
    modified: Option<SystemTime>,
}

fn stamp(path: &str) -> Stamp {
    match std::fs::symlink_metadata(path) {
        Ok(info) => Stamp {
            exists: true,
            modified: info.modified().ok(),
        },
        Err(_) => Stamp {
            exists: false,
            modified: None,
        },
    }
}

/// Answers [`discover`] for one workspace and keeps the answer until the
/// workspace's structure changes. The structure is the directories the search met:
/// a repository appearing or going away changes the modification time of a
/// directory the search read or listed, and one stat of each is far cheaper than
/// asking git about every candidate again (Go `Finder`).
#[derive(Default)]
pub struct Finder {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    root: String,
    result: Listing,
    watched: HashMap<String, Stamp>,
    present: HashMap<String, bool>,
    valid: bool,
    /// How many times the search itself ran, so a cached answer is provably one.
    runs: usize,
}

impl Finder {
    /// A cache that starts empty, for one workspace's reads.
    pub fn new() -> Self {
        Self::default()
    }

    /// [`discover`] through the cache: the kept answer while every watched
    /// directory and every repository marker is as it was.
    pub fn find(&self, root: &Path, deadline: Option<Instant>) -> Result<Listing, Unrooted> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let key = root.to_string_lossy().into_owned();
        if state.valid && state.root == key && unchanged(&state) {
            return Ok(state.result.clone());
        }
        state.runs += 1;
        let result = discover(root, deadline)?;
        let watched: Vec<String> = result.watch.clone();
        let present: Vec<String> = result.present.clone();
        state.root = key;
        state.result = result.clone();
        state.valid = false;
        state.watched.clear();
        state.present.clear();
        if !watched.is_empty() && watched.len() + present.len() <= MAX_WATCHED {
            for path in &watched {
                state.watched.insert(path.clone(), stamp(path));
            }
            for path in &present {
                state.present.insert(path.clone(), stamp(path).exists);
            }
            state.valid = true;
        }
        Ok(result)
    }

    /// How many searches the folder has actually run (Go `Finder.runs`).
    pub fn runs(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .runs
    }
}

/// Whether every path the cached answer was taken from still looks as it did.
fn unchanged(state: &State) -> bool {
    state
        .present
        .iter()
        .all(|(path, was)| stamp(path).exists == *was)
        && state
            .watched
            .iter()
            .all(|(path, was)| stamp(path) == *was)
}
