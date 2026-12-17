use tui_model::{
    AdapterCommand, AdapterEvent, ContentBlock, DiffStatus, PromptDelivery, Seq, SessionId, TurnId,
};
use tui_shell::{NotificationKind, SessionProjection, Shell, TranscriptItem, TurnStatus};

use tui_model::EventNotification;

use crate::support::{adapter, caps, meta, request, session_event};

#[test]
fn projection_folds_user_message_text_and_turn_completion() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell
        .attach(&session)
        .expect("attach without replay needs no command");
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
            text: "hello".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    ));
    shell.apply_event(session_event(
        4,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn,
            seq: Seq(4),
            block: tui_model::ContentBlock::Text {
                text: "world".to_owned(),
            },
        },
    ));

    let entry = shell.state.sessions.get(&session).expect("session");
    let projection = entry.projection.as_ref().expect("full projection");
    assert_eq!(projection.turns.len(), 1);
    assert_eq!(projection.turns[0].items.len(), 2);
    assert_eq!(entry.last_seq, Seq(4));
}

#[test]
fn a_skill_user_message_keeps_skills_and_an_empty_body() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell
        .attach(&session)
        .expect("attach without replay needs no command");
    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        2,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: String::new(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: vec!["review".to_owned()],
        },
    ));

    let entry = shell.state.sessions.get(&session).expect("session");
    let projection = entry.projection.as_ref().expect("full projection");
    let item = &projection.turns[0].items[0];
    assert!(matches!(
        item,
        TranscriptItem::User { text, skills, .. }
            if text.is_empty() && skills == &["review".to_owned()]
    ));
}

#[test]
fn session_events_deduplicate_and_record_gaps() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let turn = tui_model::TurnId::new("t-1");
    for seq in [2, 2, 4] {
        shell.apply_event(session_event(
            seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: Seq(seq),
                block: tui_model::ContentBlock::Text {
                    text: "x".to_owned(),
                },
            },
        ));
    }
    let entry = shell.state.sessions.get(&session).expect("session");
    assert_eq!(entry.last_seq, Seq(4));
    assert_eq!(entry.gaps, 1);
    assert_eq!(entry.projection.as_ref().unwrap().turns[0].items.len(), 1);
}

#[test]
fn live_turns_and_requests_produce_notification_candidates() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let change = shell.apply_event(session_event(
        2,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn: tui_model::TurnId::new("t-1"),
            usage: None,
        },
    ));
    assert_eq!(change.notifications.len(), 1);
    assert_eq!(change.notifications[0].kind, NotificationKind::Completion);
    assert_eq!(change.notifications[0].title, "s-1");
    assert_eq!(
        change.notifications[0]
            .turn
            .as_ref()
            .map(|turn| turn.as_str()),
        Some("t-1")
    );

    let change = shell.apply_event(session_event(
        3,
        AdapterEvent::Request {
            session: session.clone(),
            request: request(),
        },
    ));
    assert_eq!(change.notifications.len(), 1);
    assert_eq!(change.notifications[0].kind, NotificationKind::Request);
    assert_eq!(change.notifications[0].title, "Approve");
    assert_eq!(
        change.notifications[0]
            .request
            .as_ref()
            .map(|request| request.as_str()),
        Some("r-1")
    );
}

#[test]
fn turn_failure_marks_the_turn_failed() {
    let mut shell = Shell::new(adapter(), caps());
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
        AdapterEvent::TurnFailed {
            ended_at_ms: None,
            session: session.clone(),
            turn: turn.clone(),
            error: tui_model::AdapterError {
                code: tui_model::ErrorCode::ToolFailed,
                message: "failed".to_owned(),
                retryable: true,
                session: Some(session.clone()),
                turn: Some(turn),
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
    assert_eq!(projection.turns[0].status, TurnStatus::Failed);
}

#[test]
fn cancelled_turn_failure_does_not_raise_attention() {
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
        AdapterEvent::TurnFailed {
            ended_at_ms: None,
            session: session.clone(),
            turn: turn.clone(),
            error: tui_model::AdapterError {
                code: tui_model::ErrorCode::Cancelled,
                message: "turn cancelled".to_owned(),
                retryable: false,
                session: Some(session.clone()),
                turn: Some(turn),
            },
        },
    ));

    let entry = shell.state.sessions.get(&session).unwrap();
    assert_eq!(entry.unread, 0);
    assert!(shell.state.attention.is_empty());
    assert_eq!(
        entry.projection.as_ref().unwrap().turns[0].status,
        TurnStatus::Failed
    );
}

