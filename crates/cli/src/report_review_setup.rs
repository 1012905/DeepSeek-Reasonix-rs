//! `report`, `review`, and `setup`: the verb/flag matrices and the decisions
//! that do not need a store, a git binary, or a provider (CLI-040, CLI-044,
//! CLI-045).
//!
//! Parity targets: `internal/frontend/cli/report.go`,
//! `internal/frontend/cli/review.go:22-122`, and
//! `internal/frontend/cli/cli.go:606-657` with `setup_flags.go`.

use crate::text::*;

// ---------------------------------------------------------------------------
// report (CLI-040).
// ---------------------------------------------------------------------------

/// Report actions, in the order the usage body lists them.
pub const REPORT_ACTIONS: [&str; 4] = ["list", "show", "send", "delete"];

/// A pending crash report as the CLI prints it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingReport {
    pub id: String,
    pub captured_at: String,
    pub os: String,
    pub arch: String,
    pub version: String,
}

/// What a report command asks the store to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportAction {
    List,
    Show {
        id: String,
    },
    Send {
        id: String,
    },
    Delete {
        id: String,
    },
    /// Bare `report`: preview the newest and confirm sending.
    Preview,
}

/// A parsed report invocation, or the usage failure that stops it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportRequest {
    Run(ReportAction),
    /// Print the usage body; exit 2.
    Usage,
}

/// `reportCommandWithIO`'s argument matrix: at most two words, the action
/// lower-cased, `list` takes no id, and an unknown action is a usage error.
pub fn parse_report_args(args: &[String]) -> ReportRequest {
    if args.len() > 2 {
        return ReportRequest::Usage;
    }
    let action = args
        .first()
        .map(|a| a.trim().to_lowercase())
        .unwrap_or_default();
    let id = args.get(1).map(|a| a.trim().to_owned()).unwrap_or_default();
    match action.as_str() {
        "list" if id.is_empty() => ReportRequest::Run(ReportAction::List),
        "list" => ReportRequest::Usage,
        "show" => ReportRequest::Run(ReportAction::Show { id }),
        "send" => ReportRequest::Run(ReportAction::Send { id }),
        "delete" => ReportRequest::Run(ReportAction::Delete { id }),
        "" => ReportRequest::Run(ReportAction::Preview),
        _ => ReportRequest::Usage,
    }
}

/// `report list` output: one line per pending report, or the empty answer.
pub fn render_report_list(reports: &[PendingReport]) -> String {
    if reports.is_empty() {
        return format!("{REPORT_NO_PENDING}\n");
    }
    let mut out = String::new();
    for report in reports {
        out.push_str(&format!(
            "{}  {}  {}/{}  {}\n",
            report.id, report.captured_at, report.os, report.arch, report.version
        ));
    }
    out
}

/// `printCLIReport`: header, capture time, then the preview body.
pub fn render_report_preview(report: &PendingReport, preview: &str) -> String {
    format!(
        "{}\n{}\n\n{preview}\n",
        REPORT_HEADER_FMT.replace("%s", &report.id),
        REPORT_CAPTURED_FMT.replace("%s", &report.captured_at)
    )
}

/// The line a non-interactive bare `report` ends with.
pub fn report_preview_only(id: &str) -> String {
    format!("\n{}\n", REPORT_PREVIEW_ONLY_FMT.replace("%s", id))
}

// ---------------------------------------------------------------------------
// review (CLI-044).
// ---------------------------------------------------------------------------

/// The review request after flag validation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReviewRequest {
    pub base: String,
    pub commit: String,
    pub model: String,
    pub instructions: String,
}

/// What a resolved diff means for the command's status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewDiff {
    /// Nothing to review: print the line and exit 0.
    Empty,
    /// Run the review subagent over this diff.
    Changes(String),
}

/// `review.go:33-40`: an empty diff is a successful, completed command, not a
/// failure of the diff step.
pub fn classify_review_diff(diff: &str) -> ReviewDiff {
    if diff.is_empty() {
        ReviewDiff::Empty
    } else {
        ReviewDiff::Changes(diff.to_owned())
    }
}

// ---------------------------------------------------------------------------
// setup (CLI-045).
// ---------------------------------------------------------------------------

/// Where setup writes its config and its credentials.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SetupTargets {
    pub config: String,
    pub env: String,
}

/// Inputs `resolveSetupTargets` needs from the config layer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SetupPaths {
    pub user_config: String,
    pub user_env: String,
    pub project_config: String,
}

/// `resolveSetupTargets`: `--local` writes the project config, and the last
/// non-flag word is the path, in argument order.
pub fn resolve_setup_targets(args: &[String], paths: &SetupPaths) -> SetupTargets {
    let mut targets = SetupTargets {
        config: paths.user_config.clone(),
        env: paths.user_env.clone(),
    };
    for arg in args {
        match arg.as_str() {
            "--local" | "-l" => targets.config = paths.project_config.clone(),
            other => targets.config = other.to_owned(),
        }
    }
    targets
}

