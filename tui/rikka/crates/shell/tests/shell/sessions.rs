use tui_model::{
    AdapterCommand, AdapterEvent, AdapterReply, AdapterReplyEnvelope, EventNotification,
    PromptDelivery, ReplayEvent, Seq, SessionId, SessionMeta, SessionStatus, StatusField,
    StatusTone, SubagentState, SubagentStatus, TodoItem, TodoStatus, caps,
};
use tui_shell::{Retention, Shell, ShellError};

use crate::support::{adapter, caps, meta, replay_caps, session_event};

#[test]
fn replay_history_does_not_produce_notifications() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let commands = shell.attach(&session).expect("attach");
    let attach = commands.first().expect("attach request");
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: vec![ReplayEvent {
                at_ms: None,
                seq: Seq(2),
                event: AdapterEvent::TurnCompleted {
                    ended_at_ms: None,
                    session: session.clone(),
                    turn: tui_model::TurnId::new("t-1"),
                    usage: None,
                },
            }],
            next_cursor: None,
        },
    });
    assert!(change.notifications.is_empty());
}

#[test]
fn attach_pages_history_and_buffers_live_events() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let commands = shell.attach(&session).expect("attach");
    let attach = commands.first().expect("attach request");
    let turn = tui_model::TurnId::new("t-1");
    let events = vec![
        ReplayEvent {
            at_ms: None,
            seq: Seq(1),
            event: AdapterEvent::SessionCreated { meta: meta("s-1") },
        },
        ReplayEvent {
            at_ms: None,
            seq: Seq(2),
            event: AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: turn.clone(),
            },
        },
        ReplayEvent {
            at_ms: None,
            seq: Seq(3),
            event: AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: "hello".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
                skills: Vec::new(),
            },
        },
    ];
    let reply = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events,
            next_cursor: Some("3".to_owned()),
        },
    });
    assert!(reply.commands.iter().any(|request| matches!(
        request.command,
        tui_model::AdapterCommand::AttachSession { .. }
    )));
    let next = reply.commands.first().expect("next page request").id;

    shell.apply_event(session_event(
        4,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(4),
            block: tui_model::ContentBlock::Text {
                text: "live".to_owned(),
            },
        },
    ));
    let entry = shell.state.sessions.get(&session).expect("session");
    assert_eq!(entry.last_seq, Seq(3), "live event is buffered");
    assert!(!entry.projection.as_ref().unwrap().turns[0].items.is_empty());

    shell.apply_reply(AdapterReplyEnvelope {
        id: next,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: Vec::new(),
            next_cursor: None,
        },
    });
    let entry = shell.state.sessions.get(&session).expect("session");
    assert_eq!(entry.last_seq, Seq(4));
    assert_eq!(entry.projection.as_ref().unwrap().turns[0].items.len(), 2);
    assert_eq!(entry.gaps, 0);
    assert!(!entry.incomplete);
}

