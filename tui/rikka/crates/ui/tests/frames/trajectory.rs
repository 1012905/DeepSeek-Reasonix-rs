//! 轨迹屏：落点、抬头、展开、空态与关列

use crate::support::*;

fn opened(shell: &Shell) -> Ui {
    let mut ui = chat_ui(shell);
    // 先画一帧：列宽解算读的是上一帧的整帧宽度
    render(&mut ui, shell, 120, 30, 0);
    press(&mut ui, shell, Effect::Action(Action::OpenTrajectory));
    ui
}

#[test]
fn a_skill_user_message_shows_its_mark_in_the_trajectory() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = next_seq(&shell, &session);
    let turn = TurnId::new("t-skill");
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
            text: "看看这次改动".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: vec!["review".to_owned()],
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session,
            turn,
            usage: None,
            ended_at_ms: None,
        },
    );

    let mut ui = opened(&shell);
    let text = render(&mut ui, &shell, 120, 30, 1).snapshot().text();
    assert!(text.contains("@skill:review"), "{text}");
    assert!(text.contains("看看这次改动"), "{text}");
}

#[test]
fn ctrl_t_opens_a_trajectory_column_and_keeps_the_chat() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let text = frame.snapshot().text();

    assert_eq!(ui.route_info(&shell.state).screen, "trajectory");
    assert!(text.contains("轨迹 · 布局对话"), "抬头缺标题:\n{text}");
    assert!(text.contains("1 轮"), "抬头缺轮数:\n{text}");
    assert!(text.contains("1 工具"), "抬头缺工具数:\n{text}");
    for needle in ["USR", "AST", "TOL", "bash", "第 1 轮"] {
        assert!(text.contains(needle), "缺 {needle}:\n{text}");
    }
    assert!(
        frame.texts().region(&s1("draft")).is_some(),
        "轨迹列不能顶掉对话列"
    );
    assert!(
        frame.texts().region("trajectory:s-1#chrome:0").is_some(),
        "抬头应是可选文本"
    );
    assert!(
        frame.texts().region("trajectory:s-1#line:0").is_some(),
        "正文首行应是可选文本"
    );

    let draft = frame.texts().region(&s1("draft")).unwrap().rect;
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "trajectory:s-1:0")
        .expect("轨迹行命中")
        .rect;
    assert!(row.x > draft.x, "轨迹列应在对话右侧");
}

#[test]
fn the_footer_hints_are_buttons_that_click_through() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let theme = Theme::default();
    let back = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "hint:trajectory:s-1:back")
        .expect("返回提示是按钮")
        .rect;
    assert_eq!(
        frame
            .snapshot()
            .style_at(back.x, back.y)
            .and_then(|cell| cell.bg),
        Some(theme.background),
        "没有悬停时保持底栏底色"
    );

    // 悬停只铺按钮底色，不动选中
    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("hint:trajectory:s-1:back".to_owned()))],
    );
    let hovered = render(&mut ui, &shell, 120, 30, 2);
    assert_eq!(
        row_bg(&hovered, "hint:trajectory:s-1:back"),
        Some(theme.hover),
        "悬停要铺按钮底色"
    );

    // 点击返回与 Esc 同一个落点
    press(&mut ui, &shell, click_once("hint:trajectory:s-1:back"));
    render(&mut ui, &shell, 120, 30, 3);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn clicking_the_expand_hint_toggles_the_selected_row() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    let frame = render(&mut ui, &shell, 120, 30, 1);
    assert!(
        frame
            .hits()
            .iter()
            .any(|hit| hit.id == "hint:trajectory:s-1:expand"),
        "展开提示是按钮"
    );

    // 默认选中末条工具调用：点展开与按 Enter 同落点
    press(&mut ui, &shell, click_once("hint:trajectory:s-1:expand"));
    let text = render(&mut ui, &shell, 120, 30, 2).snapshot().text();
    assert!(text.contains("参数"), "点击展开缺参数:\n{text}");
    assert!(text.contains("结果"), "点击展开缺结果:\n{text}");
}

#[test]
fn the_footer_bar_lists_the_move_hint_between_the_two_buttons() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    let text = render(&mut ui, &shell, 120, 30, 1).snapshot().text();
    assert!(
        text.contains("↑↓ 选择 · Enter 展开 · Esc 返回"),
        "底栏缺提示:\n{text}"
    );
}