#[test]
fn a_finished_turn_keeps_the_adapters_end_time() {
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
            session: session.clone(),
            turn: turn.clone(),
            usage: None,
            ended_at_ms: Some(1_794_567_480_000),
        },
    ));
    let projection = shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.projection.as_ref())
        .expect("projection");
    assert_eq!(projection.turns[0].ended_at_ms, Some(1_794_567_480_000));
}

/// 图片带 `call_id` 时挂到对应工具调用，视图才能把它排进卡片；
/// 调用不在本回合时留成独立图片，不能把图丢掉
#[test]
fn tool_images_join_their_call() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell
        .attach(&session)
        .expect("attach without replay needs no command");
    let turn = tui_model::TurnId::new("t-1");
    shell.apply_event(session_event(
        2,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    ));

    let blob = |id: &str| tui_model::BlobRef {
        id: id.to_owned(),
        mime: "image/png".to_owned(),
        size: 4,
        sha256: "0".repeat(64),
        name: None,
    };
    let block = |seq: u64, block| AdapterEvent::ContentDelta {
        session: session.clone(),
        turn: turn.clone(),
        seq: Seq(seq),
        block,
    };

    shell.apply_event(session_event(
        3,
        block(
            3,
            tui_model::ContentBlock::ToolCall {
                call_id: "call-1".to_owned(),
                name: "read".to_owned(),
                arguments: "{}".to_owned(),
                key_field: None,
            },
        ),
    ));
    shell.apply_event(session_event(
        4,
        block(
            4,
            tui_model::ContentBlock::ToolResult {
                call_id: "call-1".to_owned(),
                output: "ok".to_owned(),
                is_error: false,
            },
        ),
    ));
    shell.apply_event(session_event(
        5,
        block(
            5,
            tui_model::ContentBlock::Image {
                blob: blob("blob-1"),
                call_id: Some("call-1".to_owned()),
            },
        ),
    ));
    shell.apply_event(session_event(
        6,
        block(
            6,
            tui_model::ContentBlock::Image {
                blob: blob("blob-2"),
                call_id: Some("call-missing".to_owned()),
            },
        ),
    ));

    let projection = shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.projection.as_ref())
        .expect("projection");
    let items = &projection.turns[0].items;
    let images = items
        .iter()
        .find_map(|item| match item {
            tui_shell::TranscriptItem::ToolCall { images, .. } => Some(images),
            _ => None,
        })
        .expect("tool call");
    assert_eq!(images.len(), 1, "the attached image belongs to the call");
    assert_eq!(images[0].id, "blob-1");
    assert_eq!(
        items
            .iter()
            .filter(|item| matches!(item, tui_shell::TranscriptItem::Image { .. }))
            .count(),
        1,
        "an orphan image stays a standalone item"
    );
}

#[test]
fn diff_attaches_to_the_matching_tool_call() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-1");
    send_result(&mut projection, &session, &turn, 2, "c-1");
    send_diff(
        &mut projection,
        &session,
        &turn,
        3,
        Some("c-1"),
        "src/main.rs",
        "@@ -1 +1 @@\n-old();\n+new();",
    );

    let items = &projection.turns[0].items;
    assert_eq!(items.len(), 1, "the diff joins the card");
    let TranscriptItem::ToolCall { result, diffs, .. } = &items[0] else {
        panic!("expected a tool call");
    };
    assert!(result.is_some(), "the result settles before the diff");
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].path, "src/main.rs");
    assert_eq!(diffs[0].additions, Some(1));
    assert_eq!(diffs[0].deletions, Some(1));
}

#[test]
fn parallel_calls_keep_their_own_diffs() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-1");
    send_call(&mut projection, &session, &turn, 2, "c-2");
    send_diff(
        &mut projection,
        &session,
        &turn,
        3,
        Some("c-2"),
        "src/b.rs",
        "+b();",
    );
    send_diff(
        &mut projection,
        &session,
        &turn,
        4,
        Some("c-1"),
        "src/a.rs",
        "+a();",
    );

    let items = &projection.turns[0].items;
    let diffs_of = |call_id: &str| {
        items
            .iter()
            .find_map(|item| match item {
                TranscriptItem::ToolCall {
                    call_id: existing,
                    diffs,
                    ..
                } if existing == call_id => Some(diffs),
                _ => None,
            })
            .expect("tool call")
    };
    assert_eq!(diffs_of("c-1")[0].path, "src/a.rs");
    assert_eq!(diffs_of("c-2")[0].path, "src/b.rs");
}

