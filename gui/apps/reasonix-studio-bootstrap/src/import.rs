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

/// Runs `reasonix-rs import --from <source>` and parses its count report.
///
/// `source_dir` points at one backed-up legacy root (a `backup-<stamp>/<label>`
/// subdir), because the CLI reads its importable entries directly under the
/// source root rather than one level deeper.
pub fn run_import(
    cli: &Path,
    source_dir: &Path,
    dry_run: bool,
    env: &[(String, String)],
    runner: &dyn CommandRunner,
) -> Result<ImportSummary, ImportError> {
    let mut args = vec![
        "import".to_string(),
        "--from".to_string(),
        source_dir.to_string_lossy().into_owned(),
    ];
    if dry_run {
        args.push("--dry-run".to_string());
    }
    let result = runner
        .run(cli.to_string_lossy().as_ref(), &args, env)
        .map_err(|detail| ImportError::ImportFailed { code: -1, detail })?;
    if result.code != 0 {
        return Err(ImportError::ImportFailed {
            code: result.code,
            detail: tail(&result.stderr),
        });
    }
    Ok(parse_report(&result.stdout))
}

/// Imports every backed-up legacy root that survived the backup, one CLI
/// invocation per existing label subdir, and merges the per-source counts.
pub fn run_import_sources(
    cli: &Path,
    backup_root: &Path,
    labels: &[String],
    dry_run: bool,
    env: &[(String, String)],
    runner: &dyn CommandRunner,
) -> Result<ImportSummary, ImportError> {
    let mut merged = ImportSummary::default();
    let mut any = false;
    for label in labels {
        let source = backup_root.join(label);
        if !source.is_dir() {
            continue;
        }
        any = true;
        let summary = run_import(cli, &source, dry_run, env, runner)?;
        merged.imported += summary.imported;
        merged.skipped += summary.skipped;
        merged.failed += summary.failed;
        if let (Some(a), Some(b)) = (merged.reported_source, summary.reported_source) {
            merged.reported_source = Some(a + b);
        }
        if merged.reported_source.is_none() {
            merged.reported_source = summary.reported_source;
        }
        merged.raw.push_str(&summary.raw);
        merged.raw.push('\n');
    }
    if !any {
        return Err(ImportError::ImportFailed {
            code: -1,
            detail: "no backed-up legacy source directory was found".to_string(),
        });
    }
    Ok(merged)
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
        let trimmed = line.trim();
        if trimmed.starts_with("Imported") || trimmed.starts_with("Dry run:") {
            parse_cli_line(trimmed, &mut summary);
            continue;
        }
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

/// Parses the CLI's own report line:
/// `Imported 4 (1 skipped, 0 failed) from <dir>.` or the dry-run variant
/// `Dry run: 4 entries would be imported (1 skipped, 0 failed).`
fn parse_cli_line(line: &str, summary: &mut ImportSummary) {
    let Some(open) = line.find('(') else {
        return;
    };
    let Some(close) = line.find(')') else {
        return;
    };
    let before = &line[..open];
    let imported = first_usize(before);
    let inside = &line[open + 1..close];
    let paren: Vec<usize> = all_usize(inside);
    summary.imported = imported;
    summary.skipped = paren.first().copied().unwrap_or(0);
    summary.failed = paren.get(1).copied().unwrap_or(0);
}

fn first_usize(text: &str) -> usize {
    all_usize(text).first().copied().unwrap_or(0)
}

fn all_usize(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut digits = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            if let Ok(n) = digits.parse::<usize>() {
                out.push(n);
            }
            digits.clear();
        }
    }
    if let Ok(n) = digits.parse::<usize>() {
        out.push(n);
    }
    out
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
        fn run(
            &self,
            _program: &str,
            _args: &[String],
            _env: &[(String, String)],
        ) -> Result<CommandOutput, String> {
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
            &[],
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
    fn parses_the_real_cli_import_report_line() {
        let stdout = "Imported 3 (1 skipped, 0 failed) from C:\\drill\\backup\\dot-reasonix.\n";
        let summary = parse_report(stdout);
        assert_eq!(summary.imported, 3);
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.failed, 0);
        // The CLI publishes no source total; the gate falls back to the manifest count.
        assert_eq!(summary.reported_source, None);
    }

    #[test]
    fn parses_the_real_cli_dry_run_line() {
        let stdout = "Dry run: 2 entries would be imported (3 skipped, 1 failed).\n";
        let summary = parse_report(stdout);
        assert_eq!(summary.imported, 2);
        assert_eq!(summary.skipped, 3);
        assert_eq!(summary.failed, 1);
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
            &[],
            &runner,
        )
        .unwrap_err();
        assert!(matches!(err, ImportError::ImportFailed { code: 1, .. }));
    }
}
