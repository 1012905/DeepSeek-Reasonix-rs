//! 排队镜像与回合终态：宿主发出的 `follow_up` 在回合开始前一直可见

use tui_model::{
    AdapterError, AdapterEvent, AdapterReply, AdapterReplyEnvelope, AdapterRequest, CapabilitySet,
    ErrorCode, PromptDelivery, SessionId, SessionStatus, TurnId,
};
use tui_shell::{Shell, TurnOutcome};

use crate::support::{adapter, caps, meta, replay_caps, session_event};

fn seed_with(capabilities: CapabilitySet, status: SessionStatus) -> (Shell, SessionId) {
    let mut shell = Shell::new(adapter(), capabilities);
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let mut updated = meta("s-1");
    updated.status = status;
    shell.apply_event(session_event(
        2,
        AdapterEvent::SessionUpdated { meta: updated },
    ));
    (shell, session)
}

fn seed(status: SessionStatus) -> (Shell, SessionId) {
    seed_with(caps(), status)
}

fn prompt(
    shell: &mut Shell,
    session: &SessionId,
    text: &str,
    delivery: PromptDelivery,
) -> AdapterRequest {
    shell
        .prompt(session, text.to_owned(), delivery, Vec::new())
        .expect("prompt")
}

fn accept(shell: &mut Shell, request: AdapterRequest, turn: &str) {
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::PromptAccepted(TurnId::new(turn)),
    });
    assert!(change.last_error.is_none(), "{:?}", change.last_error);
}

fn queued(shell: &Shell, session: &SessionId) -> Vec<(TurnId, String, PromptDelivery)> {
    shell
        .state
        .sessions
        .get(session)
        .expect("session")
        .queued
        .iter()
        .map(|entry| (entry.turn.clone(), entry.text.clone(), entry.delivery))
        .collect()
}

fn error(code: ErrorCode, session: &SessionId) -> AdapterError {
    AdapterError {
        code,
        message: "boom".to_owned(),
        retryable: false,
        session: Some(session.clone()),
        turn: None,
    }
}

fn turn_started(shell: &mut Shell, seq: u64, session: &SessionId, turn: &str) {
    shell.apply_event(session_event(
        seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: TurnId::new(turn),
        },
    ));
}

#[test]
fn accepted_follow_up_waits_in_the_queue() {
    let (mut shell, session) = seed(SessionStatus::Working);
    let request = prompt(&mut shell, &session, "later", PromptDelivery::FollowUp);
    accept(&mut shell, request, "t-2");
    assert_eq!(
        queued(&shell, &session),
        vec![(
            TurnId::new("t-2"),
            "later".to_owned(),
            PromptDelivery::FollowUp
        )]
    );
}

/// steer 插进当前回合、restart 立刻开新回合，空闲时 follow_up 又折算成 steer：
/// 三种都没有可排的队
#[test]
fn steer_restart_and_idle_follow_up_are_not_queued() {
    let (mut shell, session) = seed(SessionStatus::Working);
    let steer = prompt(&mut shell, &session, "now", PromptDelivery::Steer);
    accept(&mut shell, steer, "t-1");
    let restart = prompt(&mut shell, &session, "again", PromptDelivery::Interrupt);
    accept(&mut shell, restart, "t-3");
    assert!(queued(&shell, &session).is_empty());

    let (mut shell, session) = seed(SessionStatus::Idle);
    let folded = prompt(&mut shell, &session, "idle", PromptDelivery::FollowUp);
    accept(&mut shell, folded, "t-1");
    assert!(queued(&shell, &session).is_empty());
}

#[test]
fn a_started_turn_leaves_only_its_own_entry() {
    let (mut shell, session) = seed(SessionStatus::Working);
    let first = prompt(&mut shell, &session, "one", PromptDelivery::FollowUp);
    accept(&mut shell, first, "t-2");
    let second = prompt(&mut shell, &session, "two", PromptDelivery::FollowUp);
    accept(&mut shell, second, "t-3");
    assert_eq!(queued(&shell, &session).len(), 2);

    turn_started(&mut shell, 3, &session, "t-2");
    assert_eq!(
        queued(&shell, &session),
        vec![(
            TurnId::new("t-3"),
            "two".to_owned(),
            PromptDelivery::FollowUp
        )]
    );
}

/// 应答可能晚于回合事件：前端每帧先收事件再收应答，已开跑的回合不能再塞回队列
#[test]
fn a_late_acceptance_does_not_requeue_a_started_turn() {
    let (mut shell, session) = seed(SessionStatus::Working);
    let request = prompt(&mut shell, &session, "one", PromptDelivery::FollowUp);
    turn_started(&mut shell, 3, &session, "t-2");
    accept(&mut shell, request, "t-2");
    assert!(queued(&shell, &session).is_empty());
}

