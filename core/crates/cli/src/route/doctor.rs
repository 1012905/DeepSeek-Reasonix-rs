//! `reasonix doctor`: the verb matrix, each verb's flags, its usage text, and
//! the value checks that belong to the CLI (CLI-038).
//!
//! Parity target: `internal/frontend/cli/doctor.go`, `doctor_capabilities.go`,
//! `doctor_runtime.go`, and `catalogs.go:104`. Collect/inspect/repair backends
//! are the kernel's; this module decides which invocation reaches which one.

use crate::flags::{FlagKind, FlagSpec, ParsedFlags, parse};
use crate::route::{CliOutcome, Route};
use crate::text::*;

const QUALITY_USAGE: &str = "usage: reasonix doctor quality <branch-id-or-path> [--json]";
const SESSION_USAGE: &str =
    "usage: reasonix doctor session <branch-id-or-path> [--zip] [--out PATH]";
const REDACT_USAGE: &str =
    "usage: reasonix doctor redact-sessions [--dry-run] [--json] [--dir PATH]";
const CAPABILITIES_USAGE: &str =
    "usage: reasonix doctor capabilities [--root PATH] [--json] [--live] [--timeout 5s]";
const RUNTIME_USAGE: &str = "usage: reasonix doctor runtime [--json]";

const fn spec(name: &'static str, kind: FlagKind) -> FlagSpec {
    FlagSpec {
        name,
        short: None,
        kind,
        optional_value: false,
    }
}

const JSON: FlagSpec = spec("json", FlagKind::Bool);
const HELP_CHECK: FlagSpec = spec("help", FlagKind::Bool);

fn route(verb: &str, args: &[String], flags: ParsedFlags) -> Route {
    Route::Verb {
        command: "doctor".to_owned(),
        verb: verb.to_owned(),
        args: args.to_vec(),
        flags,
    }
}

fn usage_error(verb: &str, usage: &str, args: &[String]) -> CliOutcome {
    CliOutcome::new(
        String::new(),
        format!("{usage}\n"),
        2,
        route(verb, args, ParsedFlags::default()),
    )
}

fn flag_error(verb: &str, args: &[String], error: &str) -> CliOutcome {
    CliOutcome::new(
        String::new(),
        format!("{ERROR_PREFIX} {error}\n"),
        2,
        route(verb, args, ParsedFlags::default()),
    )
}

/// `reasonix doctor [verb] [flags]`.
pub(crate) fn doctor_command(rest: &[String]) -> CliOutcome {
    let Some(first) = rest.first() else {
        return bare(rest);
    };
    let verb = first.as_str();
    let args = &rest[1..];
    match verb {
        "catalogs" => simple("catalogs", args, DOCTOR_CATALOGS_USAGE),
        "runtime" => simple("runtime", args, RUNTIME_USAGE),
        "billing" => billing(args),
        "repair" => repair(args),
        "quality" => quality(args),
        "session" => session(args),
        "redact-sessions" => redact_sessions(args),
        "capabilities" => capabilities(args),
        _ => bare(rest),
    }
}

fn bare(rest: &[String]) -> CliOutcome {
    let flags = parse(&[JSON], rest, true);
    if flags.help {
        return CliOutcome::new(String::new(), String::new(), 0, route("", rest, flags));
    }
    if let Some(err) = &flags.error {
        return flag_error("", rest, err);
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("doctor"),
        2,
        route("", rest, flags),
    )
}

/// Verbs whose only flag is `--json`; a positional argument is a usage error.
fn simple(verb: &str, args: &[String], usage: &str) -> CliOutcome {
    let flags = parse(&[JSON], args, true);
    if flags.help {
        return CliOutcome::new(String::new(), String::new(), 0, route(verb, args, flags));
    }
    if let Some(err) = &flags.error {
        return flag_error(verb, args, err);
    }
    if !flags.positionals.is_empty() {
        return usage_error(verb, usage, args);
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice(&format!("doctor {verb}")),
        2,
        route(verb, args, flags),
    )
}

fn billing(args: &[String]) -> CliOutcome {
    let specs = [JSON, spec("root", FlagKind::String)];
    let flags = parse(&specs, args, true);
    if flags.help {
        return CliOutcome::new(
            String::new(),
            String::new(),
            0,
            route("billing", args, flags),
        );
    }
    if let Some(err) = &flags.error {
        return flag_error("billing", args, err);
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("doctor billing"),
        2,
        route("billing", args, flags),
    )
}