/// 底栏落在内容区最后一行：它按内容区坐标算，却挂在根层上，曾整体高一行把正文末行压掉
#[test]
fn the_footer_bar_sits_below_the_last_body_row() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    // 灌满一屏正文，末行才会顶到底栏上面
    let mut seq = next_seq(&shell, &session);
    let turn = TurnId::new("t-long");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    for index in 0..40 {
        let next = Seq(seq + 1);
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: next,
                block: ContentBlock::ToolCall {
                    call_id: format!("c-{index}"),
                    name: "bash".to_owned(),
                    arguments: "{}".to_owned(),
                    key_field: None,
                },
            },
        );
    }
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session,
            turn,
            usage: None,
            ended_at_ms: None,
        },
    );

    let mut ui = opened(&shell);
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let back = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "hint:trajectory:s-1:back")
        .expect("底栏返回")
        .rect;
    let last = frame
        .hits()
        .iter()
        .filter(|hit| hit.id.starts_with("trajectory:s-1:"))
        .max_by_key(|hit| hit.rect.y)
        .expect("正文行")
        .rect;
    // 120x30：上下各一行页边距，内容区最后一行是 28
    assert_eq!(back.y, 28, "底栏要落在内容区最后一行");
    assert_eq!(last.y + 1, back.y, "正文末行紧贴底栏上方");
    let text = frame.snapshot().text();
    assert!(
        text.lines()
            .nth(28)
            .is_some_and(|line| line.contains("↑↓ 选择")),
        "底栏提示在最后一行：\n{text}"
    );
    assert!(
        text.lines()
            .nth(27)
            .is_some_and(|line| line.contains("TOL")),
        "正文末行在底栏之上：\n{text}"
    );
}

#[test]
fn dragging_a_trajectory_line_survives_wheeling() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = next_seq(&shell, &session);
    let turn = TurnId::new("t-scroll");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    for index in 0..40 {
        let next = Seq(seq + 1);
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: next,
                block: ContentBlock::ToolCall {
                    call_id: format!("c-{index}"),
                    name: "bash".to_owned(),
                    arguments: "{}".to_owned(),
                    key_field: None,
                },
            },
        );
    }
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session,
            turn,
            usage: None,
            ended_at_ms: None,
        },
    );

    let mut ui = opened(&shell);
    let mut frame = render(&mut ui, &shell, 120, 30, 1_000);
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

    // 先离开底部，滚轮才有下行空间
    for _ in 0..6 {
        let effects = router.handle(
            &mouse(tui_input::MouseEventKind::ScrollUp, 100, 10),
            &frame,
            &context,
            now,
        );
        ui.dispatch(&shell.state, &effects);
    }
    frame = render(&mut ui, &shell, 120, 30, 1_001);
    // 选最下面一条正文行，往下滚三格后它仍留在窗口里
    let row = frame
        .hits()
        .iter()
        .filter(|hit| hit.id.starts_with("trajectory:s-1:"))
        .max_by_key(|hit| hit.rect.y)
        .cloned()
        .expect("正文行");
    let point = frame
        .texts()
        .point_at(row.rect.x.saturating_add(1), row.rect.y)
        .expect("正文行可选");
    let line = point.region.clone();
    let before = frame.texts().region(&line).expect("行文本").rect;

    router.handle(
        &mouse(
            tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
            row.rect.x.saturating_add(1),
            row.rect.y,
        ),
        &frame,
        &context,
        now,
    );
    router.handle(
        &mouse(
            tui_input::MouseEventKind::Drag(tui_input::MouseButton::Left),
            row.rect.x.saturating_add(14),
            row.rect.y,
        ),
        &frame,
        &context,
        now,
    );
    router.handle(
        &mouse(
            tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
            row.rect.x.saturating_add(14),
            row.rect.y,
        ),
        &frame,
        &context,
        now,
    );
    assert!(router.selection().is_active(), "正文行应能拖选");
    let expected = router
        .selection()
        .clone()
        .copy(frame.texts())
        .expect("copy")
        .trim()
        .to_owned();
    assert!(!expected.is_empty(), "{expected:?}");

    // 滚轮三格：同一行上移九行，region id 与文字不能换
    for _ in 0..3 {
        let effects = router.handle(
            &mouse(tui_input::MouseEventKind::ScrollDown, 100, 10),
            &frame,
            &context,
            now,
        );
        ui.dispatch(&shell.state, &effects);
    }
    frame = render(&mut ui, &shell, 120, 30, 1_002);
    let after = frame.texts().region(&line).expect("滚轮后同一行仍在");
    assert_eq!(
        after.rect.y,
        before.y.saturating_sub(9),
        "同一行应随内容上移九行"
    );
    let spans = router.selection().spans(frame.texts());
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].rect.y, after.rect.y, "{spans:?}");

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

