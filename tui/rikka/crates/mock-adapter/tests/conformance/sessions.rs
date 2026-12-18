//! 会话生命周期、回放分页、序号隔离、打断清理与分叉

use std::collections::BTreeMap;
use std::time::Duration;

use tui_model::{
    AdapterEvent, ErrorCode, PromptDelivery, RequestCancelReason, SessionId, SessionStatus, TurnId,
    caps,
};
use tui_protocol::{
    AttachHistory, PromptParams, PromptResult, SessionAttachParams, SessionDeleteParams,
    SessionForkParams, SessionForkResult, SessionInterruptParams, SessionListParams,
    SessionListResult, method,
};

use crate::client::{Client, create};

#[test]
fn session_lifecycle_and_replay_pagination() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-1");

    client.wait_for_event(|event| matches!(event.event, AdapterEvent::SessionCreated { .. }));

    let list: SessionListResult = serde_json::from_value(
        client
            .call("list-1", method::SESSION_LIST, &SessionListParams {})
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list.sessions.len(), 1);
    assert_eq!(list.sessions[0].id, session.session);

    let prompt: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-1",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "hello".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let mut text = String::new();
    let mut last_seq = 0;
    let mut user_message = None;
    loop {
        let event =
            client.wait_for_event(|event| event.event.session_id() == Some(&session.session));
        if let Some(seq) = event.seq {
            assert!(seq.0 > last_seq, "session seq must increase");
            last_seq = seq.0;
        }
        match event.event {
            AdapterEvent::UserMessage {
                turn,
                text: message,
                delivery,
                ..
            } => {
                assert_eq!(turn, prompt.turn);
                assert_eq!(delivery, PromptDelivery::Steer);
                user_message = Some(message);
            }
            AdapterEvent::ContentDelta {
                block: tui_model::ContentBlock::Text { text: chunk },
                ..
            } => text.push_str(&chunk),
            AdapterEvent::TurnCompleted { turn, .. } => {
                assert_eq!(turn, prompt.turn);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(text, "hello");
    assert_eq!(user_message.as_deref(), Some("hello"));

    let page: AttachHistory = serde_json::from_value(
        client
            .call(
                "attach-1",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: session.session.clone(),
                    cursor: Some("0".to_owned()),
                    limit: Some(3),
                    mcp: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(page.events.len(), 3);
    assert_eq!(page.next_cursor.as_deref(), Some("3"));

    let page2: AttachHistory = serde_json::from_value(
        client
            .call(
                "attach-2",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: session.session.clone(),
                    cursor: page.next_cursor,
                    limit: Some(500),
                    mcp: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert!(page2.events.len() > 3);
    assert!(page2.next_cursor.is_none());

    let _ = client.call(
        "delete-1",
        method::SESSION_DELETE,
        &SessionDeleteParams {
            session: session.session.clone(),
        },
    );
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::SessionRemoved { .. }));
    client.shutdown();
}

#[test]
fn replay_pagination_includes_todos_subagents_and_status_fields() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-replay-l5");
    for (id, text) in [
        ("status-prompt", "status"),
        ("todo-prompt", "todo"),
        ("subagent-prompt", "subagent"),
    ] {
        client
            .call(
                id,
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: text.to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .expect("prompt accepted");
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));
    }

    let page: AttachHistory = serde_json::from_value(
        client
            .call(
                "attach-replay-l5",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: session.session.clone(),
                    cursor: Some("0".to_owned()),
                    limit: Some(500),
                    mcp: Vec::new(),
                },
            )
            .expect("attach history"),
    )
    .expect("attach history shape");

    let mut found = [false; 3];
    let mut last_seq = 0;
    for replay in &page.events {
        assert!(replay.seq.0 > last_seq, "replay seq must increase");
        last_seq = replay.seq.0;
        match &replay.event {
            AdapterEvent::StatusFields { .. } => found[0] = true,
            AdapterEvent::Todos { .. } => found[1] = true,
            AdapterEvent::Subagents { .. } => found[2] = true,
            _ => {}
        }
    }
    assert!(
        found.iter().all(|seen| *seen),
        "replay must rebuild all three new event kinds"
    );
    assert!(page.next_cursor.is_none());
    client.shutdown();
}

#[test]
fn rewind_truncates_replay_and_reports_the_boundary() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-rewind");
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::SessionCreated { .. }));

    let mut turns = Vec::new();
    for (id, text) in [("rewind-prompt-1", "one"), ("rewind-prompt-2", "two")] {
        let prompt: PromptResult = serde_json::from_value(
            client
                .call(
                    id,
                    method::PROMPT,
                    &PromptParams {
                        session: session.session.clone(),
                        text: text.to_owned(),
                        delivery: PromptDelivery::Steer,
                        attachments: Vec::new(),
                    },
                )
                .unwrap(),
        )
        .unwrap();
        turns.push(prompt.turn);
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));
    }

    let reply = client
        .call(
            "rewind-1",
            method::SESSION_REWIND,
            &tui_protocol::SessionRewindParams {
                session: session.session.clone(),
                at: turns[1].clone(),
            },
        )
        .unwrap();
    assert_eq!(reply, serde_json::Value::Null, "rewind replies null");
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionRewound { at, .. } if at == &turns[1]
        )
    });

    let page: AttachHistory = serde_json::from_value(
        client
            .call(
                "rewind-attach-1",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: session.session.clone(),
                    cursor: Some("0".to_owned()),
                    limit: Some(500),
                    mcp: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert!(
        page.events.iter().any(|event| matches!(
            &event.event,
            AdapterEvent::UserMessage { turn, .. } if turn == &turns[0]
        )),
        "the turn before the boundary stays"
    );
    assert!(
        !page.events.iter().any(|event| matches!(
            &event.event,
            AdapterEvent::TurnStarted { turn, .. } if turn == &turns[1]
        )),
        "the boundary turn is gone from replay"
    );

    // 再往前退到第一轮：连它一起删掉，只留会话级事件
    let _ = client.call(
        "rewind-2",
        method::SESSION_REWIND,
        &tui_protocol::SessionRewindParams {
            session: session.session.clone(),
            at: turns[0].clone(),
        },
    );
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionRewound { at, .. } if at == &turns[0]
        )
    });
    let page: AttachHistory = serde_json::from_value(
        client
            .call(
                "rewind-attach-2",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: session.session.clone(),
                    cursor: Some("0".to_owned()),
                    limit: Some(500),
                    mcp: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert!(!page.events.iter().any(|event| matches!(
        event.event,
        AdapterEvent::TurnStarted { .. } | AdapterEvent::UserMessage { .. }
    )));

    client.shutdown();
}

#[test]
fn session_sequences_are_isolated() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let first = create(&mut client, "create-a");
    let second = create(&mut client, "create-b");

    for (id, session) in [("prompt-a", &first), ("prompt-b", &second)] {
        let _: PromptResult = serde_json::from_value(
            client
                .call(
                    id,
                    method::PROMPT,
                    &PromptParams {
                        session: session.session.clone(),
                        text: "hello".to_owned(),
                        delivery: PromptDelivery::Steer,
                        attachments: Vec::new(),
                    },
                )
                .unwrap(),
        )
        .unwrap();
    }
    client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::TurnCompleted { ref session, .. } if session == &first.session
        )
    });
    client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::TurnCompleted { ref session, .. } if session == &second.session
        )
    });

    let events = client.collect_events(Duration::from_millis(50));
    let mut per_session: BTreeMap<SessionId, Vec<u64>> = BTreeMap::new();
    for event in events {
        if let (Some(seq), Some(session)) = (event.seq, event.event.session_id()) {
            per_session.entry(session.clone()).or_default().push(seq.0);
        }
    }
    assert_eq!(per_session.len(), 2);
    for seqs in per_session.values() {
        assert_eq!(seqs.first(), Some(&1), "each session starts at seq 1");
        assert!(seqs.windows(2).all(|window| window[1] > window[0]));
    }
    client.shutdown();
}

