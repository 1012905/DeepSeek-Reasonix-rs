//! The plan-mode lifecycle owner (Go `internal/contract/planmode/state.go` +
//! `internal/session/control/planlifecycle.go`).
//!
//! One `Runtime` per controller is the point: an agent with its own would judge
//! stale work against an epoch the approval never moved. The consumer half — the
//! `todo_write`/`complete_step` gating — already lives in `reasonix-tools` and
//! reads this through the [`PlanModeReader`] seam.

use std::sync::{Arc, Mutex};

use reasonix_tools::builtin::PlanModeReader;

use crate::turns::TurnController;

/// Where a run sits in the planning workflow (Go `planmode.Phase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// Outside the workflow entirely.
    #[default]
    Inactive,
    /// Gathering context and drafting; side effects wait.
    Planning,
    /// A plan sits in front of the user and nothing is running.
    AwaitingApproval,
    /// The approved plan is being carried out.
    Executing,
}

impl Phase {
    /// The wire vocabulary a status snapshot carries for this phase.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planning => "planning",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Executing => "executing",
            Self::Inactive => "inactive",
        }
    }

    /// Whether a call may change state outside the session: `Executing` because
    /// the user approved exactly that, `Inactive` because nothing holds it back.
    pub fn admits_side_effects(self) -> bool {
        matches!(self, Self::Inactive | Self::Executing)
    }

    /// The phase an action leads to, and whether it is legal from here.
    fn after(self, action: Action) -> Option<Self> {
        match action {
            Action::Enter => (self == Self::Inactive).then_some(Self::Planning),
            Action::Submit => (self == Self::Planning).then_some(Self::AwaitingApproval),
            Action::Start => (self == Self::AwaitingApproval).then_some(Self::Executing),
            Action::Revise => (self == Self::AwaitingApproval).then_some(Self::Planning),
            Action::Exit => (self != Self::Inactive).then_some(Self::Inactive),
        }
    }
}

impl std::fmt::Display for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The whole lifecycle fact: one phase, one authority epoch. Anything derivable
/// is derived at the point of use, because a second stored field is a second
/// truth to keep in step (Go `planmode.State`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct State {
    pub phase: Phase,
    pub epoch: u64,
}

impl State {
    /// Whether the run is inside the workflow at all.
    pub fn active(self) -> bool {
        self.phase != Phase::Inactive
    }
}

/// A lifecycle move — the only ways the state changes, so a caller cannot invent
/// a path from `Planning` straight to `Executing` (Go `planmode.Action`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Opens the workflow.
    Enter,
    /// Puts a finished plan in front of the user.
    Submit,
    /// Carries an approved plan into execution.
    Start,
    /// Sends an unapproved plan back for more planning.
    Revise,
    /// Leaves the workflow from anywhere.
    Exit,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enter => "enter",
            Self::Submit => "submit",
            Self::Start => "start",
            Self::Revise => "revise",
            Self::Exit => "exit",
        }
    }
}

/// The canonical holder of the plan lifecycle. Every participant — the UI
/// action, the provider loop, the controller — reads and moves the state through
/// it, so "which phase, under which authority" has one answer.
#[derive(Debug, Default)]
pub struct Runtime {
    state: Mutex<State>,
}

impl Runtime {
    /// A runtime sitting outside the workflow.
    pub fn new() -> Self {
        Self::default()
    }

    /// The current lifecycle fact.
    pub fn state(&self) -> State {
        *self.state.lock().expect("plan lock")
    }

    pub fn phase(&self) -> Phase {
        self.state().phase
    }

    /// Moves the workflow when the state still matches what the caller last saw,
    /// which is what makes a late click harmless. Every accepted move raises the
    /// epoch: work produced under an authority stops being admissible the moment
    /// that authority stops being current.
    pub fn transition(&self, expected: State, action: Action) -> (State, bool) {
        let mut guard = self.state.lock().expect("plan lock");
        if *guard != expected {
            return (*guard, false);
        }
        let Some(phase) = guard.phase.after(action) else {
            return (*guard, false);
        };
        *guard = State {
            phase,
            epoch: guard.epoch + 1,
        };
        (*guard, true)
    }

    /// Moves the workflow from wherever it currently is: the entry for callers
    /// with no earlier observation to compare against, still a real transition.
    pub fn apply(&self, action: Action) -> (State, bool) {
        let current = self.state();
        self.transition(current, action)
    }