/// 过程帧只改写折叠行的预览：后帧覆盖前帧，终态到达时过程帧作废
#[test]
fn tool_progress_rewrites_the_preview_until_the_result_lands() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-1");
    send_progress(&mut projection, &session, &turn, 2, "c-1", "扫描 1 / 3");
    send_progress(&mut projection, &session, &turn, 3, "c-1", "扫描 3 / 3");

    let items = &projection.turns[0].items;
    assert_eq!(items.len(), 1, "过程帧不另起条目");
    let TranscriptItem::ToolCall {
        result, progress, ..
    } = &items[0]
    else {
        panic!("expected a tool call");
    };
    assert!(result.is_none(), "过程帧不算终态");
    assert_eq!(progress.as_deref(), Some("扫描 3 / 3"));

    send_result(&mut projection, &session, &turn, 4, "c-1");
    let items = &projection.turns[0].items;
    assert_eq!(items.len(), 1);
    let TranscriptItem::ToolCall {
        result, progress, ..
    } = &items[0]
    else {
        panic!("expected a tool call");
    };
    assert_eq!(
        result.as_ref().map(|outcome| outcome.output.as_str()),
        Some("ok")
    );
    assert!(progress.is_none(), "终态取代过程帧");
}

/// 同一调用的第二帧结果替换第一帧，不再掉成孤立结果行
#[test]
fn a_second_tool_result_replaces_the_first() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-1");
    send_result(&mut projection, &session, &turn, 2, "c-1");
    projection.apply_event(
        &AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(3),
            block: ContentBlock::ToolResult {
                call_id: "c-1".to_owned(),
                output: "重跑过了".to_owned(),
                is_error: true,
            },
        },
        None,
    );

    let items = &projection.turns[0].items;
    assert_eq!(items.len(), 1, "覆盖不追加条目");
    let TranscriptItem::ToolCall { result, .. } = &items[0] else {
        panic!("expected a tool call");
    };
    let outcome = result.as_ref().expect("result");
    assert_eq!(outcome.output, "重跑过了");
    assert!(outcome.is_error);
}

/// 声明过归属的块挂进父卡的子树，不另起顶层条目
#[test]
fn delegated_blocks_join_the_parent_call() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-parent");
    send_subagent(
        &mut projection,
        &session,
        &turn,
        2,
        "sub-1",
        Some("c-parent"),
    );
    send_delegated(
        &mut projection,
        &session,
        &turn,
        3,
        "sub-1",
        ContentBlock::ToolCall {
            call_id: "c-child".to_owned(),
            name: "read".to_owned(),
            arguments: "{}".to_owned(),
            key_field: None,
        },
    );
    send_delegated(
        &mut projection,
        &session,
        &turn,
        4,
        "sub-1",
        ContentBlock::ToolResult {
            call_id: "c-child".to_owned(),
            output: "body".to_owned(),
            is_error: false,
        },
    );

    let items = &projection.turns[0].items;
    assert_eq!(items.len(), 1, "子条目挂在卡里，不当顶层条目");
    let TranscriptItem::ToolCall { children, .. } = &items[0] else {
        panic!("expected the parent card");
    };
    assert_eq!(children.len(), 1);
    let TranscriptItem::ToolCall {
        call_id,
        result,
        children: none,
        ..
    } = &children[0]
    else {
        panic!("expected a child call");
    };
    assert_eq!(call_id, "c-child");
    assert!(none.is_empty());
    assert_eq!(
        result.as_ref().map(|outcome| outcome.output.as_str()),
        Some("body")
    );
}

/// 没有声明、或者父卡已经不在的归属块按顶层落地，内容不丢
#[test]
fn an_orphan_delegated_block_falls_back_to_the_top() {
    let (mut projection, session, turn) = live_turn();
    send_delegated(
        &mut projection,
        &session,
        &turn,
        1,
        "sub-unknown",
        ContentBlock::ToolCall {
            call_id: "c-lost".to_owned(),
            name: "read".to_owned(),
            arguments: "{}".to_owned(),
            key_field: None,
        },
    );

    let items = &projection.turns[0].items;
    assert_eq!(items.len(), 1);
    assert!(matches!(
        &items[0],
        TranscriptItem::ToolCall { call_id, .. } if call_id == "c-lost"
    ));
}