#[test]
fn replay_rebuilds_todos_subagents_and_status_fields() {
    let capabilities = caps()
        .with(caps::SESSIONS_REPLAY)
        .with(caps::TASKS_TODOS)
        .with(caps::TASKS_SUBAGENTS)
        .with(caps::STATUS_FIELDS)
        .with(caps::GOAL_STATE);
    let mut shell = Shell::new(adapter(), capabilities);
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let commands = shell.attach(&session).expect("attach");
    let attach = commands.first().expect("attach request");

    let fields = vec![StatusField {
        id: "model".to_owned(),
        label: "model".to_owned(),
        value: "mock-1".to_owned(),
        tone: StatusTone::Accent,
        priority: 4,
    }];
    let todos = vec![TodoItem {
        id: "todo-1".to_owned(),
        content: "draw".to_owned(),
        status: TodoStatus::InProgress,
        active_form: None,
    }];
    let subagents = vec![SubagentState {
        id: "sub-1".to_owned(),
        parent_call_id: None,
        title: "research".to_owned(),
        status: SubagentStatus::Running,
        summary: None,
    }];
    let events = vec![
        ReplayEvent {
            at_ms: None,
            seq: Seq(1),
            event: AdapterEvent::SessionCreated { meta: meta("s-1") },
        },
        ReplayEvent {
            at_ms: None,
            seq: Seq(2),
            event: AdapterEvent::StatusFields {
                session: session.clone(),
                fields: fields.clone(),
            },
        },
        ReplayEvent {
            at_ms: None,
            seq: Seq(3),
            event: AdapterEvent::Todos {
                session: session.clone(),
                todos: todos.clone(),
            },
        },
        // 重复 seq 必须丢弃，不能让旧快照覆盖已重建的状态
        ReplayEvent {
            at_ms: None,
            seq: Seq(3),
            event: AdapterEvent::Todos {
                session: session.clone(),
                todos: Vec::new(),
            },
        },
        ReplayEvent {
            at_ms: None,
            seq: Seq(4),
            event: AdapterEvent::Subagents {
                session: session.clone(),
                subagents: subagents.clone(),
            },
        },
        ReplayEvent {
            at_ms: None,
            seq: Seq(5),
            event: AdapterEvent::Goal {
                session: session.clone(),
                goal: Some(tui_model::GoalState {
                    id: "g-1".to_owned(),
                    objective: "回放也要带目标".to_owned(),
                    phase: tui_model::GoalPhase::Active,
                    label: None,
                    reason: None,
                    progress: Some(tui_model::GoalProgress::Rounds {
                        started: 2,
                        max: Some(50),
                    }),
                }),
            },
        },
    ];
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events,
            next_cursor: None,
        },
    });
    assert!(change.notifications.is_empty());

    let entry = shell.state.sessions.get(&session).unwrap();
    assert_eq!(entry.status_fields, fields);
    assert_eq!(entry.todos, todos);
    assert_eq!(entry.subagents, subagents);
    assert_eq!(
        entry.goal.as_ref().map(|goal| goal.objective.as_str()),
        Some("回放也要带目标"),
        "目标快照要随回放重建"
    );
    assert_eq!(entry.last_seq, Seq(5));
    assert_eq!(entry.gaps, 0);
}

#[test]
fn retention_never_demotes_a_visible_session() {
    let mut shell = Shell::new(adapter(), replay_caps());
    for id in ["s-1", "s-2", "s-3", "s-4", "s-5", "s-6"] {
        shell.apply_event(session_event(
            1,
            AdapterEvent::SessionCreated { meta: meta(id) },
        ));
        shell.attach(&SessionId::new(id)).expect("attach");
    }
    // 可见集合里的会话不占 keep_full 的名额，六个都保 Full
    assert_eq!(full_count(&shell), 6);

    // 关掉两列后名额回到 5：多出来的按最近查看淘汰
    assert!(shell.detach(&SessionId::new("s-5")));
    assert!(shell.detach(&SessionId::new("s-6")));
    assert_eq!(full_count(&shell), 5);
    assert_eq!(
        shell.state.sessions.attached().len(),
        4,
        "关列只动集合，不删会话"
    );
}

fn full_count(shell: &Shell) -> usize {
    shell
        .state
        .sessions
        .iter()
        .filter(|entry| entry.retention == Retention::Full)
        .count()
}

#[test]
fn a_second_visible_session_needs_park_and_switch_running() {
    let mut shell = Shell::new(adapter(), caps());
    for id in ["s-1", "s-2"] {
        shell.apply_event(session_event(
            1,
            AdapterEvent::SessionCreated { meta: meta(id) },
        ));
    }
    shell.attach(&SessionId::new("s-1")).expect("first");
    assert!(matches!(
        shell.attach(&SessionId::new("s-2")),
        Err(ShellError::CapabilityUnavailable(capability)) if capability == caps::SESSIONS_PARK
    ));
    // 已经可见的会话再附着不是「加第二个」，不查能力也不重放
    assert!(
        shell
            .attach(&SessionId::new("s-1"))
            .expect("already visible")
            .is_empty()
    );

    let mut parked = Shell::new(adapter(), caps().with(caps::SESSIONS_PARK));
    for id in ["s-1", "s-2"] {
        parked.apply_event(session_event(
            1,
            AdapterEvent::SessionCreated { meta: meta(id) },
        ));
    }
    parked.attach(&SessionId::new("s-1")).expect("first");
    // 可见会话在跑，缺 switch_running 时不许再加一列
    parked.apply_event(session_event(
        2,
        AdapterEvent::SessionUpdated {
            meta: SessionMeta {
                status: SessionStatus::Working,
                ..meta("s-1")
            },
        },
    ));
    assert!(matches!(
        parked.attach(&SessionId::new("s-2")),
        Err(ShellError::SwitchWhileRunning)
    ));
    parked.apply_event(session_event(
        3,
        AdapterEvent::SessionUpdated { meta: meta("s-1") },
    ));
    parked.attach(&SessionId::new("s-2")).expect("idle");
    assert_eq!(parked.state.sessions.attached().len(), 2);
}

