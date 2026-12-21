//! Durable, Git-backed workspaces for parallel delivery sessions (Go
//! `internal/platform/worktree`). Worktrees live under Reasonix-managed
//! storage, never inside the source repository, and a published worktree is
//! never deleted automatically.
//!
//! This is the machine only: it mounts no route and answers no request. The
//! serve surface (`POST /workspace`, the prepare trio, the lease rebind) is the
//! follow-up slice that consumes [inspect], [sources], [create_from],
//! [create_from_progress], [discard_unpublished], [is_managed_path] and
//! [project_root].
//!
//! Every git invocation is bounded twice: the caller's outer deadline caps the
//! whole operation, and each call's own timeout (`git_timeout`) caps the single
//! command, the same two layers Go's `runGit` builds from the parent context.

use std::path::{Path, PathBuf};

mod apply_ancestors;
mod apply_paths;
mod candidate;
mod create;
mod error;
mod gate;
mod identity;
mod inspect;
mod literal_paths;
mod project;
mod rollback;
mod run;
mod source;

#[cfg(test)]
mod tests;

pub use apply_paths::{FileStat, write_changes};
pub use candidate::{Candidate, Change, Snapshot};
pub use create::{CreateError, create, create_from, create_from_progress};
pub use error::WorktreeError;
pub use inspect::inspect;
pub use project::project_root;
pub use rollback::discard_unpublished;
pub use source::sources;

/// Whether a project can be isolated with Git worktree (Go `Availability`).
/// `reason` is the producer's sentence for a person; the typed identity lives
/// in [`WorktreeError`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Availability {
    pub available: bool,
    pub reason: String,
    pub repo_root: String,
    pub branch: String,
    pub source_dirty: bool,
}

/// One newly created isolated delivery workspace (Go `Result`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateResult {
    pub workspace_root: String,
    pub worktree_root: String,
    pub source_root: String,
    pub branch: String,
    pub head: String,
    pub source_dirty: bool,
}

/// The stages the worktree owner has actually entered (Go `Progress`). The
/// machine reports [`PHASE_CREATING`] and [`PHASE_CHECKING_OUT`]; the serve
/// layer names its own phases around these calls.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub phase: String,
    pub branch: String,
    pub workspace_root: String,
}

pub const PHASE_CREATING: &str = "creating";
pub const PHASE_CHECKING_OUT: &str = "checking_out";

/// A local branch or a remote-tracking branch, never a checkout action (Go
/// `Source`). The `ref` spelling is Go's wire name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Source {
    pub r#ref: String,
    pub name: String,
    pub remote: bool,
    pub current: bool,
}

/// Whether `path` belongs to Reasonix's durable worktree storage (Go
/// `IsManagedPath`). A lexical UI identity check, not an authorization
/// boundary.
pub fn is_managed_path(path: &str, managed_root: &str) -> bool {
    let path = path.trim();
    let managed_root = managed_root.trim();
    if path.is_empty() || managed_root.is_empty() {
        return false;
    }
    let (Some(abs_path), Some(abs_managed)) = (
        crate::git::absolute(Path::new(path)),
        crate::git::absolute(Path::new(managed_root)),
    ) else {
        return false;
    };
    let Ok(rel) = abs_path.strip_prefix(&abs_managed) else {
        return false;
    };
    // The storage root itself is not one of its managed checkouts (Go's
    // `rel == "."` arm; `strip_prefix` of a path by itself is empty).
    !rel.as_os_str().is_empty()
}

/// Go `filepath.FromSlash`, so a git-spelled path meets the filesystem in its
/// own separators.
pub(crate) fn from_slash(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        path.to_owned()
    }
}

/// Joins one root and slash-spelled components into a native path, cleaned
/// the way Go's `filepath.Join` cleans its result.
pub(crate) fn join(root: &str, parts: &[&str]) -> PathBuf {
    let mut out = PathBuf::from(root);
    for part in parts {
        out.push(from_slash(part));
    }
    crate::path_clean::clean_lexical(&out)
}

/// Go `filepath.Dir`: the parent's spelling, `.` when a relative path has no
/// parent, and the path itself when it is a rooted top.
pub(crate) fn parent_go(path: &str) -> String {
    match Path::new(path).parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_string_lossy().into_owned(),
        Some(_) => ".".to_owned(),
        None => path.to_owned(),
    }
}

