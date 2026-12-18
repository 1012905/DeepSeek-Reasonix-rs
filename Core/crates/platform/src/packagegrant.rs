//! The Windows app-package grants that stop a packaged Studio's sandboxed
//! children from loading (docs/contracts/host.md §5.2). The strip works on the
//! directory the stated application runs from and on no other tree.
//!
//! Port of Go `internal/platform/packagegrant`. Non-Windows platforms have no
//! app-package access entries, so nothing is there to remove; Windows needs the
//! security-descriptor calls of a platform binding this workspace does not
//! carry, so that arm refuses by name rather than reporting an empty pass.

use std::io::Write;
use std::path::Path;

use serde::Serialize;

/// What one strip pass changed and what it could not finish. Every list is
/// present even when empty: the shell reads the line as structure, and a null
/// would be a third answer it has to guess about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub stripped: Vec<String>,
    pub refused: Vec<Failure>,
    pub unread: Vec<Failure>,
}

/// One object the pass could not finish. `reason` is for the log; the wire
/// shape carries the path alone (Go `json:"-"` on the error).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failure {
    pub path: String,
    #[serde(skip)]
    pub reason: String,
}

#[derive(Debug, thiserror::Error)]
pub enum StripError {
    #[error("the application directory could not be read: {0}")]
    Unread(String),
    #[error("the application directory is not a directory")]
    NotDirectory,
    #[error("package-grant stripping is not wired for this platform")]
    Unwired,
}

impl Report {
    pub fn empty() -> Self {
        Self {
            stripped: Vec::new(),
            refused: Vec::new(),
            unread: Vec::new(),
        }
    }

    /// One JSON line, newline-terminated, in Go's field order.
    pub fn write_line(&self, out: &mut dyn Write) -> std::io::Result<()> {
        let body = serde_json::to_string(self)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidInput, err))?;
        out.write_all(body.as_bytes())?;
        out.write_all(b"\n")
    }
}

/// Removes the package grants from `root` and everything under it.
pub fn strip(root: &Path) -> Result<Report, StripError> {
    strip_platform(root)
}

#[cfg(not(windows))]
fn strip_platform(root: &Path) -> Result<Report, StripError> {
    match std::fs::metadata(root) {
        Err(err) => Err(StripError::Unread(err.to_string())),
        Ok(meta) if !meta.is_dir() => Err(StripError::NotDirectory),
        Ok(_) => Ok(Report::empty()),
    }
}

#[cfg(windows)]
fn strip_platform(root: &Path) -> Result<Report, StripError> {
    // The refusal is checked before the walk so an unwired machine never
    // reports a pass over a tree it did not touch.
    match std::fs::metadata(root) {
        Err(err) => Err(StripError::Unread(err.to_string())),
        Ok(meta) if !meta.is_dir() => Err(StripError::NotDirectory),
        Ok(_) => Err(StripError::Unwired),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::tempdir;

    #[test]
    fn the_report_always_carries_all_three_lists() {
        let mut out = Vec::new();
        Report::empty().write_line(&mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"stripped\":[],\"refused\":[],\"unread\":[]}\n"
        );
    }

    #[test]
    fn a_failure_carries_its_path_and_not_its_reason() {
        let report = Report {
            stripped: vec!["C:/app/a.exe".to_string()],
            refused: vec![Failure {
                path: "C:/app/b.dll".to_string(),
                reason: "access denied".to_string(),
            }],
            unread: Vec::new(),
        };
        let mut out = Vec::new();
        report.write_line(&mut out).unwrap();
        let body = String::from_utf8(out).unwrap();
        assert!(
            body.contains("\"refused\":[{\"path\":\"C:/app/b.dll\"}]"),
            "{body}"
        );
        assert!(!body.contains("access denied"), "{body}");
    }

    #[cfg(not(windows))]
    #[test]
    fn a_directory_here_changes_nothing() {
        let dir = tempdir();
        let report = strip(dir.path()).unwrap();
        assert_eq!(report, Report::empty());
    }

    #[cfg(not(windows))]
    #[test]
    fn a_file_is_not_a_tree_to_strip() {
        let dir = tempdir();
        let file = dir.path().join("app.exe");
        std::fs::write(&file, b"x").unwrap();
        assert!(matches!(strip(&file), Err(StripError::NotDirectory)));
    }

    #[cfg(windows)]
    #[test]
    fn the_unwired_machine_refuses_by_name() {
        let dir = tempdir();
        assert!(matches!(strip(dir.path()), Err(StripError::Unwired)));
    }

    #[test]
    fn a_directory_that_is_not_there_is_named_as_unread() {
        let dir = tempdir();
        let missing = dir.path().join("nothing");
        assert!(matches!(strip(&missing), Err(StripError::Unread(_))));
    }
}
