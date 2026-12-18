//! RCIP：正文里的包裹变成宿主调用条目，回合收尾后交付并回灌

use tui_model::{
    AdapterCommand, AdapterError, AdapterEvent, AdapterReply, AdapterReplyEnvelope, CapabilitySet,
    ContentBlock, ErrorCode, PromptDelivery, ReplayEvent, Seq, SessionId, SessionStatus, TurnId,
};
use tui_rcip::{
    CallResult, Registry, Status, brief_with, orch_event_message, result_message,
    result_with_events_message, time_context,
};
use tui_shell::{
    HostCallResult, HostOutcome, SOURCE_ORCH_EVENT, SOURCE_RCIP_BRIEF, SOURCE_RCIP_RESULT,
    SOURCE_TIME_CONTEXT, Shell, ShellChange, ShellError, TranscriptItem,
};

use crate::support::{adapter, caps, meta, replay_caps, session_event};

fn started() -> (Shell, SessionId, TurnId) {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.apply_event(session_event(
        2,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    ));
    (shell, session, turn)
}

fn text(shell: &mut Shell, session: &SessionId, turn: &TurnId, seq: u64, chunk: &str) {
    shell.apply_event(session_event(
        seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(seq),
            block: ContentBlock::Text {
                text: chunk.to_owned(),
            },
        },
    ));
}

fn finish(shell: &mut Shell, session: &SessionId, turn: &TurnId, seq: u64) -> ShellChange {
    shell.apply_event(session_event(
        seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn: turn.clone(),
            usage: None,
            ended_at_ms: None,
        },
    ))
}

fn fail(shell: &mut Shell, session: &SessionId, turn: &TurnId, seq: u64) -> ShellChange {
    shell.apply_event(session_event(
        seq,
        AdapterEvent::TurnFailed {
            session: session.clone(),
            turn: turn.clone(),
            error: AdapterError {
                code: ErrorCode::Internal,
                message: "boom".to_owned(),
                retryable: false,
                session: None,
                turn: None,
            },
            ended_at_ms: None,
        },
    ))
}

fn call_result(text: &str) -> HostCallResult {
    HostCallResult {
        id: "t-1:0".to_owned(),
        result: CallResult {
            tool: "echo".to_owned(),
            status: Status::Ok,
            text: text.to_owned(),
        },
    }
}

/// 一段完整的回放：回合开始、宿主调用、回合完成
fn replayed_host_call(session: &SessionId, turn: &TurnId) -> Vec<ReplayEvent> {
    replayed_host_call_ending(session, turn, true)
}

/// 回放的收尾可换成失败：失败回合里的调用不会再执行
fn replayed_host_call_ending(
    session: &SessionId,
    turn: &TurnId,
    completed: bool,
) -> Vec<ReplayEvent> {
    vec![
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
            event: AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: Seq(3),
                block: ContentBlock::Text {
                    text:
                        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n"
                            .to_owned(),
                },
            },
        },
        ReplayEvent {
            at_ms: None,
            seq: Seq(4),
            event: if completed {
                AdapterEvent::TurnCompleted {
                    session: session.clone(),
                    turn: turn.clone(),
                    usage: None,
                    ended_at_ms: None,
                }
            } else {
                AdapterEvent::TurnFailed {
                    session: session.clone(),
                    turn: turn.clone(),
                    error: AdapterError {
                        code: ErrorCode::Internal,
                        message: "boom".to_owned(),
                        retryable: false,
                        session: None,
                        turn: None,
                    },
                    ended_at_ms: None,
                }
            },
        },
    ]
}

fn revision(shell: &Shell, session: &SessionId) -> u64 {
    shell
        .state
        .sessions
        .get(session)
        .and_then(|entry| entry.projection.as_ref())
        .map_or(0, |projection| projection.revision)
}

fn items(shell: &Shell, session: &SessionId) -> Vec<TranscriptItem> {
    shell
        .state
        .sessions
        .get(session)
        .and_then(|entry| entry.projection.as_ref())
        .map(|projection| projection.turns[0].items.clone())
        .unwrap_or_default()
}