#[test]
fn session_list_reply_builds_summaries() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let request = shell.list_sessions().expect("list");
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::SessionList(vec![meta("s-1")]),
    });
    let entry = shell
        .state
        .sessions
        .get(&SessionId::new("s-1"))
        .expect("session");
    assert_eq!(entry.retention, Retention::Summary);
}

#[test]
fn session_list_drops_sessions_the_adapter_no_longer_reports() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let first = SessionId::new("s-1");
    let second = SessionId::new("s-2");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-2") },
    ));
    shell.attach(&first).expect("attach first");
    shell.attach(&second).expect("attach second");

    let request = shell.list_sessions().expect("list");
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::SessionList(vec![meta("s-1")]),
    });

    assert!(shell.state.sessions.get(&first).is_some());
    assert!(
        shell.state.sessions.get(&second).is_none(),
        "a missing session is gone even without a session_removed event"
    );
    assert!(
        !shell.state.sessions.is_attached(&second),
        "a dropped session must not stay in the visible set"
    );
    assert!(shell.state.sessions.is_attached(&first));
}

fn rewind_caps() -> tui_model::CapabilitySet {
    caps().with(caps::SESSIONS_REWIND).with_hard_deps()
}

fn rewind_shell() -> (Shell, SessionId) {
    let mut shell = Shell::new(adapter(), rewind_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    // 声明了 replay 后附着会真的发分页请求：用一页历史补齐三个回合
    let commands = shell.attach(&session).expect("attach");
    let attach = commands.first().expect("attach request");
    let mut events = Vec::new();
    for (seq, turn) in [(2, "t-1"), (4, "t-2"), (6, "t-3")] {
        let turn = tui_model::TurnId::new(turn);
        events.push(ReplayEvent {
            at_ms: None,
            seq: Seq(seq),
            event: AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: turn.clone(),
            },
        });
        events.push(ReplayEvent {
            at_ms: None,
            seq: Seq(seq + 1),
            event: AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: turn.as_str().to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
                skills: Vec::new(),
            },
        });
    }
    shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events,
            next_cursor: None,
        },
    });
    (shell, session)
}

#[test]
fn rewind_needs_the_capability_and_a_known_turn() {
    let (mut shell, session) = rewind_shell();
    let at = tui_model::TurnId::new("t-3");
    let request = shell.rewind(&session, &at).expect("rewind request");
    assert_eq!(
        request.command,
        AdapterCommand::RewindSession {
            session: session.clone(),
            at: at.clone(),
        }
    );
    assert!(matches!(
        shell.rewind(&session, &at),
        Err(ShellError::RewindInFlight)
    ));

    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::Done,
    });
    assert_eq!(
        shell
            .rewind(&session, &tui_model::TurnId::new("t-9"))
            .unwrap_err()
            .to_string(),
        "unknown turn"
    );
    shell
        .rewind(&session, &at)
        .expect("Done clears the in-flight mark");
}

#[test]
fn a_rewound_event_truncates_the_projection_at_that_turn() {
    let (mut shell, session) = rewind_shell();
    let at = tui_model::TurnId::new("t-2");
    let request = shell.rewind(&session, &at).expect("rewind request");
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::Done,
    });
    shell.apply_event(session_event(
        8,
        AdapterEvent::SessionRewound {
            session: session.clone(),
            at: at.clone(),
        },
    ));

    let projection = shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.projection.as_ref())
        .expect("projection");
    assert_eq!(projection.turns.len(), 1);
    assert_eq!(projection.turns[0].turn, tui_model::TurnId::new("t-1"));
}