fn repair(args: &[String]) -> CliOutcome {
    let specs = [
        spec("root", FlagKind::String),
        spec("apply", FlagKind::Bool),
        spec("project", FlagKind::Bool),
        JSON,
    ];
    let flags = parse(&specs, args, true);
    if flags.help {
        return CliOutcome::new(
            String::new(),
            String::new(),
            0,
            route("repair", args, flags),
        );
    }
    if let Some(err) = &flags.error {
        return flag_error("repair", args, err);
    }
    if !flags.positionals.is_empty() {
        return usage_error("repair", DOCTOR_REPAIR_USAGE, args);
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("doctor repair"),
        2,
        route("repair", args, flags),
    )
}

fn quality(args: &[String]) -> CliOutcome {
    let flags = parse(&[JSON], args, true);
    if flags.help {
        return CliOutcome::new(
            String::new(),
            String::new(),
            0,
            route("quality", args, flags),
        );
    }
    if let Some(err) = &flags.error {
        return flag_error("quality", args, err);
    }
    if flags.positionals.len() != 1 {
        return usage_error("quality", QUALITY_USAGE, args);
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("doctor quality"),
        2,
        route("quality", args, flags),
    )
}

fn session(args: &[String]) -> CliOutcome {
    let specs = [
        spec("zip", FlagKind::Bool),
        spec("out", FlagKind::String),
        HELP_CHECK,
    ];
    let flags = parse(&specs, args, true);
    if flags.help {
        return CliOutcome::new(
            format!("{DOCTOR_SESSION_HELP}\n"),
            String::new(),
            0,
            route("session", args, flags),
        );
    }
    if let Some(err) = &flags.error {
        return flag_error("session", args, err);
    }
    if flags.changed("out") && flags.value("out").unwrap_or("").is_empty() {
        return CliOutcome::new(
            String::new(),
            format!("{ERROR_PREFIX} --out requires a path\n"),
            2,
            route("session", args, flags),
        );
    }
    if flags.positionals.len() != 1 {
        return usage_error("session", SESSION_USAGE, args);
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("doctor session"),
        2,
        route("session", args, flags),
    )
}

fn redact_sessions(args: &[String]) -> CliOutcome {
    let specs = [
        spec("dry-run", FlagKind::Bool),
        JSON,
        spec("dir", FlagKind::StringArray),
    ];
    let flags = parse(&specs, args, true);
    if flags.help {
        return CliOutcome::new(
            String::new(),
            String::new(),
            0,
            route("redact-sessions", args, flags),
        );
    }
    if let Some(err) = &flags.error {
        return flag_error("redact-sessions", args, err);
    }
    if !flags.positionals.is_empty() {
        return usage_error("redact-sessions", REDACT_USAGE, args);
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("doctor redact-sessions"),
        2,
        route("redact-sessions", args, flags),
    )
}

/// `capdiag` bounds a live probe: 1s to 60s, default 5s.
const MIN_LIVE_TIMEOUT_MS: u64 = 1000;
const MAX_LIVE_TIMEOUT_MS: u64 = 60_000;

fn capabilities(args: &[String]) -> CliOutcome {
    let specs = [
        spec("root", FlagKind::String),
        JSON,
        spec("live", FlagKind::Bool),
        spec("timeout", FlagKind::String),
    ];
    let flags = parse(&specs, args, true);
    if flags.help {
        return CliOutcome::new(
            String::new(),
            String::new(),
            0,
            route("capabilities", args, flags),
        );
    }
    if let Some(err) = &flags.error {
        return flag_error("capabilities", args, err);
    }
    if !flags.positionals.is_empty() {
        return usage_error("capabilities", CAPABILITIES_USAGE, args);
    }
    let timeout = flags.value("timeout").unwrap_or("");
    if !timeout.is_empty() {
        if !flags.bool("live") {
            return CliOutcome::new(
                String::new(),
                format!("{ERROR_PREFIX} --timeout requires --live\n"),
                2,
                route("capabilities", args, flags),
            );
        }
        match parse_seconds(timeout) {
            Some(ms) if (MIN_LIVE_TIMEOUT_MS..=MAX_LIVE_TIMEOUT_MS).contains(&ms) => {}
            Some(_) => {
                return CliOutcome::new(
                    String::new(),
                    format!(
                        "{ERROR_PREFIX} --timeout must be between {} and {}\n",
                        MIN_LIVE_TIMEOUT_MS as f64 / 1000.0,
                        MAX_LIVE_TIMEOUT_MS / 1000
                    ),
                    2,
                    route("capabilities", args, flags),
                );
            }
            None => {
                return CliOutcome::new(
                    String::new(),
                    format!(
                        "{ERROR_PREFIX} invalid --timeout: time: invalid duration {timeout:?}\n"
                    ),
                    2,
                    route("capabilities", args, flags),
                );
            }
        }
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("doctor capabilities"),
        2,
        route("capabilities", args, flags),
    )
}