/// The setup decision: write, or refuse because the target exists and nothing
/// can confirm the overwrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupDecision {
    /// Run the wizard (interactive) or write the annotated default.
    Proceed { interactive: bool },
    /// Print this and exit 1.
    Refused { message: String },
}

/// `setupConfig`'s overwrite rule: a non-interactive setup must not clobber an
/// existing config silently; on a TTY the wizard edits it in place.
pub fn decide_setup(exists: bool, interactive: bool, config_path: &str) -> SetupDecision {
    if exists && !interactive {
        return SetupDecision::Refused {
            message: NOT_OVERWRITING_FMT.replace("%s", config_path),
        };
    }
    SetupDecision::Proceed { interactive }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(raw: &[&str]) -> Vec<String> {
        raw.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn report_matrix_covers_every_action_and_its_guards() {
        assert_eq!(
            parse_report_args(&[]),
            ReportRequest::Run(ReportAction::Preview)
        );
        assert_eq!(
            parse_report_args(&args(&["LIST"])),
            ReportRequest::Run(ReportAction::List)
        );
        assert_eq!(
            parse_report_args(&args(&["list", "id"])),
            ReportRequest::Usage
        );
        assert_eq!(
            parse_report_args(&args(&["show", "abc"])),
            ReportRequest::Run(ReportAction::Show {
                id: "abc".to_owned()
            })
        );
        assert_eq!(
            parse_report_args(&args(&["send", "abc"])),
            ReportRequest::Run(ReportAction::Send {
                id: "abc".to_owned()
            })
        );
        assert_eq!(
            parse_report_args(&args(&["delete"])),
            ReportRequest::Run(ReportAction::Delete { id: String::new() })
        );
        assert_eq!(
            parse_report_args(&args(&["delete", "a", "b"])),
            ReportRequest::Usage
        );
        assert_eq!(parse_report_args(&args(&["upload"])), ReportRequest::Usage);
    }

    #[test]
    fn report_list_prints_each_pending_row_in_order() {
        let reports = [
            PendingReport {
                id: "r1".to_owned(),
                captured_at: "2026-11-17T09:41:00Z".to_owned(),
                os: "windows".to_owned(),
                arch: "amd64".to_owned(),
                version: "0.3.0".to_owned(),
            },
            PendingReport {
                id: "r2".to_owned(),
                captured_at: "2026-11-17T10:00:00Z".to_owned(),
                os: "linux".to_owned(),
                arch: "arm64".to_owned(),
                version: "0.3.0".to_owned(),
            },
        ];
        assert_eq!(
            render_report_list(&reports),
            "r1  2026-11-17T09:41:00Z  windows/amd64  0.3.0\n\
             r2  2026-11-17T10:00:00Z  linux/arm64  0.3.0\n"
        );
        assert_eq!(render_report_list(&[]), "No pending CLI crash reports.\n");
    }

    #[test]
    fn report_preview_and_the_preview_only_line_keep_their_shapes() {
        let report = PendingReport {
            id: "r1".to_owned(),
            captured_at: "2026-11-17T09:41:00Z".to_owned(),
            ..PendingReport::default()
        };
        assert_eq!(
            render_report_preview(&report, "panic: boom"),
            "CLI crash report r1\nCaptured: 2026-11-17T09:41:00Z\n\npanic: boom\n"
        );
        assert_eq!(
            report_preview_only("r1"),
            "\nPreview only. Run `reasonix report send r1` to send this report.\n"
        );
    }

    #[test]
    fn an_empty_review_diff_is_a_completed_command() {
        assert_eq!(classify_review_diff(""), ReviewDiff::Empty);
        assert_eq!(
            classify_review_diff("diff --git a/x b/x"),
            ReviewDiff::Changes("diff --git a/x b/x".to_owned())
        );
    }

    #[test]
    fn setup_targets_prefer_the_project_config_under_local() {
        let paths = SetupPaths {
            user_config: "/home/u/.reasonix/config.toml".to_owned(),
            user_env: "/home/u/.reasonix/.env".to_owned(),
            project_config: "./reasonix.toml".to_owned(),
        };
        assert_eq!(
            resolve_setup_targets(&args(&["--local"]), &paths),
            SetupTargets {
                config: "./reasonix.toml".to_owned(),
                env: "/home/u/.reasonix/.env".to_owned(),
            }
        );
        assert_eq!(
            resolve_setup_targets(&args(&["custom.toml", "--local", "last.toml"]), &paths).config,
            "last.toml"
        );
        assert_eq!(
            resolve_setup_targets(&args(&[]), &paths).config,
            "/home/u/.reasonix/config.toml"
        );
    }

    #[test]
    fn a_non_interactive_setup_refuses_to_overwrite() {
        assert_eq!(
            decide_setup(true, false, "/w/reasonix.toml"),
            SetupDecision::Refused {
                message: "/w/reasonix.toml already exists; not overwriting".to_owned()
            }
        );
        assert_eq!(
            decide_setup(true, true, "/w/reasonix.toml"),
            SetupDecision::Proceed { interactive: true }
        );
        assert_eq!(
            decide_setup(false, false, "/w/reasonix.toml"),
            SetupDecision::Proceed { interactive: false }
        );
    }
}
