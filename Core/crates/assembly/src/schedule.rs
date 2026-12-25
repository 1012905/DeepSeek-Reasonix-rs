//! The scheduled child of this kernel (docs/contracts/host.md §5.3): the
//! supervisor starts the host binary as `schedule exec <id>`, and the host runs
//! that child through this machine rather than through the command line, so the
//! kernel host carries no CLI verbs at all.
//!
//! Port of Go `internal/frontend/schedulerun.Exec`. The machine it drives — the
//! lease, the claim, the settlement, the recorded cause — is
//! `reasonix-session::schedules::run`, because ADR-0001 keeps `reasonix-state`
//! below this crate: this file resolves the roots and answers with the exit status
//! the supervisor reads, and it names the cause the machine produced rather than
//! one it invented. The schedrun pipe and the governor have no Rust port, and a
//! bare child owns no hub to drive a turn with, so a run this child reaches is
//! recorded as refused by the build rather than reported as run.

use std::path::Path;

use reasonix_serve as serve;
use reasonix_session::schedules::{ChildReport, RunCause, RunPolicy, RunStore};

/// The child was started with no run named, or with more than one.
pub const EXIT_USAGE: i32 = 2;
/// The run could not be set up: no state directory, no store, no machine.
pub const EXIT_SETUP: i32 = 1;

const USAGE: &str = "usage: reasonix schedule exec <trigger-id>";

/// Runs the one claimed run named by `args[0]` and returns the process exit status.
pub fn exec(args: &[String], err: &mut dyn std::io::Write) -> i32 {
    if args.len() != 1 || args[0].trim().is_empty() {
        let _ = writeln!(err, "{USAGE}");
        return EXIT_USAGE;
    }
    // Go `config.RootsForHome("").ScheduleDir()`, read per child so a state root
    // that moved since the host booted is not a stale one.
    let state = serve::boot::reasonix_config::reasonix_state_dir();
    if state.as_os_str().is_empty() {
        let _ = writeln!(err, "schedule: the state directory is unknown");
        return EXIT_SETUP;
    }
    exec_at(
        &crate::host_schedule::scheduler_store_dir(&state),
        &serve::boot::reasonix_config::reasonix_home_dir(),
        args[0].trim(),
        err,
    )
}

/// The child at a store directory and a home its caller resolved, so the machine
/// runs against one directory rather than against the person's own state root.
fn exec_at(store_dir: &Path, home: &Path, id: &str, err: &mut dyn std::io::Write) -> i32 {
    let store = match RunStore::open(store_dir) {
        Ok(store) => store,
        Err(cause) => return refused(err, id, &cause),
    };
    // No driver is handed over: nothing in this build can carry a scheduled turn,
    // so the store records the refusal and the status says the run did not happen.
    let ChildReport { settled, cause, .. } =
        store.exec(&RunPolicy::defaults(), id, &trusts(home), None);
    let Some(cause) = cause else { return 0 };
    if !settled || matches!(cause, RunCause::Unwired) {
        return refused(err, id, &cause);
    }
    // Go delivers the result over the pipe and exits 0 whatever it says; with no
    // pipe ported, the record carries the state and this line is all the log gets.
    let _ = writeln!(err, "schedule: {} (run {id})", cause.wire_code());
    0
}

/// The setup refusals, with the typed code first so a reader tells one from
/// another without matching words.
fn refused(err: &mut dyn std::io::Write, id: &str, cause: &RunCause) -> i32 {
    let _ = writeln!(err, "schedule: {} {cause} (run {id})", cause.wire_code());
    EXIT_SETUP
}

/// The person's recorded trust for a project, read from the same grant record the
/// board answers with: trust is theirs to withdraw, and a schedule confirmed under
/// a grant that is gone is not read.
pub(crate) fn trusts(home: &Path) -> impl Fn(&str) -> bool + Send + Sync {
    let grants = serve::boot::reasonix_config::project_grants::ProjectGrantStore::new(home);
    move |path| {
        grants.workspace_trust(path) == serve::boot::reasonix_config::WorkspaceTrust::Trusted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn run(args: &[String]) -> (i32, String) {
        let mut err = Vec::new();
        let code = exec(args, &mut err);
        (code, String::from_utf8(err).unwrap())
    }

    /// The child at a store nobody has confirmed anything in, which is what an
    /// unknown run id reaches; the person's own state root stays untouched.
    fn carry(name: &str, id: &str) -> (i32, String) {
        let root = std::env::temp_dir().join(format!("schedrun-child-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        let mut err = Vec::new();
        let code = exec_at(&root.join("schedules"), &root, id, &mut err);
        (code, String::from_utf8(err).unwrap())
    }

    #[test]
    fn one_run_id_and_nothing_else_is_the_contract() {
        assert_eq!(run(&ids(&[])).0, EXIT_USAGE);
        assert_eq!(run(&ids(&["sch_x/1", "sch_y/2"])).0, EXIT_USAGE);
        assert_eq!(carry("contract", "sch_x/1").0, EXIT_SETUP);
    }

    #[test]
    fn a_blank_run_id_is_a_usage_answer() {
        let (code, text) = run(&ids(&["   "]));
        assert_eq!(code, EXIT_USAGE);
        assert!(text.contains(USAGE), "stderr: {text}");
    }

    #[test]
    fn an_unwired_run_refuses_without_claiming_to_have_run() {
        let (code, text) = carry("refusal", "sch_x/1");
        assert_eq!(code, EXIT_SETUP);
        assert!(text.contains("sch_x/1"), "stderr: {text}");
        assert!(
            text.contains(RunCause::NotFound.wire_code()),
            "the refusal names its cause: {text}"
        );
    }
}