fn body_text(items: &[TranscriptItem]) -> String {
    items
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn notices(items: &[TranscriptItem]) -> Vec<&str> {
    items
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::Notice { code, .. } => Some(code.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_package_becomes_a_host_call_between_text_items() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "前\n<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n后\n",
    );

    let items = items(&shell, &session);
    assert_eq!(items.len(), 3, "{items:?}");
    assert!(
        matches!(&items[0], TranscriptItem::Text { text } if text == "前\n"),
        "{items:?}"
    );
    assert!(
        matches!(
            &items[1],
            TranscriptItem::HostCall { id, tool, body, .. }
                if id == "t-1:0" && tool == "echo" && body == "hi"
        ),
        "{items:?}"
    );
    assert!(
        matches!(&items[2], TranscriptItem::Text { text } if text == "后\n"),
        "{items:?}"
    );
}

#[test]
fn an_inline_package_becomes_a_host_call_without_eating_the_text() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "前<｜rcip_start｜><｜echo_start｜>hi<｜echo_end｜><｜rcip_end｜>后\n",
    );

    let items = items(&shell, &session);
    assert_eq!(items.len(), 3, "{items:?}");
    assert!(
        matches!(&items[0], TranscriptItem::Text { text } if text == "前"),
        "{items:?}"
    );
    assert!(
        matches!(
            &items[1],
            TranscriptItem::HostCall { id, tool, body, .. }
                if id == "t-1:0" && tool == "echo" && body == "hi"
        ),
        "{items:?}"
    );
    assert!(
        matches!(&items[2], TranscriptItem::Text { text } if text == "后\n"),
        "{items:?}"
    );
}

#[test]
fn splitting_the_text_across_events_gives_the_same_items() {
    let source = "前\n<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n后\n";

    let (mut whole, whole_session, whole_turn) = started();
    text(&mut whole, &whole_session, &whole_turn, 3, source);

    let (mut split, split_session, split_turn) = started();
    for (index, chunk) in source.chars().collect::<Vec<_>>().chunks(3).enumerate() {
        let chunk: String = chunk.iter().collect();
        text(
            &mut split,
            &split_session,
            &split_turn,
            3 + index as u64,
            &chunk,
        );
    }

    assert_eq!(items(&whole, &whole_session), items(&split, &split_session));
}

#[test]
fn an_unclosed_package_becomes_a_notice_at_turn_end() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "正文\n<｜rcip_start｜>\n<｜echo_start｜>\n半截",
    );
    finish(&mut shell, &session, &turn, 4);

    let items = items(&shell, &session);
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, TranscriptItem::HostCall { .. })),
        "{items:?}"
    );
    assert!(
        matches!(items.last(), Some(TranscriptItem::Notice { code, .. }) if code == "rcip.unclosed"),
        "{items:?}"
    );
    assert_eq!(body_text(&items), "正文\n");
}

#[test]
fn a_fenced_package_stays_text() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "```\n<｜rcip_start｜>\n<｜echo_start｜>\n```\n",
    );

    let items = items(&shell, &session);
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, TranscriptItem::HostCall { .. })),
        "{items:?}"
    );
    assert!(body_text(&items).contains("<｜rcip_start｜>"));
}

#[test]
fn the_same_events_rebuild_the_same_items() {
    let source = "前\n<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n后\n";

    let (mut first, first_session, first_turn) = started();
    text(&mut first, &first_session, &first_turn, 3, source);
    finish(&mut first, &first_session, &first_turn, 4);

    let (mut second, second_session, second_turn) = started();
    text(&mut second, &second_session, &second_turn, 3, source);
    finish(&mut second, &second_session, &second_turn, 4);

    assert_eq!(
        items(&first, &first_session),
        items(&second, &second_session)
    );
}

#[test]
fn a_large_body_is_accepted() {
    let (mut shell, session, turn) = started();
    let big = "x".repeat(256 * 1024);
    let source = format!(
        "正文\n<｜rcip_start｜>\n<｜echo_start｜>\n{big}\n<｜echo_end｜>\n<｜rcip_end｜>\n后\n"
    );
    text(&mut shell, &session, &turn, 3, &source);

    let items = items(&shell, &session);
    assert!(
        matches!(&items[1], TranscriptItem::HostCall { body, .. } if body.len() == big.len()),
        "{items:?}"
    );
    assert_eq!(body_text(&items), "正文\n后\n");
}

