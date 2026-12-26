//! The delegation-run registry's production rules (Go
//! `internal/runtime/delegation/subagent_view.go`, `process.go`, and the two
//! serve reads `subagents.go` / `process_view.go`).
//!
//! No route is mounted here: these are the answers a later mount renders,
//! written first so a missing rule fails rather than being invented at the
//! symptom site.

#![forbid(unsafe_code)]

use std::sync::Arc;

use reasonix_contract::process::{Cause, Class, Kind, State};
use reasonix_contract::provider::{Message, Role};
use reasonix_tools::builtin::delegate::{
    DelegationError, OwnershipRefusal, RunState, SubagentRun, SubagentRunRegistry,
    SubagentRunTranscript, TRANSCRIPT_PAGE_DEFAULT, TRANSCRIPT_PAGE_MAX, listed_runs,
    run_processes, run_state_of, transcript_is_live, transcript_window,
};

const START: i64 = 1_700_000_000_000;

fn run(reference: &str, parent: &str, workspace: &str, started_at_ms: i64) -> SubagentRun {
    SubagentRun {
        reference: reference.to_owned(),
        name: reference.to_owned(),
        kind: "task".to_owned(),
        model: "deepseek-v3".to_owned(),
        effort: String::new(),
        state: RunState::Running,
        parent_session: parent.to_owned(),
        parent_workspace: workspace.to_owned(),
        parent_turn: String::new(),
        parent_call: String::new(),
        started_at_ms,
        updated_at_ms: started_at_ms + 10,
    }
}

fn messages(n: usize) -> Vec<Message> {
    (0..n)
        .map(|i| Message {
            role: Role::ASSISTANT,
            content: format!("message {i}"),
            ..Default::default()
        })
        .collect()
}

fn references(rows: &[SubagentRun]) -> Vec<&str> {
    rows.iter().map(|r| r.reference.as_str()).collect()
}

/// Go `infoOf` keeps one correction: a record that still says running while
/// nothing in this process holds it was left behind by an owner that is gone
/// (`subagent_view.go:111-121`).
#[test]
fn a_running_record_nothing_holds_is_interrupted() {
    assert_eq!(run_state_of("running", true), RunState::Running);
    assert_eq!(run_state_of("running", false), RunState::Interrupted);
    assert_eq!(run_state_of("completed", false), RunState::Completed);
    assert_eq!(run_state_of("failed", true), RunState::Failed);
    assert_eq!(run_state_of("cancelled", false), RunState::Cancelled);
    assert_eq!(run_state_of("interrupted", true), RunState::Interrupted);
    assert_eq!(run_state_of("  running  ", false).as_str(), "interrupted");
    // A word this build does not name stays itself: it is another build's
    // record, and inventing a state for it would be a claim, not a reading.
    assert_eq!(
        run_state_of("paused", true),
        RunState::Other("paused".to_owned())
    );
    assert_eq!(RunState::Other("paused".to_owned()).as_str(), "paused");
}

#[test]
fn the_state_words_are_the_go_vocabulary() {
    // Oracle: subagent_view.go:31-38.
    assert_eq!(RunState::Running.as_str(), "running");
    assert_eq!(RunState::Completed.as_str(), "completed");
    assert_eq!(RunState::Failed.as_str(), "failed");
    assert_eq!(RunState::Cancelled.as_str(), "cancelled");
    assert_eq!(RunState::Interrupted.as_str(), "interrupted");
}

