//! 浮层：历史、草稿、快捷键与通知；请求面板的用例在 `frames/request.rs`

use crate::support::*;

mod completion;
mod shortcuts;

#[test]
fn a_toast_expires_after_three_seconds() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.toast("已保存");
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("已保存"), "toast missing: {text}");
    let text = render(&mut ui, &shell, 100, 30, 4_000).snapshot().text();
    assert!(
        !text.contains("已保存"),
        "toast outlived its deadline: {text}"
    );
}

#[test]
fn a_toast_keeps_the_input_card_frame() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.dispatch(&shell.state, &[paste("hello")]);
    let before = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    let input_row = before
        .lines()
        .position(|line| line.contains("❯ hello"))
        .expect("input card missing");

    ui.toast("已复制");
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("已复制"), "toast missing: {text}");
    let lines: Vec<&str> = text.lines().collect();
    let input_row = lines
        .iter()
        .position(|line| line.contains("❯ hello"))
        .unwrap_or(input_row);
    assert!(
        lines
            .get(input_row + 1)
            .is_some_and(|line| line.contains('╰')),
        "toast overwrote the input card: {text}"
    );
}

#[test]
fn a_toast_keeps_the_input_card() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 60, 12, 1_000);
    ui.dispatch(&shell.state, &[paste("hello")]);
    ui.toast("已复制");
    let text = render(&mut ui, &shell, 60, 12, 1_000).snapshot().text();
    assert!(text.contains("已复制"), "toast missing: {text}");
    assert!(text.contains("❯ hello"), "toast hid the input: {text}");
}

#[test]
fn notifications_stay_above_the_input_card_on_a_short_terminal() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 60, 15, 1_000);
    ui.dispatch(&shell.state, &[paste("hello")]);
    // 长文案让卡片铺满内容区宽度，压到输入卡就一定看得见
    for label in ["one", "two", "three"] {
        ui.toast(format!("{label}{}", "x".repeat(60 - label.len())));
    }

    let text = render(&mut ui, &shell, 60, 15, 1_000).snapshot().text();
    assert!(text.contains("three"), "notification missing: {text}");
    let lines: Vec<&str> = text.lines().collect();
    let input = lines
        .iter()
        .position(|line| line.contains("❯ hello"))
        .unwrap_or_else(|| panic!("notification covered the input: {text}"));
    assert!(
        lines.get(input + 1).is_some_and(|line| line.contains('╰')),
        "notification covered the input card: {text}"
    );
}

#[test]
fn toasts_stack_newest_first_and_keep_three() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    for text in ["toast-a", "toast-b", "toast-c", "toast-d"] {
        ui.toast(text);
    }

    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        !text.contains("toast-a"),
        "oldest should be dropped: {text}"
    );
    let lines: Vec<&str> = text.lines().collect();
    let at = |needle: &str| {
        lines
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing: {text}"))
    };
    assert!(
        at("toast-d") < at("toast-c") && at("toast-c") < at("toast-b"),
        "newest must be on top: {text}"
    );
}

#[test]
fn failures_stay_longer_than_successes() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.toast("ok-note");
    ui.action_failed("bad-note");

    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("ok-note"), "{text}");
    assert!(text.contains("bad-note"), "{text}");

    let text = render(&mut ui, &shell, 100, 30, 4_500).snapshot().text();
    assert!(!text.contains("ok-note"), "success outlived 3s: {text}");
    assert!(text.contains("bad-note"), "failure expired early: {text}");

    let text = render(&mut ui, &shell, 100, 30, 6_001).snapshot().text();
    assert!(!text.contains("bad-note"), "failure outlived 5s: {text}");
}

#[test]
fn info_toasts_use_a_blue_icon_and_expire_after_three_seconds() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.info("info-note");

    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("i info-note"), "info toast missing: {text}");
    let line_index = text
        .lines()
        .position(|line| line.contains("i info-note"))
        .expect("info toast row");
    let line = text.lines().nth(line_index).expect("info toast row");
    let byte = line.find("i info-note").expect("info glyph");
    let x = UnicodeWidthStr::width(&line[..byte]) as u16;
    let style = snapshot
        .style_at(x, line_index as u16)
        .expect("info glyph cell");
    assert_eq!(
        style.fg,
        Some(Theme::default().info),
        "info toast must use the info color"
    );

    let text = render(&mut ui, &shell, 100, 30, 4_000).snapshot().text();
    assert!(!text.contains("info-note"), "info outlived 3s: {text}");
}

#[test]
fn a_window_title_label_uses_the_body_color() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenHistory));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let snapshot = frame.snapshot();
    let theme = Theme::default();
    let (row, line) = (0..snapshot.height)
        .find_map(|y| {
            let line = snapshot.row(y)?;
            line.contains("历史").then_some((y, line.to_owned()))
        })
        .expect("历史窗口标题带");
    let column = u16::try_from(UnicodeWidthStr::width(
        &line[..line.find("历史").expect("历史")],
    ))
    .expect("列宽");
    assert_eq!(
        snapshot.style_at(column, row).and_then(|style| style.fg),
        Some(theme.text),
        "窗口标签统一用正文白: {line}"
    );
}

