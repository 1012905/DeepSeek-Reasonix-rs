//! Process exit codes and the completion classification that produces them
//! (CLI-048).
//!
//! Parity target: `docs/contracts/cli.md` §5 and the producers named there —
//! `run_verdict.go:19` (4), `agent_child.go:11` (77), `schedule_manage.go:32`
//! (77), `account.go:81` (130). The codes are identities: a cancelled sign-in
//! answers 130 because the caller who knew it was a cancellation says so.

/// A run finished and its work stands.
pub const SUCCESS: i32 = 0;
/// Runtime failure: config, provider, session/lease, boot, upgrade, report.
pub const RUNTIME_FAILURE: i32 = 1;
/// Usage or argument error: parsing, conflicts, unknown verbs, bad values.
pub const USAGE: i32 = 2;
/// A run whose edits or commands were refused because the folder is untrusted.
pub const UNTRUSTED_FOLDER: i32 = 4;
/// Refused because the process was started by an agent tool, or a schedule
/// verb needs a person.
pub const AGENT_CHILD_REFUSED: i32 = 77;
/// A sign-in cancelled at the waiting prompt (Ctrl-C).
pub const LOGIN_CANCELLED: i32 = 130;
/// A one-shot run interrupted at the terminal (Ctrl-C): the turn was
/// cancelled, so the work it was asked for did not finish.
pub const RUN_CANCELLED: i32 = 130;

/// One-shot `run` completion, as the reference classifier reads it
/// (`cli.go:337-581`, `run_completion.go`, `run_verdict.go`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunCompletion {
    /// The turn finished, including runs that ended with refusals.
    Finished,
    /// Provider, config, step-limit, or cancellation failure.
    Failed,
    /// The permission policy refused for want of folder trust: nothing that
    /// needed approval ran, so the work was not done.
    UntrustedFolder,
}

/// The refusal code whose presence makes a finished run unverified
/// (`permission.RefusalUntrustedFolder`).
pub const UNTRUSTED_FOLDER_REFUSAL_CODE: &str = "permission.untrusted_folder";

impl RunCompletion {
    /// The process status this completion answers.
    pub fn exit_code(self) -> i32 {
        match self {
            RunCompletion::Finished => SUCCESS,
            RunCompletion::Failed => RUNTIME_FAILURE,
            RunCompletion::UntrustedFolder => UNTRUSTED_FOLDER,
        }
    }

    /// A finished run whose denials carry the folder-trust code did not do the
    /// work it was asked for: the completion is unverified and exits 4.
    pub fn after_denials(denial_codes: &[&str]) -> Self {
        if denial_codes.contains(&UNTRUSTED_FOLDER_REFUSAL_CODE) {
            RunCompletion::UntrustedFolder
        } else {
            RunCompletion::Finished
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_matrix_matches_the_reference() {
        assert_eq!(RunCompletion::Finished.exit_code(), 0);
        assert_eq!(RunCompletion::Failed.exit_code(), 1);
        assert_eq!(RunCompletion::UntrustedFolder.exit_code(), 4);
    }

    #[test]
    fn reserved_codes_are_the_documented_values() {
        assert_eq!(SUCCESS, 0);
        assert_eq!(RUNTIME_FAILURE, 1);
        assert_eq!(USAGE, 2);
        assert_eq!(UNTRUSTED_FOLDER, 4);
        assert_eq!(AGENT_CHILD_REFUSED, 77);
        assert_eq!(LOGIN_CANCELLED, 130);
    }

    #[test]
    fn a_folder_trust_refusal_makes_the_run_unverified() {
        assert_eq!(
            RunCompletion::after_denials(&[UNTRUSTED_FOLDER_REFUSAL_CODE]).exit_code(),
            4
        );
        assert_eq!(
            RunCompletion::after_denials(&["permission.denied"]).exit_code(),
            SUCCESS
        );
    }
}