#[test]
fn a_user_message_for_the_turn_also_dequeues() {
    let (mut shell, session) = seed(SessionStatus::Working);
    let request = prompt(&mut shell, &session, "one", PromptDelivery::FollowUp);
    accept(&mut shell, request, "t-2");
    shell.apply_event(session_event(
        3,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: TurnId::new("t-2"),
            text: "one".to_owned(),
            delivery: PromptDelivery::FollowUp,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    ));
    assert!(queued(&shell, &session).is_empty());
}

#[test]
fn a_failed_queued_turn_leaves_the_queue() {
    let (mut shell, session) = seed(SessionStatus::Working);
    let request = prompt(&mut shell, &session, "one", PromptDelivery::FollowUp);
    accept(&mut shell, request, "t-2");
    shell.apply_event(session_event(
        3,
        AdapterEvent::TurnFailed {
            session: session.clone(),
            turn: TurnId::new("t-2"),
            error: error(ErrorCode::Cancelled, &session),
            ended_at_ms: None,
        },
    ));
    assert!(queued(&shell, &session).is_empty());
}

#[test]
fn interrupt_drops_the_queue_unless_it_keeps_it() {
    let (mut shell, session) = seed(SessionStatus::Working);
    let request = prompt(&mut shell, &session, "one", PromptDelivery::FollowUp);
    accept(&mut shell, request, "t-2");

    let interrupt = shell.interrupt(&session, false).expect("interrupt");
    shell.apply_reply(AdapterReplyEnvelope {
        id: interrupt.id,
        reply: AdapterReply::Done,
    });
    assert!(queued(&shell, &session).is_empty());
}

#[test]
fn interrupt_with_keep_queue_leaves_the_queue_alone() {
    let capabilities = caps().with(tui_model::caps::SESSIONS_INTERRUPT_KEEP_QUEUE);
    let (mut shell, session) = seed_with(capabilities, SessionStatus::Working);
    let request = prompt(&mut shell, &session, "one", PromptDelivery::FollowUp);
    accept(&mut shell, request, "t-2");

    let interrupt = shell.interrupt(&session, true).expect("interrupt");
    shell.apply_reply(AdapterReplyEnvelope {
        id: interrupt.id,
        reply: AdapterReply::Done,
    });
    assert_eq!(queued(&shell, &session).len(), 1);
}

/// 打断没成功：回合还在跑，适配器也没丢队列，镜像不能先清
#[test]
fn a_failed_interrupt_keeps_the_queue() {
    let (mut shell, session) = seed(SessionStatus::Working);
    let request = prompt(&mut shell, &session, "one", PromptDelivery::FollowUp);
    accept(&mut shell, request, "t-2");

    let interrupt = shell.interrupt(&session, false).expect("interrupt");
    shell.apply_reply(AdapterReplyEnvelope {
        id: interrupt.id,
        reply: AdapterReply::Failed(error(ErrorCode::Internal, &session)),
    });
    assert_eq!(queued(&shell, &session).len(), 1);
}

#[test]
fn last_outcome_follows_turn_endings() {
    let (mut shell, session) = seed(SessionStatus::Working);
    let outcome = |shell: &Shell| {
        shell
            .state
            .sessions
            .get(&session)
            .expect("session")
            .last_outcome
    };
    assert_eq!(outcome(&shell), None);

    shell.apply_event(session_event(
        3,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn: TurnId::new("t-1"),
            usage: None,
            ended_at_ms: None,
        },
    ));
    assert_eq!(outcome(&shell), Some(TurnOutcome::Completed));

    shell.apply_event(session_event(
        4,
        AdapterEvent::TurnFailed {
            session: session.clone(),
            turn: TurnId::new("t-2"),
            error: error(ErrorCode::Cancelled, &session),
            ended_at_ms: None,
        },
    ));
    assert_eq!(outcome(&shell), Some(TurnOutcome::Cancelled));

    shell.apply_event(session_event(
        5,
        AdapterEvent::TurnFailed {
            session: session.clone(),
            turn: TurnId::new("t-3"),
            error: error(ErrorCode::ToolFailed, &session),
            ended_at_ms: None,
        },
    ));
    assert_eq!(
        outcome(&shell),
        Some(TurnOutcome::Failed(ErrorCode::ToolFailed))
    );
}

/// 回退删掉的是最近回合：它留下的终态不能再当最近一次
#[test]
fn rewinding_clears_the_last_outcome() {
    let (mut shell, session) = seed_with(
        replay_caps().with(tui_model::caps::SESSIONS_REWIND),
        SessionStatus::Working,
    );
    shell.apply_event(session_event(
        3,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn: TurnId::new("t-1"),
            usage: None,
            ended_at_ms: None,
        },
    ));
    shell.apply_event(session_event(
        4,
        AdapterEvent::SessionRewound {
            session: session.clone(),
            at: TurnId::new("t-1"),
        },
    ));
    assert_eq!(
        shell
            .state
            .sessions
            .get(&session)
            .expect("session")
            .last_outcome,
        None
    );
}