#[test]
fn a_narrow_trajectory_keeps_the_action_hints_and_drops_the_move_note() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    // 44 + 1 + 34：轨迹列只有 34 宽，内容区 30 列
    let text = render(&mut ui, &shell, 79, 30, 1).snapshot().text();
    assert!(
        text.contains("Enter 展开 · Esc 返回"),
        "动作提示要留着:\n{text}"
    );
    assert!(!text.contains("↑↓ 选择"), "说明项先让位:\n{text}");
}

#[test]
fn an_unselected_row_keeps_the_panel_background() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    // 选中挪到末条，首条就没高亮，只剩面板底色
    press(&mut ui, &shell, Effect::Action(Action::ScrollBottom));
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "trajectory:s-1:0")
        .expect("轨迹行命中")
        .rect;
    let theme = Theme::default();
    assert_eq!(
        frame
            .snapshot()
            .style_at(row.x, row.y)
            .map(|style| style.bg),
        Some(Some(theme.background)),
        "未选中行不能把面板底色刷掉"
    );
}

#[test]
fn the_user_badge_paints_a_blue_block_with_white_letters() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    let frame = render(&mut ui, &shell, 120, 30, 1);
    // 首条是用户；用户行没有状态标记，行首 4 格缩进后是五格徽章
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "trajectory:s-1:0")
        .expect("用户行命中")
        .rect;
    let theme = Theme::default();
    let cell = frame
        .snapshot()
        .style_at(row.x + 4, row.y)
        .expect("徽章首格");
    assert_eq!(
        cell.fg,
        Some(tui_render::Color::Rgb(255, 255, 255)),
        "用户徽章要白字"
    );
    assert_ne!(cell.bg, Some(theme.background), "徽章不能没有底色");
    assert_ne!(cell.bg, Some(theme.user), "亮蓝要压暗到白字可读");
    let Some(tui_render::Color::Rgb(red, _, blue)) = cell.bg else {
        panic!("徽章底色应为 RGB");
    };
    assert!(blue > red, "用户徽章要偏蓝");
    // 五格色块连成一块，紧跟一格面板底色再进正文
    for offset in 4..9 {
        assert_eq!(
            frame
                .snapshot()
                .style_at(row.x + offset, row.y)
                .and_then(|style| style.bg),
            cell.bg,
            "徽章第 {offset} 列底色不连续"
        );
    }
    assert_eq!(
        frame
            .snapshot()
            .style_at(row.x + 9, row.y)
            .and_then(|style| style.bg),
        Some(theme.background),
        "徽章后面只留一格间隔"
    );
}

#[test]
fn enter_expands_the_selected_row_and_collapses_it_again() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    render(&mut ui, &shell, 120, 30, 1);

    // 末条是工具调用；`End` 把选中挪过去，`Enter` 展开
    press(&mut ui, &shell, Effect::Action(Action::ScrollBottom));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 30, 2).snapshot().text();
    assert!(text.contains("参数"), "展开体缺参数:\n{text}");
    assert!(text.contains("结果"), "展开体缺结果:\n{text}");

    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 30, 3).snapshot().text();
    assert!(!text.contains("参数"), "再按一次应收起:\n{text}");
}

#[test]
fn esc_and_ctrl_t_both_close_the_trajectory_column() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    render(&mut ui, &shell, 120, 30, 1);

    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let frame = render(&mut ui, &shell, 120, 30, 2);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
    assert!(
        !frame
            .hits()
            .iter()
            .any(|hit| hit.id.starts_with("trajectory:")),
        "列应当关掉"
    );

    press(&mut ui, &shell, Effect::Action(Action::OpenTrajectory));
    render(&mut ui, &shell, 120, 30, 3);
    press(&mut ui, &shell, Effect::Action(Action::OpenTrajectory));
    render(&mut ui, &shell, 120, 30, 4);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn a_narrow_terminal_refuses_the_trajectory_column() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    // 44 + 1 + 34 = 79，78 列差一格
    render(&mut ui, &shell, 78, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenTrajectory));
    let frame = render(&mut ui, &shell, 78, 30, 1);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
    assert!(
        !frame
            .hits()
            .iter()
            .any(|hit| hit.id.starts_with("trajectory:")),
        "放不下就不开列"
    );
    assert!(frame.snapshot().text().contains("放不下"), "拒绝要说差多少");
}

