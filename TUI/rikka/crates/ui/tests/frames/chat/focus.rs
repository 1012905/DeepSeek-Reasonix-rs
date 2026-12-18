//! 消息聚焦与请求竖线

use crate::support::*;

#[test]
fn the_user_bar_stays_thick_while_the_focus_moves() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    for id in [s1("message:t-1:0"), s1("message:t-1:1")] {
        assert!(
            frame.hits().iter().any(|hit| hit.id == id),
            "消息整块可点: {id} 不在命中区里"
        );
    }

    let initial = frame.snapshot().text();
    assert!(
        initial.contains("▌ 你好，布局"),
        "用户消息一开始就是粗竖条: {initial}"
    );

    ui.dispatch(&shell.state, &[click_once(&s1("message:t-1:0"))]);
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(
        text.contains("▌ 你好，布局"),
        "聚焦不改变用户消息的竖条: {text}"
    );

    ui.dispatch(&shell.state, &[click_once(&s1("message:t-1:1"))]);
    let text = render(&mut ui, &shell, 100, 30, 3_000).snapshot().text();
    assert!(
        text.contains("▌ 你好，布局") && text.contains("▌ 先定骨架"),
        "焦点要跟着被点的消息走: {text}"
    );

    ui.dispatch(&shell.state, &[click_once(&s1("copy:t-1"))]);
    let text = render(&mut ui, &shell, 100, 30, 4_000).snapshot().text();
    assert!(
        text.contains("▌ 你好，布局") && !text.contains("▌ 先定骨架"),
        "取消聚焦只收起模型侧竖条: {text}"
    );

    // 点消息以外的文字同样算点了别处
    ui.dispatch(&shell.state, &[click_once(&s1("message:t-1:0"))]);
    let frame = render(&mut ui, &shell, 100, 30, 5_000);
    assert!(frame.snapshot().text().contains("▌ 你好，布局"));
    click_at(&mut ui, &shell, &frame, 10, 1);
    let text = render(&mut ui, &shell, 100, 30, 6_000).snapshot().text();
    assert!(
        text.contains("▌ 你好，布局"),
        "点消息以外的文字不影响用户消息的竖条: {text}"
    );
}