#[test]
fn clicking_outside_the_history_overlay_dismisses_it_and_inside_keeps_it() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenHistory));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "history-panel")
        .map(|hit| hit.rect)
        .expect("the history panel must shield its padding");

    // 面板留白：算里面，窗口不收起
    click_at(&mut ui, &shell, &frame, panel.x + 1, panel.y + 1);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(
        frame.hits().iter().any(|hit| hit.id == "history-panel"),
        "clicking the panel padding must keep it"
    );

    // 输入卡上沿就在面板底边下方：落在这里是外面
    click_at(&mut ui, &shell, &frame, panel.x + 3, panel.bottom() + 1);
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert!(
        !frame.hits().iter().any(|hit| hit.id == "history-panel"),
        "clicking outside must dismiss it"
    );
}

#[test]
fn history_reads_the_live_projection() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let turn = TurnId::new("t-live");
    let mut seq = 900;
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
            text: "流式的新消息".to_owned(),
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
            block: ContentBlock::ToolCall {
                call_id: "c-live".to_owned(),
                name: "grep".to_owned(),
                arguments: "{\"query\":\"live\"}".to_owned(),
                key_field: None,
            },
        },
    );

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenHistory));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(
        text.contains("流式的新消息"),
        "history should see the new message: {text}"
    );
}

#[test]
fn history_overlay_filters_and_reinserts_a_user_message() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenHistory));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("你好，布局"), "{text}");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert_eq!(ui.draft_text(&session), Some("你好，布局"));
}

#[test]
fn the_history_footer_adopts_the_message_and_the_border_close_dismisses() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenHistory));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let adopt = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "history:confirm")
        .cloned()
        .expect("底栏回填必须可点");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: adopt.id,
            action: adopt.action,
            count: 1,
        },
    );
    assert_eq!(ui.draft_text(&session), Some("你好，布局"));

    press(&mut ui, &shell, Effect::Action(Action::OpenHistory));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let close = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "history:close")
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
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert!(
        !frame.hits().iter().any(|hit| hit.id == "history-panel"),
        "点关闭后历史窗口应收起"
    );
}

#[test]
fn full_draft_overlay_renders_edits_and_sends_the_draft() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("first line")]);
    press(&mut ui, &shell, Effect::Action(Action::ExpandDraft));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("first line"), "{text}");
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(
            outcome.as_slice(),
            [UiAction::Prompt {
                delivery: PromptDelivery::Steer,
                ..
            }]
        ),
        "{outcome:?}"
    );
    assert_eq!(ui.draft_text(&session), Some("first line"));
}

#[cfg(feature = "vim")]
#[test]
fn vim_escape_leaves_insert_before_the_full_draft_closes() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.set_vim(true);
    render(&mut ui, &shell, 100, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::ExpandDraft));
    assert!(
        render(&mut ui, &shell, 100, 30, 0)
            .texts()
            .region("overlay-draft")
            .is_some(),
        "全屏草稿应已打开"
    );

    type_key(&mut ui, &shell, KeyCode::Char('i'));
    type_key(&mut ui, &shell, KeyCode::Char('x'));
    assert!(
        render(&mut ui, &shell, 100, 30, 1)
            .texts()
            .region("overlay-draft")
            .is_some(),
        "打字不该收起全屏草稿"
    );
    assert_eq!(
        ui.draft_text(&session).as_deref(),
        Some("x"),
        "i 应该进插入模式，而不是写进草稿"
    );
    let actions = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(actions.is_empty(), "{actions:?}");
    assert!(
        render(&mut ui, &shell, 100, 30, 2)
            .texts()
            .region("overlay-draft")
            .is_some(),
        "第一次 Esc 只该退出插入模式"
    );
    assert_eq!(ui.draft_text(&session).as_deref(), Some("x"));

    press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(
        render(&mut ui, &shell, 100, 30, 3)
            .texts()
            .region("overlay-draft")
            .is_none(),
        "普通模式下的 Esc 才收起全屏草稿"
    );
    assert_eq!(ui.draft_text(&session).as_deref(), Some("x"));
}

#[cfg(feature = "vim")]
#[test]
fn the_full_draft_shows_its_vim_mode() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.set_vim(true);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("abc")]);
    press(&mut ui, &shell, Effect::Action(Action::ExpandDraft));

    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = &frame
        .texts()
        .region("overlay-draft")
        .expect("全屏草稿")
        .text;
    assert!(
        text.contains("NORMAL abc"),
        "全屏草稿也要标出普通模式: {text}"
    );

    type_key(&mut ui, &shell, KeyCode::Char('i'));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let text = &frame
        .texts()
        .region("overlay-draft")
        .expect("全屏草稿")
        .text;
    assert!(
        text.contains("INSERT abc"),
        "全屏草稿也要标出插入模式: {text}"
    );
}

