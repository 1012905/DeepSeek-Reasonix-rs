//! 模型与代理选择器

use crate::support::*;

#[test]
fn chat_model_picker_emits_set_model() {
    let mut shell = shell(model_caps());
    shell.state.models = models();
    let session = SessionId::new("s-1");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "模型会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: Some("mock-1".to_owned()),
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("Mock 1"), "{text}");

    ui.open_model(&shell.state, None);
    let text = render(&mut ui, &shell, 100, 30, 1_001).snapshot().text();
    // 模型行把适配器给的 description（供应商）跟在名字后面
    assert!(text.contains("Mock 1 · 快速"), "{text}");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    let outcome = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetModel { model, .. }] if model == "mock-2"),
        "{outcome:?}"
    );
}

#[test]
fn clicking_the_footer_confirm_applies_the_highlighted_model() {
    let mut shell = shell(model_caps());
    shell.state.models = models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let confirm = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "picker:confirm")
        .cloned()
        .expect("底栏主操作必须可点");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    let outcome = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: confirm.id,
            action: confirm.action,
            count: 1,
        },
    );
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetModel { model, .. }] if model == "mock-2"),
        "{outcome:?}"
    );
}

#[test]
fn ctrl_c_closes_a_model_picker_without_quitting() {
    let mut shell = shell(model_caps());
    shell.state.models = models();
    attach_model_session(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        actions.is_empty(),
        "选择器握着键盘时 Ctrl+C 不退出: {actions:?}"
    );
    let text = render(&mut ui, &shell, 100, 30, 1_001).snapshot().text();
    assert!(!text.contains("模型选择"), "选择器该收起: {text}");
}

#[test]
fn wheeling_the_model_picker_moves_the_window_not_the_selection() {
    let mut shell = shell(model_caps());
    shell.state.models = many_models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1_001);
    let before = row_hits(&frame, "model:");
    assert!(before.contains(&"model:0".to_owned()), "{before:?}");
    assert!(!before.contains(&"model:12".to_owned()), "{before:?}");

    wheel(
        &mut ui,
        &shell,
        &frame,
        "model-panel",
        tui_input::MouseEventKind::ScrollDown,
    );

    let frame = render(&mut ui, &shell, 100, 30, 1_002);
    let after = row_hits(&frame, "model:");
    assert!(!after.contains(&"model:0".to_owned()), "{after:?}");
    assert!(after.contains(&"model:12".to_owned()), "{after:?}");

    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetModel { model, .. }] if model == "mock-1"),
        "the wheel must not move the selection: {outcome:?}"
    );
}

#[test]
fn hovering_a_model_row_highlights_it_without_moving_the_selection() {
    let mut shell = shell(model_caps());
    shell.state.models = many_models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1_001);
    let theme = Theme::default();
    let accent_soft = Some(theme.accent_soft);
    assert_eq!(row_bg(&frame, "model:0"), accent_soft);

    ui.dispatch(&shell.state, &[Effect::Hover(Some("model:1".to_owned()))]);
    let frame = render(&mut ui, &shell, 100, 30, 1_002);
    assert_eq!(row_bg(&frame, "model:1"), Some(theme.hover), "悬停只铺弱底");
    assert_eq!(row_bg(&frame, "model:0"), accent_soft, "选中项不动");

    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetModel { model, .. }] if model == "mock-1"),
        "Enter 只认选中项: {outcome:?}"
    );
}

#[test]
fn a_hovered_row_keeps_its_padding_out_of_the_selectable_text() {
    let mut shell = shell(model_caps());
    shell.state.models = many_models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    ui.dispatch(&shell.state, &[Effect::Hover(Some("model:1".to_owned()))]);
    let mut frame = render(&mut ui, &shell, 100, 30, 1_001);
    let theme = Theme::default();

    // 选中行与悬停行都要铺满整行底色，但补出来的空格不能可选：拖到行尾
    // 选中它们，反色高亮会把右侧整条刷白
    for id in ["model:0", "model:1"] {
        let row = frame
            .hits()
            .iter()
            .find(|hit| hit.id == id)
            .unwrap_or_else(|| panic!("missing hit {id}"))
            .rect;
        let point = frame
            .texts()
            .point_at(row.x.saturating_add(2), row.y)
            .expect("行文字可选");
        let region = frame.texts().region(&point.region).expect("行文字");
        assert_eq!(
            region.text.trim_end(),
            region.text.as_ref(),
            "{id} 的可选文字不能带行尾补齐空格"
        );
        // 整行选中时高亮也只能盖住文字，不能顺手把右侧底色刷白
        let spans = region.spans_for(0..region.text.len());
        let visible = u16::try_from(UnicodeWidthStr::width(region.text.trim_end())).unwrap();
        assert!(
            spans
                .iter()
                .all(|span| span.rect.right() <= region.rect.x.saturating_add(visible)),
            "{id} 的选区越过文字: {spans:?}"
        );
        frame.highlight(&spans, theme.selection());
        let fill = if id == "model:0" {
            theme.accent_soft
        } else {
            theme.hover
        };
        assert_eq!(
            frame
                .snapshot()
                .style_at(row.right().saturating_sub(1), row.y)
                .and_then(|style| style.bg),
            Some(fill),
            "{id} 行尾高亮应保持整行底色"
        );
    }
    assert_eq!(row_bg(&frame, "model:0"), Some(theme.accent_soft));
    assert_eq!(row_bg(&frame, "model:1"), Some(theme.hover));
}

