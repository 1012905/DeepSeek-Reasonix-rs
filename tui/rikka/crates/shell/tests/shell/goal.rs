//! goal 控制面与提醒抑制：能力降级矩阵、目标运行时压制回合收尾提醒

use tui_model::{
    AdapterCommand, AdapterEvent, GoalPhase, GoalProgress, GoalState, PromptDelivery, SessionId,
    caps,
};
use tui_shell::{NotificationKind, Shell, ShellError};

use crate::support::{adapter, caps, meta, session_event};

fn goal(phase: GoalPhase) -> GoalState {
    GoalState {
        id: "g-1".to_owned(),
        objective: "收掉契约".to_owned(),
        phase,
        label: None,
        reason: None,
        progress: Some(GoalProgress::Rounds {
            started: 2,
            max: Some(50),
        }),
    }
}

fn shell_with(capabilities: tui_model::CapabilitySet) -> (Shell, SessionId) {
    let mut shell = Shell::new(adapter(), capabilities);
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell
        .attach(&session)
        .expect("attach without replay needs no command");
    (shell, session)
}

#[test]
fn goal_control_hides_behind_its_capabilities() {
    // 只有快照：四个控制方法全部按能力拒绝，前端据此给出提示，不发 RPC
    let read_only = caps().with(caps::GOAL_STATE);
    let (mut shell, session) = shell_with(read_only);
    assert!(matches!(
        shell.goal_set(&session, "收掉".to_owned(), None),
        Err(ShellError::CapabilityUnavailable(caps::GOAL_CONTROL))
    ));
    assert!(matches!(
        shell.goal_pause(&session),
        Err(ShellError::CapabilityUnavailable(caps::GOAL_CONTROL))
    ));
    assert!(matches!(
        shell.goal_resume(&session),
        Err(ShellError::CapabilityUnavailable(caps::GOAL_CONTROL))
    ));
    assert!(matches!(
        shell.goal_clear(&session),
        Err(ShellError::CapabilityUnavailable(caps::GOAL_CONTROL))
    ));

    // 有控制但没预算：不带预算能发，带预算要单独的能力位
    let control = caps().with(caps::GOAL_STATE).with(caps::GOAL_CONTROL);
    let (mut shell, session) = shell_with(control);
    let request = shell.goal_set(&session, "收掉".to_owned(), None).unwrap();
    assert_eq!(
        request.command,
        AdapterCommand::GoalSet {
            session: session.clone(),
            objective: "收掉".to_owned(),
            token_budget: None,
        }
    );
    assert!(matches!(
        shell.goal_set(&session, "收掉".to_owned(), Some(50_000)),
        Err(ShellError::CapabilityUnavailable(caps::GOAL_BUDGET))
    ));

    let budgeted = caps()
        .with(caps::GOAL_STATE)
        .with(caps::GOAL_CONTROL)
        .with(caps::GOAL_BUDGET);
    let (mut shell, session) = shell_with(budgeted);
    let request = shell
        .goal_set(&session, "收掉".to_owned(), Some(50_000))
        .unwrap();
    assert!(matches!(
        request.command,
        AdapterCommand::GoalSet {
            token_budget: Some(50_000),
            ..
        }
    ));
    for request in [
        shell.goal_pause(&session).unwrap(),
        shell.goal_resume(&session).unwrap(),
        shell.goal_clear(&session).unwrap(),
    ] {
        assert!(matches!(
            request.command,
            AdapterCommand::GoalPause { .. }
                | AdapterCommand::GoalResume { .. }
                | AdapterCommand::GoalClear { .. }
        ));
    }
}

#[test]
fn an_active_goal_holds_back_turn_completion_notices() {
    let capabilities = caps().with(caps::GOAL_STATE).with(caps::CHAT_STREAM);
    let (mut shell, session) = shell_with(capabilities);
    // 会话不在看：提醒与未读才有落点，抑制是否生效才看得出来
    assert!(shell.detach(&session));
    shell.apply_event(session_event(
        2,
        AdapterEvent::Goal {
            session: session.clone(),
            goal: Some(goal(GoalPhase::Active)),
        },
    ));

    let turn = tui_model::TurnId::new("t-1");
    for (seq, event) in [
        (
            3,
            AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: turn.clone(),
            },
        ),
        (
            4,
            AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: "继续".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
                skills: Vec::new(),
            },
        ),
        (
            5,
            AdapterEvent::TurnCompleted {
                session: session.clone(),
                turn: turn.clone(),
                usage: None,
                ended_at_ms: None,
            },
        ),
    ] {
        let change = shell.apply_event(session_event(seq, event));
        assert!(
            change.notifications.is_empty(),
            "目标运行中不该提醒回合完成"
        );
    }
    let entry = shell.state.sessions.get(&session).expect("session");
    assert_eq!(entry.unread, 0, "目标运行中不记未读");
    assert!(shell.state.attention.is_empty(), "目标运行中不进注意力队列");

    // 目标停下那一次才提醒：一条 Goal 通知 + 一个注意力项
    let change = shell.apply_event(session_event(
        6,
        AdapterEvent::Goal {
            session: session.clone(),
            goal: Some(GoalState {
                reason: Some("轮数到顶".to_owned()),
                ..goal(GoalPhase::Paused)
            }),
        },
    ));
    let kinds: Vec<NotificationKind> = change
        .notifications
        .iter()
        .map(|candidate| candidate.kind)
        .collect();
    assert_eq!(kinds, vec![NotificationKind::Goal]);
    assert_eq!(shell.state.attention.len(), 1);
    assert!(
        shell
            .state
            .attention
            .iter()
            .all(|item| item.request.is_none())
    );
}

#[test]
fn a_goal_stop_mid_turn_is_not_reported_as_turn_completion() {
    let capabilities = caps().with(caps::GOAL_STATE).with(caps::CHAT_STREAM);
    let (mut shell, session) = shell_with(capabilities);
    assert!(shell.detach(&session));
    shell.apply_event(session_event(
        2,
        AdapterEvent::Goal {
            session: session.clone(),
            goal: Some(goal(GoalPhase::Active)),
        },
    ));

    let turn = tui_model::TurnId::new("t-1");
    for (seq, event) in [
        (
            3,
            AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: turn.clone(),
            },
        ),
        (
            4,
            AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: "继续".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
                skills: Vec::new(),
            },
        ),
    ] {
        shell.apply_event(session_event(seq, event));
    }

    let change = shell.apply_event(session_event(
        5,
        AdapterEvent::Goal {
            session: session.clone(),
            goal: Some(GoalState {
                reason: Some("轮数到顶".to_owned()),
                ..goal(GoalPhase::Paused)
            }),
        },
    ));
    let kinds: Vec<NotificationKind> = change
        .notifications
        .iter()
        .map(|candidate| candidate.kind)
        .collect();
    assert_eq!(kinds, vec![NotificationKind::Goal]);

    // 目标停下已经提醒过；同一回合收尾不能再补一条 Completion
    let change = shell.apply_event(session_event(
        6,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage: None,
            ended_at_ms: None,
        },
    ));
    assert!(
        change.notifications.is_empty(),
        "目标停下后不再补回合完成提醒"
    );
    let entry = shell.state.sessions.get(&session).expect("session");
    assert_eq!(entry.unread, 1, "一次停下只记一条未读");
    assert_eq!(shell.state.attention.len(), 1, "一次停下只留一个注意力项");
}
