//! Second verb family: `report`, `config`, `completion`, `docs-manifest`,
//! `upgrade`/`update`, `review`, `setup`, `login`/`whoami`/`logout`,
//! `remote`, `trust`.

use crate::build_info::BuildInfo;
use crate::flags::{ParsedFlags, parse, review_specs};
use crate::route::{CliEnv, CliOutcome, Route};
use crate::text::*;

fn verb_route(command: &str, verb: &str, args: Vec<String>, flags: ParsedFlags) -> Route {
    Route::Verb {
        command: command.to_owned(),
        verb: verb.to_owned(),
        args,
        flags,
    }
}

// ---------------------------------------------------------------------------
// report (CLI-040).
// ---------------------------------------------------------------------------

const REPORT_ACTIONS: [&str; 4] = ["list", "show", "send", "delete"];

/// `reasonix report [action] [ID]`.
pub(crate) fn report_command(rest: &[String]) -> CliOutcome {
    let usage = || {
        CliOutcome::new(
            String::new(),
            format!("{REPORT_USAGE_BODY}\n"),
            2,
            verb_route("report", "", rest.to_vec(), ParsedFlags::default()),
        )
    };
    if rest.len() > 2 {
        return usage();
    }
    let Some(action) = rest.first() else {
        // Bare preview: backend flow.
        return CliOutcome::new(
            String::new(),
            crate::route::unmigrated_notice("report"),
            2,
            verb_route("report", "", rest.to_vec(), ParsedFlags::default()),
        );
    };
    if !REPORT_ACTIONS.contains(&action.as_str()) {
        return usage();
    }
    let id = rest.get(1).map(String::as_str).unwrap_or("");
    if action == "list" && !id.is_empty() {
        return usage();
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice(&format!("report {action}")),
        2,
        verb_route("report", action, rest[1..].to_vec(), ParsedFlags::default()),
    )
}

// ---------------------------------------------------------------------------
// config (CLI-039).
// ---------------------------------------------------------------------------

const CONFIG_VERBS: [&str; 5] = [
    "auto-plan",
    "reasoning-language",
    "compact-ratio",
    "currency",
    "telemetry",
];

/// `reasonix config <verb> [--local] [value]`.
pub(crate) fn config_command(rest: &[String]) -> CliOutcome {
    let Some(verb) = rest.first() else {
        return config_usage_outcome(rest, "");
    };
    if !CONFIG_VERBS.contains(&verb.as_str()) {
        return config_usage_outcome(rest, verb);
    }

    let mut local = false;
    let mut values: Vec<String> = Vec::new();
    for arg in &rest[1..] {
        match arg.as_str() {
            "--local" => local = true,
            other => values.push(other.to_owned()),
        }
    }
    let value = values.first().map(String::as_str).unwrap_or("");

    let usage_body = match verb.as_str() {
        "telemetry" => CONFIG_TELEMETRY_USAGE,
        "compact-ratio" => CONFIG_COMPACT_RATIO_USAGE,
        "auto-plan" => CONFIG_AUTO_PLAN_USAGE,
        "reasoning-language" => CONFIG_LANGUAGE_USAGE,
        _ => CONFIG_CURRENCY_USAGE,
    };
    if values.len() > 1 {
        return CliOutcome::new(
            String::new(),
            format!("{usage_body}\n"),
            2,
            verb_route("config", verb, rest[1..].to_vec(), ParsedFlags::default()),
        );
    }

    if verb == "currency" && local {
        return config_err(CONFIG_CURRENCY_LOCAL_ERROR, verb, rest);
    }
    if verb == "currency" && !value.is_empty() {
        let normalized = value.trim().to_uppercase();
        if !matches!(normalized.as_str(), "" | "AUTO" | "CNY" | "USD") {
            let msg = CONFIG_CURRENCY_VALUE_ERROR.replace("%q", &format!("{value:?}"));
            return config_err(&msg, verb, rest);
        }
    }
    if verb == "auto-plan" && local {
        return config_err(CONFIG_AUTO_PLAN_LOCAL_ERROR, verb, rest);
    }
    if verb == "reasoning-language" && !value.is_empty() {
        let normalized = value.trim().to_lowercase();
        if !matches!(normalized.as_str(), "auto" | "zh" | "en") {
            let msg = CONFIG_LANGUAGE_VALUE_ERROR.replace("%q", &format!("{value:?}"));
            return config_err(&msg, verb, rest);
        }
    }
    if verb == "compact-ratio"
        && !value.is_empty()
        && let Err(msg) = parse_compact_ratio(value)
    {
        return config_err(&msg, verb, rest);
    }

    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice(&format!("config {verb}")),
        2,
        verb_route("config", verb, rest[1..].to_vec(), ParsedFlags::default()),
    )
}

