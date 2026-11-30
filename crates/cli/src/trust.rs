//! `reasonix trust`: option parsing and the approval plan it produces
//! (CLI-037).
//!
//! Parity target: `internal/frontend/cli/trust.go`. The program and grant
//! stores belong to the config package; this module decides what is offered,
//! what `--allow-providers` withholds, and what the person is told either way.

use crate::text::{
    TRUST_APPROVED, TRUST_CHOOSE_ONE, TRUST_NON_INTERACTIVE, TRUST_PROVIDER_HELD_BACK,
    TRUST_REVOKED, TRUST_SCOPE, TRUST_UNKNOWN_ARG,
};

/// Parsed `trust` options.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrustOptions {
    pub dir: String,
    pub yes: bool,
    pub revoke: bool,
    pub allow_providers: bool,
}

/// Parses `trust` arguments; the message is what the command prints on
/// stdout with exit 2.
pub fn parse_trust_args(args: &[String]) -> Result<TrustOptions, String> {
    let mut opts = TrustOptions::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--yes" | "-y" => opts.yes = true,
            "--revoke" => opts.revoke = true,
            "--allow-providers" => opts.allow_providers = true,
            "--dir" if i + 1 < args.len() => {
                i += 1;
                opts.dir = args[i].clone();
            }
            _ if arg.starts_with("--dir=") => {
                opts.dir = arg.trim_start_matches("--dir=").to_owned();
            }
            other => {
                return Err(TRUST_UNKNOWN_ARG.replace("%q", &format!("{other:?}")));
            }
        }
        i += 1;
    }
    if opts.yes && opts.revoke {
        return Err(TRUST_CHOOSE_ONE.to_owned());
    }
    Ok(opts)
}

/// A program the folder's own files name, as the approval listing shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingProgram {
    /// `provider` or `endpoint` hand the API key to an address the folder
    /// wrote; the other kinds run locally.
    pub kind: String,
    pub name: String,
    pub detail: String,
    pub declaration: String,
    pub files: Vec<String>,
}

impl PendingProgram {
    /// Whether approving this one sends the person's API key to the folder's
    /// own address.
    pub fn hands_over_api_key(&self) -> bool {
        matches!(self.kind.as_str(), "provider" | "endpoint")
    }
}

/// The recorded trust decision for the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustState {
    Undecided,
    Trusted,
}

/// Answers the interactive prompts would collect; the plan never reads stdin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrustAnswers {
    /// "Trust this folder and approve what it names, as it is now?"
    pub approve_folder: bool,
    /// "Send your API key to the provider address(es) above?"
    pub send_api_keys: bool,
}

/// What the command would do, and the text it would print.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrustPlan {
    pub stdout: String,
    pub code: i32,
    pub approve: Vec<PendingProgram>,
    pub held: Vec<PendingProgram>,
    pub trusts_folder: bool,
    pub revokes: bool,
}

