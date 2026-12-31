//! `reasonix run`: one non-interactive turn (docs/contracts/cli.md §7.1).
//!
//! The slice owns four decisions and delegates every machine below them: the
//! flag matrix (which run flags this build executes and which it refuses with
//! a typed identity), the prompt (positionals, else piped stdin, else the
//! usage hint), the boot steps a one-shot needs (the layered config load with
//! its flag layer, the provider/model resolution, the runtime spec), and the
//! turn's exit code (the classifier in [`crate::exit_codes`]). The turn itself
//! is the kernel's `TurnController` over a `Hub::open_runtime` runtime: the CLI
//! never reimplements sampling, tools, approval, or transcript persistence.
//!
//! `assembly::boot::plan` is the composed boot a *binary* drives. The CLI may
//! not link the composition root (xtask `deps`, ADR-0001), so this module
//! composes the same boot stages a one-shot has inputs for — the config load
//! with its flag layer (`load_for_root_with_flags` + `arm_secrets`), the
//! installed-package overlay, the provider/model resolution, and the hub open
//! machine with the legacy rescue producer the bare `/migrate` arm runs
//! ([`open_hub`]) — and omits the stages a one-shot has no input for (the MCP
//! host) rather than faking them.
//!
//! Non-interactive means no surface can answer a person's prompt: an approval
//! or ask the policy cannot answer itself fails the run at once (exit 1,
//! naming the tool) instead of wedging. `reasonix run` returns the assistant
//! text as stdout and every diagnostic, notice, and tool line as stderr.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::TurnError;
use reasonix_agent::approval::{ApprovalConfig, Policy, mode};
use reasonix_config::resolve::{UNCONFIGURED_KIND, UNCONFIGURED_MODEL, unconfigured_ref};
use reasonix_config::root_load::{LoadForRootOptions, load_for_root_with_flags};
use reasonix_config::{
    Config, FlagOverrides, RootEnv, forbidden_roots_for_root, overlay_installed_packages_for_root,
    session_allow_write_roots, session_write_roots,
};
use reasonix_serve::boot::arm_secrets;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::sink;
use reasonix_session::fanout::{BroadcasterHandle, SubscriptionMode};
use reasonix_session::hub::{
    BashSpecFacts, Hub, HubOptions, HubPaths, MemoryProactiveMode, MemoryRuntimeOptions,
    ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec, declared_bash_spec,
    declared_shell_pin,
};
use reasonix_session::model::{HubRefusal, OpenRuntimeRequest, RuntimeId};
use reasonix_session::permission_vocabulary::SavedRules;
use reasonix_session::turns::{SubmitRefusal, TurnReceipt};
use reasonix_tools::wiring::MemoryToolPolicy;

use crate::approval::{ApprovalConflict, approval_conflict, yolo_active};
use crate::exit_codes::{self, RunCompletion};
use crate::flags::ParsedFlags;
use crate::permission::{ApprovalMode, parse_permission_mode};
use crate::preset::{TokenMode, parse_runtime_profile};
use crate::text::*;

/// How long one approval prompt may wait before the kernel answers "blocked"
/// itself. A run never has a person to answer, so the event loop refuses the
/// prompt the moment it appears; this deadline is the wedge guard that keeps a
/// missed event from stalling forever.
const APPROVAL_PROMPT_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a cancelled turn may take to unwind once the run has decided to
/// stop waiting for it.
const CANCEL_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

/// Run flags this build does not execute. Each one is refused by name with the
/// same typed line; the list is the reference's full run set minus the slice
/// this build wires (`docs/contracts/cli.md` §7.1).
pub const UNSUPPORTED_RUN_FLAGS: [&str; 13] = [
    "profile",
    "agent-composition",
    "show-thinking",
    "debug",
    "metrics",
    "trajectory",
    "ablate",
    "fold-index",
    "continue",
    "resume",
    "takeover",
    "copy",
    "events-jsonl",
];

