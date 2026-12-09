//! `report` action matrix and its usage guards: CLI-040. The store-backed
//! execution is covered by `tests/report_execution.rs`.

use reasonix_cli::report_review_setup::ReportAction;
use reasonix_cli::text::REPORT_USAGE_BODY;
use reasonix_cli::{BuildInfo, CliEnv, CliOutcome, Route};

fn info() -> BuildInfo {
    BuildInfo::from_build()
}

fn run(argv: &[&str]) -> CliOutcome {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe())
}

/// More than two arguments, an unknown action, and an ID on `list` all print
/// the report usage to stderr, exit 2.
#[test]
fn report_usage_guards_exit_two() {
    let cases: &[&[&str]] = &[
        &["report", "show", "id", "extra"],
        &["report", "frobnicate"],
        &["report", "list", "id"],
    ];
    for argv in cases {
        let out = run(argv);
        assert_eq!(out.stderr, format!("{REPORT_USAGE_BODY}\n"), "{argv:?}");
        assert_eq!(out.code, 2, "{argv:?}");
    }
}

/// Bare `report` previews the newest local report.
#[test]
fn report_bare_routes_through() {
    let out = run(&["report"]);
    assert_eq!(
        out.route,
        Route::Report {
            action: ReportAction::Preview
        }
    );
    assert_eq!(out.code, 0);
    assert!(out.stdout.is_empty());
}

/// Known actions route through with their optional ID.
#[test]
fn report_known_actions_route_through() {
    let cases: &[(&[&str], ReportAction)] = &[
        (&["report", "list"], ReportAction::List),
        (
            &["report", "show", "id"],
            ReportAction::Show {
                id: "id".to_owned(),
            },
        ),
        (
            &["report", "send", "id"],
            ReportAction::Send {
                id: "id".to_owned(),
            },
        ),
        (
            &["report", "delete", "id"],
            ReportAction::Delete {
                id: "id".to_owned(),
            },
        ),
    ];
    for (argv, action) in cases {
        let out = run(argv);
        assert_eq!(
            out.route,
            Route::Report {
                action: action.clone()
            },
            "{argv:?}"
        );
        assert_eq!(out.code, 0, "{argv:?}");
    }
}