#[test]
fn a_request_rail_stops_where_the_next_request_begins() {
    let mut shell = shell(full_caps().with(caps::CHAT_REASONING));
    let session = seed_chat(&mut shell);
    let mut seq = 300;
    let turn = TurnId::new("t-2");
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
            text: "再想一次".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    for block in [
        ContentBlock::Thinking {
            segment: "s-2".to_owned(),
            text: "先看投影".to_owned(),
            elapsed_ms: Some(1_500),
        },
        ContentBlock::Text {
            text: "第一段正文".to_owned(),
        },
        ContentBlock::ToolCall {
            call_id: "c-2".to_owned(),
            name: "bash".to_owned(),
            arguments: "{\"cmd\":\"true\"}".to_owned(),
            key_field: None,
        },
        ContentBlock::ToolResult {
            call_id: "c-2".to_owned(),
            output: "ok".to_owned(),
            is_error: false,
        },
        ContentBlock::Text {
            text: "第二段正文".to_owned(),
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
            ended_at_ms: None,
            session,
            turn,
            usage: None,
        },
    );

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 36, 1_000);

    // 第一段请求：思考、正文、工具卡共用 t-2:1 这根竖线
    ui.dispatch(&shell.state, &[click_once(&s1("message:t-2:1"))]);
    let frame = render(&mut ui, &shell, 100, 36, 2_000);
    let snapshot = frame.snapshot();
    let row = |needle: &str| {
        snapshot
            .rows
            .iter()
            .map(|row| row.text.as_str())
            .find(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing: {}", snapshot.text()))
    };
    assert!(
        row("再想一次").starts_with("  ▌"),
        "用户消息保留自己的粗竖条，不并进模型的请求线: {}",
        row("再想一次")
    );
    for needle in ["Thought for 1s", "第一段正文", "● bash({\"cmd\":\"true\"})"] {
        assert!(
            row(needle).starts_with("  ▌"),
            "一次请求里的思考、正文与工具卡要串成一条竖线: {} => {}",
            needle,
            row(needle)
        );
    }
    // 模型竖线取亮黄；用户消息那根仍是自己的紫条
    let theme = Theme::default();
    let rail_color = |needle: &str| {
        let y = snapshot
            .rows
            .iter()
            .position(|row| row.text.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing")) as u16;
        snapshot.style_at(2, y).and_then(|style| style.fg)
    };
    assert_eq!(
        rail_color("第一段正文"),
        Some(theme.rail),
        "模型请求的竖线要取很亮的黄"
    );
    assert_eq!(
        rail_color("再想一次"),
        Some(theme.user),
        "用户消息的竖条不跟着变"
    );
    assert!(
        !row("第二段正文").contains('▌'),
        "工具结果回灌后的正文属于下一次请求，竖线要断开: {}",
        row("第二段正文")
    );

    // 第二次请求：只有它自己那段正文
    ui.dispatch(&shell.state, &[click_once(&s1("message:t-2:4"))]);
    let frame = render(&mut ui, &shell, 100, 36, 3_000);
    let snapshot = frame.snapshot();
    let row = |needle: &str| {
        snapshot
            .rows
            .iter()
            .map(|row| row.text.as_str())
            .find(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing: {}", snapshot.text()))
    };
    assert!(
        row("第二段正文").starts_with("  ▌"),
        "第二次请求要有自己的竖线: {}",
        row("第二段正文")
    );
    for needle in ["Thought for 1s", "第一段正文", "● bash({\"cmd\":\"true\"})"] {
        assert!(
            !row(needle).contains('▌'),
            "焦点只落在第二次请求，前一条要收起来: {} => {}",
            needle,
            row(needle)
        );
    }
}

#[test]
fn expanding_a_card_also_focuses_its_request() {
    let mut shell = shell(full_caps().with(caps::CHAT_REASONING));
    let session = seed_chat(&mut shell);
    let mut seq = 300;
    let turn = TurnId::new("t-2");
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
            text: "再想一次".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    for block in [
        ContentBlock::Thinking {
            segment: "s-2".to_owned(),
            text: "先看投影".to_owned(),
            elapsed_ms: Some(1_500),
        },
        ContentBlock::Text {
            text: "第一段正文".to_owned(),
        },
        ContentBlock::ToolCall {
            call_id: "c-2".to_owned(),
            name: "bash".to_owned(),
            arguments: "{\"cmd\":\"true\"}".to_owned(),
            key_field: None,
        },
        ContentBlock::ToolResult {
            call_id: "c-2".to_owned(),
            output: "第一行\n第二行".to_owned(),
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
            ended_at_ms: None,
            session,
            turn,
            usage: None,
        },
    );

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 40, 1_000);

    // 点思考块：既展开，也把竖线落到它所属的那次请求
    ui.dispatch(&shell.state, &[click_once(&s1("thinking:think:s-2"))]);
    let frame = render(&mut ui, &shell, 100, 40, 2_000);
    let snapshot = frame.snapshot();
    let row = |needle: &str| {
        snapshot
            .rows
            .iter()
            .map(|row| row.text.as_str())
            .find(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing: {}", snapshot.text()))
    };
    for needle in ["Thought for 1s", "第一段正文", "● bash({\"cmd\":\"true\"})"] {
        assert!(
            row(needle).starts_with("  ▌"),
            "点思考块要聚焦整次请求: {} => {}",
            needle,
            row(needle)
        );
    }

    // 点工具卡：展开后的结果行仍挂在同一根竖线上
    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-2"))]);
    let frame = render(&mut ui, &shell, 100, 40, 3_000);
    let snapshot = frame.snapshot();
    let row = |needle: &str| {
        snapshot
            .rows
            .iter()
            .map(|row| row.text.as_str())
            .find(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing: {}", snapshot.text()))
    };
    assert!(
        row("第二行").starts_with("  ▌"),
        "展开后的结果行也挂在同一根竖线上: {}",
        row("第二行")
    );

    // 点落款按钮：不含竖条的命中区仍取消聚焦
    ui.dispatch(&shell.state, &[click_once(&s1("copy:t-2"))]);
    let frame = render(&mut ui, &shell, 100, 40, 4_000);
    let snapshot = frame.snapshot();
    let row = |needle: &str| {
        snapshot
            .rows
            .iter()
            .map(|row| row.text.as_str())
            .find(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing: {}", snapshot.text()))
    };
    assert!(
        !row("第一段正文").contains('▌') && !row("第二行").contains('▌'),
        "点落款按钮要取消请求聚焦: {} / {}",
        row("第一段正文"),
        row("第二行")
    );
}

#[test]
fn escape_clears_the_focused_message_before_leaving_the_chat() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[click_once(&s1("message:t-1:1"))]);
    let focused = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(focused.contains("▌ 先定骨架"), "{focused}");

    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(!text.contains("▌ 先定骨架"), "Esc 先收掉消息聚焦: {text}");
    assert!(
        text.contains("▌ 你好，布局"),
        "用户消息的竖条不随聚焦变化: {text}"
    );
    assert!(
        text.contains("你好，布局"),
        "对话屏不能被 Esc 直接关掉: {text}"
    );
}