/// One refused invocation, as the typed identities a caller can match on
/// rather than prose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunProblem {
    /// The flag parser's own diagnostic (unknown flag, missing value); the
    /// text is already the reference's.
    Flag(String),
    /// A run flag this build does not execute.
    UnsupportedFlag(&'static str),
    /// `--output-format` named a shape this build does not print.
    UnsupportedOutputFormat(String),
    /// `--output-format` named no shape at all.
    UnknownOutputFormat(String),
    /// `--max-steps` was not an integer.
    InvalidMaxSteps(String),
    /// `--preset` named no token mode.
    UnknownPreset(String),
    /// `--permission-mode` named no posture.
    UnknownPermissionMode(String),
    /// `--permission-mode plan` needs an interactive session.
    PlanRequiresInteractive,
    /// The approval flags contradict each other.
    ApprovalConflict(ApprovalConflict),
}

impl RunProblem {
    /// The single stderr line this problem renders (with the `error:` prefix,
    /// without the trailing newline).
    pub fn message(&self) -> String {
        match self {
            Self::Flag(text) => format!("{ERROR_PREFIX} {text}"),
            Self::UnsupportedFlag(flag) => format!(
                "{ERROR_PREFIX} {}",
                fill_slots(RUN_UNSUPPORTED_FLAG_FMT, &[flag])
            ),
            Self::UnsupportedOutputFormat(value) => format!(
                "{ERROR_PREFIX} {}",
                fill_slots(RUN_UNSUPPORTED_OUTPUT_FMT, &[value])
            ),
            Self::UnknownOutputFormat(value) => format!(
                "{ERROR_PREFIX} {}",
                fill_slots(RUN_UNKNOWN_OUTPUT_FMT, &[value])
            ),
            Self::InvalidMaxSteps(value) => format!(
                "{ERROR_PREFIX} {}",
                fill_slots(RUN_INVALID_MAX_STEPS_FMT, &[value])
            ),
            Self::UnknownPreset(message) | Self::UnknownPermissionMode(message) => {
                format!("{ERROR_PREFIX} {message}")
            }
            Self::PlanRequiresInteractive => format!("{ERROR_PREFIX} {PLAN_REQUIRES_INTERACTIVE}"),
            Self::ApprovalConflict(conflict) => format!("{ERROR_PREFIX} {}", conflict.message()),
        }
    }
}

/// Every problem one invocation hit, in rendering order. A rejected run lists
/// all of them one per line, so a caller fixing a script sees the whole set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunProblems {
    pub problems: Vec<RunProblem>,
}

impl RunProblems {
    fn of(problems: Vec<RunProblem>) -> Self {
        Self { problems }
    }

    /// One `error:` line per problem, newline-terminated.
    pub fn render(&self) -> String {
        let mut out = String::new();
        for problem in &self.problems {
            out.push_str(&problem.message());
            out.push('\n');
        }
        out
    }
}

/// The approval posture one run executes under: the kernel mode string plus
/// the tools this posture accepts up front (the `acceptEdits` allow-list).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalPosture {
    pub mode: &'static str,
    pub allow: Vec<&'static str>,
}

impl ApprovalPosture {
    fn ask() -> Self {
        Self {
            mode: mode::ASK,
            allow: Vec::new(),
        }
    }
}

/// Everything the flags resolve to before anything touches the process. The
/// prompt is not here: it depends on stdin, which only the process entry can
/// read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOptions {
    /// Positionals, joined by [`resolve_prompt`] into the task text.
    pub positionals: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub preset: TokenMode,
    pub approval: ApprovalPosture,
    pub max_steps: Option<i64>,
    pub add_dirs: Vec<String>,
    pub allowed_tools: Vec<String>,
    pub dir: Option<String>,
    /// Honest operators: inputs this build accepts but cannot apply to the
    /// runtime it opens. A run prints them before the turn starts.
    pub warnings: Vec<String>,
}

/// Where the prompt may come from besides the positionals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdinText<'a> {
    /// No pipe: nothing else can supply a prompt.
    Tty,
    /// A pipe; empty or whitespace-only text cannot supply a prompt either.
    Piped(&'a str),
}

/// Why a run has no prompt to execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptMissing;