#[test]
fn an_empty_session_shows_the_empty_state() {
    let mut shell = shell(full_caps());
    let session = SessionId::new("s-empty");
    let mut seq = 10;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "空会话".to_owned(),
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

    let mut ui = Ui::new();
    let column = ui.focused_column();
    ui.open_chat(&session, column);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenTrajectory));
    let text = render(&mut ui, &shell, 120, 30, 1).snapshot().text();
    assert_eq!(ui.route_info(&shell.state).screen, "trajectory");
    assert!(text.contains("暂无轨迹"), "空态缺文案:\n{text}");
}

#[test]
fn deleting_the_session_closes_the_trajectory_column() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = opened(&shell);
    render(&mut ui, &shell, 120, 30, 1);

    let mut seq = 950;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionRemoved {
            session: session.clone(),
        },
    );
    let frame = render(&mut ui, &shell, 120, 30, 2);
    assert_eq!(ui.route_info(&shell.state).screen, "launchpad");
    assert!(
        !frame
            .hits()
            .iter()
            .any(|hit| hit.id.starts_with("trajectory:")),
        "会话没了，轨迹列整列移除"
    );
}

#[test]
fn closing_the_chat_column_closes_the_trajectory_column() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    render(&mut ui, &shell, 120, 30, 1);

    // 焦点回对话列，Alt+W 关整列：轨迹列随对话一起关，最后一列换回落地页
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    let actions = press(&mut ui, &shell, alt_key(KeyCode::Char('w')));
    let frame = render(&mut ui, &shell, 120, 30, 2);
    assert_eq!(ui.route_info(&shell.state).screen, "launchpad");
    assert!(
        frame
            .hits()
            .iter()
            .all(|hit| !hit.id.starts_with("trajectory:")),
        "对话销毁后轨迹列一起关闭"
    );
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::Detach { .. })),
        "关对话列要交回会话：{actions:?}"
    );
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::Unview { .. })),
        "关轨迹列要放掉投影保活：{actions:?}"
    );
}

#[test]
fn covering_the_chat_keeps_the_trajectory_column() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    render(&mut ui, &shell, 120, 30, 1);

    // 焦点回对话列，Ctrl+S 把对话压进返回栈：对话没销毁，轨迹留着
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    press(&mut ui, &shell, ctrl_key('s'));
    let frame = render(&mut ui, &shell, 120, 30, 2);
    assert_eq!(ui.route_info(&shell.state).screen, "sessions");
    assert!(
        frame
            .hits()
            .iter()
            .any(|hit| hit.id.starts_with("trajectory:")),
        "对话只是被盖住，轨迹应该还在"
    );
}

#[test]
fn the_trace_command_binds_the_trajectory_to_the_chat() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 120, 30, 0);

    press(&mut ui, &shell, paste("/trace"));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    render(&mut ui, &shell, 120, 30, 1);
    assert_eq!(ui.route_info(&shell.state).screen, "trajectory");

    press(&mut ui, &shell, alt_key(KeyCode::Left));
    press(&mut ui, &shell, alt_key(KeyCode::Char('w')));
    render(&mut ui, &shell, 120, 30, 2);
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "launchpad",
        "/trace 打开的轨迹列也要随对话关闭"
    );
}

#[test]
fn hovering_the_trajectory_row_lights_it_even_when_another_column_has_focus() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = opened(&shell);
    render(&mut ui, &shell, 120, 30, 1);

    // 焦点回对话列：轨迹列不是焦点列
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    let id = format!("trajectory:{}:0", session.as_str());
    press(&mut ui, &shell, Effect::Hover(Some(id.clone())));
    let frame = render(&mut ui, &shell, 120, 30, 2);
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == id)
        .expect("轨迹行命中")
        .rect;
    let style = frame.snapshot().style_at(row.x, row.y).expect("行首格");
    assert_eq!(
        style.bg,
        Theme::default().hover().bg,
        "非焦点列也要铺悬停底色"
    );
}

#[test]
fn an_eighty_column_terminal_fits_both_columns_and_drops_the_wide_stats() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    // 44 + 1 + 34 = 79，80 列刚好并排
    let text = render(&mut ui, &shell, 80, 30, 1).snapshot().text();
    assert_eq!(ui.route_info(&shell.state).screen, "trajectory");
    assert!(text.contains("1 轮"), "{text}");
    assert!(!text.contains("1 工具"), "窄列只留轮数:\n{text}");
}

