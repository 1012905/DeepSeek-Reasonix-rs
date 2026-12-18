//! 上下文注入：能力门禁、系统提示词覆盖与截断

use tui_model::{AdapterEvent, ContentBlock, EventNotification, SessionId, TurnId, caps};
use tui_shell::{Shell, ShellError, TranscriptItem};

use crate::support::{adapter, caps, meta, session_event};

fn injected() -> tui_model::CapabilitySet {
    caps().with(caps::CONTEXT_INJECT)
}

fn seeded(capabilities: tui_model::CapabilitySet) -> (Shell, SessionId) {
    let mut shell = Shell::new(adapter(), capabilities);
    let session = SessionId::new("s-1");
    let _ = shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.attach(&session).expect("attach");
    (shell, session)
}

#[test]
fn a_context_block_lands_in_the_turn_it_was_sent_in() {
    let (mut shell, session) = seeded(injected());
    let turn = TurnId::new("t-1");
    let _ = shell.apply_event(session_event(
        2,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    ));
    let change = shell.apply_event(
        session_event(
            3,
            AdapterEvent::ContentDelta {
                session,
                turn,
                seq: tui_model::Seq(3),
                block: ContentBlock::Context {
                    source: "system_reminder".to_owned(),
                    text: "<system-reminder>先读投影</system-reminder>".to_owned(),
                },
            },
        )
        .with_at_ms(Some(1_500)),
    );
    assert!(change.last_error.is_none(), "声明了能力就该照常收下");

    let entry = shell
        .state
        .sessions
        .get(&SessionId::new("s-1"))
        .expect("known");
    let projection = entry.projection.as_ref().expect("full retention");
    let item = &projection.turns[0].items[0];
    match item {
        TranscriptItem::Context { source, text } => {
            assert_eq!(source, "system_reminder");
            assert!(text.contains("先读投影"));
        }
        other => panic!("期望上下文条目，得到 {other:?}"),
    }
    assert_eq!(projection.turns[0].stamp(0).at_ms, Some(1_500));
    assert!(projection.system.is_none(), "会话级注入不走条目");
}

#[test]
fn context_without_the_capability_is_dropped_with_a_diagnostic() {
    let (mut shell, session) = seeded(caps());
    let turn = TurnId::new("t-1");
    let _ = shell.apply_event(session_event(
        2,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    ));
    let change = shell.apply_event(session_event(
        3,
        AdapterEvent::ContentDelta {
            session,
            turn: turn.clone(),
            seq: tui_model::Seq(3),
            block: ContentBlock::Context {
                source: String::new(),
                text: "没有声明的注入".to_owned(),
            },
        },
    ));
    assert!(
        matches!(
            change.last_error,
            Some(ShellError::Adapter(ref error)) if error.code == tui_model::ErrorCode::Protocol
        ),
        "未声明就发要报协议错误"
    );

    let entry = shell
        .state
        .sessions
        .get(&SessionId::new("s-1"))
        .expect("known");
    let projection = entry.projection.as_ref().expect("full retention");
    assert!(projection.turns[0].items.is_empty(), "事件要丢掉");
    assert_eq!(entry.gaps, 0, "序号已经记下，后面的帧不算缺口");

    // 下一帧正常到达：不该因为上一帧被丢弃而触发补洞
    let change = shell.apply_event(session_event(
        4,
        AdapterEvent::ContentDelta {
            session: SessionId::new("s-1"),
            turn,
            seq: tui_model::Seq(4),
            block: ContentBlock::Text {
                text: "照常".to_owned(),
            },
        },
    ));
    assert!(change.last_error.is_none());
    assert!(change.commands.is_empty(), "不该发起 attach 补洞");

    // 系统提示词走同一道门禁，落不进投影
    let change = shell.apply_event(session_event(
        5,
        AdapterEvent::SystemPrompt {
            session: SessionId::new("s-1"),
            text: "未声明的系统提示词".to_owned(),
        },
    ));
    assert!(matches!(change.last_error, Some(ShellError::Adapter(_))));
    let entry = shell
        .state
        .sessions
        .get(&SessionId::new("s-1"))
        .expect("known");
    assert!(
        entry
            .projection
            .as_ref()
            .is_some_and(|projection| projection.system.is_none()),
        "系统提示词要丢掉"
    );
}