impl PromptMissing {
    /// The reference's usage hint, newline-terminated.
    pub fn render(self) -> String {
        format!("{USAGE_RUN_HINT}\n")
    }
}

/// Resolves the task text: the joined positionals, else piped stdin. Both
/// empty is the usage hint (exit 2), never an empty turn.
pub fn resolve_prompt(
    positionals: &[String],
    stdin: StdinText<'_>,
) -> Result<String, PromptMissing> {
    let joined = positionals.join(" ").trim().to_owned();
    if !joined.is_empty() {
        return Ok(joined);
    }
    match stdin {
        StdinText::Piped(text) if !text.trim().is_empty() => Ok(text.trim().to_owned()),
        _ => Err(PromptMissing),
    }
}

/// The run matrix over a raw argv tail: parse with the run flag set, then
/// [`validate`]. The entry parses once for the route and validates there; this
/// is the same decision for a caller that holds only the arguments.
pub fn options_from_args(args: &[String]) -> Result<RunOptions, RunProblems> {
    validate(&crate::flags::parse(&crate::flags::run_specs(), args, true))
}

/// Validates the parsed run flags against this build's matrix. Pure: no I/O,
/// The approval posture in flag precedence order: `--permission-mode`, then
/// `--auto`, then yolo. A rejected posture is a problem, not a default.
fn approval_from(flags: &ParsedFlags, problems: &mut Vec<RunProblem>) -> ApprovalPosture {
    let mut approval = ApprovalPosture::ask();
    if let Some(raw) = flags.value("permission-mode") {
        match parse_permission_mode(raw) {
            Ok(posture) if posture.plan => problems.push(RunProblem::PlanRequiresInteractive),
            Ok(posture) => approval = posture_of(posture.approval, posture.allow),
            Err(err) => problems.push(RunProblem::UnknownPermissionMode(err)),
        }
    }
    if flags.bool("auto") {
        approval = ApprovalPosture {
            mode: mode::AUTO,
            allow: Vec::new(),
        };
    }
    if yolo_active(flags) {
        approval = ApprovalPosture {
            mode: mode::YOLO,
            allow: Vec::new(),
        };
    }
    approval
}

