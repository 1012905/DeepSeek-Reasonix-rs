//! Event ingestion: sequencing, gap repair, attach buffering and session state.

mod attach;
mod capabilities;
mod ingest;
mod notify;
mod payload;
mod session;

use tui_model::AdapterEvent;

fn is_terminator(event: &AdapterEvent) -> bool {
    matches!(
        event,
        AdapterEvent::TurnCompleted { .. } | AdapterEvent::TurnFailed { .. }
    )
}
