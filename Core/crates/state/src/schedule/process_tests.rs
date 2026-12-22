//! Ported from Go `internal/state/schedule/process_test.go`.
//!
//! Go's `proctest.Total` enumerates every declared run state through reflection;
//! the table below is the same inventory, spelled out, plus the unknown spelling a
//! manifest from a newer build can carry.

use crate::sessioninbox::ProcessClass;

use super::RunState;

#[test]
fn run_state_maps_onto_process_states() {
    let cases = [
        (RunState::CLAIMED, "queued", ""),
        (RunState::RUNNING, "running", ""),
        (RunState::SUCCEEDED, "completed", ""),
        (RunState::FAILED, "failed", ""),
        (RunState::BLOCKED, "stopped", "parked"),
        (RunState::BUDGET_STOPPED, "stopped", "budget"),
        (RunState::INTERRUPTED, "interrupted", ""),
        (RunState::SKIPPED, "skipped", ""),
    ];
    for (state, want, cause) in cases {
        assert_eq!(
            state.process_class(),
            Some(ProcessClass {
                state: want,
                cause,
            }),
            "{}",
            state.as_str()
        );
    }
    assert_eq!(RunState::new("some-future-state").process_class(), None);
    assert_eq!(RunState::default().process_class(), None);
    assert!(RunState::SUCCEEDED.settles());
    assert!(!RunState::CLAIMED.settles());
}