#[test]
fn arrows_move_from_the_selected_row_not_the_hovered_one() {
    let mut shell = shell(model_caps());
    shell.state.models = many_models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    render(&mut ui, &shell, 100, 30, 1_001);
    ui.dispatch(&shell.state, &[Effect::Hover(Some("model:3".to_owned()))]);

    type_key(&mut ui, &shell, KeyCode::Down);
    let frame = render(&mut ui, &shell, 100, 30, 1_002);
    let theme = Theme::default();
    assert_eq!(
        row_bg(&frame, "model:1"),
        Some(theme.accent_soft),
        "↓ 从选中行 0 走到 1"
    );
    assert_eq!(
        row_bg(&frame, "model:3"),
        Some(theme.hover),
        "悬停留在指针下"
    );

    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetModel { model, .. }] if model == "mock-2"),
        "Enter 跟选中项: {outcome:?}"
    );
}

#[test]
fn hovering_then_wheeling_moves_the_window_and_keeps_the_selection() {
    let mut shell = shell(model_caps());
    shell.state.models = many_models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    render(&mut ui, &shell, 100, 30, 1_001);
    let theme = Theme::default();
    ui.dispatch(&shell.state, &[Effect::Hover(Some("model:1".to_owned()))]);
    let frame = render(&mut ui, &shell, 100, 30, 1_002);
    assert_eq!(row_bg(&frame, "model:1"), Some(theme.hover));

    wheel(
        &mut ui,
        &shell,
        &frame,
        "model-panel",
        tui_input::MouseEventKind::ScrollDown,
    );
    let frame = render(&mut ui, &shell, 100, 30, 1_003);
    assert_eq!(
        row_bg(&frame, "model:2"),
        Some(theme.hover),
        "指针没动，窗口挪一行后它下面就是下一项"
    );
    assert_ne!(row_bg(&frame, "model:1"), Some(theme.hover));

    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetModel { model, .. }] if model == "mock-1"),
        "滚轮不动选中，Enter 仍是选中项: {outcome:?}"
    );
}

#[test]
fn refreshing_the_model_catalog_drops_the_stale_hover() {
    let mut shell = shell(model_caps());
    shell.state.models = many_models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    render(&mut ui, &shell, 100, 30, 1_001);
    let theme = Theme::default();
    let accent_soft = Some(theme.accent_soft);
    ui.dispatch(&shell.state, &[Effect::Hover(Some("model:1".to_owned()))]);
    let frame = render(&mut ui, &shell, 100, 30, 1_002);
    assert_eq!(row_bg(&frame, "model:1"), Some(theme.hover));

    shell.state.models.truncate(6);
    ui.catalog_updated(&shell.state);
    let frame = render(&mut ui, &shell, 100, 30, 1_003);
    assert_eq!(row_bg(&frame, "model:0"), accent_soft);
    assert_ne!(row_bg(&frame, "model:1"), Some(theme.hover));
}

#[test]
fn wheeling_outside_the_model_picker_scrolls_the_transcript() {
    let mut shell = shell(model_caps());
    shell.state.models = many_models();
    let session = attach_model_session(&mut shell);
    grow_chat(&mut shell, &session, 20, 8);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let before = frame.snapshot().text();
    assert!(before.contains("模型选择"), "{before}");

    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "model-panel")
        .map(|hit| hit.rect)
        .expect("the picker panel must be hittable");
    wheel_at(
        &mut ui,
        &shell,
        &frame,
        panel.x.saturating_sub(2).max(1),
        panel.y + 1,
        tui_input::MouseEventKind::ScrollUp,
    );

    let after = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(
        after.contains("模型选择"),
        "the picker must stay open: {after}"
    );
    assert_ne!(after, before, "the wheel must move the transcript: {after}");
}

