//! 思考块

use crate::support::*;

/// 思考块的四态：流式折叠 3 行预览、展开全文、落定只留标题、展开态跨流式保留
#[test]
fn thinking_block_streams_a_preview_and_settles_to_one_line() {
    let mut shell = shell(full_caps().with(caps::CHAT_REASONING));
    let session = SessionId::new("s-think");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "思考".to_owned(),
                cwd: None,
                status: SessionStatus::Working,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");
    let turn = TurnId::new("t-1");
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
            text: "写一个贪吃蛇".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Thinking {
                segment: "seg-1".to_owned(),
                text: "The user wants a Snake game. I should create a complete, playable Snake game.\n- Keyboard controls (arrow keys + WASD)\n- Score tracking\n- Speed increases as you eat".to_owned(),
                elapsed_ms: None,
            },
        },
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 10_500);
    let streaming = frame.snapshot().text();
    assert!(streaming.contains("Thought for…"), "{streaming}");
    assert!(
        streaming.contains("│ …- Keyboard controls (arrow keys + WASD)"),
        "preview must mark the dropped head: {streaming}"
    );
    assert!(
        streaming.contains("│ - Speed increases as you eat"),
        "preview must follow the newest line: {streaming}"
    );
    assert_eq!(
        streaming
            .lines()
            .filter(|line| line.starts_with("      │ "))
            .count(),
        3,
        "{streaming}"
    );
    assert!(
        !streaming.contains("The user wants"),
        "folded preview must not paint the head: {streaming}"
    );

    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&chat_id(&session, "thinking:")))
        .cloned()
        .expect("thinking rows must be hittable");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id.clone(),
            action: None,

            count: 1,
        }],
    );
    let expanded = render(&mut ui, &shell, 100, 30, 10_600).snapshot().text();
    assert!(
        expanded.contains("The user wants a Snake game"),
        "expanded body must show the whole text: {expanded}"
    );
    assert!(expanded.contains("Thought for…"), "{expanded}");
    assert!(
        !expanded.contains("      │ "),
        "expanded body drops the preview bar: {expanded}"
    );

    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Thinking {
                segment: "seg-1".to_owned(),
                text: String::new(),
                elapsed_ms: Some(5_000),
            },
        },
    );
    let closed = render(&mut ui, &shell, 100, 30, 15_000).snapshot().text();
    assert!(
        closed.contains("Thought for 5s"),
        "收尾帧一到就落定，不等下一条正文: {closed}"
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn: turn.clone(),
            usage: None,
        },
    );
    let settled = render(&mut ui, &shell, 100, 30, 15_500).snapshot().text();
    assert!(settled.contains("Thought for 5s"), "{settled}");
    assert!(
        settled.contains("The user wants a Snake game"),
        "expansion must survive the stream: {settled}"
    );

    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        }],
    );
    let folded = render(&mut ui, &shell, 100, 30, 15_600).snapshot().text();
    assert!(folded.contains("Thought for 5s"), "{folded}");
    assert!(
        !folded.contains("The user wants"),
        "folded row must keep the body hidden: {folded}"
    );
}

/// 不足 1 秒的耗时也要留痕，不能被当成「未提供」吞掉
#[test]
fn sub_second_thinking_duration_is_shown() {
    let mut shell = shell(full_caps().with(caps::CHAT_REASONING));
    let session = SessionId::new("s-think-fast");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "快思考".to_owned(),
                cwd: None,
                status: SessionStatus::Working,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");
    let turn = TurnId::new("t-1");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Thinking {
                segment: "seg-1".to_owned(),
                text: "quick".to_owned(),
                elapsed_ms: None,
            },
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Thinking {
                segment: "seg-1".to_owned(),
                text: String::new(),
                elapsed_ms: Some(500),
            },
        },
    );
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 10_500).snapshot().text();
    assert!(text.contains("Thought for <1s"), "{text}");
}

/// 收尾帧排在正文之后（真实适配器的时序）：屏幕仍只有一个思考块
#[test]
fn thinking_timing_after_the_reply_does_not_create_a_second_block() {
    fn push(
        shell: &mut Shell,
        seq: &mut u64,
        session: &SessionId,
        turn: &TurnId,
        block: ContentBlock,
    ) {
        let next = Seq(*seq + 1);
        apply(
            shell,
            seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: next,
                block,
            },
        );
    }

    let mut shell = shell(full_caps().with(caps::CHAT_REASONING));
    let session = SessionId::new("s-think-late");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "迟到的耗时".to_owned(),
                cwd: None,
                status: SessionStatus::Working,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");
    let turn = TurnId::new("t-1");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    push(
        &mut shell,
        &mut seq,
        &session,
        &turn,
        ContentBlock::Thinking {
            segment: "seg-1".to_owned(),
            text: "a".to_owned(),
            elapsed_ms: None,
        },
    );
    push(
        &mut shell,
        &mut seq,
        &session,
        &turn,
        ContentBlock::Text {
            text: "reply".to_owned(),
        },
    );
    push(
        &mut shell,
        &mut seq,
        &session,
        &turn,
        ContentBlock::Thinking {
            segment: "seg-1".to_owned(),
            text: String::new(),
            elapsed_ms: Some(8_000),
        },
    );
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 10_500).snapshot().text();
    assert!(text.contains("Thought for 8s"), "{text}");
    assert_eq!(
        text.matches("Thought for").count(),
        1,
        "不能出现第二个思考块: {text}"
    );
}