#[test]
fn a_short_column_drops_the_stats_and_the_hint_bar() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    let text = render(&mut ui, &shell, 120, 9, 1).snapshot().text();
    assert!(text.contains("轨迹 · 布局对话"), "{text}");
    assert!(!text.contains("1 工具"), "矮屏先撤统计:\n{text}");
    assert!(!text.contains("Esc 返回"), "矮屏再撤底栏:\n{text}");
    assert!(text.contains("bash"), "正文要留着:\n{text}");
}

#[test]
fn lanes_and_the_total_duration_follow_the_timestamp_capability() {
    let mut shell = shell(timed_caps());
    seed_timed_chat(&mut shell);
    let mut ui = opened(&shell);
    let frame = render(&mut ui, &shell, 160, 30, 1);
    let text = frame.snapshot().text();
    for needle in ["输入", "模型", "工具", "1 轮", "10s"] {
        assert!(text.contains(needle), "缺 {needle}:\n{text}");
    }
    // 三条泳道各有一段底色：模型用金色，工具用告警色
    let theme = Theme::default();
    let painted = |color| {
        (2..=4).any(|y| {
            (0..160).any(|x| {
                frame
                    .snapshot()
                    .style_at(x, y)
                    .is_some_and(|s| s.bg == Some(color))
            })
        })
    };
    assert!(painted(theme.gold), "模型泳道没有底色块:\n{text}");
    assert!(painted(theme.warning), "工具泳道没有底色块:\n{text}");
}

#[test]
fn a_wide_column_shows_the_clock_and_the_tool_duration_on_the_row() {
    let mut shell = shell(timed_caps());
    seed_timed_chat(&mut shell);
    let mut ui = opened(&shell);
    let text = render(&mut ui, &shell, 160, 30, 1).snapshot().text();
    assert!(
        text.contains("12:00") || text.contains("00:00"),
        "行尾缺时刻:\n{text}"
    );
    assert!(text.contains("3s"), "工具行尾缺耗时:\n{text}");
}

#[test]
fn without_the_capability_the_lanes_stay_hidden() {
    let mut shell = shell(full_caps());
    seed_timed_chat(&mut shell);
    let mut ui = opened(&shell);
    let text = render(&mut ui, &shell, 160, 30, 1).snapshot().text();
    assert!(!text.contains("模型"), "没声明能力就不画泳道:\n{text}");
    assert!(!text.contains("10s"), "没有能力就不算总时长:\n{text}");
    assert!(text.contains("1 轮"), "统计照旧:\n{text}");
}

#[test]
fn a_narrow_column_drops_the_lanes_but_keeps_the_rows() {
    let mut shell = shell(timed_caps());
    seed_timed_chat(&mut shell);
    let mut ui = opened(&shell);
    let text = render(&mut ui, &shell, 80, 30, 1).snapshot().text();
    assert!(!text.contains("模型"), "窄列不画泳道:\n{text}");
    assert!(text.contains("read"), "正文要留着:\n{text}");
}

#[test]
fn a_mid_height_column_keeps_only_the_turn_count() {
    let mut shell = shell(timed_caps());
    seed_timed_chat(&mut shell);
    let mut ui = opened(&shell);
    let text = render(&mut ui, &shell, 160, 12, 1).snapshot().text();
    assert!(text.contains("1 轮"), "轮数要留着:\n{text}");
    assert!(!text.contains("1 工具"), "矮一档先撤工具数:\n{text}");
    assert!(!text.contains("10s"), "总时长跟泳道一起撤:\n{text}");
    assert!(text.contains("read"), "正文要留着:\n{text}");
}

#[test]
fn the_system_block_sits_above_the_first_turn_and_expands() {
    let mut shell = shell(injected_caps());
    seed_injected_chat(&mut shell);
    let mut ui = opened(&shell);
    let text = render(&mut ui, &shell, 120, 24, 1).snapshot().text();
    assert!(text.contains("SYS"), "缺系统块:\n{text}");
    let system = text.find("SYS").expect("系统块");
    let turn = text.find("第 1 轮").expect("回合分隔");
    assert!(system < turn, "系统块要在第一轮上面:\n{text}");
    assert!(text.contains("You are the mock coding agent."), "{text}");
    assert!(!text.contains("Keep diffs small."), "折叠只留首行:\n{text}");

    // `Home` 把选中挪到系统块，`Enter` 展开全文
    press(&mut ui, &shell, Effect::Action(Action::ScrollTop));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 24, 2).snapshot().text();
    assert!(text.contains("Keep diffs small."), "展开缺全文:\n{text}");
}