#[test]
fn clicking_outside_the_model_picker_dismisses_it_and_inside_keeps_it() {
    let mut shell = shell(model_caps());
    shell.state.models = many_models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1_001);
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "model-panel")
        .map(|hit| hit.rect)
        .expect("the picker panel must be hittable");

    // 面板里的标题行：命中面板遮罩，不关也不选中
    click_at(&mut ui, &shell, &frame, panel.x + 2, panel.y + 1);
    let frame = render(&mut ui, &shell, 100, 30, 1_002);
    assert!(
        frame.snapshot().text().contains("模型选择"),
        "clicking the panel must keep the picker"
    );

    click_at(
        &mut ui,
        &shell,
        &frame,
        panel.x.saturating_sub(2).max(1),
        panel.y + 1,
    );
    let text = render(&mut ui, &shell, 100, 30, 1_003).snapshot().text();
    assert!(
        !text.contains("模型选择"),
        "clicking outside must close it: {text}"
    );
}

#[test]
fn dragging_a_row_of_the_model_picker_survives_wheeling() {
    let mut shell = shell(model_caps());
    shell.state.models = many_models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1_001);
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "model:4")
        .cloned()
        .expect("row model:4");
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "model-panel")
        .cloned()
        .expect("model panel");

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
    let mouse = |kind, x, y| {
        InputEvent::Mouse(tui_input::MouseEvent {
            kind,
            x,
            y,
            modifiers: Modifiers::NONE,
        })
    };

    // 拖过整行：按下在行首，拖到行尾，抬起留选区
    let y = row.rect.y;
    router.handle(
        &mouse(
            tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
            row.rect.x,
            y,
        ),
        &frame,
        &context,
        now,
    );
    router.handle(
        &mouse(
            tui_input::MouseEventKind::Drag(tui_input::MouseButton::Left),
            row.rect.x.saturating_add(row.rect.width.saturating_sub(1)),
            y,
        ),
        &frame,
        &context,
        now,
    );
    router.handle(
        &mouse(
            tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
            row.rect.x.saturating_add(row.rect.width.saturating_sub(1)),
            y,
        ),
        &frame,
        &context,
        now,
    );
    assert!(router.selection().is_active(), "拖选后选区仍在");
    let expected = router
        .selection()
        .clone()
        .copy(frame.texts())
        .expect("copy")
        .trim()
        .to_owned();
    assert!(!expected.is_empty(), "{expected:?}");

    // 滚轮把窗口上移三行；同一行内容换了位置，选区该跟着内容走
    let effects = router.handle(
        &mouse(
            tui_input::MouseEventKind::ScrollDown,
            panel.rect.x.saturating_add(2),
            panel.rect.y.saturating_add(2),
        ),
        &frame,
        &context,
        now,
    );
    ui.dispatch(&shell.state, &effects);
    let frame = render(&mut ui, &shell, 100, 30, 1_002);
    // 高亮要落在滚过来的同一行，而不是原来屏幕上的那个 y
    let moved = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "model:4")
        .cloned()
        .expect("row model:4 after scroll");
    let spans = router.selection().spans(frame.texts());
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].rect.y, moved.rect.y, "{spans:?}");
    assert_eq!(spans[0].rect.x, moved.rect.x, "{spans:?}");

    let effects = router.handle(
        &InputEvent::Key(KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: Modifiers::ctrl(),
        }),
        &frame,
        &context,
        now,
    );
    let copied = effects.iter().find_map(|effect| match effect {
        tui_input::InputEffect::CopyText(text) => Some(text.clone()),
        _ => None,
    });
    assert_eq!(
        copied.as_deref().map(str::trim),
        Some(expected.as_str()),
        "滚轮后 Ctrl+C 仍要复制原行: {effects:?}"
    );
}

