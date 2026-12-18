//! The scheduled child of this kernel (docs/contracts/host.md §5.3): the
//! supervisor starts the host binary as `schedule exec <id>`, and the host runs
//! that child through this machine rather than through the command line, so the
//! kernel host carries no CLI verbs at all.
//!
//! Port of Go `internal/frontend/schedulerun.Exec`. The run itself — the claim
//! from the schedule store, the supervisor pipe, the governor — lands with the
//! scheduler area; the argv contract and the exit codes it answers with are
//! frozen here, because the supervisor reads the code.

/// The child was started with no run named, or with more than one.
pub const EXIT_USAGE: i32 = 2;
/// The run could not be set up: no state directory, no store, no machine.
pub const EXIT_SETUP: i32 = 1;

const USAGE: &str = "usage: reasonix schedule exec <trigger-id>";

/// Runs the one claimed run named by `args[0]` and answers the exit status.
pub fn exec(args: &[String], err: &mut dyn std::io::Write) -> i32 {
    if args.len() != 1 || args[0].trim().is_empty() {
        let _ = writeln!(err, "{USAGE}");
        return EXIT_USAGE;
    }
    let _ = writeln!(
        err,
        "schedule: this build has no scheduled-run machine to claim {}",
        args[0]
    );
    EXIT_SETUP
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

    #[test]
    fn one_run_id_and_nothing_else_is_the_contract() {
        assert_eq!(run(&ids(&["sch_x/1"])).0, EXIT_SETUP);
        assert_eq!(run(&ids(&[])).0, EXIT_USAGE);
        assert_eq!(run(&ids(&["sch_x/1", "sch_y/2"])).0, EXIT_USAGE);
    }

    #[test]
    fn a_blank_run_id_is_a_usage_answer() {
        let (code, text) = run(&ids(&["   "]));
        assert_eq!(code, EXIT_USAGE);
        assert!(text.contains(USAGE), "stderr: {text}");
    }

    #[test]
    fn an_unwired_run_refuses_without_claiming_to_have_run() {
        let (code, text) = run(&ids(&["sch_x/1"]));
        assert_eq!(code, EXIT_SETUP);
        assert!(text.contains("sch_x/1"), "stderr: {text}");
    }
}