#[test]
fn rewind_stream_rebuild_resets_a_rewound_projection() {
    let (mut shell, session) = rewind_shell();
    shell.attach(&session).expect("attach");

    shell.apply_event(session_event(
        8,
        AdapterEvent::SessionRewound {
            session: session.clone(),
            at: tui_model::TurnId::new("t-2"),
        },
    ));
    // 适配器重排 replay 后发的通知会带一个比旧 last_seq 更小的 seq；
    // 前端必须先认出 stream_rebuilt，不能当成重复事件丢掉。
    let change = shell.apply_event(session_event(
        5,
        AdapterEvent::Notice {
            session: Some(session.clone()),
            code: "stream_rebuilt".to_owned(),
            params: Default::default(),
        },
    ));
    assert!(matches!(
        change.commands.first().map(|command| &command.command),
        Some(AdapterCommand::AttachSession {
            session: attach_session,
            cursor: None,
            ..
        }) if attach_session == &session
    ));

    let entry = shell.state.sessions.get(&session).expect("session");
    assert_eq!(entry.last_seq, Seq::ZERO);
    assert!(
        entry
            .projection
            .as_ref()
            .is_some_and(|projection| projection.turns.is_empty())
    );
}

#[test]
fn rewind_during_attach_rebuilds_when_the_page_lands() {
    let mut shell = Shell::new(adapter(), replay_caps().with(caps::SESSIONS_REWIND));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let commands = shell.attach(&session).expect("attach");
    let attach = commands.first().expect("attach request");

    // 分页途中回退：session_rewound 进缓冲，stream_rebuilt 只负责挂起重建立
    shell.apply_event(session_event(
        20,
        AdapterEvent::SessionRewound {
            session: session.clone(),
            at: tui_model::TurnId::new("t-2"),
        },
    ));
    let change = shell.apply_event(session_event(
        0,
        AdapterEvent::Notice {
            session: Some(session.clone()),
            code: "stream_rebuilt".to_owned(),
            params: Default::default(),
        },
    ));
    assert!(change.commands.is_empty(), "重建要等这一页收尾");

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: Vec::new(),
            next_cursor: None,
        },
    });
    assert!(matches!(
        change.commands.first().map(|request| &request.command),
        Some(AdapterCommand::AttachSession {
            session: attach_session,
            cursor: None,
            ..
        }) if attach_session == &session
    ));
    let entry = shell.state.sessions.get(&session).expect("session");
    assert_eq!(entry.last_seq, Seq::ZERO);
    assert_eq!(entry.gaps, 0);
    assert!(!entry.incomplete);
    assert!(
        entry
            .projection
            .as_ref()
            .is_some_and(|projection| projection.turns.is_empty())
    );
}

#[test]
fn rewind_rejects_a_running_session_or_a_missing_turn_list() {
    let (mut shell, session) = rewind_shell();
    shell.apply_event(session_event(
        8,
        AdapterEvent::SessionUpdated {
            meta: SessionMeta {
                status: SessionStatus::Working,
                ..meta("s-1")
            },
        },
    ));
    assert!(matches!(
        shell.rewind(&session, &tui_model::TurnId::new("t-1")),
        Err(ShellError::RewindWhileRunning)
    ));

    let (mut shell, session) = rewind_shell();
    let entry = shell.state.sessions.get_mut(&session).expect("session");
    entry.projection = None;
    assert!(matches!(
        shell.rewind(&session, &tui_model::TurnId::new("t-1")),
        Err(ShellError::RewindUnavailable)
    ));
}

#[test]
fn rewind_without_the_capability_reports_it() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert_eq!(
        shell
            .rewind(&session, &tui_model::TurnId::new("t-1"))
            .unwrap_err()
            .to_string(),
        "capability `sessions.rewind` is unavailable"
    );
}

#[test]
fn session_list_keeps_sessions_created_after_the_request() {
    let mut shell = Shell::new(adapter(), caps());
    let request = shell.list_sessions().expect("list");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-2") },
    ));
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::SessionList(Vec::new()),
    });

    assert!(
        shell.state.sessions.get(&SessionId::new("s-2")).is_some(),
        "a list reply only judges the sessions known when it was sent"
    );
}

