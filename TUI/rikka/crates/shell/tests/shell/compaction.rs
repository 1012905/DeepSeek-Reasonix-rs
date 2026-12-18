use tui_model::{AdapterCommand, AdapterEvent, PromptDelivery, SessionId, caps};
use tui_shell::{Shell, ShellError};

use crate::support::{adapter, caps, meta, session_event};

#[test]
fn compact_is_gated_by_its_capability_and_keeps_the_name_reserved() {
    let session = SessionId::new("s-1");
    let mut gated = Shell::new(adapter(), caps().with(caps::COMMANDS_INVOKE));
    gated.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(matches!(
        gated.compact(&session, PromptDelivery::Steer),
        Err(ShellError::CapabilityUnavailable(capability)) if capability == caps::SESSIONS_COMPACT
    ));
    // 名字恒由前端占用，适配器命令不能借用；未声明能力不等于放开这个名字
    assert!(matches!(
        gated.invoke(&session, "/compact".to_owned(), Vec::new()),
        Err(ShellError::ReservedCommand(_))
    ));

    let mut shell = Shell::new(adapter(), caps().with(caps::SESSIONS_COMPACT));
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let request = shell
        .compact(&session, PromptDelivery::FollowUp)
        .expect("compact request");
    assert!(matches!(
        request.command,
        AdapterCommand::CompactSession { session: ref target, delivery: PromptDelivery::FollowUp }
            if target == &session
    ));
}

#[test]
fn compaction_frames_merge_into_one_transcript_item() {
    let mut shell = Shell::new(adapter(), caps().with(caps::SESSIONS_COMPACT));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.attach(&session).expect("attach");

    let frame = |status, summary: Option<&str>, after| AdapterEvent::Compaction {
        session: session.clone(),
        compaction: tui_model::CompactionState {
            id: "k-1".to_owned(),
            reason: tui_model::CompactionReason::Manual,
            status,
            summary: summary.map(str::to_owned),
            tokens_before: Some(48_000),
            tokens_after: after,
            error: None,
        },
    };
    shell.apply_event(session_event(
        2,
        frame(tui_model::CompactionStatus::Running, None, None),
    ));
    let revision = shell
        .state
        .sessions
        .get(&session)
        .unwrap()
        .projection
        .as_ref()
        .unwrap()
        .revision;
    shell.apply_event(session_event(
        3,
        frame(
            tui_model::CompactionStatus::Completed,
            Some("折叠后的摘要"),
            Some(6_400),
        ),
    ));

    let projection = shell
        .state
        .sessions
        .get(&session)
        .unwrap()
        .projection
        .as_ref()
        .unwrap();
    let items: Vec<&tui_shell::TranscriptItem> = projection
        .turns
        .iter()
        .flat_map(|turn| turn.items.iter())
        .collect();
    assert_eq!(items.len(), 1, "同一 id 的压缩帧只有一条条目: {items:#?}");
    assert!(matches!(
        items[0],
        tui_shell::TranscriptItem::Compaction { compaction }
            if compaction.summary.as_deref() == Some("折叠后的摘要")
                && compaction.tokens_after == Some(6_400)
    ));
    assert!(projection.revision > revision, "状态变化要推进内容版本");
    assert_eq!(
        projection.bytes,
        items
            .iter()
            .map(|item| match item {
                tui_shell::TranscriptItem::Compaction { compaction } => {
                    64 + compaction.id.len() + compaction.summary.as_deref().map_or(0, str::len)
                }
                _ => 0,
            })
            .sum::<usize>()
    );
}

/// 空闲时的压缩自成一段，排在刚收尾那个回合的用量行之后
#[test]
fn idle_compaction_lands_after_the_finished_turn() {
    let mut shell = Shell::new(adapter(), caps().with(caps::SESSIONS_COMPACT));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.attach(&session).expect("attach");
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
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "你好".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    ));
    shell.apply_event(session_event(
        4,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn,
            usage: Some(tui_model::Usage {
                input_tokens: 10,
                output_tokens: 20,
                cost_usd: None,
                ..Default::default()
            }),
        },
    ));
    shell.apply_event(session_event(
        5,
        AdapterEvent::Compaction {
            session: session.clone(),
            compaction: tui_model::CompactionState {
                id: "k-1".to_owned(),
                reason: tui_model::CompactionReason::Manual,
                status: tui_model::CompactionStatus::Completed,
                summary: None,
                tokens_before: Some(48_000),
                tokens_after: Some(6_400),
                error: None,
            },
        },
    ));

    let projection = shell
        .state
        .sessions
        .get(&session)
        .unwrap()
        .projection
        .as_ref()
        .unwrap();
    assert_eq!(projection.turns.len(), 2, "压缩不塞进已收尾的回合");
    assert_eq!(
        projection.turns[0]
            .usage
            .as_ref()
            .map(|usage| usage.output_tokens),
        Some(20)
    );
    assert!(
        projection.turns[0]
            .items
            .iter()
            .all(|item| !matches!(item, tui_shell::TranscriptItem::Compaction { .. })),
        "用量行之后才是压缩条目"
    );
    assert!(matches!(
        projection.turns[1].items.as_slice(),
        [tui_shell::TranscriptItem::Compaction { .. }]
    ));
}