#[test]
fn the_full_draft_card_ends_on_the_status_line() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("first line")]);
    press(&mut ui, &shell, Effect::Action(Action::ExpandDraft));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    let rows: Vec<&str> = text.lines().collect();
    let bottoms = rows
        .iter()
        .filter(|row| row.trim_end().ends_with('╯'))
        .count();
    assert_eq!(
        bottoms, 1,
        "a card border still shows below the draft: {text}"
    );
    let bottom = rows
        .iter()
        .position(|row| row.trim_end().ends_with('╯'))
        .expect("draft card bottom");
    assert!(
        rows[bottom + 1].contains("mock-1"),
        "the status line must follow the card: {text}"
    );
}

#[test]
fn a_long_full_draft_opens_on_the_caret_and_wheels_back() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(60))]);
    press(&mut ui, &shell, Effect::Action(Action::ExpandDraft));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        frame.cursor().is_some(),
        "the caret must stay visible in the full draft"
    );
    assert!(
        !frame.snapshot().text().contains("line 0"),
        "the draft starts at the caret"
    );
    ui.dispatch(
        &shell.state,
        &[Effect::Scroll {
            point: tui_input::Point { x: 10, y: 8 },
            target: None,
            lines: -100,
        }],
    );
    let after = render(&mut ui, &shell, 100, 30, 2);
    assert!(
        after.snapshot().text().contains("line 0"),
        "the wheel did not scroll the full draft back"
    );
    assert!(
        after.cursor().is_none(),
        "the caret should have left the window"
    );
}

#[test]
fn dragging_past_the_full_draft_top_scrolls_it() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(60))]);
    press(&mut ui, &shell, Effect::Action(Action::ExpandDraft));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let area = frame
        .texts()
        .region("overlay-draft")
        .expect("overlay region")
        .rect;
    let info = ui.route_info(&shell.state);
    let context = RouteContext {
        overlays: &info.overlays,
        screen: info.screen,
        editing: info.editing,
        edit_keys: info.edit_keys,
        allow_hover: false,
        caret: info.caret.as_ref(),
    };
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let now = Instant::now();
    router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
            x: area.x + 2,
            y: area.y + 2,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        now,
    );
    let effects = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Drag(tui_input::MouseButton::Left),
            x: area.x + 2,
            y: area.y.saturating_sub(1),
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        now,
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Drag {
                edge: Some(tui_input::DragEdge::Up),
                ..
            }]
        ),
        "{effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    let after = render(&mut ui, &shell, 100, 30, 60);
    assert!(
        !after.snapshot().text().contains("line 59"),
        "the drag edge did not advance the full draft"
    );
}

/// 表单有必填项没填时，Esc 也要能直接放弃；不能把取消当成一次非法应答
/// 单行文本字段，默认值就是编辑器初值
/// 找包含 `needle` 的行，返回该行起点右移 `offset` 列后的格子
#[test]
fn ctrl_c_closes_history_without_quitting() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenHistory));

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "历史窗口里 Ctrl+C 不退出: {actions:?}");
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        !frame.hits().iter().any(|hit| hit.id == "history-panel"),
        "历史窗口该收起"
    );
}

#[test]
fn ctrl_c_closes_an_empty_full_draft_without_quitting() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::ExpandDraft));

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "全屏草稿里 Ctrl+C 不退出: {actions:?}");
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        frame.texts().region("overlay-draft").is_none(),
        "空的全屏草稿该收起"
    );
}

/// 请求到达时用户正停在会话管理屏：窗口不画，按键也不能被它吃掉
#[test]
fn a_request_arriving_on_the_sessions_screen_keeps_its_hands_off() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 1_000);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(!text.contains("运行 cargo test？"), "{text}");

    let outcome = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(
        !outcome
            .iter()
            .any(|action| matches!(action, UiAction::Dismiss { .. })),
        "不可见的请求不该收按键: {outcome:?}"
    );

    // 回到对话屏，请求才现身
    ui.open_chat(&SessionId::new("s-1"), ui.focused_column());
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("运行 cargo test？"), "{text}");
}

/// 被选择器压住的请求仍按自己的倒计时补帧，且同一秒内不空转
#[test]
fn a_request_under_the_picker_only_asks_for_frames_when_its_second_changes() {
    let mut shell = shell(model_caps().with(caps::INTERACTION_APPROVALS));
    shell.state.models = models();
    let session = seed_chat(&mut shell);
    let mut request = approval_request();
    request.expires_at_ms = Some(10_000);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    render(&mut ui, &shell, 100, 30, 2_000);
    assert!(
        !ui.wants_frame(&shell.state, 100, 2_000),
        "同一秒内不该补帧"
    );
    assert!(
        ui.wants_frame(&shell.state, 100, 3_000),
        "下一秒倒计时变了要补帧"
    );
}
