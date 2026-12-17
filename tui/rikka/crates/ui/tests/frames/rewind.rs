//! 回退入口：命令补全、回合落款按钮与浮层列表

use crate::support::*;

fn complete_turn(shell: &mut Shell, seq: &mut u64, turn: &str, text: &str) {
    let session = SessionId::new("s-1");
    let turn = TurnId::new(turn);
    apply(
        shell,
        seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        shell,
        seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: text.to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(*seq + 1);
    apply(
        shell,
        seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: format!("回复 {text}"),
            },
        },
    );
    apply(
        shell,
        seq,
        AdapterEvent::TurnCompleted {
            session,
            turn,
            usage: None,
            ended_at_ms: None,
        },
    );
}

#[test]
fn the_rewind_button_opens_the_list_with_that_turn_preselected() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_REWIND));
    let session = seed_chat(&mut shell);
    let mut seq = next_seq(&shell, &session);
    complete_turn(&mut shell, &mut seq, "t-2", "第二轮");
    complete_turn(&mut shell, &mut seq, "t-3", "第三轮");

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 110, 34, 0);
    let actions = press(
        &mut ui,
        &shell,
        click_once(&format!("{}:rewind:t-1", session.as_str())),
    );
    let [UiAction::OpenRewind { at: Some(at), .. }] = actions.as_slice() else {
        panic!("expected OpenRewind, got {actions:?}");
    };
    assert_eq!(at, &TurnId::new("t-1"));

    ui.open_rewind(&shell.state, &session, Some(at.clone()));
    let text = render(&mut ui, &shell, 110, 34, 1).snapshot().text();
    assert!(text.contains("回退对话"), "{text}");
    assert!(
        text.contains("将删除 3 轮"),
        "preselect must pick t-1: {text}"
    );
    assert!(text.contains("第三轮"), "{text}");
    assert!(text.contains("你好，布局"), "{text}");

    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Rewind { at, .. }] if at == &TurnId::new("t-1")
        ),
        "{actions:?}"
    );
}

#[test]
fn the_footer_rewinds_the_selected_turn_and_the_border_close_dismisses() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_REWIND));
    let session = seed_chat(&mut shell);
    let mut seq = next_seq(&shell, &session);
    complete_turn(&mut shell, &mut seq, "t-2", "第二轮");

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 110, 34, 0);
    ui.open_rewind(&shell.state, &session, None);
    let frame = render(&mut ui, &shell, 110, 34, 1);
    let rewind = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "rewind:confirm")
        .cloned()
        .expect("底栏回退必须可点");
    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: rewind.id,
            action: rewind.action,
            count: 1,
        },
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::Rewind { .. }]),
        "{actions:?}"
    );

    ui.open_rewind(&shell.state, &session, None);
    let frame = render(&mut ui, &shell, 110, 34, 2);
    let close = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "rewind:close")
        .cloned()
        .expect("上边框的 esc 必须可点");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: close.id,
            action: close.action,
            count: 1,
        },
    );
    let frame = render(&mut ui, &shell, 110, 34, 3);
    assert!(
        !frame.hits().iter().any(|hit| hit.id == "rewind-panel"),
        "点关闭后回退窗口应收起"
    );
}

#[test]
fn neither_the_command_nor_the_footer_button_shows_without_the_capability() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in ['/', 'r', 'e', 'w'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(!frame.snapshot().text().contains("/rewind"));
    assert!(
        !frame
            .hits()
            .iter()
            .any(|hit| hit.id == format!("{}:rewind:t-1", session.as_str()))
    );
}

#[test]
fn the_rewind_button_is_hidden_while_the_session_runs() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_REWIND));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    assert!(
        frame
            .hits()
            .iter()
            .any(|hit| hit.id == format!("{}:rewind:t-1", session.as_str())),
        "idle sessions expose the button"
    );

    working(&mut shell);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        !frame
            .hits()
            .iter()
            .any(|hit| hit.id == format!("{}:rewind:t-1", session.as_str())),
        "running sessions must not expose the button, even when rows are reused"
    );
}

#[test]
fn help_lists_rewind_only_when_the_adapter_rewinds() {
    let rich = shell(full_caps().with(caps::SESSIONS_REWIND));
    let mut ui = Ui::new();
    ui.show(Screen::Help);
    let text = render(&mut ui, &rich, 110, 34, 0).snapshot().text();
    assert!(text.contains("/rewind"), "{text}");

    let gated = shell(full_caps());
    let mut ui = Ui::new();
    ui.show(Screen::Help);
    let text = render(&mut ui, &gated, 110, 34, 0).snapshot().text();
    assert!(!text.contains("/rewind"), "{text}");
}

#[test]
fn hovering_the_rewind_confirm_keeps_the_solid_block_whole() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_REWIND));
    let session = seed_chat(&mut shell);
    let mut seq = next_seq(&shell, &session);
    complete_turn(&mut shell, &mut seq, "t-2", "第二轮");

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 110, 34, 0);
    ui.open_rewind(&shell.state, &session, None);
    let frame = render(&mut ui, &shell, 110, 34, 1);
    let button = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "rewind:confirm")
        .cloned()
        .expect("底栏回退必须可点");
    let theme = Theme::default();
    assert_eq!(
        button.rect.width, 8,
        "「↵ 回退」六列，两侧各留一列: {button:?}"
    );
    for x in button.rect.x..button.rect.right() {
        assert_eq!(
            frame
                .snapshot()
                .style_at(x, button.rect.y)
                .and_then(|style| style.bg),
            Some(theme.warning),
            "常态实心块要铺满整条命中区: x={x}"
        );
    }

    ui.dispatch(&shell.state, &[Effect::Hover(Some(button.id.clone()))]);
    let frame = render(&mut ui, &shell, 110, 34, 2);
    let hover = theme.solid_hover(theme.warning);
    assert_ne!(hover, theme.warning, "悬停要给出一档可辨的反馈");
    for x in button.rect.x..button.rect.right() {
        assert_eq!(
            frame
                .snapshot()
                .style_at(x, button.rect.y)
                .and_then(|style| style.bg),
            Some(hover),
            "悬停只换整块底色，宽度不变: x={x}"
        );
    }
    assert_eq!(
        frame
            .snapshot()
            .style_at(button.rect.x + 1, button.rect.y)
            .and_then(|style| style.fg),
        Some(theme.background),
        "悬停不动字色"
    );
}

#[test]
fn the_command_only_completes_when_the_adapter_rewinds() {
    let mut rich = shell(full_caps().with(caps::SESSIONS_REWIND));
    seed_chat(&mut rich);
    let mut ui = chat_ui(&rich);
    render(&mut ui, &rich, 100, 30, 0);
    for ch in ['/', 'r', 'e', 'w'] {
        type_key(&mut ui, &rich, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &rich, 100, 30, 1).snapshot().text();
    assert!(text.contains("/rewind"), "{text}");
}