/// no process state, so the route, the entry, and the tests read one decision.
pub fn validate(flags: &ParsedFlags) -> Result<RunOptions, RunProblems> {
    if let Some(err) = &flags.error {
        return Err(RunProblems::of(vec![RunProblem::Flag(err.clone())]));
    }
    // The approval triple is a contradiction regardless of what else is wrong:
    // the reference reports it before any other check.
    if let Some(conflict) = approval_conflict(flags) {
        return Err(RunProblems::of(vec![RunProblem::ApprovalConflict(
            conflict,
        )]));
    }

    let mut problems = Vec::new();

    for flag in UNSUPPORTED_RUN_FLAGS {
        if flags.changed(flag) {
            problems.push(RunProblem::UnsupportedFlag(flag));
        }
    }

    if flags.changed("output-format") {
        match flags.value("output-format").unwrap_or("text") {
            "text" => {}
            value @ ("json" | "stream-json") => {
                problems.push(RunProblem::UnsupportedOutputFormat(value.to_owned()));
            }
            other => problems.push(RunProblem::UnknownOutputFormat(other.to_owned())),
        }
    }

    let mut max_steps = None;
    if let Some(raw) = flags.value("max-steps") {
        match raw.trim().parse::<i64>() {
            Ok(steps) => max_steps = Some(steps),
            Err(_) => problems.push(RunProblem::InvalidMaxSteps(raw.to_owned())),
        }
    }

    let mut preset = TokenMode::Full;
    let mut preset_raw = String::new();
    if let Some(raw) = flags.value("preset") {
        preset_raw = raw.to_owned();
        match parse_runtime_profile(raw) {
            Ok(mode) => preset = mode,
            Err(err) => problems.push(RunProblem::UnknownPreset(err)),
        }
    }

    let approval = approval_from(flags, &mut problems);

    if !problems.is_empty() {
        return Err(RunProblems::of(problems));
    }

    let allowed_tools = flags
        .values("allowed-tools")
        .into_iter()
        .chain(flags.values("allowedTools"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let add_dirs = flags
        .values("add-dir")
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();

    // Accepted inputs the runtime this build opens has no slot for: say so
    // rather than let a guard the person asked for pass silently.
    let mut warnings = Vec::new();
    if max_steps.is_some() {
        warnings.push(RUN_MAX_STEPS_UNWIRED.to_owned());
    }
    if !add_dirs.is_empty() {
        warnings.push(RUN_ADD_DIR_UNWIRED.to_owned());
    }
    if preset != TokenMode::Full {
        warnings.push(fill_slots(RUN_PRESET_UNWIRED_FMT, &[&preset_raw]));
    }

    Ok(RunOptions {
        positionals: flags.positionals.clone(),
        model: flags.value("model").map(str::to_owned),
        effort: flags.value("effort").map(str::to_owned),
        preset,
        approval,
        max_steps,
        add_dirs,
        allowed_tools,
        dir: flags.value("dir").map(str::to_owned),
        warnings,
    })
}

fn posture_of(approval: ApprovalMode, allow: Vec<&'static str>) -> ApprovalPosture {
    let mode = match approval {
        ApprovalMode::Ask | ApprovalMode::AskAllowEdits | ApprovalMode::Plan => mode::ASK,
        ApprovalMode::ReadOnly => mode::READ_ONLY,
        ApprovalMode::Auto => mode::AUTO,
        ApprovalMode::DontAsk => mode::DONT_ASK,
        ApprovalMode::Yolo => mode::YOLO,
    };
    ApprovalPosture { mode, allow }
}

/// The process paths one run needs: the caller's directory, the config roots
/// and the hub's state root. Explicit so a test can drive a run against a
/// temporary home without mutating the process environment.
#[derive(Debug, Clone)]
pub struct RunPaths {
    pub cwd: PathBuf,
    pub root_env: RootEnv,
    pub hub_paths: HubPaths,
}

impl RunPaths {
    /// The paths this process's environment names.
    pub fn from_process() -> Self {
        Self {
            cwd: std::env::current_dir().unwrap_or_default(),
            root_env: RootEnv::process(),
            hub_paths: HubPaths::from_process_roots().unwrap_or(HubPaths {
                state_root: PathBuf::new(),
            }),
        }
    }
}

/// What one run wrote (assistant text) and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub stdout: String,
    pub code: i32,
}

/// `reasonix run`, from parsed options to process status. `out_err` streams
/// diagnostics while the turn runs; stdout is the assistant text, handed back
/// once the turn finished cleanly.
pub fn run(
    options: &RunOptions,
    stdin: StdinText<'_>,
    paths: &RunPaths,
    out_err: &mut dyn Write,
) -> RunOutcome {
    for warning in &options.warnings {
        let _ = writeln!(out_err, "warning: {warning}");
    }
    let prompt = match resolve_prompt(&options.positionals, stdin) {
        Ok(prompt) => prompt,
        Err(missing) => {
            let _ = write!(out_err, "{}", missing.render());
            return RunOutcome {
                stdout: String::new(),
                code: exit_codes::USAGE,
            };
        }
    };

    let root = match &options.dir {
        Some(dir) => match resolve_dir(dir, &paths.cwd) {
            Ok(root) => root,
            Err(message) => {
                let _ = writeln!(out_err, "{ERROR_PREFIX} {message}");
                return RunOutcome {
                    stdout: String::new(),
                    code: exit_codes::USAGE,
                };
            }
        },
        None => paths.cwd.clone(),
    };
    let root = root.to_string_lossy().into_owned();

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            let _ = writeln!(out_err, "{ERROR_PREFIX} runtime: {err}");
            return RunOutcome {
                stdout: String::new(),
                code: exit_codes::RUNTIME_FAILURE,
            };
        }
    };
    runtime.block_on(drive(options, &prompt, &root, paths, out_err))
}

fn resolve_dir(dir: &str, cwd: &Path) -> Result<PathBuf, String> {
    let path = Path::new(dir);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    if path.is_dir() {
        Ok(path)
    } else {
        Err(format!("--dir {dir:?} is not a directory"))
    }
}

