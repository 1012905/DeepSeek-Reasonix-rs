//! Session and config import through the `reasonix-rs` CLI.
//!
//! The CLI owns session-id deduplication, per-record corruption skipping, and
//! the high-version schema guard. The bootstrap only invokes it, parses the
//! reported counts, and applies the deletion gate: zero failures and the
//! imported-plus-skipped count matching the source record count.

use std::path::{Path, PathBuf};

use crate::target::CLI_BIN;
use crate::uninstall::CommandRunner;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub imported: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Source record count reported by the CLI, when it publishes one.
    pub reported_source: Option<usize>,
    pub raw: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("import exited with {code}: {detail}")]
    ImportFailed { code: i32, detail: String },
}

/// Locates the CLI: bundled beside the target install first, then `PATH`.
pub fn resolve_cli(target_dir: &Path) -> Option<PathBuf> {
    for candidate in [
        target_dir.join("bin").join(format!("{CLI_BIN}.exe")),
        target_dir.join(format!("{CLI_BIN}.exe")),
    ] {
        if candidate.exists() {
            return Some(candidate);
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(';') {
            let candidate = Path::new(dir).join(format!("{CLI_BIN}.exe"));
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Runs `reasonix-rs import --from <backup>` and parses its count report.
pub fn run_import(
    cli: &Path,
    backup_root: &Path,
    dry_run: bool,
    runner: &dyn CommandRunner,
) -> Result<ImportSummary, ImportError> {
    let mut args = vec![
        "import".to_string(),
        "--from".to_string(),
        backup_root.to_string_lossy().into_owned(),
    ];
    if dry_run {
        args.push("--dry-run".to_string());
    }
    let result = runner
        .run(cli.to_string_lossy().as_ref(), &args)
        .map_err(|detail| ImportError::ImportFailed { code: -1, detail })?;
    if result.code != 0 {
        return Err(ImportError::ImportFailed {
            code: result.code,
            detail: tail(&result.stderr),
        });
    }
    Ok(parse_report(&result.stdout))
}

/// The deletion gate derived from the import report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportGate {
    /// Zero failures and record counts match the source.
    Pass,
    /// At least one record failed to import.
    FailedRecords,
    /// Imported plus skipped does not match the source record count.
    CountMismatch,
}

pub fn gate(summary: &ImportSummary, source_sessions: usize) -> ImportGate {
    if summary.failed > 0 {
        return ImportGate::FailedRecords;
    }
    let source = summary.reported_source.unwrap_or(source_sessions);
    if summary.imported + summary.skipped != source {
        return ImportGate::CountMismatch;
    }
    ImportGate::Pass
}

fn parse_report(stdout: &str) -> ImportSummary {
    let mut summary = ImportSummary {
        raw: stdout.to_string(),
        ..Default::default()
    };
    for line in stdout.lines() {
        let Some((key, value)) = line.split_once(':').or_else(|| line.split_once('=')) else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"');
        let Ok(count) = value.parse::<usize>() else {
            continue;
        };
        match key {
            "imported" => summary.imported = count,
            "skipped" => summary.skipped = count,
            "failed" => summary.failed = count,
            "sessions" | "source" => summary.reported_source = Some(count),
            _ => {}
        }
    }
    summary
}

fn tail(stderr: &str) -> String {
    stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uninstall::CommandOutput;

    struct ScriptedRunner {
        output: CommandOutput,
    }

    impl ScriptedRunner {
        fn new(code: i32, stdout: &str) -> Self {
            Self {
                output: CommandOutput {
                    code,
                    stdout: stdout.to_string(),
                    stderr: String::new(),
                },
            }
        }
    }

    impl CommandRunner for ScriptedRunner {
        fn run(&self, _program: &str, _args: &[String]) -> Result<CommandOutput, String> {
            Ok(self.output.clone())
        }
    }

    #[test]
    fn parses_import_counts_from_report() {
        let runner = ScriptedRunner::new(0, "imported: 4\nskipped: 1\nfailed: 0\nsessions: 5\n");
        let summary = run_import(
            Path::new("reasonix-rs"),
            Path::new("backup"),
            false,
            &runner,
        )
        .expect("import runs");
        assert_eq!(summary.imported, 4);
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.failed, 0);
        assert_eq!(summary.reported_source, Some(5));
        assert_eq!(gate(&summary, 5), ImportGate::Pass);
    }

    #[test]
    fn failed_records_fail_the_gate() {
        let summary = ImportSummary {
            imported: 3,
            skipped: 0,
            failed: 1,
            reported_source: None,
            raw: String::new(),
        };
        assert_eq!(gate(&summary, 4), ImportGate::FailedRecords);
    }

    #[test]
    fn count_mismatch_fails_the_gate() {
        let summary = ImportSummary {
            imported: 2,
            skipped: 1,
            failed: 0,
            reported_source: Some(5),
            raw: String::new(),
        };
        assert_eq!(gate(&summary, 5), ImportGate::CountMismatch);
    }

    #[test]
    fn non_zero_exit_is_an_import_failure() {
        let runner = ScriptedRunner::new(1, "");
        let err = run_import(
            Path::new("reasonix-rs"),
            Path::new("backup"),
            false,
            &runner,
        )
        .unwrap_err();
        assert!(matches!(err, ImportError::ImportFailed { code: 1, .. }));
    }
}