/// Builds the plan; a `None` answer means the prompt is not shown at all.
pub fn plan_trust(
    options: &TrustOptions,
    root: &str,
    can_trust: bool,
    state: TrustState,
    pending: Vec<PendingProgram>,
    interactive: bool,
    answers: TrustAnswers,
) -> TrustPlan {
    let mut plan = TrustPlan::default();
    if options.revoke {
        plan.revokes = true;
        plan.stdout
            .push_str(&format!("{}\n", TRUST_REVOKED.replace("%s", root)));
        return plan;
    }
    if !can_trust {
        plan.stdout.push_str(&format!(
            "{root} is a filesystem root, holds a home directory, or holds Reasonix's own files; \
             it is not trusted as a whole.\n"
        ));
    }
    if pending.is_empty() && (state == TrustState::Trusted || !can_trust) {
        plan.stdout
            .push_str(&format!("Nothing in {root} is waiting for approval.\n"));
        return plan;
    }
    if state != TrustState::Trusted && can_trust {
        plan.stdout.push_str(&format!(
            "Trusting {root} lets edits and shell commands in it run without asking, in the \
             terminal UI and in `reasonix run`.\n{TRUST_SCOPE}\n"
        ));
    }
    if !pending.is_empty() {
        plan.stdout.push_str(&format!(
            "{root} names programs Reasonix would run on your machine:\n"
        ));
        for program in &pending {
            plan.stdout.push_str(&format!(
                "  [{}] {}\n      {}\n      declaration: {}\n",
                program.kind, program.name, program.detail, program.declaration
            ));
            for file in &program.files {
                plan.stdout
                    .push_str(&format!("      file (content checked): {file}\n"));
            }
        }
    }
    if !options.yes {
        if !interactive {
            plan.stdout.push_str(&format!("{TRUST_NON_INTERACTIVE}\n"));
            plan.code = 1;
            return plan;
        }
        if !answers.approve_folder {
            plan.stdout.push_str("Nothing approved.\n");
            plan.code = 1;
            return plan;
        }
    }

    let (mut rest, mut endpoints): (Vec<_>, Vec<_>) =
        pending.into_iter().partition(|p| !p.hands_over_api_key());
    let moves_all = endpoints.is_empty()
        || options.allow_providers
        || (interactive && !options.yes && answers.send_api_keys);
    if moves_all {
        rest.append(&mut endpoints);
    }
    for program in &endpoints {
        plan.stdout.push_str(&format!(
            "{}\n",
            crate::text::fill_slots(TRUST_PROVIDER_HELD_BACK, &[&program.kind, &program.name],)
        ));
    }
    plan.approve = rest;
    plan.held = endpoints;
    plan.trusts_folder = can_trust;
    plan.stdout.push_str(&format!("{TRUST_APPROVED}\n"));
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(kind: &str, name: &str) -> PendingProgram {
        PendingProgram {
            kind: kind.to_owned(),
            name: name.to_owned(),
            detail: "runs a command".to_owned(),
            declaration: "hooks.pre_commit".to_owned(),
            files: vec![".reasonix/hooks.toml".to_owned()],
        }
    }

    fn yes() -> TrustOptions {
        TrustOptions {
            yes: true,
            ..TrustOptions::default()
        }
    }

    #[test]
    fn options_reject_unknown_arguments_and_the_yes_revoke_conflict() {
        assert_eq!(
            parse_trust_args(&["--nope".to_owned()]).unwrap_err(),
            "usage: reasonix trust [--dir PATH] [--yes [--allow-providers]|--revoke] \
             (unknown argument \"--nope\")"
        );
        assert_eq!(
            parse_trust_args(&["--yes".to_owned(), "--revoke".to_owned()]).unwrap_err(),
            "usage: reasonix trust [--dir PATH] [--yes|--revoke] (choose one)"
        );
        assert_eq!(
            parse_trust_args(&["--dir".to_owned()]).unwrap_err(),
            "usage: reasonix trust [--dir PATH] [--yes [--allow-providers]|--revoke] \
             (unknown argument \"--dir\")"
        );
    }

    #[test]
    fn options_accept_every_documented_spelling() {
        let parsed = parse_trust_args(&[
            "--dir=/w".to_owned(),
            "-y".to_owned(),
            "--allow-providers".to_owned(),
        ])
        .unwrap();
        assert_eq!(parsed.dir, "/w");
        assert!(parsed.yes && parsed.allow_providers && !parsed.revoke);
    }

    #[test]
    fn revoke_answers_the_revocation_line_and_no_approvals() {
        let plan = plan_trust(
            &TrustOptions {
                revoke: true,
                ..TrustOptions::default()
            },
            "/w",
            true,
            TrustState::Trusted,
            vec![program("hook", "lint")],
            true,
            TrustAnswers::default(),
        );
        assert!(plan.revokes);
        assert!(plan.approve.is_empty());
        assert_eq!(plan.code, 0);
        assert_eq!(
            plan.stdout,
            format!("{}\n", TRUST_REVOKED.replace("%s", "/w"))
        );
    }

    #[test]
    fn a_trusted_folder_with_nothing_pending_is_a_no_op() {
        let plan = plan_trust(
            &yes(),
            "/w",
            true,
            TrustState::Trusted,
            vec![],
            false,
            TrustAnswers::default(),
        );
        assert_eq!(plan.stdout, "Nothing in /w is waiting for approval.\n");
        assert_eq!(plan.code, 0);
        assert!(!plan.trusts_folder);
    }

    #[test]
    fn a_filesystem_root_is_refused_as_a_whole_but_its_programs_can_be_approved() {
        let plan = plan_trust(
            &yes(),
            "/",
            false,
            TrustState::Undecided,
            vec![program("hook", "lint")],
            false,
            TrustAnswers::default(),
        );
        assert_eq!(plan.code, 0);
        assert!(!plan.trusts_folder);
        assert_eq!(plan.approve.len(), 1);
        assert!(plan.stdout.starts_with(
            "/ is a filesystem root, holds a home directory, or holds Reasonix's own files; \
             it is not trusted as a whole.\n"
        ));
        assert!(!plan.stdout.contains("Trusting /"), "{}", plan.stdout);
    }

    #[test]
    fn provider_endpoints_are_withheld_without_allow_providers() {
        let plan = plan_trust(
            &yes(),
            "/w",
            true,
            TrustState::Undecided,
            vec![
                program("hook", "lint"),
                program("provider", "acme"),
                program("endpoint", "x"),
            ],
            false,
            TrustAnswers::default(),
        );
        assert_eq!(plan.approve.len(), 1);
        assert_eq!(plan.approve[0].name, "lint");
        assert_eq!(plan.held.len(), 2);
        assert!(plan.trusts_folder);
        assert_eq!(plan.stdout.matches("Not approved:").count(), 2);
        let held = crate::text::fill_slots(TRUST_PROVIDER_HELD_BACK, &["provider", "acme"]);
        assert!(plan.stdout.contains(&held), "{}", plan.stdout);
        assert!(plan.stdout.ends_with(&format!("{TRUST_APPROVED}\n")));
    }

    #[test]
    fn allow_providers_approves_the_endpoints_too() {
        let plan = plan_trust(
            &TrustOptions {
                yes: true,
                allow_providers: true,
                ..TrustOptions::default()
            },
            "/w",
            true,
            TrustState::Undecided,
            vec![program("provider", "acme")],
            false,
            TrustAnswers::default(),
        );
        assert_eq!(plan.approve.len(), 1);
        assert!(plan.held.is_empty());
        assert!(!plan.stdout.contains("Not approved:"));
    }

    #[test]
    fn non_interactive_without_yes_approves_nothing() {
        let plan = plan_trust(
            &TrustOptions::default(),
            "/w",
            true,
            TrustState::Undecided,
            vec![program("hook", "lint")],
            false,
            TrustAnswers::default(),
        );
        assert_eq!(plan.code, 1);
        assert!(plan.approve.is_empty());
        assert!(plan.stdout.ends_with(&format!("{TRUST_NON_INTERACTIVE}\n")));
    }

    #[test]
    fn a_declined_prompt_approves_nothing() {
        let plan = plan_trust(
            &TrustOptions::default(),
            "/w",
            true,
            TrustState::Undecided,
            vec![program("hook", "lint")],
            true,
            TrustAnswers::default(),
        );
        assert_eq!(plan.code, 1);
        assert!(plan.approve.is_empty());
        assert!(plan.stdout.ends_with("Nothing approved.\n"));
    }

    #[test]
    fn an_accepted_prompt_with_a_provider_question_sends_the_key() {
        let plan = plan_trust(
            &TrustOptions::default(),
            "/w",
            true,
            TrustState::Undecided,
            vec![program("endpoint", "acme")],
            true,
            TrustAnswers {
                approve_folder: true,
                send_api_keys: true,
            },
        );
        assert_eq!(plan.code, 0);
        assert_eq!(plan.approve.len(), 1);
        assert!(plan.held.is_empty());
        assert!(!plan.stdout.contains("Nothing approved."));
    }

    #[test]
    fn an_accepted_prompt_withheld_providers_keeps_them_out() {
        let plan = plan_trust(
            &TrustOptions::default(),
            "/w",
            true,
            TrustState::Undecided,
            vec![program("endpoint", "acme")],
            true,
            TrustAnswers {
                approve_folder: true,
                send_api_keys: false,
            },
        );
        assert_eq!(plan.code, 0);
        assert!(plan.approve.is_empty());
        assert_eq!(plan.held.len(), 1);
    }
}