/// The boot steps a one-shot needs: the layered load (user, project, flag
/// layer last) with the secret read-denylists armed, then the installed-package
/// overlay the composition root applies to the same load. A package that will
/// not read is a warning line, never a stop, as on the desktop boot.
pub fn boot_config(
    options: &RunOptions,
    root_env: &RootEnv,
    root: &str,
    out_err: &mut dyn Write,
) -> Config {
    let flags = FlagOverrides {
        model: options.model.clone(),
        effort: options.effort.clone(),
    };
    let mut config = load_for_root_with_flags(
        root_env,
        Path::new(root),
        LoadForRootOptions::default(),
        &flags,
    );
    arm_secrets(&config);
    let overlay = overlay_installed_packages_for_root(&mut config, root_env, root);
    for warning in &overlay.warnings {
        let _ = writeln!(out_err, "warning: {warning}");
    }
    config
}

/// [`boot_config`] projected onto the construction spec the hub opens from.
pub fn boot_spec(
    options: &RunOptions,
    root_env: &RootEnv,
    root: &str,
    out_err: &mut dyn Write,
) -> RuntimeSpec {
    build_spec(
        &boot_config(options, root_env, root, out_err),
        root,
        options,
        root_env,
    )
}

/// The construction spec one runtime opens from (the same projection
/// `assembly::host::runtime_spec_for` makes, composed here because the CLI may
/// not link the composition root): the config's policy, memory, limits, prompt,
/// fold bounds and `[tools.shell]` pin, plus the provider the model reference
/// resolves to. A config with no source opens the unconfigured placeholder; the
/// first turn is refused with `provider.none_configured` rather than answered
/// by a fake.
fn build_spec(
    config: &Config,
    root: &str,
    options: &RunOptions,
    root_env: &RootEnv,
) -> RuntimeSpec {
    let mut spec = RuntimeSpec {
        workspace_root: root.to_owned(),
        policy: run_policy(config, options),
        permission_rules: SavedRules::from_lists(
            &config.permissions.allow,
            &config.permissions.ask,
            &config.permissions.deny,
        ),
        memory_options: MemoryRuntimeOptions {
            pinned_budget_chars: config.memory.pinned_budget_chars,
            recall_limit: config.memory.recall_limit,
            recall_max_chars: config.memory.recall_max_chars,
            instructions_unverified: true,
        },
        memory_policy: MemoryToolPolicy {
            proactive: match config.memory_proactive() {
                "off" => MemoryProactiveMode::Off,
                "auto" => MemoryProactiveMode::Auto,
                _ => MemoryProactiveMode::Ask,
            },
            ..MemoryToolPolicy::default()
        },
        changed_files_protected: config.tools.changed_files_protected(),
        bash_timeout: config.tools.bash_timeout_duration(),
        allow_write_roots: session_allow_write_roots(config, root_env, root),
        system_prompt: config.agent.system_prompt.clone(),
        ..RuntimeSpec::default()
    };
    if let Some(model) = options
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        spec.model = model.to_owned();
    }
    let reference = if spec.model.trim().is_empty() {
        config.default_model.clone()
    } else {
        spec.model.clone()
    };
    let resolved = match config.resolve_model(&reference) {
        Some(entry) => {
            if spec.model.trim().is_empty() {
                spec.model = entry.model.clone();
            }
            spec.provider_ref = format!("{}/{}", entry.name, entry.model);
            // The fold bounds ride the same boundary the endpoint does, so a
            // `reasonix run` compacts at the declared share instead of never
            // (Go `build.go:530-531`; the composition is `Config::window_numbers`).
            let window = config.window_numbers(&entry);
            spec.context_window = window.context_window;
            spec.compact_ratio = window.compact_ratio;
            spec.answers = reasonix_serve::provider_meta::answers_for_kind(&entry.kind);
            spec.pricing = reasonix_serve::provider_meta::rate_card_for(
                &reasonix_serve::provider_meta::descriptor_for(&entry, &entry.model),
            );
            if !entry.base_url.trim().is_empty() {
                spec.endpoint = entry.base_url.trim().to_owned();
            }
            spec.api_key = entry.resolved_api_key.clone();
            true
        }
        None => false,
    };
    let no_source = !resolved
        && config
            .providers
            .iter()
            .all(|entry| entry.kind == UNCONFIGURED_KIND);
    if no_source {
        spec.provider_posture = ProviderPosture::Unconfigured;
        spec.model = UNCONFIGURED_MODEL.to_owned();
        spec.provider_ref = unconfigured_ref();
    }
    let shell = &config.tools.shell;
    spec.shell_pin = declared_shell_pin(
        &shell.prefer,
        &shell.path,
        &shell.args,
        config.sandbox.bash_mode(),
    );
    spec.bash_spec = declared_bash_spec(BashSpecFacts {
        mode: config.sandbox.bash_mode(),
        write_roots: &session_write_roots(config, root_env, root),
        forbid_read_roots: &forbidden_roots_for_root(config, root_env, root),
        allow_devices: &config.sandbox.allow_devices,
        network: config.sandbox.network,
        shell_env: &shell.env,
    });
    spec
}