#[test]
fn one_envelope_carries_many_calls() {
    let (mut shell, session, turn) = started();
    let mut source = String::from("<｜rcip_start｜>\n");
    for index in 0..16 {
        source.push_str(&format!("<｜echo_start｜>\n{index}\n<｜echo_end｜>\n"));
    }
    source.push_str("<｜rcip_end｜>\n");
    text(&mut shell, &session, &turn, 3, &source);

    let items = items(&shell, &session);
    let ids: Vec<&str> = items
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::HostCall { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 16, "{items:?}");
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "条目 id 不能重号: {ids:?}");
    assert!(notices(&items).is_empty(), "{items:?}");
}

#[test]
fn a_body_without_a_tool_header_becomes_a_notice() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "<｜rcip_start｜>\nhello\n<｜rcip_end｜>\n",
    );

    let items = items(&shell, &session);
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, TranscriptItem::HostCall { .. })),
        "{items:?}"
    );
    assert_eq!(notices(&items), vec!["rcip.malformed"]);
    assert_eq!(body_text(&items), "");
}

#[test]
fn a_failed_turn_still_settles_an_unclosed_package() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "正文\n<｜rcip_start｜>\n<｜echo_start｜>\n半截",
    );
    shell.apply_event(session_event(
        4,
        AdapterEvent::TurnFailed {
            session: session.clone(),
            turn: turn.clone(),
            error: AdapterError {
                code: ErrorCode::Internal,
                message: "boom".to_owned(),
                retryable: false,
                session: None,
                turn: None,
            },
            ended_at_ms: None,
        },
    ));

    let items = items(&shell, &session);
    assert_eq!(notices(&items), vec!["rcip.unclosed"]);
    assert_eq!(body_text(&items), "正文\n");
}

#[test]
fn a_completed_turn_hands_its_calls_to_the_host() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n",
    );
    let change = finish(&mut shell, &session, &turn, 4);

    assert_eq!(change.host_calls.len(), 1, "{:?}", change.host_calls);
    let call = &change.host_calls[0];
    assert_eq!(call.session, session);
    assert_eq!(call.id, "t-1:0");
    assert_eq!(call.tool, "echo");
    assert_eq!(call.body, "hi");
}

#[test]
fn a_turn_is_never_handed_out_twice() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n",
    );
    assert_eq!(finish(&mut shell, &session, &turn, 4).host_calls.len(), 1);
    assert!(
        finish(&mut shell, &session, &turn, 5).host_calls.is_empty(),
        "重复的收尾帧不能再执行一次"
    );
}

#[test]
fn a_failed_turn_marks_its_calls_undelivered() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n",
    );
    let change = fail(&mut shell, &session, &turn, 4);

    assert!(change.host_calls.is_empty(), "失败回合不交付");
    let items = items(&shell, &session);
    assert!(
        matches!(
            items.first(),
            Some(TranscriptItem::HostCall {
                outcome: Some(HostOutcome::Undelivered),
                ..
            })
        ),
        "{items:?}"
    );
}

#[test]
fn a_user_message_cancels_pending_host_calls() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n",
    );
    assert_eq!(finish(&mut shell, &session, &turn, 4).host_calls.len(), 1);

    // 结果还没回来：用户开口，等待作废，卡片不留「执行中」
    assert!(shell.cancel_pending_host_calls(&session));
    let items = items(&shell, &session);
    assert!(
        matches!(
            items.first(),
            Some(TranscriptItem::HostCall {
                outcome: Some(HostOutcome::Undelivered),
                ..
            })
        ),
        "{items:?}"
    );
    // 已经标过：再取消没有变化
    assert!(!shell.cancel_pending_host_calls(&session));
}

