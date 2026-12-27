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

pub use self::identity::{Identity, workspace_identity};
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
/// boundary; read over `filepath.Rel`, so Windows folds name case.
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
    let Some(rel) = go_rel(&abs_managed.to_string_lossy(), &abs_path.to_string_lossy()) else {
        return false;
    };
    rel != "." && rel != from_slash("..") && !rel.starts_with(&from_slash("../"))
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

/// Joins one root and slash-spelled components into a native path, cleaned the
/// way Go's `filepath.Join` cleans its result — including the native separator
/// spelling, which the lexical clean does not carry.
pub(crate) fn join(root: &str, parts: &[&str]) -> PathBuf {
    let mut out = PathBuf::from(root);
    for part in parts {
        out.push(from_slash(part));
    }
    let cleaned = crate::path_clean::clean_lexical(&out)
        .to_string_lossy()
        .into_owned();
    PathBuf::from(from_slash(&cleaned))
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

/// Go `filepath.Rel` for the paths this machine derives — absolute same-volume
/// pairs and simple relatives: the lexical spelling of `target` from `base`,
/// `.` for the same path, and `None` where Go errors (a different volume, or
/// one path rooted and the other not). Windows compares case-insensitively.
pub(crate) fn go_rel(base: &str, target: &str) -> Option<String> {
    let same = |a: &str, b: &str| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    let (base_vol, base_rest) = split_volume(&go_clean(base));
    let (targ_vol, targ_rest) = split_volume(&go_clean(target));
    if !same(&base_vol, &targ_vol) || base_rest.starts_with('/') != targ_rest.starts_with('/') {
        return None;
    }
    let base_parts: Vec<&str> = base_rest.split('/').filter(|p| !p.is_empty()).collect();
    let targ_parts: Vec<&str> = targ_rest.split('/').filter(|p| !p.is_empty()).collect();
    let mut common = 0;
    while common < base_parts.len()
        && common < targ_parts.len()
        && same(base_parts[common], targ_parts[common])
    {
        common += 1;
    }
    let mut rel: Vec<&str> = vec![".."; base_parts.len() - common];
    // Go errors when the climb would start from a surviving `..` element.
    if base_parts.get(common) == Some(&"..") {
        return None;
    }
    rel.extend(targ_parts[common..].iter().copied());
    if rel.is_empty() {
        return Some(".".to_owned());
    }
    Some(from_slash(&rel.join("/")))
}

/// Go `Clean` on slash form: `.` and empty elements drop, and `..` climbs a
/// component but never past the root of a rooted path.
fn go_clean(path: &str) -> String {
    let slash = path.replace('\\', "/");
    let rooted = slash.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in slash.split('/') {
        match part {
            "" | "." => {}
            ".." => match parts.last() {
                Some(&"..") => parts.push(".."),
                Some(_) => {
                    parts.pop();
                }
                None if !rooted => parts.push(".."),
                None => {}
            },
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if rooted {
        format!("/{joined}")
    } else if joined.is_empty() {
        String::new()
    } else {
        joined
    }
}

/// The volume prefix Go `VolumeName` cuts — a drive letter or a UNC share —
/// and what follows it.
fn split_volume(cleaned: &str) -> (String, String) {
    if let Some(rest) = cleaned.strip_prefix("//") {
        if let Some((host, after)) = rest.split_once('/')
            && let Some((share, tail)) = after.split_once('/')
        {
            return (format!("//{host}/{share}"), tail.to_owned());
        }
        return (String::new(), cleaned.to_owned());
    }
    let bytes = cleaned.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return (cleaned[..2].to_owned(), cleaned[2..].to_owned());
    }
    (String::new(), cleaned.to_owned())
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
            assert!(!is_local("com9"));
            assert!(is_local("com0"));
            assert!(is_local("com10"));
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
        assert_eq!(
            go_rel("a", "a/b/c").as_deref(),
            Some(from_slash("b/c").as_str())
        );
        assert_eq!(go_rel("a", "a").as_deref(), Some("."));
        assert_eq!(
            go_rel("a", "b").as_deref(),
            Some(from_slash("../b").as_str())
        );
        assert_eq!(
            go_rel("a/b", "a/c").as_deref(),
            Some(from_slash("../c").as_str())
        );
        assert_eq!(go_rel("a", ".").as_deref(), Some(".."));
        assert_eq!(go_rel(".", "a").as_deref(), Some("a"));
        assert_eq!(go_rel("/a", "/a/b").as_deref(), Some("b"));
        if cfg!(windows) {
            assert_eq!(go_rel("C:/a", "D:/a"), None);
        } else {
            assert_eq!(go_rel("/a", "a"), None);
        }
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