/// The configured rules, the posture's own grants, and `--allowed-tools`
/// (which the policy documents as the frontend/session override).
fn run_policy(config: &Config, options: &RunOptions) -> Policy {
    let permissions = &config.permissions;
    let allow = permissions
        .allow
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let ask = permissions
        .ask
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let deny = permissions
        .deny
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let mut policy = Policy::new(permissions.mode(), &allow, &ask, &deny)
        .with_unsandboxed_media_ask(false)
        .with_allow_dynamic_bash_fallback(permissions.allow_dynamic_bash)
        .with_ask_on_origin(permissions.ask_on_external_origin);
    let mut grants = options.approval.allow.clone();
    grants.extend(options.allowed_tools.iter().map(String::as_str));
    if !grants.is_empty() {
        policy = policy.with_session_allow(&grants);
    }
    policy
}

/// What one event frame asks of the turn loop.
enum EventStep {
    More,
    Halt,
    Human(String),
}

/// Renders a frame's visible effect and returns the step the loop must take.
fn render_event(
    event: &sink::Event,
    text: &mut String,
    refusal_codes: &mut Vec<String>,
    out_err: &mut dyn Write,
) -> EventStep {
    match event.kind.as_str() {
        "text" => {
            text.push_str(&event.text);
            EventStep::More
        }
        "notice" => {
            if !event.text.is_empty() {
                let _ = writeln!(out_err, "notice: {}", event.text);
            }
            EventStep::More
        }
        "tool_dispatch" => {
            if let Some(tool) = &event.tool
                && !tool.partial
            {
                let _ = writeln!(out_err, "\u{00b7} {}", tool.name);
            }
            EventStep::More
        }
        "tool_result" => {
            if let Some(tool) = &event.tool {
                if !tool.refusal_code.is_empty() {
                    refusal_codes.push(tool.refusal_code.clone());
                    let _ = writeln!(out_err, "! {}: {}", tool.name, tool.refusal_code);
                } else if !tool.err.is_empty() {
                    let _ = writeln!(out_err, "! {}: {}", tool.name, tool.err);
                }
            }
            EventStep::More
        }
        // A prompt no person can answer: fail closed at once and name the tool
        // the kernel asked about.
        "approval_request" => EventStep::Human(
            event
                .approval
                .as_ref()
                .map(|approval| approval.tool.clone())
                .unwrap_or_default(),
        ),
        "ask_request" => EventStep::Human("ask".to_owned()),
        "turn_done" => EventStep::Halt,
        _ => EventStep::More,
    }
}

/// The run's hub: its approval posture and emit chain, plus the legacy rescue
/// producer this entry installs, so a controller the hub opens answers the bare
/// `/migrate` arm with a real run instead of refusing for want of one.
pub fn open_hub(spec: RuntimeSpec, options: &RunOptions, paths: &RunPaths) -> Arc<Hub> {
    let kit = Arc::new(RunKit {
        approval: Some(ApprovalConfig {
            mode: options.approval.mode,
            timeout: APPROVAL_PROMPT_TIMEOUT,
        }),
    });
    Arc::new(Hub::with_options(
        paths.hub_paths.clone(),
        HubOptions {
            spec,
            kit,
            extension_surfaces: None,
            legacy_migration: Some(crate::migration::RescueRunner::for_run(
                &paths.root_env,
                &paths.hub_paths,
            )),
            legacy_listings: None,
        },
    ))
}