/// 思考标题贴着正文，思考结束与助手正文之间空一行
#[test]
fn thinking_body_hugs_the_header_and_gaps_before_the_reply() {
    let mut shell = shell(full_caps().with(caps::CHAT_REASONING));
    let session = SessionId::new("s-gap");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "间距".to_owned(),
                cwd: None,
                status: SessionStatus::Working,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");
    let turn = TurnId::new("t-1");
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
            text: "你会干嘛".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Thinking {
                segment: "seg-1".to_owned(),
                text: "The user is asking about capabilities.".to_owned(),
                elapsed_ms: None,
            },
        },
    );
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 10_500);
    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&chat_id(&session, "thinking:")))
        .cloned()
        .expect("thinking row must be hittable");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id.clone(),
            action: None,

            count: 1,
        }],
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: "我是一个编程助手。".to_owned(),
            },
        },
    );
    let text = render(&mut ui, &shell, 100, 30, 11_000).snapshot().text();
    let lines: Vec<&str> = text.lines().collect();
    let header = lines
        .iter()
        .position(|line| line.contains("Thought for"))
        .expect("settled header");
    assert!(
        lines[header].contains("Thought for…"),
        "耗时没回填前标题用省略号占位: {text}"
    );
    assert!(
        lines[header + 1].contains("The user is asking"),
        "body must hug the header: {text}"
    );
    let body = lines
        .iter()
        .position(|line| line.contains("The user is asking"))
        .expect("body");
    assert!(
        is_blank_content(lines[body + 1]),
        "thinking body needs a blank line before the reply: {text}"
    );
    assert!(
        lines[body + 2].contains("我是一个编程助手"),
        "reply must follow the gap: {text}"
    );

    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        }],
    );
    let folded = render(&mut ui, &shell, 100, 30, 11_100).snapshot().text();
    let lines: Vec<&str> = folded.lines().collect();
    let header = lines
        .iter()
        .position(|line| line.contains("Thought for"))
        .expect("settled header");
    assert!(
        is_blank_content(lines[header + 1]),
        "folded thinking also needs a blank line before the reply: {folded}"
    );
    assert!(
        lines[header + 2].contains("我是一个编程助手"),
        "reply must follow the folded gap: {folded}"
    );
}

/// 思考块跟工具卡同一套卡片规则：折叠态只亮悬停，移开指针暗回去，展开态常驻
#[test]
fn thinking_block_lights_up_on_hover_and_stays_lit_when_expanded() {
    let mut shell = shell(full_caps().with(caps::CHAT_REASONING));
    let session = SessionId::new("s-think-card");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "思考卡".to_owned(),
                cwd: None,
                status: SessionStatus::Working,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");
    let turn = TurnId::new("t-1");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    // 落定的思考块：正文多行，展开后卡身明显变高
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Thinking {
                segment: "seg-1".to_owned(),
                text: "first line\nsecond line\nthird line\nfourth line".to_owned(),
                elapsed_ms: Some(1_000),
            },
        },
    );

    let mut ui = chat_ui(&shell);
    let band = Some(Theme::default().tool_background);
    // 卡的范围与命中 id 都从命中区取：卡内每一行都发同一个 id
    let card = |frame: &Frame| {
        let hits: Vec<_> = frame
            .hits()
            .iter()
            .filter(|hit| hit.id.starts_with(&chat_id(&session, "thinking:")))
            .collect();
        let first = hits.iter().map(|hit| hit.rect.y).min().expect("card rows");
        let last = hits
            .iter()
            .map(|hit| hit.rect.y + hit.rect.height - 1)
            .max()
            .expect("card rows");
        (first, last, hits[0].rect.x, hits[0].id.clone())
    };
    let bg =
        |frame: &Frame, x: u16, y: u16| frame.snapshot().style_at(x, y).and_then(|style| style.bg);

    let frame = render(&mut ui, &shell, 100, 30, 10_500);
    let (first, last, x, id) = card(&frame);
    for y in first..=last {
        assert_ne!(bg(&frame, x, y), band, "折叠态融进正文：row {y}");
    }

    ui.dispatch(&shell.state, &[Effect::Hover(Some(id.clone()))]);
    let frame = render(&mut ui, &shell, 100, 30, 10_600);
    let (first, last, x, _) = card(&frame);
    for y in first..=last {
        assert_eq!(bg(&frame, x, y), band, "悬停时整块亮起来：row {y}");
        // 卡左边界与正文缩进对齐：左边那两列留给竖条与页边距，不跟卡一起亮
        for left in [x - 1, x - 2] {
            assert_ne!(bg(&frame, left, y), band, "卡外那列不铺底色：{left}/{y}");
        }
    }
    assert_ne!(bg(&frame, x, last + 1), band, "卡后留白不跟着铺底色");

    ui.dispatch(&shell.state, &[Effect::Hover(None)]);
    let frame = render(&mut ui, &shell, 100, 30, 10_700);
    let (first, last, x, _) = card(&frame);
    for y in first..=last {
        assert_ne!(bg(&frame, x, y), band, "移开指针后暗回去：row {y}");
    }

    ui.dispatch(&shell.state, &[click_once(&id)]);
    let frame = render(&mut ui, &shell, 100, 30, 10_800);
    let (first, last, x, _) = card(&frame);
    for y in first..=last {
        assert_eq!(bg(&frame, x, y), band, "展开态常驻底色：row {y}");
    }
    assert!(
        frame.snapshot().text().contains("fourth line"),
        "点开要铺开全部正文: {}",
        frame.snapshot().text()
    );
}