/// `time.ParseDuration` accepts a decimal number plus a unit; the doctor's
/// live-probe bound only ever sees seconds and minutes.
fn parse_seconds(raw: &str) -> Option<u64> {
    let (value, factor) = raw
        .strip_suffix("ms")
        .map(|v| (v, 1.0))
        .or_else(|| raw.strip_suffix('s').map(|v| (v, 1000.0)))
        .or_else(|| raw.strip_suffix('m').map(|v| (v, 60_000.0)))?;
    let value: f64 = value.parse().ok()?;
    if value < 0.0 {
        return None;
    }
    Some((value * factor) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(raw: &[&str]) -> Vec<String> {
        raw.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn each_verb_rejects_a_positional_with_its_own_usage() {
        for (raw, usage) in [
            (vec!["catalogs", "x"], DOCTOR_CATALOGS_USAGE),
            (vec!["repair", "x"], DOCTOR_REPAIR_USAGE),
            (vec!["quality", "a", "b"], QUALITY_USAGE),
            (vec!["session", "a", "b"], SESSION_USAGE),
            (vec!["redact-sessions", "x"], REDACT_USAGE),
            (vec!["capabilities", "x"], CAPABILITIES_USAGE),
        ] {
            let a = args(&raw);
            let out = doctor_command(&a);
            assert_eq!(out.code, 2, "{raw:?}");
            assert_eq!(out.stderr, format!("{usage}\n"), "{raw:?}");
        }
    }

    #[test]
    fn quality_and_session_require_their_reference() {
        let out = doctor_command(&args(&["quality"]));
        assert_eq!(out.stderr, format!("{QUALITY_USAGE}\n"));
        let out = doctor_command(&args(&["session"]));
        assert_eq!(out.stderr, format!("{SESSION_USAGE}\n"));
    }

    #[test]
    fn session_accepts_zip_and_out_and_prints_its_help() {
        let out = doctor_command(&args(&[
            "session",
            "branch",
            "--zip",
            "--out",
            "/tmp/a.zip",
        ]));
        assert_eq!(out.code, 2);
        assert!(
            out.stderr.contains("not implemented in this build"),
            "{}",
            out.stderr
        );
        let help = doctor_command(&args(&["session", "--help"]));
        assert_eq!(help.code, 0);
        assert_eq!(help.stdout, format!("{DOCTOR_SESSION_HELP}\n"));
        let missing = doctor_command(&args(&["session", "branch", "--out"]));
        assert_eq!(missing.stderr, "error: flag needs an argument: --out\n");
    }

    #[test]
    fn capabilities_timeout_requires_live_and_stays_in_bounds() {
        let out = doctor_command(&args(&["capabilities", "--timeout", "5s"]));
        assert_eq!(
            out.stderr,
            format!("{ERROR_PREFIX} --timeout requires --live\n")
        );
        let out = doctor_command(&args(&["capabilities", "--live", "--timeout", "500ms"]));
        assert_eq!(
            out.stderr,
            format!("{ERROR_PREFIX} --timeout must be between 1 and 60\n")
        );
        let out = doctor_command(&args(&["capabilities", "--live", "--timeout", "2m"]));
        assert_eq!(
            out.stderr,
            format!("{ERROR_PREFIX} --timeout must be between 1 and 60\n")
        );
        let out = doctor_command(&args(&["capabilities", "--live", "--timeout", "soon"]));
        assert_eq!(
            out.stderr,
            "error: invalid --timeout: time: invalid duration \"soon\"\n"
        );
        let ok = doctor_command(&args(&["capabilities", "--live", "--timeout", "5s"]));
        assert!(ok.stderr.starts_with("reasonix: "), "{}", ok.stderr);
    }

    #[test]
    fn bare_doctor_and_flag_only_verbs_stay_on_their_anchor() {
        for raw in [
            vec![],
            vec!["--json"],
            vec!["runtime"],
            vec!["runtime", "--json"],
            vec!["billing", "--root", "."],
            vec!["repair", "--apply", "--project"],
        ] {
            let out = doctor_command(&args(&raw));
            assert_eq!(out.code, 2, "{raw:?}");
            assert!(
                out.stderr.contains("not implemented in this build"),
                "{raw:?}: {}",
                out.stderr
            );
        }
    }
}