#[test]
fn settling_fills_the_card_and_bumps_the_revision() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n",
    );
    finish(&mut shell, &session, &turn, 4);
    let before = revision(&shell, &session);

    assert!(shell.settle_host_calls(&session, &[call_result("hi\n第二行")], Some(7)));

    let items = items(&shell, &session);
    assert!(
        matches!(
            items.first(),
            Some(TranscriptItem::HostCall {
                outcome: Some(HostOutcome::Ok { summary, .. }),
                ..
            }) if summary == "hi"
        ),
        "{items:?}"
    );
    assert!(
        revision(&shell, &session) > before,
        "回填要靠版本号重建这一行"
    );
    // 同样的结果再回填一次不算变化
    assert!(!shell.settle_host_calls(&session, &[call_result("hi\n第二行")], Some(8)));
}

#[test]
fn every_result_goes_back_as_one_follow_up_prompt() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n",
    );
    finish(&mut shell, &session, &turn, 4);

    let request = shell
        .submit_host_results(&session, &[call_result("hi")], None)
        .expect("submit");
    match request.command {
        AdapterCommand::Prompt {
            session: target,
            text,
            delivery,
            ..
        } => {
            assert_eq!(target, session);
            assert_eq!(delivery, PromptDelivery::FollowUp);
            assert!(text.starts_with("<｜rcip_result_start｜>"), "{text}");
            assert!(
                text.contains(
                    "<｜echo_start｜>\n{\"id\":\"t-1:0\",\"status\":\"ok\",\"text\":\"hi\"}\n<｜echo_end｜>"
                ),
                "{text}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn automatic_feedback_stops_after_ten_rounds() {
    let (mut shell, session, _) = started();
    let report = call_result("hi");
    for round in 0..10 {
        assert!(
            shell
                .submit_host_results(&session, std::slice::from_ref(&report), None)
                .is_ok(),
            "第 {round} 轮应当放行"
        );
    }
    assert!(matches!(
        shell.submit_host_results(&session, std::slice::from_ref(&report), None),
        Err(ShellError::RcipRoundLimit)
    ));
    // 用户自己开口即清零
    shell
        .prompt(
            &session,
            "继续".to_owned(),
            PromptDelivery::Steer,
            Vec::new(),
        )
        .expect("prompt");
    assert!(shell.submit_host_results(&session, &[report], None).is_ok());
}

#[test]
fn a_turn_finished_while_attaching_is_still_handed_out() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let mut requests = shell.attach(&session).expect("attach");
    let attach = requests.remove(0);

    // 附着窗口里到达的都是实时事件：缓冲起来，等历史回完再摊平
    text(
        &mut shell,
        &session,
        &turn,
        2,
        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n",
    );
    finish(&mut shell, &session, &turn, 3);

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: Vec::new(),
            next_cursor: None,
        },
    });
    assert_eq!(
        change.host_calls.len(),
        1,
        "缓冲期间收尾的回合也要交付: {:?}",
        change.host_calls
    );
}

#[test]
fn a_turn_finished_while_attaching_is_delivered_even_when_history_covered_it() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let mut requests = shell.attach(&session).expect("attach");
    let attach = requests.remove(0);

    let text_event = AdapterEvent::ContentDelta {
        session: session.clone(),
        turn: turn.clone(),
        seq: Seq(2),
        block: ContentBlock::Text {
            text: "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n"
                .to_owned(),
        },
    };
    let done_event = AdapterEvent::TurnCompleted {
        session: session.clone(),
        turn: turn.clone(),
        usage: None,
        ended_at_ms: None,
    };
    shell.apply_event(session_event(2, text_event.clone()));
    shell.apply_event(session_event(3, done_event.clone()));

    // 历史页把这两个事件也带回来了：缓冲的副本会被 seq 去重，
    // 但回放不交付，调用不能跟着丢掉
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: vec![
                ReplayEvent {
                    at_ms: None,
                    seq: Seq(2),
                    event: text_event,
                },
                ReplayEvent {
                    at_ms: None,
                    seq: Seq(3),
                    event: done_event,
                },
            ],
            next_cursor: None,
        },
    });
    assert_eq!(
        change.host_calls.len(),
        1,
        "历史覆盖了收尾也要交付: {:?}",
        change.host_calls
    );
}