/// 子条目按条数封顶，超出的只计数，交给卡片画「还有 N 步」
#[test]
fn child_calls_stop_at_the_quota_and_count_the_rest() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-parent");
    send_subagent(
        &mut projection,
        &session,
        &turn,
        2,
        "sub-1",
        Some("c-parent"),
    );
    for index in 0..201 {
        send_delegated(
            &mut projection,
            &session,
            &turn,
            3 + index,
            "sub-1",
            ContentBlock::ToolCall {
                call_id: format!("c-child-{index}"),
                name: "read".to_owned(),
                arguments: "{}".to_owned(),
                key_field: None,
            },
        );
    }

    let TranscriptItem::ToolCall {
        children,
        children_truncated,
        ..
    } = &projection.turns[0].items[0]
    else {
        panic!("expected the parent card");
    };
    assert_eq!(children.len(), 200);
    assert_eq!(*children_truncated, 1);

    // 到顶之后，已有子条目的结果照常落卡；被挡掉的新调用不会因为它的结果再计一步
    for (seq, call_id) in [
        (204, "c-child-0"),
        (205, "c-child-199"),
        (206, "c-child-200"),
    ] {
        send_delegated(
            &mut projection,
            &session,
            &turn,
            seq,
            "sub-1",
            ContentBlock::ToolResult {
                call_id: call_id.to_owned(),
                output: "ok".to_owned(),
                is_error: false,
            },
        );
    }

    let TranscriptItem::ToolCall {
        children,
        children_truncated,
        ..
    } = &projection.turns[0].items[0]
    else {
        panic!("expected the parent card");
    };
    assert_eq!(children.len(), 200);
    assert_eq!(*children_truncated, 1, "结果帧不该再计一步");
    for index in [0, 199] {
        let TranscriptItem::ToolCall { result, .. } = &children[index] else {
            panic!("expected a child call");
        };
        assert_eq!(
            result.as_ref().map(|outcome| outcome.output.as_str()),
            Some("ok")
        );
    }
}

#[test]
fn unmatched_diff_stays_standalone() {
    let (mut projection, session, turn) = live_turn();
    send_diff(
        &mut projection,
        &session,
        &turn,
        1,
        Some("c-missing"),
        "src/main.rs",
        "+new();",
    );

    let items = &projection.turns[0].items;
    assert_eq!(items.len(), 1);
    let TranscriptItem::Diff { file } = &items[0] else {
        panic!("expected a standalone diff");
    };
    assert_eq!(file.path, "src/main.rs");
}

#[test]
fn diff_caps_files_and_patch_bytes() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-1");
    for index in 0..17 {
        send_diff(
            &mut projection,
            &session,
            &turn,
            index + 2,
            Some("c-1"),
            &format!("src/f{index}.rs"),
            "+x();",
        );
    }
    let TranscriptItem::ToolCall { diffs, .. } = &projection.turns[0].items[0] else {
        panic!("expected a tool call");
    };
    assert_eq!(diffs.len(), 16, "one call keeps at most 16 files");

    send_call(&mut projection, &session, &turn, 20, "c-2");
    let long = "x".repeat(300 * 1024);
    send_diff(
        &mut projection,
        &session,
        &turn,
        21,
        Some("c-2"),
        "src/long.rs",
        &long,
    );
    let TranscriptItem::ToolCall { diffs, .. } = projection.turns[0]
        .items
        .iter()
        .find(|item| {
            matches!(
                item,
                TranscriptItem::ToolCall { call_id, .. } if call_id == "c-2"
            )
        })
        .expect("second call")
    else {
        panic!("expected a tool call");
    };
    let last = diffs.last().expect("trimmed diff");
    assert!(last.truncated);
    assert!(last.patch.len() <= 256 * 1024);
}