async fn drive(
    options: &RunOptions,
    prompt: &str,
    root: &str,
    paths: &RunPaths,
    out_err: &mut dyn Write,
) -> RunOutcome {
    let spec = boot_spec(options, &paths.root_env, root, out_err);
    let hub = open_hub(spec, options, paths);
    let id = match hub.open_runtime(OpenRuntimeRequest {
        root: root.to_owned(),
        ..OpenRuntimeRequest::default()
    }) {
        Ok(summary) => RuntimeId(summary.id),
        Err(refusal) => {
            let _ = writeln!(
                out_err,
                "{ERROR_PREFIX} open.{}: {refusal}",
                hub_refusal_code(&refusal)
            );
            return failed();
        }
    };
    let controller = match hub.turn_controller(id.clone()) {
        Some(controller) => controller,
        None => {
            let _ = writeln!(out_err, "{ERROR_PREFIX} open.runtime_missing: {id:?}");
            return failed();
        }
    };
    let broadcaster = match hub.broadcaster(id.clone()) {
        Some(broadcaster) => broadcaster,
        None => {
            let _ = writeln!(out_err, "{ERROR_PREFIX} open.fanout_missing: {id:?}");
            return failed();
        }
    };
    // Subscribe before the turn starts: the broadcaster replays from seq 0, so
    // no frame of this turn can land before the reader is parked.
    let mut events = broadcaster.subscribe(SubscriptionMode::From(0));

    let submit_controller = controller.clone();
    let task = prompt.to_owned();
    let mut submitted = tokio::spawn(async move { submit_controller.submit(&task).await });

    let mut text = String::new();
    let mut refusal_codes: Vec<String> = Vec::new();
    let mut needs_human: Option<String> = None;
    let mut interrupted = false;

    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);

    loop {
        tokio::select! {
            frame = events.recv() => {
                let Some(frame) = frame else { break };
                let Ok(event) = serde_json::from_slice::<sink::Event>(&frame.data) else {
                    continue;
                };
                match render_event(&event, &mut text, &mut refusal_codes, out_err) {
                    EventStep::Halt => break,
                    EventStep::Human(tool) => {
                        needs_human = Some(tool);
                        controller.cancel();
                        break;
                    }
                    EventStep::More => {}
                }
            }
            _ = &mut ctrl_c, if !interrupted => {
                interrupted = true;
                controller.cancel();
                break;
            }
            // The turn ends with `turn_done`; this tick only covers a sink
            // that dropped that frame, so a finished turn can never wedge the
            // reader on a quiet fan-out.
            _ = tokio::time::sleep(Duration::from_millis(50)) => {
                if submitted.is_finished() {
                    break;
                }
            }
        }
    }

    let receipt = match tokio::time::timeout(CANCEL_DRAIN_TIMEOUT, &mut submitted).await {
        Ok(Ok(receipt)) => receipt,
        Ok(Err(_)) => {
            let _ = writeln!(
                out_err,
                "{ERROR_PREFIX} turn.join_failed: the turn task panicked"
            );
            return failed();
        }
        Err(_) => {
            let _ = writeln!(
                out_err,
                "{ERROR_PREFIX} turn.unwound: the turn did not stop after cancellation"
            );
            return failed();
        }
    };

    if let Some(tool) = needs_human {
        let _ = writeln!(
            out_err,
            "{ERROR_PREFIX} {}",
            fill_slots(RUN_NEEDS_HUMAN_FMT, &[&tool])
        );
        return failed();
    }
    if interrupted {
        let _ = writeln!(out_err, "cancelled");
        return RunOutcome {
            stdout: String::new(),
            code: exit_codes::RUN_CANCELLED,
        };
    }
    match receipt {
        Ok(receipt) => finish(&receipt, text, &refusal_codes, out_err),
        Err(refusal) => {
            let _ = writeln!(
                out_err,
                "{ERROR_PREFIX} {}",
                submit_refusal_message(refusal)
            );
            failed()
        }
    }
}