#[test]
fn fork_needs_the_capability_and_returns_a_new_session() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let at = tui_model::TurnId::new("t-1");
    assert_eq!(
        shell.fork(&session, &at).unwrap_err().to_string(),
        "capability `sessions.fork` is unavailable"
    );

    shell.apply_event(EventNotification::global(
        AdapterEvent::CapabilitiesChanged {
            capabilities: replay_caps().with(caps::SESSIONS_FORK),
        },
    ));
    let request = shell.fork(&session, &at).expect("fork request");
    assert_eq!(
        request.command,
        AdapterCommand::ForkSession {
            session: session.clone(),
            at: at.clone(),
        }
    );

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::SessionCreated(meta("s-2")),
    });
    assert_eq!(change.created, Some(SessionId::new("s-2")));
    assert!(shell.state.sessions.get(&SessionId::new("s-2")).is_some());
}

#[test]
fn a_second_fork_waits_for_the_first_reply() {
    let mut shell = Shell::new(adapter(), replay_caps().with(caps::SESSIONS_FORK));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let at = tui_model::TurnId::new("t-1");
    let first = shell.fork(&session, &at).expect("first fork");
    assert!(matches!(
        shell.fork(&session, &at),
        Err(ShellError::ForkInFlight)
    ));

    shell.apply_reply(AdapterReplyEnvelope {
        id: first.id,
        reply: AdapterReply::Failed(tui_model::AdapterError {
            code: tui_model::ErrorCode::Internal,
            message: "boom".to_owned(),
            retryable: false,
            session: Some(session.clone()),
            turn: None,
        }),
    });
    shell.fork(&session, &at).expect("失败后可以重试");
}

/// 只读视图（轨迹列）不算附着，但能让投影躲过淘汰
#[test]
fn a_viewed_session_keeps_its_projection_until_the_view_closes() {
    let mut shell = Shell::new(adapter(), replay_caps());
    for id in ["s-1", "s-2", "s-3", "s-4", "s-5", "s-6"] {
        shell.apply_event(session_event(
            1,
            AdapterEvent::SessionCreated { meta: meta(id) },
        ));
        shell.attach(&SessionId::new(id)).expect("attach");
    }
    let watched = SessionId::new("s-6");
    shell.view(&watched).expect("view");

    // 关掉对话列：会话移出附着集合，但轨迹列还看着它
    shell.detach(&watched);
    assert!(!shell.state.sessions.is_attached(&watched), "看不是附着");
    let entry = shell.state.sessions.get(&watched).expect("kept");
    assert_eq!(entry.retention, Retention::Full, "看着的会话不降档");
    assert!(entry.projection.is_some());

    assert!(shell.unview(&watched));
    let entry = shell.state.sessions.get(&watched).expect("kept");
    assert_eq!(entry.retention, Retention::Summary, "关掉视图后名额让出来");
    assert!(entry.projection.is_none());
}

#[test]
fn viewing_an_unknown_session_fails() {
    let mut shell = Shell::new(adapter(), replay_caps());
    assert!(matches!(
        shell.view(&SessionId::new("s-missing")),
        Err(ShellError::UnknownSession)
    ));
    assert!(!shell.unview(&SessionId::new("s-missing")));
}

/// 实时与回放的时刻都要进投影：泳道靠它算时长
#[test]
fn event_timestamps_reach_the_projection() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    let turn = tui_model::TurnId::new("t-1");
    let _ = shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let _ = shell.apply_event(
        session_event(
            2,
            AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: turn.clone(),
            },
        )
        .with_at_ms(Some(1_000)),
    );
    let _ = shell.apply_event(
        session_event(
            3,
            AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: "hello".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
                skills: Vec::new(),
            },
        )
        .with_at_ms(Some(1_200)),
    );
    let entry = shell.state.sessions.get(&session).expect("known");
    let projection = entry.projection.as_ref().expect("full retention");
    assert_eq!(projection.turns[0].started_at_ms, Some(1_000));
    assert_eq!(projection.turns[0].stamp(0).at_ms, Some(1_200));
}

