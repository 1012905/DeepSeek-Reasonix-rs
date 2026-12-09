//! Per-authored-turn run time (Go: `final_answer.go`).
//!
//! A run is the stretch between two user messages that are not steers; its
//! figure is the largest answer in it reports, and the turn's is their sum.

use reasonix_contract::provider::{Message, Role};

use super::turn::classify_turn;

#[derive(Debug)]
struct RunSum {
    turn: i64,
    run: i64,
    /// Index of the message that closes the current run; -1 for none.
    closing: i64,
}

impl RunSum {
    fn new() -> RunSum {
        RunSum {
            turn: 0,
            run: 0,
            closing: -1,
        }
    }

    fn close_run(&mut self) {
        self.turn += self.run;
        self.run = 0;
    }

    fn close_turn(&mut self, out: &mut [i64]) {
        self.close_run();
        if self.closing >= 0 {
            out[self.closing as usize] = self.turn;
        }
        self.turn = 0;
        self.closing = -1;
    }
}

/// Says for each authored turn how long its runs took, indexed by the
/// message that closed it (Go: `TurnWorkMs`). A message that closes nothing
/// reads 0, so a stopped turn reports no time rather than a guess.
pub fn turn_work_ms(msgs: &[Message]) -> Vec<i64> {
    let mut out = vec![0i64; msgs.len()];
    let mut state = RunSum::new();
    for (index, m) in msgs.iter().enumerate() {
        if m.role == Role::USER {
            let class = classify_turn(m, 0);
            if class.steer {
                continue;
            }
            if class.starts_turn {
                state.close_turn(&mut out);
            } else {
                state.close_run();
            }
        } else if m.role == Role::ASSISTANT && m.tool_calls.is_empty() && m.work_duration_ms > 0 {
            state.run = state.run.max(m.work_duration_ms);
            state.closing = index as i64;
        }
    }
    state.close_turn(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessionstore::preview::{HOST_NOTICE_PREFIX, MID_TURN_STEER_PREFIX};
    use reasonix_contract::provider::ToolCall;

    fn user(content: &str) -> Message {
        Message {
            role: Role::USER,
            content: content.to_string(),
            ..Message::default()
        }
    }

    fn answer(content: &str, work: i64) -> Message {
        Message {
            role: Role::ASSISTANT,
            content: content.to_string(),
            work_duration_ms: work,
            ..Message::default()
        }
    }

    #[test]
    fn an_empty_transcript_reports_no_times() {
        assert_eq!(turn_work_ms(&[]), Vec::<i64>::new());
    }

    #[test]
    fn a_turn_closes_on_the_next_authored_message_and_carries_the_run_sum() {
        let msgs = vec![
            user("first question"),
            answer("working", 100),
            Message {
                tool_calls: vec![ToolCall {
                    id: "c".to_string(),
                    ..ToolCall::default()
                }],
                work_duration_ms: 900,
                ..answer("calling", 900)
            },
            answer("done", 250),
            user("second question"),
            answer("final", 40),
        ];
        assert_eq!(turn_work_ms(&msgs), vec![0, 0, 0, 250, 0, 40]);
    }

    #[test]
    fn a_turn_that_never_closes_still_reports_at_the_end() {
        let msgs = vec![user("open"), answer("running", 512)];
        assert_eq!(turn_work_ms(&msgs), vec![0, 512]);
    }

    #[test]
    fn steers_neither_close_a_run_nor_open_a_turn() {
        let msgs = vec![
            user("question"),
            answer("first", 100),
            user(&format!("{MID_TURN_STEER_PREFIX}\nfaster")),
            answer("second", 200),
            user("next question"),
        ];
        assert_eq!(turn_work_ms(&msgs), vec![0, 0, 0, 200, 0]);
    }

    #[test]
    fn a_host_notice_is_a_steer_and_closes_nothing() {
        let msgs = vec![
            user("question"),
            answer("first", 100),
            user(&format!("{HOST_NOTICE_PREFIX}\nnotice")),
            answer("second", 200),
        ];
        assert_eq!(turn_work_ms(&msgs), vec![0, 0, 0, 200]);
    }

    #[test]
    fn a_non_opening_user_message_closes_the_run_without_a_turn() {
        let msgs = vec![
            user("question"),
            answer("first", 100),
            answer("second", 20),
            user("Continue pursuing the active goal"),
            answer("third", 7),
        ];
        // A synthetic user closes the run without opening a turn, so the
        // closed figure stays owed to the message that will close the turn.
        assert_eq!(turn_work_ms(&msgs), vec![0, 0, 0, 0, 107]);
    }

    #[test]
    fn an_unanswered_message_closes_nothing_and_reads_zero() {
        let msgs = vec![user("question"), answer("no figure", 0)];
        assert_eq!(turn_work_ms(&msgs), vec![0, 0]);
    }
}