#[test]
fn replay_rebuilds_calls_without_handing_them_out() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let mut requests = shell.attach(&session).expect("attach");
    let attach = requests.remove(0);

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: replayed_host_call(&session, &turn),
            next_cursor: None,
        },
    });

    assert!(change.host_calls.is_empty(), "回放只重建条目，不执行");
    let items = items(&shell, &session);
    assert!(
        matches!(
            items.first(),
            Some(TranscriptItem::HostCall {
                outcome: Some(HostOutcome::Replayed),
                ..
            })
        ),
        "回放先重建条目、没有信封可补，结局停在回放: {items:?}"
    );
}

#[test]
fn a_replayed_failed_turn_marks_its_calls_undelivered() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let mut requests = shell.attach(&session).expect("attach");
    let attach = requests.remove(0);

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: replayed_host_call_ending(&session, &turn, false),
            next_cursor: None,
        },
    });

    assert!(change.host_calls.is_empty(), "回放不执行");
    let items = items(&shell, &session);
    assert!(
        matches!(
            items.first(),
            Some(TranscriptItem::HostCall {
                outcome: Some(HostOutcome::Undelivered),
                ..
            })
        ),
        "失败回合里的回放调用不会再执行，标未送达: {items:?}"
    );
}

#[test]
fn a_live_terminator_after_history_still_hands_out_its_calls() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let mut requests = shell.attach(&session).expect("attach");
    let attach = requests.remove(0);

    shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: replayed_host_call(&session, &turn),
            next_cursor: None,
        },
    });

    // 历史页已经把这个 seq 推过了 `last_seq`，实时收尾会被去重丢掉；
    // 调用不能跟着永久停在「未送达」
    let change = finish(&mut shell, &session, &turn, 4);
    assert_eq!(
        change.host_calls.len(),
        1,
        "历史之后到达的实时收尾也要交付: {:?}",
        change.host_calls
    );
    let items = items(&shell, &session);
    assert!(
        matches!(
            items.first(),
            Some(TranscriptItem::HostCall { outcome: None, .. })
        ),
        "交出后要恢复成待执行: {items:?}"
    );
}

#[test]
fn a_live_terminator_covered_by_history_while_attaching_still_hands_out_calls() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let mut requests = shell.attach(&session).expect("attach");
    let attach = requests.remove(0);

    let mut page = shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: replayed_host_call(&session, &turn),
            next_cursor: Some("more".to_owned()),
        },
    });
    let next = page.commands.pop().expect("next history page");

    // 历史页先把 last 推到 4；附着中的实时收尾随后到达，必须留住
    let live = finish(&mut shell, &session, &turn, 4);
    assert!(live.host_calls.is_empty(), "还在附着，收尾先缓冲");

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: next.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: Vec::new(),
            next_cursor: None,
        },
    });
    assert_eq!(
        change.host_calls.len(),
        1,
        "附着收尾时补交历史覆盖的实时调用: {:?}",
        change.host_calls
    );
}

fn user(shell: &mut Shell, session: &SessionId, turn: &TurnId, seq: u64, text: &str) {
    shell.apply_event(session_event(
        seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: text.to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    ));
}

#[test]
fn a_brief_lands_as_context_and_its_request_as_a_user_message() {
    let (mut shell, session, turn) = started();
    let brief = brief_with(&Registry::default(), "画个图");
    user(&mut shell, &session, &turn, 3, &brief);

    let items = items(&shell, &session);
    match &items[0] {
        TranscriptItem::Context { source, text } => {
            assert_eq!(source, SOURCE_RCIP_BRIEF);
            assert!(text.starts_with(tui_rcip::BRIEF_START), "{text}");
            assert!(text.ends_with(tui_rcip::BRIEF_END), "{text}");
            assert!(!text.contains("画个图"), "信封不含随行要求: {text}");
        }
        other => panic!("说明要落成上下文，得到 {other:?}"),
    }
    match &items[1] {
        TranscriptItem::User { text, .. } => assert_eq!(text, "画个图"),
        other => panic!("要求仍是用户消息，得到 {other:?}"),
    }
}