fn failed() -> RunOutcome {
    RunOutcome {
        stdout: String::new(),
        code: exit_codes::RUNTIME_FAILURE,
    }
}

fn finish(
    receipt: &TurnReceipt,
    text: String,
    refusal_codes: &[String],
    out_err: &mut dyn Write,
) -> RunOutcome {
    if let Some(error) = &receipt.error {
        let _ = writeln!(out_err, "{ERROR_PREFIX} {}", turn_failure_message(error));
        return failed();
    }
    let codes = refusal_codes.iter().map(String::as_str).collect::<Vec<_>>();
    RunOutcome {
        stdout: text,
        code: RunCompletion::after_denials(&codes).exit_code(),
    }
}

fn submit_refusal_message(refusal: SubmitRefusal) -> String {
    match refusal {
        SubmitRefusal::Busy => "turn.busy: a turn is already running on this runtime".to_owned(),
        SubmitRefusal::NoProviderConfigured => RUN_NO_PROVIDER.to_owned(),
    }
}

fn turn_failure_message(error: &TurnError) -> String {
    match error {
        TurnError::Provider(err) => format!("turn.provider: {err}"),
        TurnError::Cancelled => "turn.cancelled: the turn was cancelled".to_owned(),
        TurnError::EmptyFinal { .. } => format!("turn.empty_final: {error}"),
        TurnError::Composition(message) => format!("turn.composition: {message}"),
        TurnError::ContextToolLoop { .. } => format!("turn.context_tool_loop: {error}"),
        TurnError::CompactionRequired { .. } => format!("turn.compaction_required: {error}"),
    }
}

fn hub_refusal_code(refusal: &HubRefusal) -> &'static str {
    match refusal {
        HubRefusal::UnsupportedInThisBuild => "unsupported",
        HubRefusal::MissingField { .. } => "missing_field",
        HubRefusal::WorkspaceMissing { .. } => "workspace.folder_missing",
        HubRefusal::NoWorkspace => "workspace.none",
        HubRefusal::AlreadyOpen { .. } => "runtime.already_open",
        HubRefusal::CompositionUnavailable { .. } => "agent.composition_unavailable",
        HubRefusal::RuntimeNotFound { .. } => "runtime.not_found",
        HubRefusal::ProviderConfig { .. } => "provider.config",
        HubRefusal::AnswersMismatch { .. } => "model.decision_only",
        HubRefusal::ResumeTranscript { .. } => "session.resume_failed",
        _ => "refused",
    }
}

/// The per-runtime kit: one broadcaster and the shared emit chain over it —
/// the composition the pane kit mints — carrying the run's approval posture.
struct RunKit {
    approval: Option<ApprovalConfig>,
}

impl RuntimeKitFactory for RunKit {
    fn kit(&self) -> RuntimeKit {
        let broadcaster = Arc::new(Broadcaster::new());
        let handle: Arc<dyn BroadcasterHandle> = broadcaster.clone();
        RuntimeKit {
            broadcaster: handle,
            sink: emit_pipeline(broadcaster),
            approval: self.approval,
        }
    }
}

/// `mark_embedded_diffs(coalesce(sync(cost_quote_sink(broadcaster))))`: the
/// turn machine's emit chain over the runtime's own broadcaster.
fn emit_pipeline(broadcaster: Arc<Broadcaster>) -> Arc<dyn reasonix_agent::sink::Sink> {
    let terminal: Arc<dyn sink::Sink> = broadcaster;
    let terminal = sink::cost_quote_sink(terminal, None);
    let pipeline = sink::coalesce(sink::sync_sink(terminal), sink::DEFAULT_STREAM_DELTA_WINDOW);
    let pipeline = sink::mark_embedded_diffs(pipeline, false);
    Arc::new(sink::PipelineSink::new(pipeline))
}
