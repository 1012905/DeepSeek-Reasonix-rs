//! Mirrors `internal/contract/process` — the shared vocabulary for work the
//! kernel is running: a closed set of states and the typed causes that explain
//! them. It records nothing and owns no lifecycle; each owner maps its own
//! states onto this set, and a layer above may project a class, never
//! re-derive one.

/// One unit's owner class (`Kind` in `process.go`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Subagent,
    Job,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Subagent => "subagent",
            Kind::Job => "job",
        }
    }
}

/// Where a unit of work stands, in terms every owner can be mapped onto
/// (`State` in `process.go`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Pending,
    Queued,
    Running,
    Waiting,
    Completed,
    Failed,
    Stopped,
    Interrupted,
    Skipped,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Pending => "pending",
            State::Queued => "queued",
            State::Running => "running",
            State::Waiting => "waiting",
            State::Completed => "completed",
            State::Failed => "failed",
            State::Stopped => "stopped",
            State::Interrupted => "interrupted",
            State::Skipped => "skipped",
        }
    }

    /// Whether a unit in this state will not change state again.
    pub fn terminal(self) -> bool {
        matches!(
            self,
            State::Completed | State::Failed | State::Stopped | State::Interrupted | State::Skipped
        )
    }
}

/// Every state, in declaration order (`States` in `process.go`).
pub const STATES: [State; 9] = [
    State::Pending,
    State::Queued,
    State::Running,
    State::Waiting,
    State::Completed,
    State::Failed,
    State::Stopped,
    State::Interrupted,
    State::Skipped,
];

/// Why a unit is in its state; empty means the owner does not record one
/// (`Cause` in `process.go`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    None,
    Slots,
    Writers,
    Claim,
    Held,
    Adopted,
    Budget,
    Parked,
}

impl Cause {
    pub fn as_str(self) -> &'static str {
        match self {
            Cause::None => "",
            Cause::Slots => "slots",
            Cause::Writers => "writers",
            Cause::Claim => "claim",
            Cause::Held => "held",
            Cause::Adopted => "adopted",
            Cause::Budget => "budget",
            Cause::Parked => "parked",
        }
    }
}

/// One owner state projected onto the shared vocabulary (`Class`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Class {
    pub state: State,
    pub cause: Cause,
}

/// Builds the process id for an owner's own id: `"<kind>:<owner>"`, stable for
/// as long as the owner keeps the unit (`ID` in `process.go:78`).
pub fn process_id(kind: Kind, owner: &str) -> String {
    format!("{}:{owner}", kind.as_str())
}

/// One running unit as a reader sees it (`Process` in `process.go`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub id: String,
    pub kind: Kind,
    /// The process that started this one; empty for a root.
    pub parent: String,
    pub name: String,
    pub state: State,
    pub cause: Cause,
    /// Unix milliseconds (Go `Process.Started`).
    pub started_at_ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_words_are_the_go_vocabulary() {
        // Oracle: internal/contract/process/process.go:12-22.
        let pairs = [
            (State::Pending, "pending"),
            (State::Queued, "queued"),
            (State::Running, "running"),
            (State::Waiting, "waiting"),
            (State::Completed, "completed"),
            (State::Failed, "failed"),
            (State::Stopped, "stopped"),
            (State::Interrupted, "interrupted"),
            (State::Skipped, "skipped"),
        ];
        for (state, want) in pairs {
            assert_eq!(state.as_str(), want, "state {state:?}");
        }
        assert_eq!(STATES.len(), pairs.len());
    }

    #[test]
    fn terminal_states_match_the_go_set() {
        // Oracle: process.go:83-88.
        for state in [
            State::Completed,
            State::Failed,
            State::Stopped,
            State::Interrupted,
            State::Skipped,
        ] {
            assert!(state.terminal(), "{state:?}");
        }
        for state in [
            State::Pending,
            State::Queued,
            State::Running,
            State::Waiting,
        ] {
            assert!(!state.terminal(), "{state:?}");
        }
    }

    #[test]
    fn cause_words_are_the_go_vocabulary() {
        // Oracle: process.go:29-42.
        assert_eq!(Cause::None.as_str(), "");
        assert_eq!(Cause::Slots.as_str(), "slots");
        assert_eq!(Cause::Writers.as_str(), "writers");
        assert_eq!(Cause::Claim.as_str(), "claim");
        assert_eq!(Cause::Held.as_str(), "held");
        assert_eq!(Cause::Adopted.as_str(), "adopted");
        assert_eq!(Cause::Budget.as_str(), "budget");
        assert_eq!(Cause::Parked.as_str(), "parked");
    }

    #[test]
    fn kinds_and_id_format_match_the_go_vocabulary() {
        // Oracle: process.go:60-64 and ID at process.go:78.
        assert_eq!(Kind::Subagent.as_str(), "subagent");
        assert_eq!(Kind::Job.as_str(), "job");
        assert_eq!(process_id(Kind::Job, "bash-1"), "job:bash-1");
        assert_eq!(process_id(Kind::Subagent, "run-9"), "subagent:run-9");
    }
}