#[test]
fn session_interrupt_keeps_session_and_cleans_pending_request() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-interrupt-pending");
    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-pending",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "approve pending".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::Request { .. }));

    let _ = client.call(
        "interrupt-pending",
        method::SESSION_INTERRUPT,
        &SessionInterruptParams {
            session: session.session.clone(),
            keep_queue: false,
        },
    );
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::RequestCancelled { reason, .. }
                if *reason == RequestCancelReason::Superseded
        )
    });
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionUpdated { meta } if meta.status == SessionStatus::Idle
        )
    });
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::TurnFailed { error, .. } if error.code == ErrorCode::Cancelled
        )
    });

    let list: SessionListResult = serde_json::from_value(
        client
            .call(
                "list-after-interrupt",
                method::SESSION_LIST,
                &SessionListParams {},
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list.sessions.len(), 1);
    assert_eq!(list.sessions[0].status, SessionStatus::Idle);

    let _ = client.call(
        "delete-after-interrupt",
        method::SESSION_DELETE,
        &SessionDeleteParams {
            session: session.session.clone(),
        },
    );
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::SessionRemoved { .. }));
    client.shutdown();
}

#[test]
fn core_profile_interrupt_keeps_the_session() {
    let mut client = Client::spawn("core", &[]);
    client.initialize();
    let session = create(&mut client, "create-core-interrupt");
    let _ = client.call(
        "interrupt-core",
        method::SESSION_INTERRUPT,
        &SessionInterruptParams {
            session: session.session.clone(),
            keep_queue: false,
        },
    );

    let list: SessionListResult = serde_json::from_value(
        client
            .call(
                "list-core-interrupt",
                method::SESSION_LIST,
                &SessionListParams {},
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list.sessions.len(), 1);
    assert_eq!(list.sessions[0].status, SessionStatus::Idle);
    client.shutdown();
}

#[test]
fn fork_copies_the_history_through_the_turn() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    assert!(init.capabilities.contains(caps::SESSIONS_FORK));
    let session = create(&mut client, "fork-create");

    let mut turns = Vec::new();
    for (id, text) in [("fork-1", "first"), ("fork-2", "second")] {
        let result = client
            .call(
                id,
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: text.to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .expect("prompt accepted");
        let result: PromptResult = serde_json::from_value(result).expect("prompt result");
        turns.push(result.turn);
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));
    }

    let result = client
        .call(
            "fork",
            method::SESSION_FORK,
            &SessionForkParams {
                session: session.session.clone(),
                at: turns[0].clone(),
            },
        )
        .expect("fork accepted");
    let fork: SessionForkResult = serde_json::from_value(result).expect("fork result");
    assert_ne!(fork.session.id, session.session);
    assert_eq!(fork.session.cwd, None);

    let page: AttachHistory = serde_json::from_value(
        client
            .call(
                "fork-attach",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: fork.session.id.clone(),
                    cursor: None,
                    limit: Some(500),
                    mcp: Vec::new(),
                },
            )
            .expect("attach fork"),
    )
    .expect("attach shape");

    let mut users = Vec::new();
    let mut last_seq = 0;
    for replay in &page.events {
        assert!(replay.seq.0 > last_seq, "fork history must be resequenced");
        last_seq = replay.seq.0;
        assert_eq!(
            replay.event.session_id(),
            Some(&fork.session.id),
            "历史必须改挂到新会话"
        );
        if let AdapterEvent::UserMessage { text, .. } = &replay.event {
            users.push(text.clone());
        }
    }
    assert_eq!(
        users,
        vec!["first".to_owned()],
        "分叉到第一轮为止：第二轮不该进分叉，第一轮自己的内容要留下"
    );
    assert!(
        page.events.iter().any(|replay| matches!(
            &replay.event,
            AdapterEvent::TurnCompleted { turn, .. } if turn == &turns[0]
        )),
        "第一轮的收尾事件也在分叉里"
    );

    // 分叉到最后一轮：没有下一轮可当初界，等于复制整段历史
    let tail = client
        .call(
            "fork-tail",
            method::SESSION_FORK,
            &SessionForkParams {
                session: session.session.clone(),
                at: turns[1].clone(),
            },
        )
        .expect("fork at the last turn");
    let tail: SessionForkResult = serde_json::from_value(tail).expect("fork result");
    let page: AttachHistory = serde_json::from_value(
        client
            .call(
                "fork-tail-attach",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: tail.session.id.clone(),
                    cursor: None,
                    limit: Some(500),
                    mcp: Vec::new(),
                },
            )
            .expect("attach tail fork"),
    )
    .expect("attach shape");
    let users: Vec<String> = page
        .events
        .iter()
        .filter_map(|replay| match &replay.event {
            AdapterEvent::UserMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(users, vec!["first".to_owned(), "second".to_owned()]);

    let missing = client.call(
        "fork-missing",
        method::SESSION_FORK,
        &SessionForkParams {
            session: session.session,
            at: TurnId::new("nope"),
        },
    );
    assert!(missing.is_err(), "未知回合必须拒绝");
    client.shutdown();
}

/// 声明了 `context.inject` 的档位在创建会话时给出系统提示词；core 档没有
#[test]
fn the_system_prompt_arrives_with_the_session() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let _ = create(&mut client, "create-system");
    let event =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::SystemPrompt { .. }));
    match &event.event {
        AdapterEvent::SystemPrompt { text, .. } => {
            assert!(
                text.contains("mock coding agent"),
                "系统提示词要像样: {text}"
            );
            assert!(text.contains('\n'), "多行才好验收折叠首行与展开");
        }
        _ => unreachable!(),
    }
    client.shutdown();

    let mut core = Client::spawn("core", &[]);
    core.initialize();
    let _ = create(&mut core, "create-core-system");
    let events = core.collect_events(Duration::from_millis(100));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.event, AdapterEvent::SystemPrompt { .. })),
        "core 档没有 context.inject"
    );
    core.shutdown();
}