    /// The on/off entry for callers that only know those two words — a toggle, a
    /// restored session. Repeating it is not a transition, so the epoch survives
    /// a no-op flip.
    pub fn set_active(&self, on: bool) -> (State, bool) {
        if on == self.state().active() {
            return (self.state(), false);
        }
        self.apply(if on { Action::Enter } else { Action::Exit })
    }

    /// The legacy projection of the lifecycle for wire and UI compatibility:
    /// `Executing` is inside the workflow but past the marker, and answers false
    /// the way the old flag did once a plan was approved (Go `Controller.PlanMode`).
    pub fn planning(&self) -> bool {
        matches!(self.phase(), Phase::Planning | Phase::AwaitingApproval)
    }
}

impl PlanModeReader for Runtime {
    fn plan_active(&self) -> bool {
        self.planning()
    }
}

impl TurnController {
    /// The lifecycle this controller and the agent it drives share (Go
    /// `Controller.plan`; the agent adopted it once at construction).
    pub fn plan_runtime(&self) -> &Arc<Runtime> {
        &self.plan
    }

    /// Where the run sits in the plan lifecycle.
    pub fn plan_phase(&self) -> Phase {
        self.plan.phase()
    }

    /// Whether outgoing turns receive the plan-mode marker. Nothing in the kernel
    /// decides on this — it is the wire/UI projection of [`Self::plan_phase`].
    pub fn plan_mode(&self) -> bool {
        self.plan.planning()
    }

    /// Flips the plan-first workflow without touching the cache-stable system
    /// prompt or tool contract.
    pub fn set_plan_mode(&self, on: bool) {
        self.plan.set_active(on);
    }

    /// Restores the mode a branch recorded (Go `resume.go`/`hub.go`'s
    /// `SetPlanMode(settings.Mode == "plan")`): a sidecar written while planning
    /// must not open as an unannounced reset.
    pub fn restore_plan_mode(&self, session_path: &str) {
        if session_path.is_empty() {
            return;
        }
        let Ok(Some(meta)) = reasonix_state::sessionstore::branch::load_branch_meta(
            std::path::Path::new(session_path),
        ) else {
            return;
        };
        self.set_plan_mode(meta.mode == PLAN_MODE_BRANCH);
    }
}

/// The `BranchMeta.mode` value Go writes for a branch taken while planning
/// (`branch_at.go`), and the only one [`TurnController::restore_plan_mode`] reads.
pub const PLAN_MODE_BRANCH: &str = "plan";
/// The `BranchMeta.mode` value for every other branch.
pub const AGENT_MODE_BRANCH: &str = "agent";

