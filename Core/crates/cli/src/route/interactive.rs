//! `run` and the TUI: the decidable pre-handler checks. For `run`, a clean
//! argv is accepted here and the one-shot itself executes in
//! [`crate::run_cmd`]; for the TUI, the interactive session stays the
//! unmigrated body.

use crate::approval::yolo_active;
use crate::flags::{normalize_optional_resume_arg, parse, run_specs, tui_specs};
use crate::preset::{self, TokenMode};
use crate::route::{CliEnv, CliOutcome, Route};
use crate::text::*;

/// Resolves `--profile` (deprecated alias) over `--preset`, returning the
/// token mode and whether the deprecation warning was triggered.
fn resolve_preset(
    profile_raw: Option<&str>,
    preset_raw: Option<&str>,
) -> Result<(TokenMode, bool), String> {
    let profile = profile_raw.unwrap_or("");
    let preset = preset_raw.unwrap_or("");
    let deprecated = !profile.is_empty();
    let raw = if deprecated { profile } else { preset };
    preset::parse_runtime_profile(raw).map(|mode| (mode, deprecated))
}

/// `reasonix run [flags] <task>`. The flag matrix is decided here (one
/// diagnostic line per refused flag, the usage hint, exit 2); a clean argv
/// returns the route with status 0 and the entry executes the turn.
pub(crate) fn run_command(rest: &[String], _env: &CliEnv) -> CliOutcome {
    let flags = parse(&run_specs(), rest, true);
    let route = Route::Run {
        args: rest.to_vec(),
        flags: flags.clone(),
    };
    if flags.help {
        return CliOutcome::new(String::new(), String::new(), 0, route);
    }
    match crate::run_cmd::validate(&flags) {
        Ok(_) => CliOutcome::new(String::new(), String::new(), 0, route),
        Err(problems) => CliOutcome::new(String::new(), problems.render(), 2, route),
    }
}

/// `reasonix tui|chat|code [flags]`. Flag parsing and the non-terminal guard
/// are deterministic; the interactive session itself is the unmigrated body.
pub(crate) fn tui_command(rest: &[String], env: &CliEnv) -> CliOutcome {
    let normalized = normalize_optional_resume_arg(rest);
    let flags = parse(&tui_specs(), &normalized, true);
    let route = Route::Tui {
        args: normalized.clone(),
        flags: flags.clone(),
    };
    if flags.help {
        return CliOutcome::new(String::new(), String::new(), 0, route);
    }
    if let Some(err) = &flags.error {
        return CliOutcome::new(String::new(), format!("{ERROR_PREFIX} {err}\n"), 2, route);
    }

    // The TUI has no `--auto`; the yolo/permission-mode conflict still applies.
    let yolo = yolo_active(&flags);
    let mode_explicit = flags.changed("permission-mode");
    if yolo && mode_explicit {
        return CliOutcome::new(
            String::new(),
            format!("{ERROR_PREFIX} {YOLO_PERMISSION_CONFLICT}\n"),
            2,
            route,
        );
    }

    let mut tui_stderr = String::new();
    match resolve_preset(flags.value("profile"), flags.value("preset")) {
        Ok((_, deprecated)) => {
            if deprecated {
                tui_stderr.push_str(PROFILE_DEPRECATED_WARNING);
                tui_stderr.push('\n');
            }
        }
        Err(err) => {
            return CliOutcome::new(String::new(), format!("{ERROR_PREFIX} {err}\n"), 2, route);
        }
    }

    // TUI copy without a resume target reports through the resume resolver and
    // exits 1 (CLI-024, source: tui_command.go:223-227).
    if flags.bool("copy") && flags.value("resume").is_none() && !flags.bool("continue") {
        return CliOutcome::new(
            String::new(),
            format!("{ERROR_PREFIX} {COPY_REQUIRES_RESUME}\n"),
            1,
            route,
        );
    }

    if !(env.stdin_is_tty && env.stdout_is_tty) {
        if env.mintty {
            tui_stderr.push_str(MINTTY_CONSOLE_HINT);
            return CliOutcome::new(String::new(), tui_stderr, 2, route);
        }
        tui_stderr.push_str(&format!("{ERROR_PREFIX} {TUI_NEEDS_TERMINAL}\n"));
        return CliOutcome::new(String::new(), tui_stderr, 2, route);
    }
    let mut stderr = crate::route::unmigrated_notice("tui");
    stderr.push_str(&tui_stderr);
    CliOutcome::new(String::new(), stderr, 2, route)
}