#[test]
fn diff_call_budget_trims_later_patches() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-1");
    let patch = "x".repeat(150 * 1024);
    for index in 0..8 {
        send_diff(
            &mut projection,
            &session,
            &turn,
            index + 2,
            Some("c-1"),
            &format!("src/f{index}.rs"),
            &patch,
        );
    }
    let TranscriptItem::ToolCall { diffs, .. } = &projection.turns[0].items[0] else {
        panic!("expected a tool call");
    };
    assert_eq!(
        diffs.len(),
        8,
        "every file keeps its slot even with no budget"
    );
    assert!(
        diffs.iter().map(|file| file.patch.len()).sum::<usize>() <= 1024 * 1024,
        "one call keeps at most 1 MiB of patch text"
    );
    assert!(diffs.last().is_some_and(|file| file.truncated));
}

#[test]
fn file_content_attaches_to_call_and_falls_back_to_standalone() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-1");
    send_file_content(
        &mut projection,
        &session,
        &turn,
        2,
        Some("c-1"),
        ("src/a.rs", "fn a() {}\n", Some(10), Some(true)),
    );
    let TranscriptItem::ToolCall { file_contents, .. } = &projection.turns[0].items[0] else {
        panic!("expected a tool call");
    };
    assert_eq!(file_contents.len(), 1);
    assert_eq!(file_contents[0].path, "src/a.rs");
    assert_eq!(file_contents[0].text, "fn a() {}\n");
    assert_eq!(file_contents[0].start_line, 10);
    assert!(file_contents[0].truncated);

    send_file_content(
        &mut projection,
        &session,
        &turn,
        3,
        Some("missing"),
        ("orphan.rs", "orphan", None, None),
    );
    assert!(projection.turns[0].items.iter().any(|item| {
        matches!(item, TranscriptItem::FileContent { file } if file.path == "orphan.rs")
    }));
}

#[test]
fn file_content_is_clipped_by_bytes() {
    let (mut projection, session, turn) = live_turn();
    send_call(&mut projection, &session, &turn, 1, "c-1");
    let text = "x".repeat(300 * 1024);
    send_file_content(
        &mut projection,
        &session,
        &turn,
        2,
        Some("c-1"),
        ("long.rs", &text, None, None),
    );
    let TranscriptItem::ToolCall { file_contents, .. } = &projection.turns[0].items[0] else {
        panic!("expected a tool call");
    };
    let file = file_contents.last().expect("file content");
    assert!(file.truncated);
    assert!(file.text.len() <= 256 * 1024);
}

fn live_turn() -> (SessionProjection, SessionId, TurnId) {
    let mut projection = SessionProjection::new();
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    projection.apply_event(
        &AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
        None,
    );
    (projection, session, turn)
}

fn send_call(
    projection: &mut SessionProjection,
    session: &SessionId,
    turn: &TurnId,
    seq: u64,
    call_id: &str,
) {
    projection.apply_event(
        &AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(seq),
            block: ContentBlock::ToolCall {
                call_id: call_id.to_owned(),
                name: "edit".to_owned(),
                arguments: "{}".to_owned(),
                key_field: None,
            },
        },
        None,
    );
}

fn send_result(
    projection: &mut SessionProjection,
    session: &SessionId,
    turn: &TurnId,
    seq: u64,
    call_id: &str,
) {
    projection.apply_event(
        &AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(seq),
            block: ContentBlock::ToolResult {
                call_id: call_id.to_owned(),
                output: "ok".to_owned(),
                is_error: false,
            },
        },
        None,
    );
}

fn send_delegated(
    projection: &mut SessionProjection,
    session: &SessionId,
    turn: &TurnId,
    seq: u64,
    delegate: &str,
    block: ContentBlock,
) {
    projection.apply_event(
        &AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(seq),
            block: ContentBlock::Delegated {
                delegate: delegate.to_owned(),
                block: Box::new(block),
            },
        },
        None,
    );
}

fn send_subagent(
    projection: &mut SessionProjection,
    session: &SessionId,
    turn: &TurnId,
    seq: u64,
    id: &str,
    parent_call_id: Option<&str>,
) {
    projection.apply_event(
        &AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(seq),
            block: ContentBlock::Subagent {
                id: id.to_owned(),
                parent_call_id: parent_call_id.map(str::to_owned),
            },
        },
        None,
    );
}

fn send_progress(
    projection: &mut SessionProjection,
    session: &SessionId,
    turn: &TurnId,
    seq: u64,
    call_id: &str,
    text: &str,
) {
    projection.apply_event(
        &AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(seq),
            block: ContentBlock::ToolProgress {
                call_id: call_id.to_owned(),
                text: text.to_owned(),
            },
        },
        None,
    );
}