/// The mode a branch records for the controller's live phase (Go writes
/// `"agent"` then overrides it under `PlanMode()`).
pub fn branch_mode(plan_active: bool) -> &'static str {
    if plan_active {
        PLAN_MODE_BRANCH
    } else {
        AGENT_MODE_BRANCH
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(phase: Phase, epoch: u64) -> State {
        State { phase, epoch }
    }

    #[test]
    fn enter_opens_the_workflow_only_from_inactive() {
        let rt = Runtime::new();
        let (next, ok) = rt.apply(Action::Enter);
        assert!(ok);
        assert_eq!(next, state(Phase::Planning, 1));
        // A second enter is not a second opening: the epoch does not move.
        let (again, ok) = rt.apply(Action::Enter);
        assert!(!ok);
        assert_eq!(again, state(Phase::Planning, 1));
    }

    #[test]
    fn start_carries_only_an_approved_plan_into_execution() {
        let rt = Runtime::new();
        let (_, ok) = rt.apply(Action::Start);
        assert!(!ok, "nothing was planned, so nothing can start");
        assert_eq!(rt.phase(), Phase::Inactive);
        rt.apply(Action::Enter);
        let (_, ok) = rt.apply(Action::Start);
        assert!(!ok, "the plan is not in front of the user yet");
        assert_eq!(rt.phase(), Phase::Planning);
        rt.apply(Action::Submit);
        let (next, ok) = rt.apply(Action::Start);
        assert!(ok);
        assert_eq!(next, state(Phase::Executing, 3));
    }

    #[test]
    fn revise_sends_an_unapproved_plan_back_for_more_planning() {
        let rt = Runtime::new();
        rt.apply(Action::Enter);
        rt.apply(Action::Submit);
        let (next, ok) = rt.apply(Action::Revise);
        assert!(ok);
        assert_eq!(next.phase, Phase::Planning);
    }

    #[test]
    fn no_action_invents_a_path_from_planning_straight_to_executing() {
        let rt = Runtime::new();
        rt.apply(Action::Enter);
        for action in [Action::Enter, Action::Revise, Action::Start] {
            assert!(!rt.apply(action).1, "{action:?} must not move Planning");
        }
        assert_eq!(rt.phase(), Phase::Planning);
    }

    #[test]
    fn exit_leaves_the_workflow_from_any_live_phase() {
        for drive in [
            vec![Action::Enter],
            vec![Action::Enter, Action::Submit],
            vec![Action::Enter, Action::Submit, Action::Start],
        ] {
            let rt = Runtime::new();
            for action in &drive {
                rt.apply(*action);
            }
            let expected = rt.state().epoch + 1;
            let (next, ok) = rt.apply(Action::Exit);
            assert!(ok, "{drive:?} then Exit must be legal");
            assert_eq!(next.phase, Phase::Inactive);
            assert_eq!(next.epoch, expected);
        }
        let idle = Runtime::new();
        assert!(!idle.apply(Action::Exit).1, "already outside");
    }

    #[test]
    fn every_accepted_move_raises_the_epoch() {
        let rt = Runtime::new();
        let mut seen = Vec::new();
        for action in [Action::Enter, Action::Submit, Action::Start, Action::Exit] {
            let (next, ok) = rt.apply(action);
            assert!(ok);
            seen.push(next.epoch);
        }
        assert_eq!(seen, vec![1, 2, 3, 4]);
    }

    #[test]
    fn transition_rejects_a_call_that_saw_a_superseded_authority() {
        let rt = Runtime::new();
        let stale = state(Phase::Inactive, 0);
        rt.apply(Action::Enter);
        let (current, ok) = rt.transition(stale, Action::Enter);
        assert!(!ok, "a late click against a state it never saw is harmless");
        assert_eq!(current, rt.state());
        let (next, ok) = rt.transition(current, Action::Submit);
        assert!(ok);
        assert_eq!(next.phase, Phase::AwaitingApproval);
    }

    #[test]
    fn set_active_on_the_same_value_is_not_a_transition() {
        let rt = Runtime::new();
        assert!(!rt.set_active(false).1, "already outside");
        let (on, ok) = rt.set_active(true);
        assert!(ok);
        assert_eq!(on, state(Phase::Planning, 1));
        let (same, ok) = rt.set_active(true);
        assert!(!ok);
        assert_eq!(same.epoch, 1, "a repeat flip does not move the authority");
        rt.apply(Action::Submit);
        let (off, ok) = rt.set_active(false);
        assert!(ok);
        assert_eq!(off.phase, Phase::Inactive);
    }

    #[test]
    fn set_active_from_executing_leaves_the_whole_workflow() {
        let rt = Runtime::new();
        rt.apply(Action::Enter);
        rt.apply(Action::Submit);
        rt.apply(Action::Start);
        let (off, ok) = rt.set_active(false);
        assert!(ok);
        assert_eq!(off.phase, Phase::Inactive);
    }

    #[test]
    fn the_legacy_projection_stops_at_the_approval() {
        let rt = Runtime::new();
        assert!(!rt.planning());
        rt.apply(Action::Enter);
        assert!(rt.planning());
        rt.apply(Action::Submit);
        assert!(rt.planning());
        rt.apply(Action::Start);
        assert!(!rt.planning(), "executing is past the marker");
        assert!(rt.state().active(), "but still inside the workflow");
    }

    #[test]
    fn the_reader_seam_answers_the_legacy_projection() {
        let rt = Runtime::new();
        let seam: &dyn PlanModeReader = &rt;
        assert!(!seam.plan_active());
        rt.apply(Action::Enter);
        assert!(seam.plan_active());
        rt.apply(Action::Exit);
        assert!(!seam.plan_active());
    }

    #[test]
    fn the_phase_vocabulary_is_the_wire_spelling() {
        assert_eq!(Phase::Inactive.as_str(), "inactive");
        assert_eq!(Phase::Planning.as_str(), "planning");
        assert_eq!(Phase::AwaitingApproval.as_str(), "awaiting_approval");
        assert_eq!(Phase::Executing.as_str(), "executing");
        assert!(Phase::Executing.admits_side_effects());
        assert!(Phase::Inactive.admits_side_effects());
        assert!(!Phase::Planning.admits_side_effects());
        assert!(!Phase::AwaitingApproval.admits_side_effects());
    }
}