pub(crate) fn many_models() -> Vec<ModelSpec> {
    (1..=16)
        .map(|index| ModelSpec {
            id: format!("mock-{index}"),
            label: format!("Mock {index}"),
            provider: None,
            description: None,
            is_default: index == 1,
            efforts: Vec::new(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        })
        .collect()
}

pub(crate) fn attach_model_session(shell: &mut Shell) -> SessionId {
    let session = SessionId::new("s-1");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "模型会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: Some("mock-1".to_owned()),
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");
    session
}

#[test]
fn status_line_opens_each_picker_from_its_own_segment() {
    let mut shell = shell(model_caps().with(caps::AGENTS_LIST));
    shell.state.models = models();
    shell.state.agents = agents();
    let mut seq = 0u64;
    let session = SessionId::new("s-agent");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "agent 会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: Some("mock-1".to_owned()),
                agent: Some("mock-build".to_owned()),
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 24, 1_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("Mock 1"), "{text}");
    assert!(text.contains("· Build"), "{text}");
    let row = (0..24u16)
        .rev()
        .find(|y| {
            snapshot
                .row(*y)
                .is_some_and(|line| line.contains("· Build"))
        })
        .expect("the status line must show the agent");
    let line = snapshot.row(row).unwrap();
    let column = |needle: &str| {
        u16::try_from(UnicodeWidthStr::width(
            &line[..line
                .find(needle)
                .unwrap_or_else(|| panic!("{needle} missing"))],
        ))
        .unwrap()
            + 1
    };

    let model_hit = frame
        .hits()
        .hit_test(column("Mock 1"), row)
        .expect("the model segment must be hittable");
    assert_eq!(model_hit.id, s_agent("status-model"));
    assert_eq!(
        model_hit
            .action
            .as_ref()
            .and_then(|payload| payload.get::<Action>()),
        Some(&Action::OpenModel)
    );
    let agent_hit = frame
        .hits()
        .hit_test(column("Build"), row)
        .expect("the agent segment must be hittable");
    assert_eq!(agent_hit.id, s_agent("status-agent"));
    assert_eq!(
        agent_hit
            .action
            .as_ref()
            .and_then(|payload| payload.get::<Action>()),
        Some(&Action::OpenAgents)
    );

    let outcome = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: model_hit.id.clone(),
            action: model_hit.action.clone(),

            count: 1,
        },
    );
    assert!(
        matches!(outcome.as_slice(), [UiAction::OpenModel { .. }]),
        "{outcome:?}"
    );

    let outcome = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: agent_hit.id.clone(),
            action: agent_hit.action.clone(),

            count: 1,
        },
    );
    assert!(
        matches!(outcome.as_slice(), [UiAction::OpenAgents { .. }]),
        "{outcome:?}"
    );
}

#[test]
fn status_line_shows_the_thinking_level_only_when_one_is_set() {
    let mut shell = shell(model_caps().with(caps::MODELS_EFFORT));
    shell.state.models = models();
    let mut seq = 0u64;
    let session = SessionId::new("s-effort");
    let mut meta = SessionMeta {
        id: session.clone(),
        title: "等级会话".to_owned(),
        cwd: None,
        status: SessionStatus::Idle,
        updated_at_ms: 0,
        model: Some("mock-1".to_owned()),
        agent: None,
        effort: None,
        permission: None,
    };
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated { meta: meta.clone() },
    );
    shell.attach(&session).expect("attach");

    // 跟随默认：等级段不出现
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 24, 1_000).snapshot().text();
    assert!(text.contains("Mock 1"), "{text}");

    meta.effort = Some("high".to_owned());
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionUpdated { meta: meta.clone() },
    );

    let frame = render(&mut ui, &shell, 100, 24, 2_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("· high"), "{text}");
    let row = (0..24u16)
        .find(|y| snapshot.row(*y).is_some_and(|line| line.contains("· high")))
        .expect("等级段必须画在状态行");
    let line = snapshot.row(row).unwrap();
    let column = u16::try_from(UnicodeWidthStr::width(
        &line[..line.find("high").expect("needle")],
    ))
    .unwrap()
        + 1;
    let hit = frame.hits().hit_test(column, row).expect("等级段必须可点");
    assert_eq!(hit.id, chat_id(&session, "status-effort"));
    assert_eq!(
        hit.action
            .as_ref()
            .and_then(|payload| payload.get::<Action>()),
        Some(&Action::OpenEffort)
    );
    let cell = snapshot.style_at(column, row).expect("等级段的格子");
    assert_eq!(cell.fg, Some(Theme::default().warning), "high 档用橙色");
    let outcome = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id.clone(),
            action: hit.action.clone(),
            count: 1,
        },
    );
    assert!(
        matches!(outcome.as_slice(), [UiAction::OpenEffort { .. }]),
        "{outcome:?}"
    );

    // 适配器不声明 effort：同一份会话还在，只是不再画等级
    let mut plain = self::shell(model_caps());
    plain.state.models = models();
    apply(&mut plain, &mut seq, AdapterEvent::SessionCreated { meta });
    plain.attach(&session).expect("attach");
    let frame = render(&mut ui, &plain, 100, 24, 3_000);
    assert!(
        frame
            .hits()
            .iter()
            .any(|hit| hit.id == chat_id(&session, "status-model")),
        "plain 前端里仍要画出这个会话的状态行"
    );
}