/// Go `Runs` and `LiveRuns` share one scope rule: an unscoped ask has no rows,
/// a named workspace excludes runs that worked elsewhere, and the newest start
/// is first (`subagent_view.go:124-178`).
#[test]
fn a_listing_is_scoped_then_newest_first() {
    let rows = [
        run("sa_old", "p1", "w1", START),
        run("sa_new", "p1", "w1", START + 1000),
        run("sa_other_parent", "p2", "w1", START + 2000),
        run("sa_other_workspace", "p1", "w2", START + 3000),
    ];

    assert_eq!(
        // Go `Runs` applies the workspace clause only when one is named, so an
        // unscoped ask lists every run of the parent, wherever it worked.
        references(&listed_runs("p1", "", &rows)),
        vec!["sa_other_workspace", "sa_new", "sa_old"]
    );
    assert!(listed_runs("", "", &rows).is_empty(), "no parent, no rows");
    assert!(
        listed_runs("   ", "", &rows).is_empty(),
        "a blank parent is no parent"
    );
    assert_eq!(
        references(&listed_runs("p1", "w2", &rows)),
        vec!["sa_other_workspace"]
    );
    // Both sides trim before comparing (`subagent_view.go:152,169`), so a
    // padded ask reads the same rows as a clean one.
    assert_eq!(listed_runs(" p1 ", "  ", &rows).len(), 3);
}

/// The panel's row is the contract vocabulary rather than a run state spelled
/// by hand, and only a live one earns a row: a cancelled run reads `stopped`
/// and a settled state reads nothing (`process.go:6-23`, `process_view.go:31-33`).
#[test]
fn only_live_runs_with_a_class_become_process_rows() {
    let mut rows = vec![
        run("sa_run", "p1", "w1", START),
        run("sa_done", "p1", "w1", START + 1),
        run("sa_stop", "p1", "w1", START + 2),
        run("sa_unknown", "p1", "w1", START + 3),
    ];
    rows[1].state = RunState::Completed;
    rows[2].state = RunState::Cancelled;
    rows[3].state = RunState::Other("paused".to_owned());
    rows[0].parent_turn = "turn-9".to_owned();
    rows[0].name = "solve the failing test".to_owned();

    let processes = run_processes(&rows);
    assert_eq!(processes.len(), 1, "a settled run is no longer live work");
    let row = &processes[0];
    assert_eq!(row.id, "subagent:sa_run");
    assert_eq!(row.kind, Kind::Subagent);
    assert_eq!(row.name, "solve the failing test");
    assert_eq!(row.state, State::Running);
    assert_eq!(row.cause, Cause::None);
    assert_eq!(row.parent, "turn:turn-9", "the spawning turn is the parent");
    assert_eq!(row.started_at_ms, START);

    let mut interrupted = run("sa_fresh", "p1", "w1", START);
    interrupted.state = RunState::Interrupted;
    assert!(
        run_processes(&[interrupted]).is_empty(),
        "a corrected run is settled work, so the panel says so rather than showing it"
    );

    let unparented = run("sa_unparented", "p1", "w1", START);
    let processes = run_processes(&[unparented]);
    assert_eq!(processes.len(), 1);
    assert_eq!(
        processes[0].parent, "",
        "no turn recorded, so no parent claimed"
    );
    assert_eq!(processes[0].state, State::Running);
}

#[test]
fn every_run_state_projects_onto_the_panel_vocabulary() {
    // Oracle: process.go:6-23.
    let class = |state: RunState| state.as_process();
    assert_eq!(
        class(RunState::Running),
        Some(Class {
            state: State::Running,
            cause: Cause::None
        })
    );
    assert_eq!(
        class(RunState::Completed),
        Some(Class {
            state: State::Completed,
            cause: Cause::None
        })
    );
    assert_eq!(
        class(RunState::Failed),
        Some(Class {
            state: State::Failed,
            cause: Cause::None
        })
    );
    assert_eq!(
        class(RunState::Cancelled),
        Some(Class {
            state: State::Stopped,
            cause: Cause::None
        })
    );
    assert_eq!(
        class(RunState::Interrupted),
        Some(Class {
            state: State::Interrupted,
            cause: Cause::None
        }),
        "the state a record is corrected to is the state a reader is told"
    );
    assert_eq!(class(RunState::Other("paused".to_owned())), None);
}