#[test]
fn a_bare_brief_leaves_the_turn_without_a_user_message() {
    let (mut shell, session, turn) = started();
    user(
        &mut shell,
        &session,
        &turn,
        3,
        &brief_with(&Registry::default(), ""),
    );

    let items = items(&shell, &session);
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(matches!(
        &items[0],
        TranscriptItem::Context { source, .. } if source == SOURCE_RCIP_BRIEF
    ));
}

#[test]
fn a_time_context_lands_before_a_clean_user_message() {
    let (mut shell, session, turn) = started();
    let time = time_context("2026-12-06T16:11:57+08:00[Asia/Shanghai]");
    user(&mut shell, &session, &turn, 3, &format!("{time}\n画个图"));

    let items = items(&shell, &session);
    assert_eq!(items.len(), 2, "{items:?}");
    match &items[0] {
        TranscriptItem::Context { source, text } => {
            assert_eq!(source, SOURCE_TIME_CONTEXT);
            assert_eq!(text, &time);
        }
        other => panic!("时间上下文要落成上下文，得到 {other:?}"),
    }
    match &items[1] {
        TranscriptItem::User { text, .. } => assert_eq!(text, "画个图"),
        other => panic!("用户正文要保持干净，得到 {other:?}"),
    }
}

#[test]
fn a_timed_brief_keeps_the_time_context_in_front() {
    let (mut shell, session, turn) = started();
    let time = time_context("2026-12-06T16:11:57+08:00[Asia/Shanghai]");
    let brief = brief_with(&Registry::default(), "画个图");
    user(&mut shell, &session, &turn, 3, &format!("{time}\n{brief}"));

    let items = items(&shell, &session);
    assert_eq!(items.len(), 3, "{items:?}");
    assert!(matches!(
        &items[0],
        TranscriptItem::Context { source, .. } if source == SOURCE_TIME_CONTEXT
    ));
    assert!(matches!(
        &items[1],
        TranscriptItem::Context { source, .. } if source == SOURCE_RCIP_BRIEF
    ));
    match &items[2] {
        TranscriptItem::User { text, .. } => assert_eq!(text, "画个图"),
        other => panic!("随行要求仍是用户消息，得到 {other:?}"),
    }
}

#[test]
fn a_host_result_lands_as_context_only() {
    let (mut shell, session, turn) = started();
    let result = result_message([(
        "t-1:0",
        &CallResult {
            tool: "echo".to_owned(),
            status: Status::Ok,
            text: "hi".to_owned(),
        },
    )]);
    user(&mut shell, &session, &turn, 3, &result);

    let items = items(&shell, &session);
    match &items[0] {
        TranscriptItem::Context { source, text } => {
            assert_eq!(source, SOURCE_RCIP_RESULT);
            assert!(text.contains(tui_rcip::RESULT_START), "{text}");
        }
        other => panic!("回灌要落成上下文，得到 {other:?}"),
    }
    assert!(
        items
            .iter()
            .all(|item| !matches!(item, TranscriptItem::User { .. })),
        "回灌不再是用户消息: {items:?}"
    );
}

#[test]
fn a_blocking_delivery_splits_into_result_and_event_context() {
    let (mut shell, session, turn) = started();
    let result = result_message([(
        "t-1:0",
        &CallResult {
            tool: "agent_spawn".to_owned(),
            status: Status::Ok,
            text: "{\"spawn\":0,\"session\":\"s-2\"}".to_owned(),
        },
    )]);
    let event = orch_event_message("多智能体事件（1 条）：\n- 子会话 s-2 回合 t-1 完成");
    let text = result_with_events_message(
        &result,
        "多智能体事件（1 条）：\n- 子会话 s-2 回合 t-1 完成",
    );
    user(&mut shell, &session, &turn, 3, &text);

    let items = items(&shell, &session);
    assert_eq!(items.len(), 2, "{items:?}");
    match &items[0] {
        TranscriptItem::Context { source, text } => {
            assert_eq!(source, SOURCE_RCIP_RESULT);
            assert_eq!(text, &result);
        }
        other => panic!("结果段要落成回灌上下文，得到 {other:?}"),
    }
    match &items[1] {
        TranscriptItem::Context { source, text } => {
            assert_eq!(source, SOURCE_ORCH_EVENT);
            assert_eq!(text, &event);
        }
        other => panic!("事件段要落成事件上下文，得到 {other:?}"),
    }
}