#[test]
fn replay_timestamps_reach_the_projection() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    let _ = shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let commands = shell.attach(&session).expect("attach");
    let attach = commands.first().expect("attach request");
    let _ = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: vec![
                ReplayEvent::new(
                    Seq(1),
                    Some(500),
                    AdapterEvent::TurnStarted {
                        session: session.clone(),
                        turn: tui_model::TurnId::new("t-1"),
                    },
                ),
                ReplayEvent::new(
                    Seq(2),
                    Some(800),
                    AdapterEvent::UserMessage {
                        session: session.clone(),
                        turn: tui_model::TurnId::new("t-1"),
                        text: "hi".to_owned(),
                        delivery: PromptDelivery::Steer,
                        attachments: Vec::new(),
                        skills: Vec::new(),
                    },
                ),
            ],
            next_cursor: None,
        },
    });
    let entry = shell.state.sessions.get(&session).expect("known");
    let projection = entry.projection.as_ref().expect("full retention");
    assert_eq!(projection.turns[0].started_at_ms, Some(500));
    assert_eq!(projection.turns[0].stamp(0).at_ms, Some(800));
}

#[test]
fn viewing_a_session_loads_history_without_attaching_it() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(
        shell
            .state
            .sessions
            .get(&session)
            .unwrap()
            .projection
            .is_none(),
        "列出来的会话没有投影"
    );

    let commands = shell.view(&session).expect("view");
    let attach = commands.first().expect("看轨迹要先把历史取回来");
    assert!(matches!(
        attach.command,
        AdapterCommand::AttachSession { .. }
    ));
    let entry = shell.state.sessions.get(&session).expect("known");
    assert_eq!(entry.retention, Retention::Full, "投影要留在完整档");
    assert!(entry.loading, "回放还没落地：屏上应报载入中");
    assert!(
        !shell.state.sessions.is_attached(&session),
        "只读查看不进可见集合"
    );
}

#[test]
fn a_viewed_session_gets_its_replayed_history() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let commands = shell.view(&session).expect("view");
    let attach = commands.first().expect("attach request");
    let turn = tui_model::TurnId::new("t-1");
    shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: vec![
                ReplayEvent::new(
                    Seq(1),
                    None,
                    AdapterEvent::TurnStarted {
                        session: session.clone(),
                        turn: turn.clone(),
                    },
                ),
                ReplayEvent::new(
                    Seq(2),
                    None,
                    AdapterEvent::UserMessage {
                        session: session.clone(),
                        turn,
                        text: "hi".to_owned(),
                        delivery: PromptDelivery::Steer,
                        attachments: Vec::new(),
                        skills: Vec::new(),
                    },
                ),
            ],
            next_cursor: None,
        },
    });
    let entry = shell.state.sessions.get(&session).expect("known");
    assert!(!entry.loading, "回放落地就不再是载入中");
    assert!(!entry.incomplete);
    assert_eq!(
        entry.projection.as_ref().expect("投影").turns.len(),
        1,
        "轨迹要能读到这一轮"
    );
}

#[test]
fn a_viewed_session_does_not_accumulate_unread() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let commands = shell.view(&session).expect("view");
    let attach = commands.first().expect("attach request");
    shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: Vec::new(),
            next_cursor: None,
        },
    });

    let turn = tui_model::TurnId::new("t-1");
    shell.apply_event(session_event(
        2,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    ));
    shell.apply_event(session_event(
        3,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn,
            usage: None,
        },
    ));
    let entry = shell.state.sessions.get(&session).expect("known");
    assert_eq!(entry.unread, 0, "轨迹屏正看着的会话不算未读");
    assert!(shell.state.attention.is_empty());
}

#[test]
fn a_history_page_that_lands_after_leaving_the_viewer_is_abandoned() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let commands = shell.view(&session).expect("view");
    let attach = commands.first().expect("attach request").id;
    shell.unview(&session);

    let turn = tui_model::TurnId::new("t-1");
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: attach,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: vec![
                ReplayEvent::new(
                    Seq(1),
                    None,
                    AdapterEvent::TurnStarted {
                        session: session.clone(),
                        turn: turn.clone(),
                    },
                ),
                ReplayEvent::new(
                    Seq(2),
                    None,
                    AdapterEvent::TurnCompleted {
                        ended_at_ms: None,
                        session: session.clone(),
                        turn,
                        usage: None,
                    },
                ),
            ],
            next_cursor: Some("2".to_owned()),
        },
    });

    let entry = shell.state.sessions.get(&session).expect("known");
    assert!(change.commands.is_empty(), "没人看就不再续页");
    assert!(!entry.loading);
    assert!(entry.incomplete, "半截投影留待下次从头补");
    assert_eq!(entry.unread, 0, "历史页不产生未读");
    assert!(
        entry.projection.as_ref().expect("投影").turns.is_empty(),
        "离开后的历史页不落投影"
    );
    assert!(shell.state.attention.is_empty());

    // 下一次查看发现不完整，会从头重新取
    let again = shell.view(&session).expect("view again");
    assert!(matches!(
        again.first().expect("attach request").command,
        AdapterCommand::AttachSession { .. }
    ));
}