/// Two clamps, one function: the handler's ceiling and the store's default for
/// an unset limit (`subagents.go:13,67-70`, `subagent_view.go:187-192`).
#[test]
fn a_transcript_page_defaults_and_ceils_its_window() {
    assert_eq!(TRANSCRIPT_PAGE_DEFAULT, 500);
    assert_eq!(TRANSCRIPT_PAGE_MAX, 2000);
    assert_eq!(transcript_window(0, 0), (0, TRANSCRIPT_PAGE_DEFAULT));
    assert_eq!(transcript_window(-4, -1), (0, TRANSCRIPT_PAGE_DEFAULT));
    assert_eq!(transcript_window(30, 5), (30, 5));
    assert_eq!(transcript_window(0, 9_000), (0, TRANSCRIPT_PAGE_MAX));
    assert_eq!(transcript_window(-1, 9_000), (0, TRANSCRIPT_PAGE_MAX));
}

/// `Next` is where the following page starts and `Total` how many exist now;
/// `Live` reads the record's own word, because a run is recorded complete a
/// moment before its owner lets go of it (`subagent_view.go:193-205`).
#[test]
fn a_transcript_page_answers_its_own_indices() {
    let (after, _) = transcript_window(3, 2);
    let page =
        SubagentRunTranscript::page(run("sa_1", "p1", "w1", START), after, 40, true, messages(2));
    assert_eq!((page.after, page.next, page.total), (3, 5, 40));
    assert_eq!(page.messages.len(), 2);
    assert!(page.live);

    let empty =
        SubagentRunTranscript::page(run("sa_1", "p1", "w1", START), 0, 0, false, Vec::new());
    assert_eq!((empty.next, empty.total, empty.live), (0, 0, false));

    assert!(transcript_is_live("running", true));
    assert!(
        !transcript_is_live("completed", true),
        "a settled record is not being written"
    );
    assert!(
        !transcript_is_live("running", false),
        "no live session to read"
    );
}

/// The registry is a seam a host binds: a reader holds `Arc<dyn>`, and the two
/// refusals a mount must tell apart carry their own identities.
#[test]
fn a_bound_registry_answers_through_the_trait_object() {
    let unbound: Option<Arc<dyn SubagentRunRegistry>> = None;
    assert!(unbound.is_none(), "no registry is not an empty registry");

    let bound = Arc::new(TwoRuns) as Arc<dyn SubagentRunRegistry>;
    assert_eq!(bound.runs("p1", "w1").expect("fake reads").len(), 1);
    assert_eq!(bound.runs("p2", "w1").expect("fake reads").len(), 0);
    assert_eq!(bound.live_runs("p1", "w1").expect("fake reads").len(), 1);
    assert_eq!(
        bound
            .transcript("sa_1", "p1", "w1", 0, 0)
            .expect("fake page")
            .total,
        2
    );
    assert_eq!(
        bound
            .transcript("missing", "p1", "w1", 0, 0)
            .expect_err("an unknown reference is not found")
            .code(),
        "subagent.not_found"
    );
    assert_eq!(
        bound
            .transcript("sa_1", "other", "w1", 0, 0)
            .expect_err("a foreign parent does not own the run")
            .code(),
        "subagent.not_owned"
    );
}

struct TwoRuns;

impl SubagentRunRegistry for TwoRuns {
    fn runs(
        &self,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<Vec<SubagentRun>, DelegationError> {
        Ok(listed_runs(
            parent_session,
            workspace_root,
            &[run("sa_1", "p1", "w1", START)],
        ))
    }

    fn live_runs(
        &self,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<Vec<SubagentRun>, DelegationError> {
        self.runs(parent_session, workspace_root)
    }

    fn transcript(
        &self,
        reference: &str,
        parent_session: &str,
        workspace_root: &str,
        after: i64,
        limit: i64,
    ) -> Result<SubagentRunTranscript, DelegationError> {
        let (after, _) = transcript_window(after, limit);
        if reference != "sa_1" {
            return Err(DelegationError::NotFound {
                reference: reference.to_owned(),
            });
        }
        if parent_session != "p1" || workspace_root != "w1" {
            return Err(DelegationError::NotOwned {
                reference: reference.to_owned(),
                refusal: OwnershipRefusal::OutsideLineage,
            });
        }
        Ok(SubagentRunTranscript::page(
            run(reference, parent_session, workspace_root, START),
            after,
            2,
            true,
            messages(2),
        ))
    }
}
