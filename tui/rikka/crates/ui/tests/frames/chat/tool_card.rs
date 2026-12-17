//! 工具卡：标题、状态点、参数与过程帧

use crate::support::*;

#[test]
fn clicking_a_tool_card_expands_and_collapses_its_arguments() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 600;
    let turn = TurnId::new("t-long");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    let long = "x".repeat(260);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "长参数".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next_seq = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next_seq,
            block: ContentBlock::ToolCall {
                call_id: "c-long".to_owned(),
                name: "bash".to_owned(),
                arguments: format!("{{\"cmd\":\"{long}\"}}"),
                key_field: None,
            },
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn,
            usage: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let before = frame.snapshot().text();
    assert!(before.contains("xxx…"), "{before}");
    let hit = frame
        .hits()
        .iter()
        .filter(|region| region.id.starts_with(&s1("tool:")))
        .last()
        .cloned()
        .expect("long tool row must be hittable");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        }],
    );
    let after = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(
        after.matches('x').count() > before.matches('x').count(),
        "expanded arguments stay clipped: {after}"
    );
}

#[test]
fn tool_card_shows_arguments_and_a_result_preview() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("● bash({\"cmd\":\"cargo test\"})"), "{text}");
    assert!(text.contains("{\"cmd\":\"cargo test\"}"), "{text}");
    assert!(text.contains("└ ok"), "{text}");
}

/// 适配器声明关键字段后，卡片只显示字段值，原始 JSON 不再上卡
#[test]
fn a_tool_key_field_replaces_the_raw_json_in_the_card() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 500;
    let turn = TurnId::new("t-key");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "改一下".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    for block in [
        ContentBlock::ToolCall {
            call_id: "c-key".to_owned(),
            name: "edit".to_owned(),
            arguments: "{\"path\":\"tools/docgen/README.md\",\"old\":\"a\",\"new\":\"b\"}"
                .to_owned(),
            key_field: Some("path".to_owned()),
        },
        ContentBlock::ToolResult {
            call_id: "c-key".to_owned(),
            output: "Edited tools/docgen/README.md (1 replacement)".to_owned(),
            is_error: false,
        },
    ] {
        let next = Seq(seq + 1);
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: next,
                block,
            },
        );
    }
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage: None,
            ended_at_ms: None,
        },
    );
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        text.contains(r#"● edit("tools/docgen/README.md")"#),
        "{text}"
    );
}

/// 颜色是唯一的状态提示：黄执行中、绿完成、红失败
#[test]
fn the_tool_dot_carries_the_status_color() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 1_700;

    let running = TurnId::new("t-running");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: running.clone(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: running,
            seq: next,
            block: ContentBlock::ToolCall {
                call_id: "c-running".to_owned(),
                name: "sleep".to_owned(),
                arguments: "{}".to_owned(),
                key_field: None,
            },
        },
    );

    let failed = TurnId::new("t-failed");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: failed.clone(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: failed.clone(),
            seq: next,
            block: ContentBlock::ToolCall {
                call_id: "c-failed".to_owned(),
                name: "boom".to_owned(),
                arguments: "{}".to_owned(),
                key_field: None,
            },
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: failed.clone(),
            seq: next,
            block: ContentBlock::ToolResult {
                call_id: "c-failed".to_owned(),
                output: "bad".to_owned(),
                is_error: true,
            },
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session,
            turn: failed,
            usage: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 60, 2_000);
    let theme = Theme::default();
    let snapshot = frame.snapshot();
    let dot = |head: &str| {
        let y = snapshot
            .rows
            .iter()
            .position(|row| row.text.contains(head))
            .unwrap_or_else(|| panic!("{head} missing: {}", snapshot.text()))
            as u16;
        let row = &snapshot.rows[usize::from(y)].text;
        let byte = row.find('●').expect("dot");
        let x = row[..byte].width() as u16;
        snapshot.style_at(x, y).and_then(|style| style.fg)
    };
    assert_eq!(dot("● bash"), Some(theme.success));
    assert_eq!(dot("● sleep"), Some(theme.warning));
    assert_eq!(dot("● boom"), Some(theme.error));
}

/// 过程帧只改写折叠行的结果区：标题仍是调用事实，点色等终态才翻
#[test]
fn tool_progress_rewrites_the_folded_line_and_keeps_the_title() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 2_100;
    let turn = TurnId::new("t-progress");
    let next = |seq: &mut u64| {
        let value = Seq(*seq + 1);
        *seq += 1;
        value
    };
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    let block_seq = next(&mut seq);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: block_seq,
            block: ContentBlock::ToolCall {
                call_id: "c-scan".to_owned(),
                name: "scan".to_owned(),
                arguments: "{\"path\":\"a\"}".to_owned(),
                key_field: Some("path".to_owned()),
            },
        },
    );
    let block_seq = next(&mut seq);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: block_seq,
            block: ContentBlock::ToolProgress {
                call_id: "c-scan".to_owned(),
                text: "扫描 1 / 3".to_owned(),
            },
        },
    );

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains(r#"● scan("a")"#), "{text}");
    assert!(text.contains("└ 扫描 1 / 3"), "{text}");

    let block_seq = next(&mut seq);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: block_seq,
            block: ContentBlock::ToolProgress {
                call_id: "c-scan".to_owned(),
                text: "扫描 3 / 3".to_owned(),
            },
        },
    );
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("└ 扫描 3 / 3"), "后帧覆盖前帧: {text}");
    assert!(!text.contains("扫描 1 / 3"), "{text}");
    let theme = Theme::default();
    let dot = |head: &str| {
        let y = snapshot
            .rows
            .iter()
            .position(|row| row.text.contains(head))
            .unwrap_or_else(|| panic!("{head} missing: {}", snapshot.text()))
            as u16;
        let row = &snapshot.rows[usize::from(y)].text;
        let byte = row.find('●').expect("dot");
        let x = row[..byte].width() as u16;
        snapshot.style_at(x, y).and_then(|style| style.fg)
    };
    assert_eq!(dot("● scan"), Some(theme.warning), "过程帧还没终结");

    let block_seq = next(&mut seq);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: block_seq,
            block: ContentBlock::ToolResult {
                call_id: "c-scan".to_owned(),
                output: "扫描完成，共 3 项".to_owned(),
                is_error: false,
            },
        },
    );
    let mut ui = chat_ui(&shell);
    let snapshot = render(&mut ui, &shell, 100, 30, 1_000).snapshot();
    let text = snapshot.text();
    assert!(text.contains(r#"● scan("a")"#), "标题不随进度改写: {text}");
    assert!(text.contains("└ 扫描完成，共 3 项"), "{text}");
    assert!(!text.contains("扫描 3 / 3"), "终态取代过程帧: {text}");
}

/// 工具名固定取亮橙：状态只由点表达，名字不跟着变色
#[test]
fn the_tool_name_takes_the_tool_color() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let y = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("● bash"))
        .expect("tool header") as u16;
    let row = &snapshot.rows[usize::from(y)].text;
    let x = row.find("bash").expect("tool name");
    let x = row[..x].width() as u16;
    assert_eq!(
        snapshot.style_at(x, y).and_then(|style| style.fg),
        Some(Theme::default().tool)
    );
}
