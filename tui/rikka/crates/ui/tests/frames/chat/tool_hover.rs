//! 工具卡的命中身份与悬停底色

use crate::support::*;

#[test]
fn tool_card_lights_up_on_hover_and_stays_lit_while_expanded() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 1_700;
    // 两行结果才有第二态：一行的卡不登记卡级点击，下面另有用例
    push_tool_turn(
        &mut shell,
        &mut seq,
        &session,
        "t-hover",
        "c-hover",
        "first line\nsecond line",
    );
    let mut ui = chat_ui(&shell);
    let band = Some(Theme::default().tool_background);
    // 卡的范围与命中的 id 都从命中区取：卡内每一行都发同一个 id
    let card = |frame: &Frame| {
        let hits: Vec<_> = frame
            .hits()
            .iter()
            .filter(|hit| hit.id.starts_with(&s1("tool:call:c-hover")))
            .collect();
        let first = hits.iter().map(|hit| hit.rect.y).min().expect("card rows");
        let last = hits.iter().map(|hit| hit.rect.y).max().expect("card rows");
        (first, last, hits[0].rect.x, hits[0].id.clone())
    };
    let bg =
        |frame: &Frame, x: u16, y: u16| frame.snapshot().style_at(x, y).and_then(|style| style.bg);

    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let (first, last, x, id) = card(&frame);
    for y in first..=last {
        assert_ne!(bg(&frame, x, y), band, "折叠态融进正文：row {y}");
    }

    ui.dispatch(&shell.state, &[Effect::Hover(Some(id.clone()))]);
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    for y in first..=last {
        assert_eq!(bg(&frame, x, y), band, "悬停时整卡亮起来：row {y}");
        // 卡左边界与正文缩进对齐：左边那两列留给竖条与页边距，不跟卡一起亮
        for left in [x - 1, x - 2] {
            assert_ne!(bg(&frame, left, y), band, "卡外那列不铺底色：{left}/{y}");
        }
    }
    assert_ne!(bg(&frame, x, last + 1), band, "卡后留白不跟着铺底色");

    ui.dispatch(&shell.state, &[Effect::Hover(None)]);
    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    let (first, last, x, _) = card(&frame);
    for y in first..=last {
        assert_ne!(bg(&frame, x, y), band, "移开指针后暗回去：row {y}");
    }

    ui.dispatch(&shell.state, &[click_once(&id)]);
    let frame = render(&mut ui, &shell, 100, 30, 4_000);
    let (first, last, x, _) = card(&frame);
    for y in first..=last {
        assert_eq!(bg(&frame, x, y), band, "展开态常驻底色：row {y}");
    }
}

#[test]
fn a_card_with_nothing_more_to_show_does_not_respond_to_clicks() {
    // seed_chat 的工具卡参数没被截断、结果只有一行 “ok”：展开与折叠一模一样
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    assert!(
        row_hits(&frame, &s1("tool:")).is_empty(),
        "没有第二态的卡不该登记命中区"
    );

    // 点标题所在那一行：卡没有任何变化，也不会补出参数原文
    let y = frame
        .snapshot()
        .rows
        .iter()
        .position(|row| row.text.contains("● bash"))
        .expect("tool header") as u16;
    let before = frame.snapshot().text();
    click_at(&mut ui, &shell, &frame, 3, y);
    let after = render(&mut ui, &shell, 100, 30, 2_000);
    assert_eq!(after.snapshot().text(), before, "点它只该什么都不发生");
    assert!(
        row_hits(&after, &s1("tool:")).is_empty(),
        "重绘后仍不该有命中区"
    );
}

#[test]
fn hovering_one_single_state_card_lights_only_it() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 1_700;
    // 同一请求里两张单行结果卡：都没有第二态，点击落到同一条消息命中区
    let turn = TurnId::new("t-flat");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    for call in ["c-flat-1", "c-flat-2"] {
        for block in [
            ContentBlock::ToolCall {
                call_id: call.to_owned(),
                name: "bash".to_owned(),
                arguments: "{\"cmd\":\"run\"}".to_owned(),
                key_field: None,
            },
            ContentBlock::ToolResult {
                call_id: call.to_owned(),
                output: "Already up to date.".to_owned(),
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
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let headers: Vec<u16> = frame
        .snapshot()
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.text.contains("● bash({\"cmd\":\"run\"})"))
        .map(|(y, _)| y as u16)
        .collect();
    assert_eq!(
        headers.len(),
        2,
        "两张卡都要在屏上: {}",
        frame.snapshot().text()
    );

    // 点击仍是同一条消息命中区；悬停身份逐卡分开，指针落在哪张卡就只亮哪张
    let hit = |y: u16| {
        frame
            .hits()
            .iter()
            .find(|hit| hit.id.starts_with(&s1("message:")) && hit.rect.y == y)
            .unwrap_or_else(|| panic!("missing message hit on row {y}"))
    };
    let first = hit(headers[0]);
    let second = hit(headers[1]);
    assert_eq!(first.id, second.id, "同一请求的单态卡共用消息点击区");
    let first_hover = first.hover.clone().expect("单态卡也要有悬停身份");
    let second_hover = second.hover.clone().expect("单态卡也要有悬停身份");
    assert_ne!(first_hover, second_hover, "悬停身份逐卡分开");
    assert!(first_hover.ends_with("tool:call:c-flat-1"));
    assert!(second_hover.ends_with("tool:call:c-flat-2"));

    let band = Some(Theme::default().tool_background);
    let bg =
        |frame: &Frame, x: u16, y: u16| frame.snapshot().style_at(x, y).and_then(|style| style.bg);
    let x = first.rect.x + 2;
    ui.dispatch(&shell.state, &[Effect::Hover(Some(first_hover))]);
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    for y in [headers[0], headers[0] + 1] {
        assert_eq!(bg(&frame, x, y), band, "指针下这张卡亮起来: row {y}");
    }
    for y in [headers[1], headers[1] + 1] {
        assert_ne!(bg(&frame, x, y), band, "旁边这张不跟着亮: row {y}");
    }

    // 指针移到第二张：第一张暗回去，第二张亮起来
    ui.dispatch(&shell.state, &[Effect::Hover(Some(second_hover))]);
    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    for y in [headers[0], headers[0] + 1] {
        assert_ne!(bg(&frame, x, y), band, "第一张暗回去: row {y}");
    }
    for y in [headers[1], headers[1] + 1] {
        assert_eq!(bg(&frame, x, y), band, "第二张亮起来: row {y}");
    }
}