/// Go `filepath.Base`.
pub(crate) fn base_go(path: &str) -> String {
    match Path::new(path).file_name() {
        Some(base) => base.to_string_lossy().into_owned(),
        None => path.to_owned(),
    }
}

/// Whether `path` is local the way Go's `filepath.IsLocal` reads a path this
/// machine derives by hand: non-empty, not an escape, not absolute, and on
/// Windows not a reserved device name.
pub(crate) fn is_local(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    if path == ".." || path.starts_with("../") || path.starts_with("..\\") {
        return false;
    }
    if Path::new(path).is_absolute() {
        return false;
    }
    if cfg!(windows) {
        let stem = path.split(['/', '\\']).next().unwrap_or(path);
        let upper = stem.split('.').next().unwrap_or(stem).to_uppercase();
        if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (upper.len() == 4
                && (upper.starts_with("COM") || upper.starts_with("LPT"))
                && upper.as_bytes()[3].is_ascii_digit()
                && upper.as_bytes()[3] != b'0')
        {
            return false;
        }
    }
    true
}

/// Go `filepath.Rel` for the pairs this machine meets: the lexical relative
/// spelling of `target` under `base`, `.` for the same path, `None` where Go
/// errors (a sibling, a different volume).
pub(crate) fn go_rel(base: &str, target: &str) -> Option<String> {
    let rel = Path::new(target)
        .strip_prefix(Path::new(base))
        .ok()?
        .to_string_lossy()
        .into_owned();
    Some(if rel.is_empty() { ".".to_owned() } else { rel })
}

#[cfg(test)]
mod type_tests {
    use super::*;

    #[test]
    fn managed_path_boundary() {
        let base = crate::test_support::tempdir();
        let managed = base.path().join("worktrees");
        let inside = managed.join("repo").join("id");
        let sibling = base.path().join("worktrees-backup");
        let managed_text = managed.to_string_lossy().into_owned();
        assert!(is_managed_path(&inside.to_string_lossy(), &managed_text));
        assert!(!is_managed_path(&managed_text, &managed_text));
        assert!(!is_managed_path(&sibling.to_string_lossy(), &managed_text));
    }

    #[test]
    fn local_reads_the_spellings_this_machine_derives() {
        assert!(is_local("packages/app") || !cfg!(windows));
        assert!(is_local("packages"));
        assert!(!is_local(""));
        assert!(!is_local(".."));
        assert!(!is_local("../out"));
        if cfg!(windows) {
            assert!(!is_local("\\\\host\\share"));
            assert!(!is_local("CON"));
            assert!(!is_local("lpt1.txt"));
            assert!(!is_local("com0"));
            assert!(is_local("com10"));
            assert!(is_local("com9"));
        }
    }

    #[test]
    fn parent_and_base_read_like_go() {
        assert_eq!(parent_go("a/b"), "a");
        assert_eq!(parent_go("a"), ".");
        assert_eq!(parent_go("a/b/c.txt"), "a/b");
        assert_eq!(base_go("a/b/c.txt"), "c.txt");
        assert_eq!(base_go("a/b"), "b");
        if cfg!(windows) {
            assert_eq!(parent_go("C:\\"), "C:\\");
            assert_eq!(base_go("C:\\repo"), "repo");
        } else {
            assert_eq!(parent_go("/"), "/");
            assert_eq!(base_go("/repo"), "repo");
        }
    }

    #[test]
    fn go_rel_answers_the_containment_pairs() {
        assert_eq!(go_rel("a", "a/b/c").as_deref(), Some("b/c"));
        assert_eq!(go_rel("a", "a").as_deref(), Some("."));
        assert_eq!(go_rel("a", "b"), None);
        assert_eq!(go_rel("a/b", "a/c"), None);
    }

    #[test]
    fn from_slash_spells_the_native_separator() {
        assert_eq!(
            from_slash("a/b"),
            if cfg!(windows) { "a\\b" } else { "a/b" }
        );
        let joined = join("root", &["a/b", "c.txt"]);
        assert!(
            joined.ends_with("c.txt"),
            "the last component lands at the end: {joined:?}"
        );
    }
}