#[test]
fn the_system_prompt_overwrites_and_is_capped() {
    let (mut shell, session) = seeded(injected());
    let _ = shell.apply_event(
        session_event(
            2,
            AdapterEvent::SystemPrompt {
                session: session.clone(),
                text: "first prompt\nsecond line".to_owned(),
            },
        )
        .with_at_ms(Some(1_000)),
    );
    let _ = shell.apply_event(session_event(
        3,
        AdapterEvent::SystemPrompt {
            session: session.clone(),
            text: "second prompt".to_owned(),
        },
    ));

    let entry = shell.state.sessions.get(&session).expect("known");
    let projection = entry.projection.as_ref().expect("full retention");
    let record = projection.system.as_ref().expect("system prompt");
    assert_eq!(record.text, "second prompt", "后到的覆盖先到的");
    assert!(!record.truncated);

    // 超 64 KiB：只留截断版，且落在字符边界上
    let huge = "汉".repeat(30_000);
    let _ = shell.apply_event(session_event(
        4,
        AdapterEvent::SystemPrompt {
            session: session.clone(),
            text: huge,
        },
    ));
    let entry = shell.state.sessions.get(&session).expect("known");
    let record = entry
        .projection
        .as_ref()
        .and_then(|projection| projection.system.as_ref())
        .expect("system prompt");
    assert!(record.truncated);
    assert!(record.text.len() <= 64 * 1024);
    assert!(record.text.len() >= 64 * 1024 - 3, "只截掉不足一个字符");
    assert!(record.text.chars().all(|ch| ch == '汉'));
}

#[test]
fn an_empty_system_prompt_clears_the_block() {
    let (mut shell, session) = seeded(injected());
    let _ = shell.apply_event(session_event(
        2,
        AdapterEvent::SystemPrompt {
            session: session.clone(),
            text: "steady".to_owned(),
        },
    ));
    let revision = shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.projection.as_ref())
        .map(|projection| projection.revision)
        .expect("projection");

    let _ = shell.apply_event(session_event(
        3,
        AdapterEvent::SystemPrompt {
            session: session.clone(),
            text: String::new(),
        },
    ));
    let entry = shell.state.sessions.get(&session).expect("known");
    let projection = entry.projection.as_ref().expect("full retention");
    assert!(projection.system.is_none(), "空文本要把旧块收掉");
    assert!(projection.revision > revision, "清空是一次可见的变化");

    // 已经空了再发空文本不算变化
    let _ = shell.apply_event(session_event(
        4,
        AdapterEvent::SystemPrompt {
            session: session.clone(),
            text: String::new(),
        },
    ));
    let entry = shell.state.sessions.get(&session).expect("known");
    let projection = entry.projection.as_ref().expect("full retention");
    assert!(projection.system.is_none());
    assert_eq!(projection.revision, revision + 1);
}

#[test]
fn the_same_system_prompt_does_not_bump_the_revision() {
    let (mut shell, session) = seeded(injected());
    let prompt = AdapterEvent::SystemPrompt {
        session: session.clone(),
        text: "steady".to_owned(),
    };
    let _ = shell.apply_event(session_event(2, prompt.clone()));
    let revision = shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.projection.as_ref())
        .map(|projection| projection.revision)
        .expect("projection");
    let _ = shell.apply_event(EventNotification::session(tui_model::Seq(3), prompt));
    let after = shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.projection.as_ref())
        .map(|projection| projection.revision)
        .expect("projection");
    assert_eq!(revision, after, "重发同一段不该让视图重建");
}
