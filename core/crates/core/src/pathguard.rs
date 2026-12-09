//! Containment checks for paths admitted under a workspace root.
//!
//! Two layers: a lexical segment-boundary check, then a real-path resolution
//! through the filesystem so a symlink that points outside the root cannot
//! slip past the lexical layer. A path that does not exist on disk yet is
//! checked lexically only: a missing component cannot have been reached
//! through an existing link.

use std::path::{Component, Path, PathBuf};

/// Why a containment check refused a path. The identity travels with the
/// variant; the message prose is diagnostics only.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathGuardError {
    /// The resolved path leaves the root (lexical or real-path escape).
    #[error("path {candidate:?} escapes root {root:?}: {reason}")]
    Escapes {
        root: String,
        candidate: String,
        reason: String,
    },
    /// A path under the root could not be read back from the filesystem.
    #[error("path {candidate:?} under root {root:?} is unreadable: {reason}")]
    Unreadable {
        root: String,
        candidate: String,
        reason: String,
    },
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::RootDir | Component::Prefix(_) => {
                parts.push(comp.as_os_str().to_os_string());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(seg) => parts.push(seg.to_os_string()),
        }
    }
    let mut out = PathBuf::new();
    for part in parts {
        out.push(part);
    }
    out
}

/// Whether two path components match at the same position. Normal segments
/// compare case-insensitively on Windows, where the volume is case-insensitive
/// by default; prefixes and root markers stay strict on every platform.
fn components_match(a: &Component, b: &Component) -> bool {
    match (a, b) {
        (Component::Normal(a), Component::Normal(b)) => {
            #[cfg(windows)]
            {
                a.eq_ignore_ascii_case(b)
            }
            #[cfg(not(windows))]
            {
                a == b
            }
        }
        _ => a == b,
    }
}

/// Whether `child` resolves lexically inside `root`, at a segment boundary so
/// a sibling prefix (`root` vs `root-evil`) cannot match.
pub fn lexical_within(root: &Path, child: &Path) -> bool {
    let root = normalize_lexical(root);
    let child = normalize_lexical(child);
    if child == root {
        return true;
    }
    let root_components: Vec<_> = root.components().collect();
    let child_components: Vec<_> = child.components().collect();
    child_components.len() > root_components.len()
        && child_components[..root_components.len()]
            .iter()
            .zip(root_components.iter())
            .all(|(child, root)| components_match(child, root))
}

/// Joins a candidate onto the root when it is relative; absolute paths stand.
pub fn resolve_under(root: &Path, candidate: &Path) -> PathBuf {
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    }
}