#[test]
fn a_page_from_a_superseded_attach_is_ignored() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let first = SessionId::new("s-1");
    let mut stale = None;
    for index in 1..=6 {
        let session = SessionId::new(format!("s-{index}"));
        shell.apply_event(session_event(
            1,
            AdapterEvent::SessionCreated {
                meta: meta(session.as_str()),
            },
        ));
        let commands = shell.view(&session).expect("view");
        let attach = commands.first().expect("attach request").id;
        if index == 1 {
            // 第一页故意悬着：等它被下一轮 attach 接管
            stale = Some(attach);
            shell.unview(&session);
            continue;
        }
        shell.apply_reply(AdapterReplyEnvelope {
            id: attach,
            reply: AdapterReply::History {
                session: meta(session.as_str()),
                events: Vec::new(),
                next_cursor: None,
            },
        });
        shell.unview(&session);
    }
    assert_eq!(
        shell.state.sessions.get(&first).expect("known").retention,
        Retention::Summary,
        "六份 Full 里最老的会被淘汰"
    );

    // 重新查看触发从零重放：新一轮替换掉那条悬着的 attach
    let commands = shell.view(&first).expect("view again");
    let current = commands.first().expect("attach request").id;
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: stale.expect("stale page"),
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: vec![ReplayEvent::new(
                Seq(1),
                None,
                AdapterEvent::TurnCompleted {
                    ended_at_ms: None,
                    session: first.clone(),
                    turn: tui_model::TurnId::new("t-1"),
                    usage: None,
                },
            )],
            next_cursor: Some("1".to_owned()),
        },
    });

    let entry = shell.state.sessions.get(&first).expect("known");
    assert!(change.commands.is_empty(), "旧页不续页");
    assert!(entry.loading, "新一轮还在途，没被旧页收尾");
    assert!(
        entry.projection.as_ref().expect("投影").turns.is_empty(),
        "旧页不落投影"
    );

    shell.apply_reply(AdapterReplyEnvelope {
        id: current,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: Vec::new(),
            next_cursor: None,
        },
    });
    assert!(!shell.state.sessions.get(&first).expect("known").loading);
}

#[test]
fn live_completion_on_a_parked_session_still_raises_unread() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let turn = tui_model::TurnId::new("t-1");
    shell.apply_event(session_event(
        2,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    ));
    shell.apply_event(session_event(
        3,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn,
            usage: None,
        },
    ));

    let entry = shell.state.sessions.get(&session).expect("known");
    assert_eq!(entry.unread, 1, "停放会话的实时收尾仍然算未读");
    assert_eq!(shell.state.attention.len(), 1);
}

#[test]
fn viewing_a_loaded_session_asks_for_nothing() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let commands = shell.view(&session).expect("view");
    let attach = commands.first().expect("attach request");
    shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: Vec::new(),
            next_cursor: None,
        },
    });

    // 换一块屏再看同一会话：投影还在，不该再发一次回放
    assert!(shell.view(&session).expect("view").is_empty());
}

#[test]
fn interrupt_keep_queue_needs_the_capability() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));

    assert!(matches!(
        shell.interrupt(&session, true),
        Err(ShellError::CapabilityUnavailable(
            caps::SESSIONS_INTERRUPT_KEEP_QUEUE
        ))
    ));

    let request = shell.interrupt(&session, false).expect("interrupt");
    match request.command {
        AdapterCommand::InterruptSession {
            session: target,
            keep_queue,
        } => {
            assert_eq!(target, session);
            assert!(!keep_queue);
        }
        other => panic!("{other:?}"),
    }
}