#[test]
fn a_context_row_shows_the_injection_and_its_source_only_when_open() {
    let mut shell = shell(injected_caps());
    seed_injected_chat(&mut shell);
    let mut ui = opened(&shell);
    let text = render(&mut ui, &shell, 120, 24, 1).snapshot().text();
    assert!(text.contains("CTX"), "缺上下文行:\n{text}");
    assert!(text.contains("先读投影"), "折叠行要有首行:\n{text}");
    assert!(!text.contains("来源"), "来源只在展开体里:\n{text}");

    // 选中顺序：系统、用户、上下文、助手；从末条往上走一格落在上下文
    press(&mut ui, &shell, Effect::Action(Action::ScrollBottom));
    type_key(&mut ui, &shell, KeyCode::Up);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 24, 2).snapshot().text();
    assert!(text.contains("来源 system_reminder"), "{text}");
}

/// 一个带附挂 diff 的工具回合，供轨迹屏展开验收
fn seed_tool_diff(shell: &mut Shell) -> SessionId {
    let session = SessionId::new("s-diff");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "编辑对话".to_owned(),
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
    let turn = TurnId::new("t-1");
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        shell,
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
    let next = Seq(seq + 1);
    apply(
        shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::ToolCall {
                call_id: "c-1".to_owned(),
                name: "edit".to_owned(),
                arguments: "{\"path\":\"src/main.rs\"}".to_owned(),
                key_field: None,
            },
        },
    );
    let next = Seq(seq + 1);
    apply(
        shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Diff {
                call_id: Some("c-1".to_owned()),
                path: "src/main.rs".to_owned(),
                patch: "@@ -1,3 +1,3 @@ fn main\n context\n-old\n+new\n tail".to_owned(),
                status: DiffStatus::Modified,
                additions: Some(1),
                deletions: Some(1),
            },
        },
    );
    let next = Seq(seq + 1);
    apply(
        shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::ToolResult {
                call_id: "c-1".to_owned(),
                output: "ok".to_owned(),
                is_error: false,
            },
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn,
            usage: None,
        },
    );
    session
}

#[test]
fn a_tool_diff_expands_in_the_trajectory_with_hunks_and_numbers() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    seed_tool_diff(&mut shell);
    let mut ui = opened(&shell);
    render(&mut ui, &shell, 120, 30, 1);
    press(&mut ui, &shell, Effect::Action(Action::ScrollBottom));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 30, 2).snapshot().text();
    assert!(text.contains("改动"), "展开体缺改动段:\n{text}");
    assert!(text.contains("@@ -1,3 +1,3 @@ fn main"), "{text}");
    assert!(text.contains("-old") && text.contains("+new"), "{text}");
    assert!(
        text.contains("2   -old") || text.contains("2 -old"),
        "{text}"
    );
}

#[test]
fn a_settled_tool_row_puts_a_green_check_in_the_left_gutter() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = opened(&shell);
    let frame = render(&mut ui, &shell, 120, 30, 1);
    let text = frame.snapshot().text();
    assert!(text.contains("  ✓  TOL  bash"), "工具行缺行首勾:\n{text}");
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "trajectory:s-1:2")
        .expect("工具行命中")
        .rect;
    let theme = Theme::default();
    assert_eq!(
        frame
            .snapshot()
            .style_at(row.x + 2, row.y)
            .and_then(|style| style.fg),
        Some(theme.success),
        "行首勾要取工具卡点号的绿"
    );
    assert_ne!(
        frame
            .snapshot()
            .style_at(row.x + 4, row.y)
            .and_then(|style| style.bg),
        Some(theme.background),
        "标记占缩进第 3 格，徽章紧跟其后"
    );
}

#[test]
fn without_the_diff_capability_the_trajectory_hides_the_section() {
    let mut shell = shell(full_caps());
    seed_tool_diff(&mut shell);
    let mut ui = opened(&shell);
    render(&mut ui, &shell, 120, 30, 1);
    press(&mut ui, &shell, Effect::Action(Action::ScrollBottom));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 120, 30, 2).snapshot().text();
    assert!(!text.contains("改动"), "能力位关闭不能画改动段:\n{text}");
    assert!(!text.contains("± src/main.rs"), "{text}");
}