#[test]
fn ultra_thinking_level_gradients_across_its_label() {
    let mut shell = shell(model_caps().with(caps::MODELS_EFFORT));
    shell.state.models = models();
    let mut seq = 0u64;
    let session = SessionId::new("s-ultra");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "渐变会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: Some("mock-1".to_owned()),
                agent: None,
                effort: Some("ultra".to_owned()),
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 24, 1_000);
    let snapshot = frame.snapshot();
    let row = (0..24u16)
        .rev()
        .find(|y| snapshot.row(*y).is_some_and(|line| line.contains("ultra")))
        .expect("等级段必须画在状态行");
    let line = snapshot.row(row).unwrap();
    let start = u16::try_from(UnicodeWidthStr::width(
        &line[..line.find("ultra").expect("needle")],
    ))
    .unwrap();
    let theme = Theme::default();
    assert_eq!(
        snapshot.style_at(start, row).and_then(|style| style.fg),
        Some(theme.violet),
        "渐变从左端的紫色开始"
    );
    assert_eq!(
        snapshot.style_at(start + 4, row).and_then(|style| style.fg),
        Some(theme.magenta),
        "渐变到右端的品红结束"
    );
}

#[test]
fn effort_picker_lists_the_levels_of_the_current_model() {
    let mut shell = shell(model_caps().with(caps::MODELS_EFFORT));
    shell.state.models = models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    ui.open_effort(&shell.state, None);
    let text = render(&mut ui, &shell, 100, 24, 1_000).snapshot().text();
    assert!(text.contains("思考等级"), "{text}");
    assert!(text.contains("默认"), "{text}");
    assert!(text.contains("low"), "{text}");
    assert!(text.contains("high"), "{text}");

    // 没显式设过档位时游标落在“默认”，按下去就是回到默认
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetEffort { effort, .. }] if effort == "default"),
        "{outcome:?}"
    );

    ui.open_effort(&shell.state, None);
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetEffort { effort, .. }] if effort == "low"),
        "{outcome:?}"
    );
}

#[test]
fn the_effort_picker_says_so_when_the_model_has_no_levels() {
    let mut shell = shell(model_caps().with(caps::MODELS_EFFORT));
    shell.state.models = models();
    let mut seq = 0u64;
    let session = SessionId::new("s-flat");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "没有档位".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: Some("mock-2".to_owned()),
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    ui.open_effort(&shell.state, None);
    let text = render(&mut ui, &shell, 100, 24, 1_000).snapshot().text();
    assert!(text.contains("当前模型没有可调思考等级"), "{text}");
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(outcome.is_empty(), "空目录里没有可选项: {outcome:?}");
}

#[test]
fn launchpad_effort_picker_fills_levels_when_the_catalog_lands_late() {
    let mut shell = shell(model_caps().with(caps::MODELS_EFFORT));
    let mut ui = Ui::new();
    ui.open_effort(&shell.state, None);
    let text = render(&mut ui, &shell, 100, 24, 1_000).snapshot().text();
    assert!(text.contains("当前模型没有可调思考等级"), "{text}");

    // 目录晚到：已经打开的浮层要按默认模型补上档位，而不是一直空着
    shell.state.models = models();
    ui.catalog_updated(&shell.state);
    let text = render(&mut ui, &shell, 100, 24, 2_000).snapshot().text();
    assert!(text.contains("默认"), "{text}");
    assert!(text.contains("low"), "{text}");
    assert!(text.contains("high"), "{text}");
}

#[test]
fn hovering_a_status_segment_lights_it_up() {
    let mut shell = shell(model_caps().with(caps::AGENTS_LIST));
    shell.state.models = models();
    shell.state.agents = agents();
    let mut seq = 0u64;
    let session = SessionId::new("s-hover");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "悬停会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: Some("mock-1".to_owned()),
                agent: Some("mock-build".to_owned()),
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    let idle = render(&mut ui, &shell, 100, 24, 1_000);
    let theme = Theme::default();
    let hover_model = chat_id(&session, "status-model");
    let hover_agent = chat_id(&session, "status-agent");
    assert_ne!(
        row_bg(&idle, &hover_model),
        Some(theme.hover),
        "没有悬停时不该有底色"
    );

    ui.dispatch(&shell.state, &[Effect::Hover(Some(hover_model.clone()))]);
    let hovered = render(&mut ui, &shell, 100, 24, 2_000);
    assert_eq!(row_bg(&hovered, &hover_model), Some(theme.hover));
    assert_ne!(
        row_bg(&hovered, &hover_agent),
        Some(theme.hover),
        "悬停只亮指针下那一段"
    );

    // 指针移开就恢复
    ui.dispatch(&shell.state, &[Effect::Hover(None)]);
    let left = render(&mut ui, &shell, 100, 24, 3_000);
    assert_ne!(row_bg(&left, &hover_model), Some(theme.hover));
}