fn send_file_content(
    projection: &mut SessionProjection,
    session: &SessionId,
    turn: &TurnId,
    seq: u64,
    call_id: Option<&str>,
    content: (&str, &str, Option<u32>, Option<bool>),
) {
    projection.apply_event(
        &AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(seq),
            block: ContentBlock::FileContent {
                call_id: call_id.map(str::to_owned),
                path: content.0.to_owned(),
                text: content.1.to_owned(),
                start_line: content.2,
                truncated: content.3,
            },
        },
        None,
    );
}

fn send_diff(
    projection: &mut SessionProjection,
    session: &SessionId,
    turn: &TurnId,
    seq: u64,
    call_id: Option<&str>,
    path: &str,
    patch: &str,
) {
    projection.apply_event(
        &AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(seq),
            block: ContentBlock::Diff {
                call_id: call_id.map(str::to_owned),
                path: path.to_owned(),
                patch: patch.to_owned(),
                status: DiffStatus::Modified,
                additions: Some(1),
                deletions: Some(1),
            },
        },
        None,
    );
}

#[test]
fn stream_rebuilt_resets_projection_and_requests_fresh_attach() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let _ = shell.attach(&session).expect("attach");

    let turn = TurnId::new("t-1");
    shell.apply_event(session_event(
        2,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn,
            seq: Seq(2),
            block: ContentBlock::Text { text: "old".into() },
        },
    ));
    shell.apply_event(session_event(
        3,
        AdapterEvent::Request {
            session: session.clone(),
            request: request(),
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
    assert_eq!(change.commands.len(), 1);
    assert!(matches!(
        &change.commands[0].command,
        AdapterCommand::AttachSession {
            session: attach_session,
            cursor: None,
            ..
        } if attach_session == &session
    ));

    let entry = shell.state.sessions.get(&session).expect("session");
    assert_eq!(entry.last_seq, Seq::ZERO);
    assert_eq!(entry.gaps, 0);
    assert!(!entry.incomplete);
    assert!(entry.pending_requests.is_empty());
    assert!(
        entry
            .projection
            .as_ref()
            .is_some_and(|projection| projection.turns.is_empty())
    );
}

#[test]
fn stream_rebuilt_clears_projection_for_unwatched_session() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let _ = shell.attach(&session).expect("attach");
    shell.apply_event(session_event(
        2,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: TurnId::new("t-1"),
            seq: Seq(2),
            block: ContentBlock::Text { text: "old".into() },
        },
    ));
    assert!(shell.detach(&session));

    // 没人在看：不重启附着，但旧序号必须清掉，否则下次 attach 拿重排后的页
    // 会被当成重复整页丢掉
    let change = shell.apply_event(session_event(
        0,
        AdapterEvent::Notice {
            session: Some(session.clone()),
            code: "stream_rebuilt".to_owned(),
            params: Default::default(),
        },
    ));
    assert!(change.commands.is_empty());
    let entry = shell.state.sessions.get(&session).expect("session");
    assert_eq!(entry.last_seq, Seq::ZERO);
    assert!(entry.projection.is_none());
    // 实时事件会把投影重新造出来（只含断开之后的尾巴），下次查看必须从头回放
    assert!(entry.incomplete);
}

