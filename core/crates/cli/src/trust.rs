//! `reasonix trust`: option parsing and the approval plan it produces
//! (CLI-037).
//!
//! Parity target: `internal/frontend/cli/trust.go`. The program and grant
//! stores belong to the config package; this module decides what is offered,
//! what `--allow-providers` withholds, and what the person is told either way.

use std::path::Path;

use reasonix_config::{
    ProgramApprovalStore, ProgramStoreError, ProjectProgram, WorkspaceTrust,
    project_grants::{ProjectGrantStore, ProjectGrantsError},
};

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
    /// Content digest the approval record keys on; the scanner fills it.
    pub digest: String,
}

impl PendingProgram {
    /// Whether approving this one sends the person's API key to the folder's
    /// own address.
    pub fn hands_over_api_key(&self) -> bool {
        matches!(self.kind.as_str(), "provider" | "endpoint")
    }

    /// The persisted approval entry the store records for this program.
    pub fn to_project_program(&self) -> ProjectProgram {
        ProjectProgram {
            kind: self.kind.clone(),
            name: self.name.clone(),
            detail: self.detail.clone(),
            declaration: self.declaration.clone(),
            files: self.files.clone(),
            digest: self.digest.clone(),
        }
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

/// A persisted store the plan could not reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustApplyError {
    /// The program-approval record could not be read or written.
    Programs(ProgramStoreError),
    /// The workspace grant record could not be read or written.
    Grants(ProjectGrantsError),
}

impl std::fmt::Display for TrustApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrustApplyError::Programs(err) => write!(f, "approve: {err}"),
            TrustApplyError::Grants(err) => write!(f, "trust: {err}"),
        }
    }
}

impl std::error::Error for TrustApplyError {}

/// Opens the persisted program-approval and grant stores under `home` and
/// applies what the plan decided (trust.go:40-51,98-112). The pending-program
/// scan and the interactive prompts stay host/assembly-owned; this slice owns
/// the store call site the plan reaches.
pub fn apply_plan(home: &Path, root: &str, plan: &TrustPlan) -> Result<(), TrustApplyError> {
    let programs = ProgramApprovalStore::new(home);
    let grants = ProjectGrantStore::new(home);
    if plan.revokes {
        programs.revoke(root).map_err(TrustApplyError::Programs)?;
        grants
            .set_trust(root, WorkspaceTrust::Undecided)
            .map_err(TrustApplyError::Grants)?;
        return Ok(());
    }
    if !plan.approve.is_empty() {
        let approved: Vec<ProjectProgram> = plan
            .approve
            .iter()
            .map(PendingProgram::to_project_program)
            .collect();
        programs
            .approve(root, &approved)
            .map_err(TrustApplyError::Programs)?;
    }
    if plan.trusts_folder {
        grants
            .set_trust(root, WorkspaceTrust::Trusted)
            .map_err(TrustApplyError::Grants)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn program(kind: &str, name: &str) -> PendingProgram {
        PendingProgram {
            kind: kind.to_owned(),
            name: name.to_owned(),
            detail: "runs a command".to_owned(),
            declaration: "hooks.pre_commit".to_owned(),
            files: vec![".reasonix-rs/hooks.toml".to_owned()],
            digest: "digest-1".to_owned(),
        }
    }

    fn test_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("reasonix-cli-trust-{name}"));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).expect("home");
        home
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

    #[test]
    fn approve_persists_the_plan_and_marks_the_folder_trusted() {
        let home = test_home("approve");
        let root = home.join("workspace");
        std::fs::create_dir_all(&root).expect("root");
        let root = root.to_string_lossy().into_owned();
        let plan = plan_trust(
            &yes(),
            &root,
            true,
            TrustState::Undecided,
            vec![program("hook", "lint")],
            false,
            TrustAnswers::default(),
        );
        apply_plan(&home, &root, &plan).expect("apply");

        let programs = ProgramApprovalStore::new(&home);
        let grants = ProjectGrantStore::new(&home);
        let approved = plan.approve[0].to_project_program();
        assert!(programs.approved(&root, &approved).expect("read back"));
        assert_eq!(grants.workspace_trust(&root), WorkspaceTrust::Trusted);
    }

    #[test]
    fn held_back_endpoints_are_never_persisted() {
        let home = test_home("held");
        let root = home.join("workspace");
        std::fs::create_dir_all(&root).expect("root");
        let root = root.to_string_lossy().into_owned();
        let plan = plan_trust(
            &yes(),
            &root,
            true,
            TrustState::Undecided,
            vec![program("hook", "lint"), program("provider", "acme")],
            false,
            TrustAnswers::default(),
        );
        apply_plan(&home, &root, &plan).expect("apply");

        let programs = ProgramApprovalStore::new(&home);
        let local = plan.approve[0].to_project_program();
        let held = plan.held[0].to_project_program();
        assert!(programs.approved(&root, &local).expect("local persisted"));
        assert!(!programs.approved(&root, &held).expect("held not persisted"));
    }

    #[test]
    fn revoke_clears_approvals_and_forgets_the_trust() {
        let home = test_home("revoke");
        let root = home.join("workspace");
        std::fs::create_dir_all(&root).expect("root");
        let root = root.to_string_lossy().into_owned();
        let approved = plan_trust(
            &yes(),
            &root,
            true,
            TrustState::Undecided,
            vec![program("hook", "lint")],
            false,
            TrustAnswers::default(),
        );
        apply_plan(&home, &root, &approved).expect("apply");

        let revoked = plan_trust(
            &TrustOptions {
                revoke: true,
                ..TrustOptions::default()
            },
            &root,
            true,
            TrustState::Trusted,
            vec![program("hook", "lint")],
            false,
            TrustAnswers::default(),
        );
        apply_plan(&home, &root, &revoked).expect("revoke");

        let programs = ProgramApprovalStore::new(&home);
        let grants = ProjectGrantStore::new(&home);
        let local = approved.approve[0].to_project_program();
        assert!(!programs.approved(&root, &local).expect("cleared"));
        assert_eq!(grants.workspace_trust(&root), WorkspaceTrust::Undecided);
    }

    #[test]
    fn a_blank_home_reports_the_store_as_unavailable() {
        let plan = plan_trust(
            &yes(),
            "/w",
            true,
            TrustState::Undecided,
            vec![program("hook", "lint")],
            false,
            TrustAnswers::default(),
        );
        let err = apply_plan(Path::new(""), "/w", &plan).expect_err("unavailable");
        assert!(matches!(
            err,
            TrustApplyError::Programs(ProgramStoreError::Unavailable)
        ));
    }
}