/// 这个夹具的会话 id 是 `s-agent`
fn s_agent(name: &str) -> String {
    chat_id(&SessionId::new("s-agent"), name)
}

#[test]
fn status_line_falls_back_to_the_default_agent() {
    // opencode 自带的欢迎会话不存 agent：适配器报 None 时按目录默认项画
    let mut shell = shell(agent_caps());
    shell.state.agents = agents();
    let mut seq = 0u64;
    let session = SessionId::new("s-plain");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "没有 agent 的会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    // 名片里也有 Build 字样，只看底部状态行
    let status = |frame: &Frame| {
        let snapshot = frame.snapshot();
        (20..24u16)
            .filter_map(|y| snapshot.row(y))
            .collect::<Vec<_>>()
            .join(
                "
",
            )
    };
    let frame = render(&mut ui, &shell, 100, 24, 1_000);
    assert!(status(&frame).contains("Build"), "{}", status(&frame));

    // 目录还没回来时不画半截标签，等目录到了再补上
    shell.state.agents.clear();
    let frame = render(&mut ui, &shell, 100, 24, 1_000);
    assert!(!status(&frame).contains("Build"), "{}", status(&frame));
}

#[test]
fn chat_agent_picker_emits_set_agent() {
    let mut shell = shell(agent_caps());
    shell.state.agents = agents();
    let mut seq = 0u64;
    let session = SessionId::new("s-agent");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "agent 会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: Some("mock-build".to_owned()),
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    ui.open_agents(&shell.state, None);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("Agent 选择"), "{text}");
    assert!(text.contains("Build"), "{text}");
    assert!(text.contains("Plan"), "{text}");
    assert!(
        !text.contains("执行与修改") && !text.contains("只读规划"),
        "条目只画名字，描述不上屏: {text}"
    );

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetAgent { agent, .. }] if agent == "mock-plan"),
        "{outcome:?}"
    );
}

#[test]
fn permission_picker_emits_set_permission() {
    let mut shell = shell(permission_caps());
    let mut seq = 0u64;
    let session = SessionId::new("s-permission");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "权限会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: Some(permission_state("ask")),
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("每次询问"), "状态行缺权限档位: {text}");

    ui.open_permission(&shell.state, None);
    let text = render(&mut ui, &shell, 100, 30, 1_001).snapshot().text();
    assert!(text.contains("权限档位"), "{text}");
    for label in ["只读", "每次询问", "自动批准", "自动拒绝", "全部放行"] {
        assert!(text.contains(label), "缺少档位 {label}: {text}");
    }

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetPermission { mode, .. }] if mode == "auto"),
        "{outcome:?}"
    );
}

#[test]
fn shift_tab_cycles_agents_and_wraps() {
    let mut shell = shell(agent_caps());
    shell.state.agents = agents();
    let mut seq = 0u64;
    let session = SessionId::new("s-agent");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "agent 会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: Some("mock-build".to_owned()),
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    let outcome = press(&mut ui, &shell, Effect::Action(Action::CycleAgent));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetAgent { agent, .. }] if agent == "mock-plan"),
        "{outcome:?}"
    );

    let mut meta = shell
        .state
        .sessions
        .get(&session)
        .expect("session")
        .meta
        .clone();
    meta.agent = Some("mock-plan".to_owned());
    apply(&mut shell, &mut seq, AdapterEvent::SessionUpdated { meta });
    let outcome = press(&mut ui, &shell, Effect::Action(Action::CycleAgent));
    assert!(
        matches!(outcome.as_slice(), [UiAction::SetAgent { agent, .. }] if agent == "mock-build"),
        "{outcome:?}"
    );
}

#[test]
fn raw_shift_tab_cycles_the_agent_in_a_chat() {
    let mut shell = shell(agent_caps());
    shell.state.agents = agents();
    let mut seq = 0u64;
    let session = SessionId::new("s-agent");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "agent 会话".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: Some("mock-build".to_owned()),
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    // win32 记录把 Shift+Tab 报成 Tab+Shift：输入层要归一成 CycleAgent
    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Tab,
            modifiers: Modifiers::shift(),
        },
    );
    assert!(
        matches!(effects.as_slice(), [Effect::Action(Action::CycleAgent)]),
        "{effects:?}"
    );
    let actions = ui.dispatch(&shell.state, &effects).actions;
    assert!(
        matches!(actions.as_slice(), [UiAction::SetAgent { agent, .. }] if agent == "mock-plan"),
        "{actions:?}"
    );
}