#[test]
fn submitting_results_with_events_composes_one_prompt() {
    let (mut shell, session, _) = started();
    let request = shell
        .submit_host_results(&session, &[call_result("hi")], Some("多智能体事件：完成"))
        .expect("阻塞交付");
    let AdapterCommand::Prompt { text, .. } = request.command else {
        panic!("交付要走提示词");
    };
    assert!(text.starts_with(tui_rcip::RESULT_START), "{text}");
    assert!(text.contains(tui_rcip::ORCH_START), "{text}");
    assert!(text.trim_end().ends_with(tui_rcip::ORCH_END), "{text}");
}

#[test]
fn a_host_event_lands_as_context_only() {
    let (mut shell, session, turn) = started();
    let event = orch_event_message("多智能体事件：\n- 子会话 s-2 回合 t-1 完成");
    user(&mut shell, &session, &turn, 3, &event);

    let items = items(&shell, &session);
    assert_eq!(items.len(), 1, "{items:?}");
    match &items[0] {
        TranscriptItem::Context { source, text } => {
            assert_eq!(source, SOURCE_ORCH_EVENT);
            assert_eq!(text, &event);
        }
        other => panic!("事件要落成上下文，得到 {other:?}"),
    }
}

#[test]
fn submitting_a_host_event_clears_the_rounds_and_follows_the_session_state() {
    let (mut shell, session, turn) = started();
    // 回合收尾之后才算空闲；回合还在跑时事件要排队，见下
    shell.apply_event(session_event(
        3,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage: None,
            ended_at_ms: None,
        },
    ));
    let report = call_result("hi");
    for round in 0..10 {
        assert!(
            shell
                .submit_host_results(&session, std::slice::from_ref(&report), None)
                .is_ok(),
            "第 {round} 轮应当放行"
        );
    }
    assert!(matches!(
        shell.submit_host_results(&session, std::slice::from_ref(&report), None),
        Err(ShellError::RcipRoundLimit)
    ));

    let event = orch_event_message("多智能体事件：子会话完成");
    // 空闲：直发，不排队
    let request = shell
        .submit_orch_event(&session, event.clone())
        .expect("event");
    match request.command {
        AdapterCommand::Prompt {
            session: target,
            text,
            delivery,
            ..
        } => {
            assert_eq!(target, session);
            assert_eq!(text, event);
            assert_eq!(delivery, PromptDelivery::Steer);
        }
        other => panic!("{other:?}"),
    }
    assert!(
        shell.submit_host_results(&session, &[report], None).is_ok(),
        "事件注入后回灌轮次从头算"
    );

    // 运行中：排队，接在当前回合后面
    let mut meta = meta("s-1");
    meta.status = SessionStatus::Working;
    shell.apply_event(session_event(4, AdapterEvent::SessionUpdated { meta }));
    let request = shell
        .submit_orch_event(&session, event.clone())
        .expect("event");
    match request.command {
        AdapterCommand::Prompt { text, delivery, .. } => {
            assert_eq!(text, event);
            assert_eq!(delivery, PromptDelivery::FollowUp);
        }
        other => panic!("{other:?}"),
    }
}

/// 适配器不推状态变更：只看回合状态也得认出「正在跑」，事件排队而不是插进当前回合
#[test]
fn a_running_turn_queues_the_event_without_a_status_update() {
    let (mut shell, session, _) = started();
    let event = orch_event_message("多智能体事件：子会话完成");
    let request = shell
        .submit_orch_event(&session, event.clone())
        .expect("event");
    match request.command {
        AdapterCommand::Prompt { text, delivery, .. } => {
            assert_eq!(text, event);
            assert_eq!(delivery, PromptDelivery::FollowUp);
        }
        other => panic!("{other:?}"),
    }
}

