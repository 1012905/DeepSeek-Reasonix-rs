mod budget;
mod events;
mod host;
mod thinking;

use super::*;
use tui_model::{Seq, SessionId};
use tui_rcip::{CallResult, Status, result_message};

    fn session() -> SessionId {
        SessionId::new("s-1")
    }

    fn delta(session: &SessionId, turn: &TurnId, seq: u64, block: ContentBlock) -> AdapterEvent {
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(seq),
            block,
        }
    }

    /// 测试只关心内容形状，时刻一律缺省
    fn apply(projection: &mut SessionProjection, event: &AdapterEvent) {
        projection.apply_event(event, None);
    }

    fn thinking(segment: &str, text: &str, elapsed_ms: Option<u64>) -> ContentBlock {
        ContentBlock::Thinking {
            segment: segment.to_owned(),
            text: text.to_owned(),
            elapsed_ms,
        }
    }

    fn apply_at(projection: &mut SessionProjection, event: &AdapterEvent, at_ms: Option<u64>) {
        projection.apply_event(event, at_ms);
    }

    fn started(session: &SessionId, turn: &TurnId) -> AdapterEvent {
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        }
    }