#[test]
fn lifecycle_events_pair_by_id_and_update_in_place() {
    let mut shell = Shell::new(
        adapter(),
        caps()
            .with(tui_model::caps::INTERACTION_SUSPEND)
            .with(tui_model::caps::INTERACTION_EXIT),
    );
    shell.apply_event(EventNotification::global(AdapterEvent::Suspend {
        id: "handover-1".to_owned(),
        title: Some("Studio".to_owned()),
        text: "正在切换连接…".to_owned(),
    }));
    let suspend = shell.state.suspend.as_ref().expect("suspend");
    assert_eq!(suspend.id, "handover-1");
    assert_eq!(suspend.title.as_deref(), Some("Studio"));
    assert_eq!(suspend.text, "正在切换连接…");

    // 新 id 替换当前挂起，旧 id 的 resume 不能误删
    shell.apply_event(EventNotification::global(AdapterEvent::Suspend {
        id: "handover-2".to_owned(),
        title: None,
        text: "正在接管…".to_owned(),
    }));
    assert_eq!(
        shell
            .state
            .suspend
            .as_ref()
            .map(|suspend| suspend.id.as_str()),
        Some("handover-2")
    );
    shell.apply_event(EventNotification::global(AdapterEvent::Resume {
        id: "handover-1".to_owned(),
    }));
    assert!(shell.state.suspend.is_some());
    shell.apply_event(EventNotification::global(AdapterEvent::Resume {
        id: "handover-2".to_owned(),
    }));
    assert!(shell.state.suspend.is_none());

    shell.apply_event(EventNotification::global(AdapterEvent::ExitRequest {
        id: "exit-1".to_owned(),
        title: None,
        text: "请退出".to_owned(),
    }));
    assert_eq!(
        shell
            .state
            .exit_request
            .as_ref()
            .map(|exit| exit.text.as_str()),
        Some("请退出")
    );

    // 服务在对话框期间回来了：同样的 resume 撤掉退出请求，但仍要 id 对上
    shell.apply_event(EventNotification::global(AdapterEvent::Resume {
        id: "exit-0".to_owned(),
    }));
    assert!(shell.state.exit_request.is_some());
    shell.apply_event(EventNotification::global(AdapterEvent::Resume {
        id: "exit-1".to_owned(),
    }));
    assert!(shell.state.exit_request.is_none());
}

#[test]
fn lifecycle_events_without_declared_capability_are_dropped() {
    for event in [
        AdapterEvent::Suspend {
            id: "s-1".to_owned(),
            title: None,
            text: "wait".to_owned(),
        },
        AdapterEvent::Resume {
            id: "s-1".to_owned(),
        },
        AdapterEvent::ExitRequest {
            id: "e-1".to_owned(),
            title: None,
            text: "quit".to_owned(),
        },
    ] {
        let mut shell = Shell::new(adapter(), caps());
        let change = shell.apply_event(EventNotification::global(event));
        assert!(change.last_error.is_some());
        assert!(shell.state.last_error.is_some());
        assert!(shell.state.suspend.is_none());
        assert!(shell.state.exit_request.is_none());
    }
}

#[test]
fn goal_snapshots_replace_and_clear() {
    let mut shell = Shell::new(adapter(), caps().with(tui_model::caps::GOAL_STATE));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell
        .attach(&session)
        .expect("attach without replay needs no command");

    let rounds = tui_model::GoalProgress::Rounds {
        started: 3,
        max: Some(50),
    };
    shell.apply_event(session_event(
        2,
        AdapterEvent::Goal {
            session: session.clone(),
            goal: Some(tui_model::GoalState {
                id: "g-1".to_owned(),
                objective: "收掉契约".to_owned(),
                phase: tui_model::GoalPhase::Active,
                label: None,
                reason: None,
                progress: Some(rounds),
            }),
        },
    ));
    let goal = shell
        .state
        .sessions
        .get(&session)
        .expect("session")
        .goal
        .clone();
    let goal = goal.expect("goal snapshot");
    assert_eq!(goal.phase, tui_model::GoalPhase::Active);
    assert_eq!(goal.progress, Some(rounds));

    // 同 id 的新快照原地覆盖：阶段与原因都换，进度留着
    shell.apply_event(session_event(
        3,
        AdapterEvent::Goal {
            session: session.clone(),
            goal: Some(tui_model::GoalState {
                id: "g-1".to_owned(),
                objective: "收掉契约".to_owned(),
                phase: tui_model::GoalPhase::Blocked,
                label: None,
                reason: Some("额度不够".to_owned()),
                progress: Some(rounds),
            }),
        },
    ));
    let goal = shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.goal.clone())
        .expect("goal snapshot");
    assert_eq!(goal.phase, tui_model::GoalPhase::Blocked);
    assert_eq!(goal.reason.as_deref(), Some("额度不够"));

    // 空快照即清除
    shell.apply_event(session_event(
        4,
        AdapterEvent::Goal {
            session: session.clone(),
            goal: None,
        },
    ));
    assert!(
        shell
            .state
            .sessions
            .get(&session)
            .expect("session")
            .goal
            .is_none(),
        "空快照要收起目标"
    );
    assert_eq!(
        shell
            .state
            .sessions
            .get(&session)
            .expect("session")
            .last_seq,
        Seq(4)
    );
}
