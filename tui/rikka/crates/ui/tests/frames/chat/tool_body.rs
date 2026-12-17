//! 工具卡里的结果体：折叠预览、展开、换行与行上限，卡内 diff 块

use crate::support::*;

#[test]
fn tool_result_without_a_call_falls_back_to_a_body_line() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 400;
    let turn = TurnId::new("t-orphan");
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
            block: ContentBlock::ToolResult {
                call_id: "c-gone".to_owned(),
                output: "stale output".to_owned(),
                is_error: false,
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
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("└ stale output"), "{text}");
}

#[test]
fn expanded_tool_card_shows_every_line_under_the_cap() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 800;
    let turn = TurnId::new("t-log");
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
            block: ContentBlock::ToolCall {
                call_id: "c-log".to_owned(),
                name: "bash".to_owned(),
                arguments: "{\"cmd\":\"seq 50\"}".to_owned(),
                key_field: None,
            },
        },
    );
    let output = (1..=50)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::ToolResult {
                call_id: "c-log".to_owned(),
                output,
                is_error: false,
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
    let frame = render(&mut ui, &shell, 100, 100, 1_000);
    let hit = frame
        .hits()
        .iter()
        .filter(|hit| hit.id == s1("tool:call:c-log"))
        .last()
        .cloned()
        .expect("log card row");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,
            count: 1,
        }],
    );
    let text = render(&mut ui, &shell, 100, 100, 2_000).snapshot().text();
    assert!(text.contains("line 50"), "{text}");
}

#[test]
fn a_diff_renders_inside_the_tool_card() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let session = seed_chat(&mut shell);
    let mut seq = 30;
    let turn = TurnId::new("t-diff");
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
            block: ContentBlock::ToolCall {
                call_id: "c-diff".to_owned(),
                name: "edit".to_owned(),
                arguments: "{\"path\":\"src/main.rs\"}".to_owned(),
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
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::ToolResult {
                call_id: "c-diff".to_owned(),
                output: "ok".to_owned(),
                is_error: false,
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
            block: ContentBlock::Diff {
                call_id: Some("c-diff".to_owned()),
                path: "src/main.rs".to_owned(),
                patch: "@@ -1,2 +1,2 @@\n-old();\n+new();".to_owned(),
                status: DiffStatus::Modified,
                additions: Some(1),
                deletions: Some(1),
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
    let frame = render(&mut ui, &shell, 100, 41, 1_000);
    let collapsed = frame.snapshot().text();
    assert!(
        collapsed.contains("● edit({\"path\":\"src/main.rs\"})"),
        "{collapsed}"
    );
    assert!(
        !collapsed.contains("± src/main.rs"),
        "diff summary waits for expansion: {collapsed}"
    );
    assert!(
        !collapsed.contains("+new();"),
        "diff body stays folded: {collapsed}"
    );

    let hit = frame
        .hits()
        .iter()
        .filter(|region| region.id.starts_with(&s1("tool:")))
        .last()
        .cloned()
        .expect("tool card must be hittable");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,
            count: 1,
        }],
    );

    let frame = render(&mut ui, &shell, 100, 41, 2_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("± src/main.rs · 修改 (+1 -1)"), "{text}");
    assert!(text.contains("+new();"), "expanded diff body: {text}");
    let card = Some(Theme::default().tool_background);
    let last = (0..snapshot.height)
        .find(|y| snapshot.row(*y).is_some_and(|row| row.contains("+new();")))
        .expect("diff line");
    assert_eq!(
        snapshot.style_at(4, last).and_then(|style| style.bg),
        card,
        "the diff body sits on the tool card"
    );
    let removed = (0..snapshot.height)
        .find(|y| snapshot.row(*y).is_some_and(|row| row.contains("-old();")))
        .expect("removed line");
    assert_eq!(
        snapshot.style_at(4, removed).and_then(|style| style.bg),
        card,
        "every diff line shares the tool card"
    );
}

#[test]
fn a_multiline_result_marks_the_collapsed_preview() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 1_100;
    push_tool_turn(
        &mut shell,
        &mut seq,
        &session,
        "t-preview",
        "c-preview",
        "first line\nsecond line",
    );

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("└ first line…"), "{text}");
}

#[test]
fn expanded_tool_card_wraps_a_long_result_line() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 1_300;
    let output = (1..=40)
        .map(|index| format!("token{index:02}"))
        .collect::<Vec<_>>()
        .join(" ");
    push_tool_turn(&mut shell, &mut seq, &session, "t-wrap", "c-wrap", &output);

    let mut ui = chat_ui(&shell);
    let _ = render(&mut ui, &shell, 100, 80, 1_000);
    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-wrap"))]);
    let frame = render(&mut ui, &shell, 100, 80, 2_000);
    let snapshot = frame.snapshot();
    let first = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("token01"))
        .unwrap_or_else(|| panic!("head token missing: {}", snapshot.text()));
    let last = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("token40"))
        .unwrap_or_else(|| panic!("tail token missing: {}", snapshot.text()));
    assert!(
        last > first,
        "the long result line must wrap: {}",
        snapshot.text()
    );
    assert!(
        row_hits(&frame, "tool-all:").is_empty() && row_hits(&frame, "tool-less:").is_empty(),
        "the two-state card has no show-all or show-less rows"
    );
}

#[test]
fn expanding_a_tool_card_shows_every_line_under_the_cap() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 1_500;
    let output = (1..=200)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    push_tool_turn(
        &mut shell, &mut seq, &session, "t-expand", "c-expand", &output,
    );

    let mut ui = chat_ui(&shell);
    let _ = render(&mut ui, &shell, 100, 400, 1_000);
    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-expand"))]);
    let frame = render(&mut ui, &shell, 100, 400, 2_000);
    let text = frame.snapshot().text();
    assert!(text.contains("line 1"), "{text}");
    assert!(text.contains("line 200"), "{text}");

    // 整卡点击直接回到折叠态
    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-expand"))]);
    let frame = render(&mut ui, &shell, 100, 400, 3_000);
    let text = frame.snapshot().text();
    assert!(text.contains("└ line 1…"), "{text}");
    assert!(!text.contains("line 200"), "{text}");
}