#[test]
fn the_picker_header_closes_the_panel() {
    let mut shell = shell(model_caps());
    shell.state.models = models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1_001);
    let text = frame.snapshot().text();
    assert!(text.contains("Esc"), "{text}");
    let close = frame
        .hits()
        .iter()
        .find(|region| region.id == "picker:close")
        .cloned()
        .expect("标题行的关闭必须可点");
    let panel = frame
        .hits()
        .iter()
        .find(|region| region.id == "model-panel")
        .expect("选择器遮罩缺失");
    assert_eq!(close.rect.y, panel.rect.y, "esc 应在上边框");
    assert_eq!(
        close.rect.right(),
        panel.rect.right() - 2,
        "esc 应贴面板右上角"
    );
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: close.id,
            action: close.action,
            count: 1,
        },
    );
    let frame = render(&mut ui, &shell, 100, 30, 1_002);
    assert!(
        !frame
            .hits()
            .iter()
            .any(|region| region.id == "picker:close"),
        "点关闭后选择器应收起"
    );
}

/// 标签用正文白，右侧模型退到次要灰；搜索只占一行，用终端自己的下划线
#[test]
fn the_picker_emphasizes_its_label_and_underlines_the_search_row() {
    let mut shell = shell(model_caps());
    shell.state.models = models();
    attach_model_session(&mut shell);

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1_001);
    let snapshot = frame.snapshot();
    let theme = Theme::default();

    let title_row = (0..snapshot.height)
        .find(|y| {
            snapshot
                .row(*y)
                .is_some_and(|line| line.contains("模型选择"))
        })
        .expect("上边框要画标签");
    let line = snapshot.row(title_row).expect("标题带");
    let column = |needle: &str| {
        u16::try_from(UnicodeWidthStr::width(
            &line[..line
                .find(needle)
                .unwrap_or_else(|| panic!("{needle} missing"))],
        ))
        .expect("列宽")
    };
    assert_eq!(
        snapshot
            .style_at(column("模型选择"), title_row)
            .and_then(|style| style.fg),
        Some(theme.text),
        "标签用正文色: {line}"
    );
    assert_eq!(
        snapshot
            .style_at(column("模型选择"), title_row)
            .and_then(|style| style.bg),
        Some(theme.tool_background),
        "标签不垫白底: {line}"
    );
    assert!(
        !line.contains("· ") && !line.contains("Mock 1"),
        "标题只留标签，不挂当前模型: {line}"
    );

    let search_row = (title_row..snapshot.height)
        .find(|y| {
            snapshot
                .row(*y)
                .is_some_and(|line| line.contains("Search/"))
        })
        .expect("面板里要有搜索行");
    assert_eq!(search_row, title_row + 1, "搜索只占一行");
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "model-panel")
        .map(|hit| hit.rect)
        .expect("选择器遮罩缺失");
    let search_line = snapshot.row(search_row).expect("搜索行");
    let search_column = u16::try_from(UnicodeWidthStr::width(
        &search_line[..search_line.find("Search/").expect("Search/")],
    ))
    .expect("列宽");
    let cell = snapshot
        .style_at(search_column, search_row)
        .expect("搜索行格");
    assert!(cell.underline, "搜索行带终端下划线: {search_line}");
    assert_eq!(
        cell.underline_color,
        Some(theme.overlay_border),
        "下划线用面板紫: {search_line}"
    );
    assert_eq!(cell.fg, Some(theme.muted), "提示符用次要灰: {search_line}");
    assert!(cell.dim, "提示符再压一档亮度: {search_line}");
    // 下划线一直铺到面板最后一行内容列
    assert!(
        snapshot
            .style_at(panel.right().saturating_sub(3), search_row)
            .is_some_and(|style| style.underline),
        "下划线铺满内宽: {search_line}"
    );
    assert!(
        snapshot
            .row(search_row + 1)
            .is_some_and(|line| line.contains("● Mock 1")),
        "搜索行底下直接是条目"
    );
}