/// Containment check that follows real links.
///
/// Lexical check first; when both the root and the resolved candidate exist on
/// disk, both are canonicalized and the real paths are compared. A symlink (or
/// chain of links) that resolves outside the root is refused.
pub fn real_within(root: &Path, candidate: &Path) -> Result<(), PathGuardError> {
    let resolved = resolve_under(root, candidate);
    if !lexical_within(root, &resolved) {
        return Err(PathGuardError::Escapes {
            root: root.display().to_string(),
            candidate: candidate.display().to_string(),
            reason: "lexical path leaves the root".into(),
        });
    }
    if root.exists() && resolved.exists() {
        let real_root = std::fs::canonicalize(root).map_err(|err| PathGuardError::Unreadable {
            root: root.display().to_string(),
            candidate: candidate.display().to_string(),
            reason: err.to_string(),
        })?;
        let real_cand =
            std::fs::canonicalize(&resolved).map_err(|err| PathGuardError::Unreadable {
                root: root.display().to_string(),
                candidate: candidate.display().to_string(),
                reason: err.to_string(),
            })?;
        if !lexical_within(&real_root, &real_cand) {
            return Err(PathGuardError::Escapes {
                root: root.display().to_string(),
                candidate: candidate.display().to_string(),
                reason: "resolved real path leaves the root (symlink escape)".into(),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexical_table_rejects_sibling_prefixes_and_dotdot() {
        let root = Path::new("/workspace");
        assert!(lexical_within(root, Path::new("/workspace/a/b")));
        assert!(lexical_within(root, Path::new("/workspace")));
        assert!(!lexical_within(root, Path::new("/workspace-evil/x")));
        assert!(!lexical_within(root, Path::new("/etc/passwd")));
        assert!(!lexical_within(root, Path::new("/workspace/../etc")));
        assert!(!lexical_within(root, Path::new("/workspace/./../etc")));
    }

    #[test]
    fn real_dirs_inside_the_root_pass_and_outside_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        let nested = root.join("src").join("deep");
        std::fs::create_dir_all(&nested).expect("nested dir");
        let outside = dir.path().join("elsewhere");
        std::fs::create_dir_all(&outside).expect("outside dir");

        assert!(real_within(&root, Path::new("src/deep")).is_ok());
        assert!(real_within(&root, &nested).is_ok());

        let escaped = real_within(&root, &outside).expect_err("outside refused");
        assert!(
            matches!(escaped, PathGuardError::Escapes { .. }),
            "{escaped:?}"
        );
        let dotdot =
            real_within(&root, Path::new("../../elsewhere")).expect_err("dotdot escape refused");
        assert!(
            matches!(dotdot, PathGuardError::Escapes { .. }),
            "{dotdot:?}"
        );
    }

    #[test]
    fn a_missing_candidate_is_checked_lexically_only() {
        let root = std::env::temp_dir().join("reasonix-pathguard-missing-root");
        // Neither side exists: no filesystem read may be attempted, and a
        // lexical escape still refuses.
        assert!(real_within(&root, Path::new("does/not/exist")).is_ok());
        let escaped = real_within(&root, Path::new("../../etc")).expect_err("lexical escape");
        assert!(matches!(escaped, PathGuardError::Escapes { .. }));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_leaving_the_root_is_refused_on_real_path() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root dir");
        let outside = dir.path().join("secret-outside");
        std::fs::create_dir_all(&outside).expect("outside dir");
        let link = root.join("link-out");
        symlink(&outside, &link).expect("symlink created");

        let err = real_within(&root, &link).expect_err("symlink escape refused");
        assert!(matches!(err, PathGuardError::Escapes { .. }), "{err:?}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_mixed_case_segment_casing_stays_inside_the_root() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        let nested = root.join("sub").join("deep");
        std::fs::create_dir_all(&nested).expect("nested dir");

        // NTFS segments compare case-insensitively: the same directory spelled
        // with different casing must not read as an escape.
        let mixed = dir.path().join("WS").join("SUB").join("deep");
        assert!(real_within(&root, &mixed).is_ok());

        // A sibling prefix that merely collides in case still escapes.
        let sibling = dir.path().join("ws-evil");
        std::fs::create_dir_all(&sibling).expect("sibling dir");
        assert!(matches!(
            real_within(&root, &sibling),
            Err(PathGuardError::Escapes { .. })
        ));
    }

    #[cfg(windows)]
    #[test]
    fn windows_verbatim_prefix_absolute_path_cannot_bypass_the_fence() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root dir");
        let outside = dir.path().join("secret-outside");
        std::fs::create_dir_all(&outside).expect("outside dir");
        let verbatim_outside = std::fs::canonicalize(&outside).expect("canonical outside");

        let err = real_within(&root, &verbatim_outside).expect_err("verbatim outside refused");
        assert!(matches!(err, PathGuardError::Escapes { .. }), "{err:?}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_bare_drive_and_drive_relative_paths_are_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root dir");
        let drive = root
            .components()
            .find_map(|comp| match comp {
                Component::Prefix(_) => Some(comp.as_os_str().to_owned()),
                _ => None,
            })
            .expect("drive prefix");

        let drive_str = drive.to_string_lossy().into_owned();
        let bare = PathBuf::from(&drive);
        let drive_relative = PathBuf::from(format!("{drive_str}foo"));
        for candidate in [bare, drive_relative] {
            let err = real_within(&root, &candidate).expect_err("drive-relative refused");
            assert!(
                matches!(err, PathGuardError::Escapes { .. }),
                "{candidate:?} {err:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_junction_leaving_the_root_is_refused_on_the_real_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root dir");
        let outside = dir.path().join("secret-outside");
        std::fs::create_dir_all(&outside).expect("outside dir");
        let link = root.join("link-out");

        let status = std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .status()
            .expect("create junction");
        if !status.success() {
            eprintln!(
                "junction creation unavailable; link-escape covered by the Unix symlink test"
            );
            return;
        }

        let err = real_within(&root, &link).expect_err("junction escape refused");
        assert!(matches!(err, PathGuardError::Escapes { .. }), "{err:?}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_symlink_outside_escape_is_refused_when_links_are_allowed() {
        use std::os::windows::fs::symlink_dir;

        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root dir");
        let outside = dir.path().join("secret-outside");
        std::fs::create_dir_all(&outside).expect("outside dir");
        let link = root.join("link-out");

        match symlink_dir(&outside, &link) {
            Ok(()) => {
                let err = real_within(&root, &link).expect_err("symlink escape refused");
                assert!(matches!(err, PathGuardError::Escapes { .. }), "{err:?}");
            }
            Err(err) => {
                // Symlink creation needs developer mode or elevation; the
                // privilege-free junction test covers real-path link escape.
                eprintln!("symlink creation unavailable ({err}); recorded as a Windows gap");
            }
        }
    }
}