fn config_usage_outcome(rest: &[String], verb: &str) -> CliOutcome {
    // Reference prints configUsage to stdout but exits 2 (cli.go:1346-1348).
    let args = rest.get(1..).unwrap_or(&[]).to_vec();
    CliOutcome::new(
        format!("{CONFIG_USAGE}\n"),
        String::new(),
        2,
        verb_route("config", verb, args, ParsedFlags::default()),
    )
}

fn config_err(message: &str, verb: &str, rest: &[String]) -> CliOutcome {
    CliOutcome::new(
        String::new(),
        format!("{ERROR_PREFIX} {message}\n"),
        2,
        verb_route("config", verb, rest[1..].to_vec(), ParsedFlags::default()),
    )
}

/// Percentage in (0, 100); mirrors `parseCLICompactRatio` bounds.
fn parse_compact_ratio(value: &str) -> Result<(), String> {
    let percent: f64 = value
        .trim()
        .parse()
        .map_err(|_| COMPACT_RATIO_VALUE_ERROR.replace("%w", "not a number"))?;
    if !(percent > 0.0 && percent < 100.0) {
        return Err(COMPACT_RATIO_VALUE_ERROR.replace("%w", "ratio out of range"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// completion (CLI-041).
// ---------------------------------------------------------------------------

const BASH_SCRIPT: &str = "# bash completion for reasonix

_reasonix_completion() {
  COMPREPLY=($(command reasonix completion __complete \"$COMP_CWORD\" \"${COMP_WORDS[@]}\" 2>/dev/null))
}

complete -o default -F _reasonix_completion reasonix
";

const ZSH_SCRIPT: &str = "#compdef reasonix

_reasonix_completion() {
  compadd -- $(command reasonix completion __complete \"$((CURRENT - 1))\" \"${words[@]}\" 2>/dev/null)
}

compdef _reasonix_completion reasonix
";

const FISH_SCRIPT: &str = "function __reasonix_completion
  set -l tokens (commandline -opc)
  set -l current_index (math (count $tokens) - 1)
  command reasonix completion __complete $current_index $tokens 2>/dev/null
end

complete -c reasonix -a '(__reasonix_completion)'
";

/// `reasonix completion bash|zsh|fish` plus the hidden `__complete` protocol.
pub(crate) fn completion_command(rest: &[String], env: &CliEnv) -> CliOutcome {
    if rest.is_empty() {
        return CliOutcome::new(
            format!("{COMPLETION_USAGE}\n"),
            String::new(),
            2,
            Route::Completion {
                shell: String::new(),
            },
        );
    }
    let first = &rest[0];
    if matches!(first.as_str(), "-h" | "--help" | "help") {
        return CliOutcome::new(
            format!("{COMPLETION_USAGE}\n"),
            String::new(),
            0,
            Route::Completion {
                shell: "help".into(),
            },
        );
    }
    if first == "__complete" {
        return complete_protocol(&rest[1..], env);
    }
    if rest.len() != 1 {
        return CliOutcome::new(
            format!("{COMPLETION_USAGE}\n"),
            String::new(),
            2,
            Route::Completion {
                shell: first.clone(),
            },
        );
    }
    let script = match first.as_str() {
        "bash" => BASH_SCRIPT,
        "zsh" => ZSH_SCRIPT,
        "fish" => FISH_SCRIPT,
        other => {
            return CliOutcome::new(
                String::new(),
                format!(
                    "{}\n",
                    COMPLETION_UNKNOWN_SHELL.replace("%q", &format!("{other:?}"))
                ),
                2,
                Route::Completion {
                    shell: other.to_owned(),
                },
            );
        }
    };
    CliOutcome::new(
        script.to_owned(),
        String::new(),
        0,
        Route::Completion {
            shell: first.clone(),
        },
    )
}

/// Hidden completion protocol: `__complete <cword> <words...>`.
fn complete_protocol(args: &[String], env: &CliEnv) -> CliOutcome {
    let Some(cword) = args.first() else {
        return CliOutcome::new(
            String::new(),
            String::new(),
            2,
            Route::Completion {
                shell: "__complete".into(),
            },
        );
    };
    let Ok(cword) = cword.parse::<i32>() else {
        return CliOutcome::new(
            String::new(),
            String::new(),
            2,
            Route::Completion {
                shell: "__complete".into(),
            },
        );
    };
    if cword < 0 {
        return CliOutcome::new(
            String::new(),
            String::new(),
            2,
            Route::Completion {
                shell: "__complete".into(),
            },
        );
    }
    let words: Vec<String> = args[1..].to_vec();
    // The host's provider/session inventories ride `CliEnv`; without one the
    // static tree still answers (Go `emptyDynamicCompletionValues`).
    let source = env.completion.clone();
    let dynamic = move |kind: crate::completion::ValueKind| match &source {
        Some(values) => values.values(kind),
        None => crate::completion::empty_dynamic(kind),
    };
    let candidates =
        crate::completion::candidates(crate::completion_tree::root_spec(), cword, &words, &dynamic);
    let stdout = if candidates.is_empty() {
        String::new()
    } else {
        format!("{}\n", candidates.join("\n"))
    };
    CliOutcome::new(
        stdout,
        String::new(),
        0,
        Route::Completion {
            shell: "__complete".into(),
        },
    )
}

// ---------------------------------------------------------------------------
// docs-manifest (CLI-042).
// ---------------------------------------------------------------------------

/// `reasonix docs-manifest [--verify-source DIR] [--expect-version V] [--expect-revision R]`.
///
/// The reference is an undocumented release diagnostic (`docs_manifest.go:17-69`):
/// it prints the embedded corpus manifest as one JSON line and refuses (exit 1)
/// when the corpus build version disagrees with the CLI's own stamp or when
/// `--verify-source` finds a different corpus on disk.
pub(crate) fn docs_manifest_command(rest: &[String], info: &BuildInfo) -> CliOutcome {
    let route = || verb_route("docs-manifest", "", rest.to_vec(), ParsedFlags::default());
    let mut verify_source: Option<String> = None;
    let mut expect_version: Option<String> = None;
    let mut expect_revision: Option<String> = None;

    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i].as_str();
        let (flag, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (arg, None),
        };
        let slot = match flag {
            "--verify-source" => &mut verify_source,
            "--expect-version" => &mut expect_version,
            "--expect-revision" => &mut expect_revision,
            _ => {
                return CliOutcome::new(
                    String::new(),
                    format!("{DOCS_MANIFEST_FLAGS_ONLY}\n"),
                    2,
                    route(),
                );
            }
        };
        let value = match inline {
            Some(value) => value,
            None => match rest.get(i + 1) {
                Some(next) => {
                    i += 1;
                    next.clone()
                }
                None => {
                    return CliOutcome::new(
                        String::new(),
                        format!(
                            "{}\n",
                            DOCS_MANIFEST_FLAG_NEEDS_ARGUMENT.replace("%s", flag)
                        ),
                        2,
                        route(),
                    );
                }
            },
        };
        *slot = Some(value);
        i += 1;
    }

    let manifest = match crate::docs_manifest::embedded_docs_manifest() {
        Ok(manifest) => manifest,
        Err(error) => {
            return CliOutcome::new(
                String::new(),
                format!("{}\n", DOCS_MANIFEST_LOAD_EMBEDDED.replace("%s", &error)),
                1,
                route(),
            );
        }
    };
    let cli_version = info.version.trim();
    if manifest.version != cli_version {
        return CliOutcome::new(
            String::new(),
            format!(
                "{}\n",
                DOCS_MANIFEST_VERSION_MISMATCH
                    .replace("%q", &format!("{:?}", manifest.version))
                    .replace("%q", &format!("{cli_version:?}"))
            ),
            1,
            route(),
        );
    }
    if let Some(expected) = expect_version.as_deref().map(str::trim)
        && !expected.is_empty()
        && manifest.version != expected
    {
        return CliOutcome::new(
            String::new(),
            format!(
                "{}\n",
                DOCS_MANIFEST_EXPECT_VERSION
                    .replace("%q", &format!("{:?}", manifest.version))
                    .replace("%q", &format!("{expected:?}"))
            ),
            1,
            route(),
        );
    }
    if let Some(expected) = expect_revision.as_deref().map(str::trim)
        && !expected.is_empty()
        && manifest.revision != expected
    {
        return CliOutcome::new(
            String::new(),
            format!(
                "{}\n",
                DOCS_MANIFEST_EXPECT_REVISION
                    .replace("%q", &format!("{:?}", manifest.revision))
                    .replace("%q", &format!("{expected:?}"))
            ),
            1,
            route(),
        );
    }
    if let Some(source_root) = verify_source.as_deref().map(str::trim)
        && !source_root.is_empty()
    {
        let source =
            match crate::docs_manifest::source_docs_manifest(std::path::Path::new(source_root)) {
                Ok(source) => source,
                Err(error) => {
                    return CliOutcome::new(
                        String::new(),
                        format!("{}\n", DOCS_MANIFEST_LOAD_SOURCE.replace("%s", &error)),
                        1,
                        route(),
                    );
                }
            };
        if manifest.digest != source.digest
            || manifest.documents != source.documents
            || manifest.sections != source.sections
        {
            let message = DOCS_MANIFEST_SOURCE_MISMATCH
                .replace("{source}", source_root)
                .replace("{digest}", &manifest.digest)
                .replace("{documents}", &manifest.documents.to_string())
                .replace("{sections}", &manifest.sections.to_string())
                .replace("{source_digest}", &source.digest)
                .replace("{source_documents}", &source.documents.to_string())
                .replace("{source_sections}", &source.sections.to_string());
            return CliOutcome::new(String::new(), format!("{message}\n"), 1, route());
        }
    }

    CliOutcome::new(format!("{}\n", manifest.json()), String::new(), 0, route())
}

// ---------------------------------------------------------------------------
// upgrade / update (CLI-043).
// ---------------------------------------------------------------------------

/// Channel names normalize by trim + lower-case before the accepted set check
/// (`parseCLIReleaseChannel`, upgrade.go:75-82).
fn channel_accepted(value: &str) -> bool {
    let normalized = value.trim().to_lowercase();
    matches!(
        normalized.as_str(),
        "" | "stable" | "preview" | "canary" | "beta" | "next"
    )
}

/// `reasonix upgrade|update [--check] [--force] [--channel CHANNEL] [CHANNEL]`.
pub(crate) fn upgrade_command(rest: &[String], cmd: &str) -> CliOutcome {
    let mut check = false;
    let mut force = false;
    let mut channel_flag: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let arg = rest[i].as_str();
        match arg {
            "--check" => check = true,
            "--force" => force = true,
            "--channel" => {
                let Some(next) = rest.get(i + 1) else {
                    return upgrade_err(UPGRADE_CHANNEL_VALUE);
                };
                channel_flag = Some(next.clone());
                i += 1;
            }
            _ if let Some(v) = arg.strip_prefix("--channel=") => channel_flag = Some(v.to_owned()),
            _ => positional.push(arg.to_owned()),
        }
        i += 1;
    }
    let _ = (check, force);

    if positional.len() > 1 {
        return upgrade_err(UPGRADE_ONE_POSITIONAL);
    }
    let positional_channel = positional.first().cloned().unwrap_or_default();
    if positional.len() == 1 && positional_channel.is_empty() {
        return upgrade_err("channel is required");
    }
    if let Some(flag) = &channel_flag {
        if flag.is_empty() {
            return upgrade_err(UPGRADE_CHANNEL_VALUE);
        }
        if !channel_accepted(flag) {
            let msg = UPGRADE_CHANNEL_UNSUPPORTED.replace("%q", &format!("{flag:?}"));
            return upgrade_err(&msg);
        }
    }
    if !positional_channel.is_empty()
        && channel_flag.is_some()
        && positional_channel != channel_flag.as_deref().unwrap_or_default()
    {
        let msg = UPGRADE_CHANNEL_CONFLICT
            .replace("%q", &format!("{positional_channel:?}"))
            .replace(
                "%q",
                &format!("{:?}", channel_flag.as_deref().unwrap_or_default()),
            );
        return upgrade_err(&msg);
    }
    if !positional_channel.is_empty() && !channel_accepted(&positional_channel) {
        let msg = UPGRADE_CHANNEL_UNSUPPORTED.replace("%q", &format!("{positional_channel:?}"));
        return upgrade_err(&msg);
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice(cmd),
        2,
        verb_route(cmd, "", rest.to_vec(), ParsedFlags::default()),
    )
}

fn upgrade_err(message: &str) -> CliOutcome {
    CliOutcome::new(
        String::new(),
        format!("{ERROR_PREFIX} {message}\n"),
        2,
        verb_route("upgrade", "", vec![], ParsedFlags::default()),
    )
}

// ---------------------------------------------------------------------------
// review (CLI-044).
// ---------------------------------------------------------------------------

/// `reasonix review [--base BRANCH] [--commit SHA] [--model NAME] [--instructions TEXT]`.
pub(crate) fn review_command(rest: &[String]) -> CliOutcome {
    let flags = parse(&review_specs(), rest, true);
    let route = verb_route("review", "", rest.to_vec(), flags.clone());
    if flags.help {
        return CliOutcome::new(String::new(), String::new(), 0, route);
    }
    if let Some(err) = &flags.error {
        return CliOutcome::new(String::new(), format!("{ERROR_PREFIX} {err}\n"), 2, route);
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("review"),
        2,
        route,
    )
}

// ---------------------------------------------------------------------------
// setup (CLI-045).
// ---------------------------------------------------------------------------

/// `reasonix setup [--local|-l] [path]`.
pub(crate) fn setup_command(rest: &[String]) -> CliOutcome {
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        return CliOutcome::new(
            format!("{SETUP_USAGE}\n"),
            String::new(),
            0,
            verb_route("setup", "", rest.to_vec(), ParsedFlags::default()),
        );
    }
    let mut local = false;
    let mut path: Option<String> = None;
    for arg in rest {
        match arg.as_str() {
            "--local" | "-l" => local = true,
            other if other.starts_with('-') => {
                let stderr = format!(
                    "{}\n\n{SETUP_USAGE}\n",
                    SETUP_UNKNOWN_FLAG.replace("%q", &format!("{other:?}"))
                );
                return CliOutcome::new(
                    String::new(),
                    stderr,
                    2,
                    verb_route("setup", "", rest.to_vec(), ParsedFlags::default()),
                );
            }
            other => path = Some(other.to_owned()),
        }
    }
    let _ = (local, path);
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("setup"),
        2,
        verb_route("setup", "", rest.to_vec(), ParsedFlags::default()),
    )
}

// ---------------------------------------------------------------------------
// account: login / whoami / logout (CLI-030).
// ---------------------------------------------------------------------------

/// `reasonix login|whoami|logout [args]`. The whole verb is one account flow;
/// dispatch hands it to [`crate::account::execute`] with a real port.
pub(crate) fn account_command(cmd: &str, rest: &[String]) -> CliOutcome {
    if let Some(extra) = rest.first() {
        let msg = ACCOUNT_UNEXPECTED_ARG
            .replace("%s", cmd)
            .replace("%q", &format!("{extra:?}"));
        return CliOutcome::new(
            String::new(),
            format!("{msg}\n"),
            2,
            verb_route(cmd, "", rest.to_vec(), ParsedFlags::default()),
        );
    }
    CliOutcome::new(
        String::new(),
        String::new(),
        crate::exit_codes::SUCCESS,
        crate::route::Route::Account {
            command: cmd.to_owned(),
        },
    )
}

// ---------------------------------------------------------------------------
// remote (CLI-029).
// ---------------------------------------------------------------------------

const REMOTE_READONLY_TOP: [&str; 5] = ["list", "ls", "help", "-h", "--help"];
const REMOTE_STUBS: [&str; 3] = [
    "attach-workspace",
    "runtime-workbench",
    "workbench-build-id",
];

/// `reasonix remote <verb>`.
pub(crate) fn remote_command(rest: &[String], env: &CliEnv) -> CliOutcome {
    let Some(first) = rest.first() else {
        return CliOutcome::new(
            format!("{REMOTE_USAGE}\n"),
            String::new(),
            2,
            verb_route("remote", "", vec![], ParsedFlags::default()),
        );
    };
    if matches!(first.as_str(), "help" | "-h" | "--help") {
        return CliOutcome::new(
            format!("{REMOTE_USAGE}\n"),
            String::new(),
            0,
            verb_route("remote", "help", rest[1..].to_vec(), ParsedFlags::default()),
        );
    }
    if env.agent_child && !remote_readonly(rest) {
        let msg = REMOTE_REFUSED_AGENT_CHILD
            .replace("%s", first)
            .replace("%s", AGENT_CHILD_ENV);
        return CliOutcome::new(
            String::new(),
            format!("{msg}\n"),
            77,
            verb_route("remote", first, rest[1..].to_vec(), ParsedFlags::default()),
        );
    }
    if REMOTE_STUBS.contains(&first.as_str()) {
        let msg = REMOTE_REMOVED_STUB.replace("%s", first);
        return CliOutcome::new(
            String::new(),
            format!("{msg}\n"),
            1,
            verb_route("remote", first, rest[1..].to_vec(), ParsedFlags::default()),
        );
    }
    let known = [
        "add", "list", "ls", "remove", "rm", "import", "test", "connect", "open", "wsl", "status",
        "forward", "serve", "fs",
    ];
    if !known.contains(&first.as_str()) {
        let stderr = format!(
            "{}\n\n",
            REMOTE_UNKNOWN_SUBCOMMAND.replace("%q", &format!("{first:?}"))
        );
        return CliOutcome::new(
            format!("{REMOTE_USAGE}\n"),
            stderr,
            2,
            verb_route("remote", first, rest[1..].to_vec(), ParsedFlags::default()),
        );
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice(&format!("remote {first}")),
        2,
        verb_route("remote", first, rest[1..].to_vec(), ParsedFlags::default()),
    )
}

fn remote_readonly(rest: &[String]) -> bool {
    let first = rest.first().map(String::as_str).unwrap_or_default();
    if REMOTE_READONLY_TOP.contains(&first) {
        return true;
    }
    if first == "wsl" {
        return matches!(rest.get(1).map(String::as_str), Some("list") | Some("test"));
    }
    false
}

// ---------------------------------------------------------------------------
// trust (CLI-037).
// ---------------------------------------------------------------------------

/// `reasonix trust [--dir PATH] [--yes [--allow-providers]|--revoke]`.
pub(crate) fn trust_command(rest: &[String]) -> CliOutcome {
    let options = match crate::trust::parse_trust_args(rest) {
        Ok(options) => options,
        Err(message) => return trust_err(&message),
    };
    let mut flags = ParsedFlags::default();
    if options.yes {
        flags.values.push(("yes".into(), "true".into()));
    }
    if options.revoke {
        flags.values.push(("revoke".into(), "true".into()));
    }
    if options.allow_providers {
        flags.values.push(("allow-providers".into(), "true".into()));
    }
    if !options.dir.is_empty() {
        flags.values.push(("dir".into(), options.dir));
    }
    CliOutcome::new(
        String::new(),
        crate::route::unmigrated_notice("trust"),
        2,
        verb_route("trust", "", rest.to_vec(), flags),
    )
}

fn trust_err(message: &str) -> CliOutcome {
    // Reference writes parser errors to stdout (out=os.Stdout), exit 2.
    CliOutcome::new(
        format!("{message}\n"),
        String::new(),
        2,
        verb_route("trust", "", vec![], ParsedFlags::default()),
    )
}