/// 模型按供应商分节：组头暗色、不参与选中，同一家的模型排在一起
#[test]
fn the_model_picker_sections_models_under_their_provider() {
    let mut shell = shell(model_caps());
    shell.state.models = vec![
        ModelSpec {
            id: "m-1".to_owned(),
            label: "Alpha".to_owned(),
            provider: Some("ProvOne".to_owned()),
            description: None,
            is_default: true,
            efforts: Vec::new(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        },
        ModelSpec {
            id: "m-2".to_owned(),
            label: "Beta".to_owned(),
            provider: Some("ProvTwo".to_owned()),
            description: None,
            is_default: false,
            efforts: Vec::new(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        },
        ModelSpec {
            id: "m-3".to_owned(),
            label: "Gamma".to_owned(),
            provider: Some("ProvOne".to_owned()),
            description: None,
            is_default: false,
            efforts: Vec::new(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        },
    ];
    let session = SessionId::new("s-provider");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "供应商分组".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: Some("m-1".to_owned()),
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1_001);
    let snapshot = frame.snapshot();
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "model-panel")
        .map(|hit| hit.rect)
        .expect("选择器遮罩缺失");
    // 只看面板里的文字：上边框标题也写当前模型，底下的状态行也写
    let text = ((panel.y + 1)..panel.bottom())
        .filter_map(|y| snapshot.row(y))
        .collect::<Vec<_>>()
        .join("\n");
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle} missing: {text}"))
    };
    assert!(
        at("ProvOne") < at("Alpha")
            && at("Alpha") < at("Gamma")
            && at("Gamma") < at("ProvTwo")
            && at("ProvTwo") < at("Beta"),
        "同一供应商的模型要收在一节: {text}"
    );

    // 组头是暗色的，点它只落到面板遮罩上，不是一条模型
    let header = (0..snapshot.height)
        .find(|y| {
            snapshot
                .row(*y)
                .is_some_and(|line| line.contains("ProvOne"))
        })
        .expect("要有供应商组头");
    let theme = Theme::default();
    let header_line = snapshot.row(header).expect("组头行");
    let column = u16::try_from(UnicodeWidthStr::width(
        &header_line[..header_line.find("ProvOne").unwrap()],
    ))
    .expect("列宽");
    assert_eq!(
        snapshot.style_at(column, header).and_then(|style| style.fg),
        Some(theme.muted),
        "组头用次要色: {header_line}"
    );
    assert_eq!(
        frame
            .hits()
            .hit_test(column, header)
            .map(|hit| hit.id.as_str()),
        Some("model-panel"),
        "组头不参与点击: {header_line}"
    );
    assert_eq!(
        row_hits(&frame, "model:"),
        vec!["model:0", "model:1", "model:2"],
        "只有模型行登记命中"
    );
    assert!(
        !text.contains("Alpha · ProvOne"),
        "行内不重复供应商: {text}"
    );

    // 键盘只走模型，组头只是标题
    type_key(&mut ui, &shell, KeyCode::Down);
    let frame = render(&mut ui, &shell, 100, 30, 1_002);
    assert_eq!(
        row_bg(&frame, "model:1"),
        Some(theme.accent_soft),
        "↓ 落到同节下一项"
    );
    type_key(&mut ui, &shell, KeyCode::Down);
    let frame = render(&mut ui, &shell, 100, 30, 1_003);
    assert_eq!(
        row_bg(&frame, "model:2"),
        Some(theme.accent_soft),
        "再 ↓ 跨到下一节"
    );

    // 过滤只认模型自己：供应商名不把整组拉进来
    for ch in "ProvOne".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let frame = render(&mut ui, &shell, 100, 30, 1_004);
    let snapshot = frame.snapshot();
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "model-panel")
        .map(|hit| hit.rect)
        .expect("选择器遮罩缺失");
    let text = ((panel.y + 1)..panel.bottom())
        .filter_map(|y| snapshot.row(y))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !text.contains("Alpha") && row_hits(&frame, "model:").is_empty(),
        "供应商名不参与过滤: {text}"
    );
}

/// 窗口滚进长供应商中间时组头吸顶：一级标题始终在，模型继续按行滚
#[test]
fn the_model_picker_pins_the_provider_header_inside_a_long_section() {
    let mut shell = shell(model_caps());
    shell.state.models = (1..=16)
        .map(|index| ModelSpec {
            id: format!("m-{index}"),
            label: format!("Model {index}"),
            provider: Some("ProvLong".to_owned()),
            description: None,
            is_default: index == 16,
            efforts: Vec::new(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        })
        .collect();
    let session = SessionId::new("s-provider-long");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "长供应商".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: Some("m-16".to_owned()),
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 100, 30, 1_001);
    let snapshot = frame.snapshot();
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "model-panel")
        .map(|hit| hit.rect)
        .expect("选择器遮罩缺失");
    let search = (panel.y..panel.bottom())
        .find(|y| {
            snapshot
                .row(*y)
                .is_some_and(|line| line.contains("Search/"))
        })
        .expect("搜索行");
    assert!(
        snapshot
            .row(search + 1)
            .is_some_and(|line| line.contains("ProvLong")),
        "窗口在节中间时组头吸顶"
    );
    assert_eq!(
        row_bg(&frame, "model:15"),
        Some(Theme::default().accent_soft),
        "当前模型仍在窗口里"
    );
}
