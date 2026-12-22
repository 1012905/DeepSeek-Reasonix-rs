//! Projection of the run state onto the shared process vocabulary.

use crate::sessioninbox::ProcessClass;

use super::wire::RunState;

impl RunState {
    /// Go `schedule.RunState.ProcessClass`.
    pub fn process_class(&self) -> Option<ProcessClass> {
        if self == &Self::CLAIMED {
            Some(class("queued", ""))
        } else if self == &Self::RUNNING {
            Some(class("running", ""))
        } else if self == &Self::SUCCEEDED {
            Some(class("completed", ""))
        } else if self == &Self::FAILED {
            Some(class("failed", ""))
        } else if self == &Self::BLOCKED {
            Some(class("stopped", "parked"))
        } else if self == &Self::BUDGET_STOPPED {
            Some(class("stopped", "budget"))
        } else if self == &Self::INTERRUPTED {
            Some(class("interrupted", ""))
        } else if self == &Self::SKIPPED {
            Some(class("skipped", ""))
        } else {
            None
        }
    }
}

fn class(state: &'static str, cause: &'static str) -> ProcessClass {
    ProcessClass { state, cause }
}