/// 事件也是提示词：运行中要用 `prompt.delivery`，空闲直发不要求这个能力
#[test]
fn a_host_event_needs_prompt_delivery_only_while_running() {
    let mut shell = Shell::new(
        adapter(),
        CapabilitySet::new()
            .with(tui_model::caps::CHAT_STREAM)
            .with(tui_model::caps::PROMPT_SEND),
    );
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let event = orch_event_message("多智能体事件：子会话完成");
    assert!(shell.submit_orch_event(&session, event.clone()).is_ok());

    let mut meta = meta("s-1");
    meta.status = SessionStatus::Working;
    shell.apply_event(session_event(2, AdapterEvent::SessionUpdated { meta }));
    assert!(matches!(
        shell.submit_orch_event(&session, event),
        Err(ShellError::CapabilityUnavailable(capability))
            if capability == tui_model::caps::PROMPT_DELIVERY
    ));
}

/// 信封按 id 把结果全文补回卡片；摘要与执行时算的一致
#[test]
fn a_result_envelope_fills_the_card_text_by_id() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n",
    );
    finish(&mut shell, &session, &turn, 4);
    assert!(shell.settle_host_calls(&session, &[call_result("hi\n第二行")], Some(7)));

    let result = CallResult {
        tool: "echo".to_owned(),
        status: Status::Ok,
        text: "hi\n第二行".to_owned(),
    };
    let envelope = result_message([("t-1:0", &result)]);
    user(&mut shell, &session, &TurnId::new("t-2"), 9, &envelope);

    let items = items(&shell, &session);
    match items.first() {
        Some(TranscriptItem::HostCall {
            outcome: Some(HostOutcome::Ok { summary, detail }),
            ..
        }) => {
            assert_eq!(summary, "hi");
            assert_eq!(detail.as_deref(), Some("hi\n第二行"));
        }
        other => panic!("结果要补进卡片: {other:?}"),
    }
}

/// 回放没有执行记录，信封是唯一的结局来源：块在，状态就恢复
#[test]
fn a_result_envelope_restores_a_replayed_call() {
    let mut shell = Shell::new(adapter(), replay_caps());
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let mut requests = shell.attach(&session).expect("attach");
    let attach = requests.remove(0);
    shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: meta("s-1"),
            events: replayed_host_call(&session, &turn),
            next_cursor: None,
        },
    });

    let result = CallResult {
        tool: "echo".to_owned(),
        status: Status::Ok,
        text: "hi".to_owned(),
    };
    let envelope = result_message([("t-1:0", &result)]);
    user(&mut shell, &session, &TurnId::new("t-2"), 5, &envelope);

    let items = items(&shell, &session);
    assert!(
        matches!(
            items.first(),
            Some(TranscriptItem::HostCall {
                outcome: Some(HostOutcome::Ok {
                    summary,
                    detail: Some(detail)
                }),
                ..
            }) if summary == "hi" && detail == "hi"
        ),
        "回放的调用要从信封恢复结局: {items:?}"
    );
}

/// 对不上的 id 与工具名都不认：信封不能改写别的调用
#[test]
fn a_result_envelope_for_another_call_is_ignored() {
    let (mut shell, session, turn) = started();
    text(
        &mut shell,
        &session,
        &turn,
        3,
        "<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n",
    );
    finish(&mut shell, &session, &turn, 4);
    assert!(shell.settle_host_calls(&session, &[call_result("hi")], Some(7)));

    let unknown = CallResult {
        tool: "echo".to_owned(),
        status: Status::Ok,
        text: "别处的结果".to_owned(),
    };
    let mismatched = CallResult {
        tool: "svg_viewer".to_owned(),
        status: Status::Ok,
        text: "换了个工具".to_owned(),
    };
    let envelope = result_message([("t-9:0", &unknown), ("t-1:0", &mismatched)]);
    user(&mut shell, &session, &TurnId::new("t-2"), 9, &envelope);

    let items = items(&shell, &session);
    match items.first() {
        Some(TranscriptItem::HostCall {
            outcome: Some(HostOutcome::Ok { detail, .. }),
            ..
        }) => assert_eq!(detail.as_deref(), None, "对不上的块不该补进来"),
        other => panic!("{other:?}"),
    }
}
