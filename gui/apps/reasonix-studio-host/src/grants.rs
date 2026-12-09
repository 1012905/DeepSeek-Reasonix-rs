//! `-strip-package-grants` (docs/contracts/host.md §5.2): the exit codes the
//! supervisor reads and the one JSON line the shell parses, over the directory
//! the stated application runs from. No other tree is this flag's to change.

use std::io::Write;
use std::path::Path;

use reasonix_assembly::grants::{GrantReport, StripError};

/// The pass finished and reported: whatever it changed is in the line.
pub const EXIT_REPORTED: i32 = 0;
/// The pass could not be run, or its report could not be written.
pub const EXIT_FAILED: i32 = 1;
/// argv named no application, so nothing was read and stdout stayed empty.
pub const EXIT_NO_APPLICATION: i32 = 2;

/// Runs the mode with the platform's own pass.
pub fn run(app: &Path, out: &mut dyn Write, logs: &mut dyn Write) -> i32 {
    strip(app, out, logs, &reasonix_assembly::grants::strip)
}

pub fn strip(
    app: &Path,
    out: &mut dyn Write,
    logs: &mut dyn Write,
    pass: &dyn Fn(&Path) -> Result<GrantReport, StripError>,
) -> i32 {
    let root = match reasonix_assembly::grants::application_dir(app) {
        Ok(root) => root,
        Err(err) => {
            let _ = writeln!(logs, "strip-package-grants: {err}");
            return EXIT_NO_APPLICATION;
        }
    };
    let report = match pass(&root) {
        Ok(report) => report,
        Err(err) => {
            let _ = writeln!(logs, "strip-package-grants: {err}");
            return EXIT_FAILED;
        }
    };
    for refused in &report.refused {
        let _ = writeln!(
            logs,
            "strip-package-grants: kept a grant at {}: {}",
            refused.path, refused.reason
        );
    }
    for unread in &report.unread {
        let _ = writeln!(
            logs,
            "strip-package-grants: could not read {}: {}",
            unread.path, unread.reason
        );
    }
    if report.write_line(out).is_err() {
        return EXIT_FAILED;
    }
    EXIT_REPORTED
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_assembly::grants::GrantFailure;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/tmp/host-grants")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ok(_root: &Path) -> Result<GrantReport, StripError> {
        Ok(GrantReport::empty())
    }

    #[test]
    fn only_an_application_is_answered_for() {
        let dir = scratch("nothing");
        let exe = dir.join("Reasonix Studio.exe");
        std::fs::write(&exe, b"x").unwrap();
        for (name, app) in [
            ("no application", PathBuf::new()),
            ("a path that is nothing", dir.join("missing.exe")),
            ("a directory", dir.clone()),
        ] {
            let mut out = Vec::new();
            let mut logs = Vec::new();
            let code = strip(&app, &mut out, &mut logs, &ok);
            assert_eq!(code, EXIT_NO_APPLICATION, "{name}: code={code}");
            assert!(
                out.is_empty(),
                "{name}: stdout wrote {:?}",
                String::from_utf8_lossy(&out)
            );
            assert!(
                !logs.is_empty(),
                "{name}: a refusal that says nothing is undiagnosable"
            );
        }
    }

    #[test]
    fn the_report_is_one_line_and_always_three_lists() {
        let dir = scratch("clean");
        let exe = dir.join("Reasonix Studio.exe");
        std::fs::write(&exe, b"x").unwrap();
        let mut out = Vec::new();
        let mut logs = Vec::new();
        assert_eq!(strip(&exe, &mut out, &mut logs, &ok), EXIT_REPORTED);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"stripped\":[],\"refused\":[],\"unread\":[]}\n"
        );
        assert!(logs.is_empty(), "logs: {}", String::from_utf8_lossy(&logs));
    }

    #[test]
    fn the_pass_works_on_the_applications_own_directory() {
        let dir = scratch("root");
        let exe = dir.join("bin").join("host.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"x").unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(PathBuf::new()));
        let captured = seen.clone();
        let record = move |root: &Path| -> Result<GrantReport, StripError> {
            *captured.lock().unwrap() = root.to_path_buf();
            Ok(GrantReport::empty())
        };
        let mut out = Vec::new();
        let mut logs = Vec::new();
        assert_eq!(strip(&exe, &mut out, &mut logs, &record), EXIT_REPORTED);
        let seen = seen.lock().unwrap().clone();
        assert_eq!(
            std::fs::canonicalize(&seen).unwrap(),
            std::fs::canonicalize(dir.join("bin")).unwrap()
        );
        assert!(
            !seen.to_string_lossy().starts_with("\\\\?\\"),
            "the pass names the tree the shell recognises: {seen:?}"
        );
    }

    #[test]
    fn a_refused_pass_exits_one_and_writes_no_line() {
        let dir = scratch("refused");
        let exe = dir.join("host.exe");
        std::fs::write(&exe, b"x").unwrap();
        let fails = |_root: &Path| -> Result<GrantReport, StripError> {
            Err(StripError::Unread("the tree is held".to_string()))
        };
        let mut out = Vec::new();
        let mut logs = Vec::new();
        assert_eq!(strip(&exe, &mut out, &mut logs, &fails), EXIT_FAILED);
        assert!(out.is_empty());
        assert!(String::from_utf8_lossy(&logs).contains("the tree is held"));
    }

    #[test]
    fn a_grant_that_stayed_is_said_and_still_reported() {
        let dir = scratch("partial");
        let exe = dir.join("host.exe");
        std::fs::write(&exe, b"x").unwrap();
        let partial = |_root: &Path| -> Result<GrantReport, StripError> {
            Ok(GrantReport {
                stripped: vec!["C:/app/a.dll".to_string()],
                refused: vec![GrantFailure {
                    path: "C:/app/b.dll".to_string(),
                    reason: "access denied".to_string(),
                }],
                unread: vec![GrantFailure {
                    path: "C:/app/c".to_string(),
                    reason: "not readable".to_string(),
                }],
            })
        };
        let mut out = Vec::new();
        let mut logs = Vec::new();
        assert_eq!(strip(&exe, &mut out, &mut logs, &partial), EXIT_REPORTED);
        let body = String::from_utf8(out).unwrap();
        assert!(
            body.starts_with(
                "{\"stripped\":[\"C:/app/a.dll\"],\"refused\":[{\"path\":\"C:/app/b.dll\"}]"
            ),
            "{body}"
        );
        let logs = String::from_utf8(logs).unwrap();
        assert!(
            logs.contains("kept a grant at C:/app/b.dll: access denied"),
            "{logs}"
        );
        assert!(
            logs.contains("could not read C:/app/c: not readable"),
            "{logs}"
        );
    }
}
