//! 会话屏交互

use crate::support::*;

/// 超过一页的会话，用来观察末页是否被填满
pub(crate) fn many_sessions() -> Shell {
    let mut shell = sessions_shell();
    let mut seq = 300;
    for index in 3..=7u64 {
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: SessionId::new(format!("s-{index}")),
                    title: format!("会话 {index}"),
                    cwd: Some("C:/work/agent-tui".to_owned()),
                    status: SessionStatus::Idle,
                    updated_at_ms: index,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        );
    }
    shell
}

/// 100x30 一页放 24 条，补到 40 条才看得到窗口滚动
pub(crate) fn sessions_overflow() -> Shell {
    let mut shell = many_sessions();
    let mut seq = 400;
    for index in 8..=40u64 {
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: SessionId::new(format!("s-{index}")),
                    title: format!("会话 {index}"),
                    cwd: Some("C:/work/agent-tui".to_owned()),
                    status: SessionStatus::Idle,
                    updated_at_ms: index,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        );
    }
    shell
}

/// 30 个工作区，左栏一页装不下，用来看窗口怎么滚
pub(crate) fn many_workspaces() -> Shell {
    let mut shell = sessions_shell();
    let mut seq = 500;
    for index in 0..30u64 {
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: SessionId::new(format!("rail-{index}")),
                    title: format!("工作区会话 {index}"),
                    cwd: Some(format!("C:/work/ws-{index:02}")),
                    status: SessionStatus::Idle,
                    updated_at_ms: 1_000 - index,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        );
    }
    shell
}

#[test]
fn sessions_screen_groups_by_workspace_and_lists_titles() {
    let mut shell = shell(
        full_caps()
            .with(caps::SESSIONS_TITLE)
            .with(caps::SESSIONS_DELETE),
    );
    seed_chat(&mut shell);
    let mut seq = 200;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: SessionId::new("s-2"),
                title: "另一个会话".to_owned(),
                cwd: Some("C:/work/docs".to_owned()),
                status: SessionStatus::Idle,
                updated_at_ms: 2,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    let mut ui = sessions_ui();
    let frame = render(&mut ui, &shell, 70, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("会话"), "{text}");
    assert!(text.contains("布局对话"), "{text}");
    assert!(text.contains("另一个会话"), "{text}");
    assert!(!text.contains("工作区"), "{text}");

    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("工作区"), "{text}");
    assert!(text.contains("agent-tui"), "{text}");
    assert!(text.contains("docs"), "{text}");
}

#[test]
fn worktrees_and_subdirectories_join_the_main_checkout_group() {
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("rikka-proj");
    let admin = main.join(".git").join("worktrees").join("side");
    std::fs::create_dir_all(&admin).unwrap();
    std::fs::write(admin.join("commondir"), "../..\n").unwrap();
    let side = temp.path().join("rikka-proj-side");
    std::fs::create_dir(&side).unwrap();
    std::fs::write(side.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    let nested = main.join("crates").join("ui");
    std::fs::create_dir_all(&nested).unwrap();

    let mut shell = shell(full_caps());
    let mut seq = 1;
    for (id, title, cwd, updated) in [
        ("main-session", "主目录会话", &main, 3u64),
        ("side-session", "工作树会话", &side, 2),
        ("nested-session", "子目录会话", &nested, 1),
    ] {
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: SessionId::new(id),
                    title: title.to_owned(),
                    cwd: Some(cwd.to_string_lossy().into_owned()),
                    status: SessionStatus::Idle,
                    updated_at_ms: updated,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        );
    }

    let mut ui = Ui::new();
    ui.show(Screen::Sessions);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    let hits = row_hits(&frame, "sessions-group:");
    assert_eq!(hits.len(), 1, "三个目录要并成一个工作区: {text}");
    assert_eq!(hits[0], "sessions-group:0");
    let rail = text
        .lines()
        .find(|line| line.contains("rikka-proj"))
        .unwrap_or_else(|| panic!("missing workspace row: {text}"));
    assert!(rail.contains('3'), "工作区计数要算上 worktree: {rail}");
    assert!(
        !text.contains("rikka-proj-side"),
        "worktree 不单独成组: {text}"
    );
    for title in ["主目录会话", "工作树会话", "子目录会话"] {
        assert!(text.contains(title), "{title} missing: {text}");
    }
}

#[test]
fn sessions_rename_caret_sits_after_the_title() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 70, 20, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('r'));
    for width in [70u16, 100] {
        let frame = render(&mut ui, &shell, width, 20, 1_000);
        let text = frame.snapshot().text();
        let row = text
            .lines()
            .find(|line| line.contains("重命名会话"))
            .unwrap_or_else(|| panic!("rename hint missing: {text}"));
        let expected = u16::try_from(UnicodeWidthStr::width(row.trim_end())).unwrap();
        assert_eq!(
            frame.cursor().map(|cursor| cursor.x),
            Some(expected),
            "caret drifted at {width} columns: {text}"
        );
    }
}

#[test]
fn sessions_search_accepts_shifted_characters() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 70, 20, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    shift_key(&mut ui, &shell, 'A');
    type_key(&mut ui, &shell, KeyCode::Char('b'));
    let text = render(&mut ui, &shell, 70, 20, 1_000).snapshot().text();
    assert!(text.contains("⌕ Ab"), "shifted input was dropped: {text}");
}

#[test]
fn q_closes_the_sessions_screen_without_quitting() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 70, 20, 1_000);
    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char('q'),
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn sessions_list_ignores_ctrl_shortcuts() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 70, 20, 1_000);
    for code in [KeyCode::Char('n'), KeyCode::Char('q')] {
        let actions = press(
            &mut ui,
            &shell,
            Effect::Key(KeyEvent {
                code,
                modifiers: Modifiers::ctrl(),
            }),
        );
        assert!(actions.is_empty(), "{code:?}: {actions:?}");
    }
}

#[test]
fn sessions_enter_follows_the_selected_row_after_the_list_shrinks() {
    let mut shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 70, 20, 1_000);
    type_key(&mut ui, &shell, KeyCode::Down);
    type_key(&mut ui, &shell, KeyCode::Down);
    shell.state.sessions.remove(&SessionId::new("s-1"));

    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(actions.as_slice(), [UiAction::Attach { .. }]),
        "selected row did not attach: {actions:?}"
    );
}

#[test]
fn sessions_keep_the_workspace_by_name_when_a_filter_reorders_groups() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 1_000);
    type_key(&mut ui, &shell, KeyCode::Right);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    for ch in ['s', '-', '1'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }

    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    match actions.as_slice() {
        [UiAction::Attach { session, .. }] => assert_eq!(session.as_str(), "s-1"),
        other => panic!("filtered list lost the workspace: {other:?}"),
    }
}

#[test]
fn workspace_entries_put_the_path_under_the_name() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    let lines: Vec<&str> = text.lines().collect();
    let title = lines
        .iter()
        .position(|line| line.contains("docs"))
        .unwrap_or_else(|| panic!("missing workspace name: {text}"));
    assert!(lines[title].contains("▌ docs"), "上行是名称: {text}");
    assert!(
        lines[title + 1].contains("C:/work/docs"),
        "下行是路径: {text}"
    );

    // 两行一条共用一个命中区，点哪一行都落在同一个工作区上
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "sessions-group:0")
        .expect("workspace hit");
    assert_eq!(hit.rect.height, 2, "两行一条共用一个命中区");
    assert_eq!(
        frame
            .snapshot()
            .style_at(hit.rect.x + 2, hit.rect.y + 1)
            .and_then(|style| style.bg),
        Some(Theme::default().accent_soft),
        "选中底色铺满两行"
    );
}

#[test]
fn clicking_a_workspace_selects_and_expands_its_group() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    let outcome = ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: "sessions-group:1".to_owned(),
            action: None,

            count: 1,
        }],
    );
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("▌ agent-tui"), "{text}");
    assert!(text.contains("布局对话"), "{text}");
    assert!(!text.contains("另一个会话"), "{text}");
}

#[test]
fn group_titles_use_the_same_selected_hover_ladder_as_providers() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let selected = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "sessions-group:0")
        .expect("selected group");
    let title = frame
        .snapshot()
        .style_at(selected.rect.x + 2, selected.rect.y)
        .expect("selected title");
    assert_eq!(title.fg, Some(ui.theme().accent), "选中用强调色");
    assert!(title.bold, "选中要加粗");

    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("sessions-group:1".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let hovered = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "sessions-group:1")
        .expect("hovered group");
    let title = frame
        .snapshot()
        .style_at(hovered.rect.x + 2, hovered.rect.y)
        .expect("hovered title");
    assert_eq!(title.fg, ui.theme().body().fg, "悬停提亮到正文色");
    assert!(!title.bold, "悬停不加粗");
}

#[test]
fn workspace_hover_only_highlights() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("sessions-group:1".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert_eq!(
        row_bg(&frame, "sessions-group:1"),
        Some(Theme::default().hover)
    );
    assert_eq!(
        row_bg(&frame, "sessions-group:0"),
        Some(Theme::default().accent_soft)
    );
    let text = frame.snapshot().text();
    assert!(text.contains("▌ docs"), "悬停不改选中: {text}");
    assert!(text.contains("另一个会话"), "列表仍显示已选工作区: {text}");

    // 悬停也不夺焦点：Enter 仍进右侧选中的会话
    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::SendPrompt)]);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Attach { session, .. }] if session == &SessionId::new("s-2")
        ),
        "Enter 只认选中项: {:?}",
        outcome.actions
    );
}

#[test]
fn the_clicked_pane_owns_the_keyboard() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    // 指针路过左栏不夺键盘：↓ 动的还是右侧会话选中项
    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("sessions-group:1".to_owned()))],
    );
    type_key(&mut ui, &shell, KeyCode::Down);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("▌ agent-tui"), "悬停不改工作区: {text}");
    assert!(text.contains("▌ 会话 6"), "↓ 仍在会话列表里走: {text}");

    // 点击左栏空白：焦点落到工作区栏，→ 换工作区
    ui.dispatch(&shell.state, &[click_once("sessions-rail")]);
    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::SendPrompt)]);
    assert!(
        outcome.actions.is_empty(),
        "工作区栏的 Enter 不进入会话: {:?}",
        outcome.actions
    );
    type_key(&mut ui, &shell, KeyCode::Right);
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("▌ docs"), "{text}");
    assert!(text.contains("另一个会话"), "{text}");

    // 点回右侧：焦点回到列表，↓ 继续选会话
    ui.dispatch(&shell.state, &[click_once("sessions-group:0")]);
    ui.dispatch(&shell.state, &[click_once("sessions-row:0")]);
    type_key(&mut ui, &shell, KeyCode::Down);
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(text.contains("▌ 会话 6"), "↓ 回到会话选中项: {text}");
}

#[test]
fn tab_cycles_keyboard_focus_through_the_three_panes() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Down);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("▌ 会话 6"), "↓ 先移动会话选中项: {text}");

    // 列表 → 搜索：光标进搜索栏，纵向键不再动列表或工作区
    type_key(&mut ui, &shell, KeyCode::Tab);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(frame.cursor().is_some(), "搜索栏要拿到光标");
    type_key(&mut ui, &shell, KeyCode::Down);
    let frame = render(&mut ui, &shell, 100, 30, 3);
    let text = frame.snapshot().text();
    assert_eq!(
        row_bg(&frame, "sessions-row:1"),
        Some(Theme::default().accent_soft),
        "搜索栏不响应 ↓: {text}"
    );
    assert!(text.contains("▌ agent-tui"), "搜索栏不切工作区: {text}");

    // 搜索 → 工作区：→ 换工作区
    type_key(&mut ui, &shell, KeyCode::Tab);
    type_key(&mut ui, &shell, KeyCode::Right);
    let text = render(&mut ui, &shell, 100, 30, 4).snapshot().text();
    assert!(text.contains("▌ docs"), "Tab 两次后 → 切工作区: {text}");
    assert!(text.contains("另一个会话"), "{text}");

    // 工作区 → 列表：Enter 进入选中会话
    type_key(&mut ui, &shell, KeyCode::Tab);
    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::SendPrompt)]);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Attach { session, .. }] if session == &SessionId::new("s-2")
        ),
        "转一圈回到列表后 Enter 进入会话: {:?}",
        outcome.actions
    );
}

#[test]
fn arrows_hand_the_keyboard_to_the_axis_pane() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);

    // 列表里 ←：组已到头，焦点照样交给工作区栏
    type_key(&mut ui, &shell, KeyCode::Left);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = frame.snapshot().text();
    assert!(text.contains("▌ agent-tui"), "第一组不再往左: {text}");
    assert!(!text.contains("▌ 会话 7"), "焦点离开列表后不画竖条: {text}");
    let rail = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "sessions-rail")
        .expect("rail region");
    assert_eq!(
        frame
            .snapshot()
            .style_at(rail.rect.x + 2, rail.rect.y)
            .and_then(|style| style.fg),
        Some(Theme::default().accent),
        "焦点要落在工作区标题上"
    );

    // 工作区栏里 →：换到下一个工作区，焦点留在这一栏
    type_key(&mut ui, &shell, KeyCode::Right);
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("▌ docs"), "→ 换工作区: {text}");

    // 工作区栏里 ←：换回 agent-tui，焦点仍在栏内
    type_key(&mut ui, &shell, KeyCode::Left);
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(text.contains("▌ agent-tui"), "{text}");
    assert!(!text.contains("▌ 会话 7"), "列表不画竖条: {text}");

    // ↓：焦点交给会话列表，选中项跟着下移
    type_key(&mut ui, &shell, KeyCode::Down);
    let text = render(&mut ui, &shell, 100, 30, 4).snapshot().text();
    assert!(text.contains("▌ 会话 6"), "↓ 既走选中项也带焦点: {text}");

    // ↑：焦点已在列表，只上移选中项
    type_key(&mut ui, &shell, KeyCode::Up);
    let text = render(&mut ui, &shell, 100, 30, 5).snapshot().text();
    assert!(text.contains("▌ 会话 7"), "{text}");
}

#[test]
fn list_action_keys_stay_off_the_workspace_rail() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[click_once("sessions-rail")]);

    // 单键动作只作用于列表选中项：工作区栏聚焦时既不派动作也不弹确认
    for code in [
        KeyCode::Char('n'),
        KeyCode::Char('x'),
        KeyCode::Char('d'),
        KeyCode::Char('r'),
    ] {
        assert!(
            type_key(&mut ui, &shell, code).is_empty(),
            "{code:?} 在工作区栏不该触发动作"
        );
        assert!(
            !ui.route_info(&shell.state).overlays.contains(&"overlay"),
            "{code:?} 在工作区栏不该弹确认"
        );
    }
    // 提示跟着收起：按不出效果的键不该出现在底部
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(!text.contains("n 新建"), "{text}");
    assert!(!text.contains("d 删除"), "{text}");

    // 回列表后同一个键恢复
    ui.dispatch(&shell.state, &[click_once("sessions-list")]);
    type_key(&mut ui, &shell, KeyCode::Char('d'));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(
        text.contains("此操作不可撤销"),
        "列表里 d 仍要弹确认: {text}"
    );
}

#[test]
fn shift_tab_walks_the_focus_backwards() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    let backtab = |ui: &mut Ui, shell: &Shell| {
        press(
            ui,
            shell,
            Effect::Key(KeyEvent {
                code: KeyCode::BackTab,
                modifiers: Modifiers::shift(),
            }),
        );
    };

    // 列表 ⇄ 工作区仍是一步：反向轮转保留旧习惯
    backtab(&mut ui, &shell);
    type_key(&mut ui, &shell, KeyCode::Right);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("▌ docs"), "Shift+Tab 回到工作区: {text}");

    backtab(&mut ui, &shell);
    type_key(&mut ui, &shell, KeyCode::Down);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let text = frame.snapshot().text();
    assert!(text.contains("▌ docs"), "搜索栏不响应 ↓: {text}");
    assert!(text.contains("另一个会话"), "{text}");
    assert!(frame.cursor().is_some(), "反向轮转落到搜索栏");
}

#[test]
fn slash_focuses_the_search_bar_without_moving_the_list() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    for _ in 0..4 {
        type_key(&mut ui, &shell, KeyCode::Down);
    }
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("▌ 会话 3"), "↓ 把选中挪到第四行: {text}");

    // 进搜索栏只换焦点：选中项和可见窗口都留在原处
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(frame.cursor().is_some(), "搜索栏要拿到光标");
    assert_eq!(
        row_bg(&frame, "sessions-row:4"),
        Some(Theme::default().accent_soft),
        "进搜索栏不该复位选中项: {}",
        frame.snapshot().text()
    );

    // 过滤词一变才回第一条，列表只剩匹配项
    type_key(&mut ui, &shell, KeyCode::Char('7'));
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(text.contains("会话 7"), "{text}");
    assert!(!text.contains("会话 3"), "{text}");
}

#[test]
fn shrinking_past_the_search_bar_drops_the_filter() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('7'));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("⌕ 7"), "{text}");

    // 窄到排不下搜索框时不留过滤词：否则列表少了一半且无处可改
    let text = render(&mut ui, &shell, 30, 30, 2).snapshot().text();
    assert!(!text.contains('⌕'), "{text}");
    assert!(text.contains("会话 6"), "过滤词随搜索栏一起消失: {text}");
}

#[test]
fn esc_leaves_the_search_bar_before_the_screen() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('7'));

    // 有词：先清词并回列表，不离开会话屏
    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::Escape)]);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    assert!(!ui.route_info(&shell.state).editing, "焦点回到列表");
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("▌ 会话 7"), "{text}");
    assert!(text.contains("会话 6"), "清词后列表恢复全部项: {text}");

    // 空搜索：Esc 也只退回列表
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::Escape)]);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);

    // 列表里再按才离开
    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::Escape)]);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn the_footer_hints_are_buttons() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    let frame = render(&mut ui, &shell, 140, 30, 1_000);
    let theme = Theme::default();
    let back = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "hint:sessions:back")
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

    // 悬停只铺底色，不动选中
    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("hint:sessions:back".to_owned()))],
    );
    let hovered = render(&mut ui, &shell, 140, 30, 2_000);
    assert_eq!(row_bg(&hovered, "hint:sessions:back"), Some(theme.hover));

    let outcome = ui.dispatch(&shell.state, &[click_once("hint:sessions:back")]);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn the_new_hint_creates_a_session() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 140, 30, 0);
    let outcome = press(&mut ui, &shell, click_once("hint:sessions:new"));
    assert!(
        matches!(outcome.as_slice(), [UiAction::NewSession { .. }]),
        "{outcome:?}"
    );
}

#[test]
fn clicking_back_in_the_search_bar_clears_the_filter_first() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('7'));

    // 与 Esc 一致：先清词回列表，再点一次才离开
    let outcome = press(&mut ui, &shell, click_once("hint:sessions:back"));
    assert!(outcome.is_empty(), "{outcome:?}");
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("会话 6"), "清词后列表恢复全部项: {text}");

    let outcome = press(&mut ui, &shell, click_once("hint:sessions:back"));
    assert!(outcome.is_empty(), "{outcome:?}");
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn the_selected_row_carries_the_list_focus_bar() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(
        text.contains("▌ 另一个会话"),
        "列表有焦点时选中行左侧画竖条: {text}"
    );

    // 焦点去左栏：竖条消失，选中底色还在
    ui.dispatch(&shell.state, &[click_once("sessions-rail")]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        !frame.snapshot().text().contains("▌ 另一个会话"),
        "列表失焦后不画竖条: {}",
        frame.snapshot().text()
    );
    assert_eq!(
        row_bg(&frame, "sessions-row:0"),
        Some(Theme::default().accent_soft),
        "选中行保留底色"
    );

    // 搜索栏聚焦时同样不画：焦点有且只有一个
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(
        !text.contains("▌ 另一个会话"),
        "搜索栏聚焦时列表不画竖条: {text}"
    );
}

/// 搜索框里的放大镜：图标右边隔一列才是正文
fn search_icon(frame: &Frame) -> (u16, u16) {
    let text = frame.snapshot().text();
    for (y, line) in text.lines().enumerate() {
        if let Some(byte) = line.find('⌕') {
            // 同一行左边还有中文标题：列号按显示宽度算，不能数字符
            let x = u16::try_from(UnicodeWidthStr::width(&line[..byte])).unwrap();
            return (x, u16::try_from(y).unwrap());
        }
    }
    panic!("search box missing: {text}");
}

/// 搜索框里正文第一个字所在的格子：点它等同把焦点与 caret 一起落进去
fn search_text_cell(frame: &Frame) -> (u16, u16) {
    let (x, y) = search_icon(frame);
    (x + 2, y)
}

#[test]
fn the_search_rule_lights_up_with_focus() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    let theme = Theme::default();
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let (x, y) = search_icon(&frame);
    assert_eq!(
        frame.snapshot().style_at(x - 1, y).and_then(|s| s.bg),
        Some(theme.surface_muted),
        "搜索框铺一档浅底色"
    );
    assert_eq!(
        frame.snapshot().style_at(x, y + 1).and_then(|s| s.fg),
        Some(theme.border),
        "列表聚焦时分隔线用边框色"
    );

    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert_eq!(
        frame.snapshot().style_at(x, y + 1).and_then(|s| s.fg),
        Some(theme.focus),
        "搜索栏聚焦时框下那一段换成聚焦色"
    );
    assert_eq!(
        frame.snapshot().style_at(x, y).and_then(|s| s.fg),
        Some(theme.focus),
        "放大镜跟着亮起来"
    );
}

#[test]
fn clicking_the_search_box_keeps_the_query() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('7'));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("⌕ 7"), "{text}");

    // 焦点先去列表，再点回搜索框：只换焦点，词和光标都在
    ui.dispatch(&shell.state, &[click_once("sessions-list")]);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(frame.cursor().is_none(), "离开搜索栏就不该有光标");
    let (x, y) = search_text_cell(&frame);
    click_at(&mut ui, &shell, &frame, x, y);
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert!(frame.snapshot().text().contains("⌕ 7"), "点搜索框不该清词");
    assert!(frame.cursor().is_some(), "点搜索框要拿回光标");
}

#[test]
fn the_workspace_rail_scrolls_to_keep_the_keyboard_selection_visible() {
    let shell = many_workspaces();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[click_once("sessions-rail")]);
    for _ in 0..31 {
        type_key(&mut ui, &shell, KeyCode::Right);
    }
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let hits = row_hits(&frame, "sessions-group:");
    assert!(
        hits.contains(&"sessions-group:31".to_owned()),
        "选中工作区必须在可见窗口里: {hits:?}"
    );
    assert!(
        !hits.contains(&"sessions-group:0".to_owned()),
        "窗口要跟着滚: {hits:?}"
    );
    assert!(
        frame.snapshot().text().contains("▌ agent-tui"),
        "选中行要画标记"
    );
}

#[test]
fn the_workspace_header_marks_the_keyboard_focus() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let rail = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "sessions-rail")
        .expect("rail region");
    // 标题顶格，与工作区栏左沿对齐
    let point = (rail.rect.x, rail.rect.y);
    assert_eq!(
        frame
            .snapshot()
            .style_at(point.0, point.1)
            .and_then(|s| s.fg),
        Some(Theme::default().muted)
    );

    ui.dispatch(&shell.state, &[click_once("sessions-rail")]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert_eq!(
        frame
            .snapshot()
            .style_at(point.0, point.1)
            .and_then(|s| s.fg),
        Some(Theme::default().accent)
    );
}

#[test]
fn wheel_over_the_workspace_rail_does_not_scroll_the_session_list() {
    let shell = many_workspaces();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    // 指针停在第一组上滚三格：左栏窗口下移，右侧会话列表与选中项都不动
    ui.dispatch(
        &shell.state,
        &[Effect::Scroll {
            point: tui_input::Point { x: 0, y: 0 },
            target: Some("sessions-group:0".to_owned()),
            lines: 3,
        }],
    );
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let hits = row_hits(&frame, "sessions-group:");
    assert!(
        !hits.contains(&"sessions-group:0".to_owned()),
        "窗口要跟着滚: {hits:?}"
    );
    let text = frame.snapshot().text();
    assert!(
        text.contains("工作区会话 0"),
        "会话列表还停在选中工作区: {text}"
    );
    assert!(
        !text.contains("▌ ws-00"),
        "选中项没动，只是滚出了窗口: {text}"
    );

    // 键盘一动，窗口贴回选中行
    type_key(&mut ui, &shell, KeyCode::Right);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let hits = row_hits(&frame, "sessions-group:");
    assert!(
        hits.contains(&"sessions-group:0".to_owned()),
        "键盘要贴回选中行: {hits:?}"
    );
}

#[test]
fn clicking_blank_workspace_area_only_focuses_the_rail() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    let outcome = ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: "sessions-rail".to_owned(),
            action: None,

            count: 1,
        }],
    );
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
}

#[test]
fn clicking_blank_list_area_returns_the_keyboard_to_the_list() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[click_once("sessions-group:0")]);
    ui.dispatch(&shell.state, &[click_once("sessions-list")]);
    type_key(&mut ui, &shell, KeyCode::Down);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("▌ 会话 6"), "↓ 回到会话选中项: {text}");
    assert!(text.contains("▌ agent-tui"), "工作区没被切走: {text}");
}

#[test]
fn the_last_page_fills_after_the_list_grows() {
    let shell = sessions_overflow();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 19, 1_000);
    // 13 行一页，翻到最后一屏时窗口不能停在半空
    for _ in 0..4 {
        press(&mut ui, &shell, Effect::Action(Action::PageDown));
    }

    let text = render(&mut ui, &shell, 100, 19, 1_000).snapshot().text();
    let lines: Vec<&str> = text.lines().collect();
    let footer = lines.len().saturating_sub(2);
    assert!(
        !lines[footer].trim().is_empty(),
        "blank row above the footer: {text}"
    );
    assert!(
        !lines[footer - 1].trim().is_empty(),
        "blank row above the footer: {text}"
    );
}

#[test]
fn interrupt_hint_and_key_hide_without_capability() {
    let shell = sessions_shell_with(
        caps_without_interrupt()
            .with(caps::SESSIONS_TITLE)
            .with(caps::SESSIONS_DELETE),
    );
    let mut ui = sessions_ui();
    let frame = render(&mut ui, &shell, 100, 30, 0);
    assert!(
        !frame.snapshot().text().contains("x 打断"),
        "interrupt hint should be hidden"
    );

    type_key(&mut ui, &shell, KeyCode::Char('x'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        !frame
            .snapshot()
            .text()
            .contains("当前回合与待处理请求会被取消"),
        "x should not open the interrupt confirm without the capability"
    );
}

#[test]
fn interrupt_key_confirms_and_emits_interrupt() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    type_key(&mut ui, &shell, KeyCode::Char('x'));

    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        frame
            .snapshot()
            .text()
            .contains("当前回合与待处理请求会被取消"),
        "interrupt confirm should be open"
    );
    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::Interrupt { .. }]),
        "{actions:?}"
    );
}

#[test]
fn delete_confirmation_is_centered_and_blocks_until_answered() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('d'));

    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = frame.snapshot().text();
    assert!(
        text.contains("此操作不可撤销"),
        "confirm panel missing: {text}"
    );
    assert!(
        text.contains("↵ 确认") && text.contains("n 取消"),
        "confirm footer missing: {text}"
    );
    let confirm = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "confirm:yes")
        .expect("confirm button missing");
    let centre = (
        confirm.rect.x + confirm.rect.width / 2,
        confirm.rect.y + confirm.rect.height / 2,
    );
    assert_eq!(
        frame
            .hits()
            .hit_test(centre.0, centre.1)
            .map(|hit| hit.id.as_str()),
        Some("confirm:yes"),
        "确认框按钮不能被后面的会话行抢走"
    );

    let blocked = ui.dispatch(
        &shell.state,
        &[Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        })],
    );
    assert!(blocked.actions.is_empty(), "confirm leaked to the list");
    assert!(
        ui.route_info(&shell.state).overlays.contains(&"overlay"),
        "confirm must own the input context"
    );

    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::SendPrompt)]);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Delete { session }] if session == &SessionId::new("s-2")
        ),
        "{:?}",
        outcome.actions
    );
}

#[test]
fn the_cancel_hint_is_a_button_and_rejects_the_confirm() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('d'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let cancel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "confirm:no")
        .cloned()
        .expect("取消提示必须是可点按钮");
    let theme = Theme::default();
    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("confirm:no".to_owned()))],
    );
    let hovered = render(&mut ui, &shell, 100, 30, 2);
    for x in cancel.rect.x..cancel.rect.right() {
        assert_eq!(
            hovered
                .snapshot()
                .style_at(x, cancel.rect.y)
                .and_then(|style| style.bg),
            Some(theme.hover),
            "悬停底色要盖满整个取消按钮: x={x}"
        );
    }
    let outcome = ui.dispatch(&shell.state, &[click_once("confirm:no")]);
    assert!(
        outcome.actions.is_empty(),
        "取消不该发出动作: {:?}",
        outcome.actions
    );
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(
        !text.contains("此操作不可撤销"),
        "点取消后确认框应收起: {text}"
    );
}

#[test]
fn hovering_a_session_row_only_highlights_and_enter_follows_the_selection() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    assert!(
        !ui.route_info(&shell.state).editing,
        "list must allow hover"
    );

    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("sessions-row:1".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = frame.snapshot().text();
    assert!(text.contains("▌ 会话 7"), "选中标记不该跟着鼠标: {text}");
    assert_eq!(
        row_bg(&frame, "sessions-row:1"),
        Some(Theme::default().hover)
    );
    assert_eq!(
        row_bg(&frame, "sessions-row:0"),
        Some(Theme::default().accent_soft)
    );

    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::SendPrompt)]);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Attach { session, .. }] if session == &SessionId::new("s-7")
        ),
        "Enter 只认选中项: {:?}",
        outcome.actions
    );

    let outcome = ui.dispatch(&shell.state, &[click_once("sessions-row:1")]);
    assert!(
        outcome.actions.is_empty(),
        "单击只选中: {:?}",
        outcome.actions
    );
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("▌ 会话 6"), "单击把选中挪到指针下: {text}");

    let outcome = ui.dispatch(&shell.state, &[click_twice("sessions-row:1")]);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Attach { session, .. }] if session == &SessionId::new("s-6")
        ),
        "双击才进入会话: {:?}",
        outcome.actions
    );
}

#[test]
fn a_double_click_opens_the_session_through_the_input_layer() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "sessions-row:1")
        .expect("row region");
    let (x, y) = (row.rect.x + 2, row.rect.y);

    // 同一个 router 连点同一格，第二下的 count 才会是 2
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let info = ui.route_info(&shell.state);
    let context = RouteContext {
        overlays: &info.overlays,
        screen: info.screen,
        editing: info.editing,
        edit_keys: false,
        allow_hover: false,
        caret: info.caret.as_ref(),
    };
    let now = Instant::now();
    let mut actions = Vec::new();
    for _ in 0..2 {
        for kind in [
            tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
            tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
        ] {
            let effects = router.handle(
                &InputEvent::Mouse(tui_input::MouseEvent {
                    kind,
                    x,
                    y,
                    modifiers: Modifiers::NONE,
                }),
                &frame,
                &context,
                now,
            );
            actions.extend(ui.dispatch(&shell.state, &effects).actions);
        }
    }
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Attach { session, .. }] if session == &SessionId::new("s-6")
        ),
        "双击进入会话: {actions:?}"
    );
}

#[test]
fn paging_moves_the_selection_without_disturbing_the_hover() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("sessions-row:1".to_owned()))],
    );
    ui.dispatch(&shell.state, &[Effect::Action(Action::PageDown)]);

    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        frame.snapshot().text().contains("▌ 布局对话"),
        "PageDown 从选中项出发: {}",
        frame.snapshot().text()
    );
    assert_eq!(
        row_bg(&frame, "sessions-row:1"),
        Some(Theme::default().hover),
        "悬停底色留在指针下"
    );

    ui.dispatch(&shell.state, &[Effect::Hover(None)]);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(
        frame.snapshot().text().contains("▌ 布局对话"),
        "鼠标离开不该改选中项"
    );
    assert_ne!(
        row_bg(&frame, "sessions-row:1"),
        Some(Theme::default().hover)
    );
}

#[test]
fn wheeling_the_session_list_moves_the_window_not_the_selection() {
    let shell = sessions_overflow();
    let mut ui = sessions_ui();
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(
        text.contains("▌ 会话 40"),
        "the newest row must start selected: {text}"
    );

    ui.dispatch(
        &shell.state,
        &[Effect::Scroll {
            point: tui_input::Point { x: 0, y: 0 },
            target: None,
            lines: 3,
        }],
    );
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(!text.contains("会话 40"), "the window must move: {text}");
    assert!(text.contains("会话 37"), "{text}");
    assert!(
        !text.contains("▌ 会话 40"),
        "the wheel must not move the selection: {text}"
    );

    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::SendPrompt)]);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Attach { session, .. }] if session == &SessionId::new("s-40")
        ),
        "Enter must stay on the selected row: {:?}",
        outcome.actions
    );

    // 键盘动作把窗口重新对齐到选中项
    ui.dispatch(
        &shell.state,
        &[Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        })],
    );
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(
        text.contains("会话 40"),
        "the window must follow again: {text}"
    );
    assert!(text.contains("▌ 会话 39"), "{text}");
}

#[test]
fn hovering_then_wheeling_the_session_list_keeps_the_hover_under_the_pointer() {
    let shell = sessions_overflow();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("sessions-row:1".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert_eq!(
        row_bg(&frame, "sessions-row:1"),
        Some(Theme::default().hover)
    );
    assert!(frame.snapshot().text().contains("▌ 会话 40"));

    ui.dispatch(
        &shell.state,
        &[Effect::Scroll {
            point: tui_input::Point { x: 0, y: 0 },
            target: None,
            lines: 3,
        }],
    );
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(
        row_bg(&frame, "sessions-row:2"),
        Some(Theme::default().hover),
        "窗口下移一行，指针那行换成 s-14，仍要高亮"
    );
    assert!(
        !frame.snapshot().text().contains("▌ 会话 40"),
        "选中项滚出了窗口，但没有被改动"
    );

    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::SendPrompt)]);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Attach { session, .. }] if session == &SessionId::new("s-40")
        ),
        "Enter 只认选中项: {:?}",
        outcome.actions
    );
}

#[test]
fn sessions_search_disables_hover() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(
        &shell.state,
        &[Effect::Key(KeyEvent {
            code: KeyCode::Char('/'),
            modifiers: Modifiers::NONE,
        })],
    );
    assert!(
        ui.route_info(&shell.state).editing,
        "search mode must block hover"
    );
}

#[test]
fn a_failed_session_action_stays_on_screen() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    ui.action_failed("unknown session");

    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("unknown session"), "{text}");
}

#[test]
fn session_age_uses_the_render_clock() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    let text = render(&mut ui, &shell, 100, 30, 60_002).snapshot().text();
    assert!(text.contains("1m"), "{text}");

    let text = render(&mut ui, &shell, 100, 30, 3_600_002)
        .snapshot()
        .text();
    assert!(text.contains("1h"), "{text}");
}

#[test]
fn renaming_to_an_empty_title_is_a_cancel() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 70, 20, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('r'));
    for _ in 0..8 {
        type_key(&mut ui, &shell, KeyCode::Backspace);
    }
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(actions.is_empty(), "empty title was sent: {actions:?}");
    let text = render(&mut ui, &shell, 70, 20, 1_000).snapshot().text();
    assert!(!text.contains("重命名会话"), "{text}");
}

/// 搜索框的放大镜位置：正文从它右边隔一列开始
fn search_row(frame: &Frame) -> (u16, u16) {
    search_icon(frame)
}

#[test]
fn select_all_skips_the_prefix_and_ellipsis_of_a_windowed_query() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    // 搜索栏放不放得下由上一帧排版决定，先画一帧再打字
    render(&mut ui, &shell, 60, 20, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    for ch in "abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let frame = render(&mut ui, &shell, 60, 20, 1);
    assert!(frame.snapshot().text().contains('…'), "超宽的词该裁掉头部");
    press(
        &mut ui,
        &shell,
        Effect::Action(Action::Edit(EditCommand::SelectAll)),
    );
    let frame = render(&mut ui, &shell, 60, 20, 2);
    let (icon_x, _) = search_row(&frame);
    let spans = ui.selection_spans(&shell.state, &frame);
    assert!(!spans.is_empty(), "全选要画得出选区");
    assert_eq!(
        spans[0].rect.x,
        icon_x + 3,
        "起点是省略号之后的正文首字，不是放大镜: {spans:?}"
    );
    assert!(
        spans.iter().all(|span| span.rect.x > icon_x + 2),
        "放大镜与省略号都不该进选区: {spans:?}"
    );
    let region = frame.texts().region("sessions-search").expect("搜索区域");
    assert_eq!(
        spans[0].rect.width,
        region.rect.width - 4,
        "窗口里的正文要一直选到末尾（三格前缀与省略号都不选）"
    );
}

#[test]
fn a_long_query_keeps_the_search_caret_inside_the_box() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    // 搜索栏放不放得下由上一帧排版决定，先画一帧再打字
    render(&mut ui, &shell, 60, 20, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    for ch in "abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let frame = render(&mut ui, &shell, 60, 20, 1);
    let text = frame.snapshot().text();
    let region = frame
        .texts()
        .region("sessions-search")
        .expect("搜索区域")
        .rect;
    let (_, y) = search_row(&frame);
    let row = text.lines().nth(usize::from(y)).unwrap();
    let body = row.trim_end();
    assert!(body.contains('…'), "超宽的词该裁掉头部: {body}");
    assert!(body.ends_with("xyz"), "尾部要留在窗口里: {body}");
    let cursor = frame.cursor().expect("caret");
    assert!(
        cursor.x < region.right() && cursor.x > region.x,
        "caret 应停在框内而不是右沿: {} vs {region:?}
{text}",
        cursor.x
    );
}

#[test]
fn clicking_the_search_text_places_the_caret_there() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    for ch in "hello".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let (icon_x, y) = search_row(&frame);
    // 正文第一个字：点它等同把 caret 放到词首
    let x = icon_x + 2;
    click_at(&mut ui, &shell, &frame, x, y);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let cursor = frame.cursor().expect("caret");
    assert_eq!((cursor.x, cursor.y), (x, y));
    assert!(frame.snapshot().text().contains("⌕ hello"), "点选不该改词");
}

#[test]
fn shift_left_extends_the_search_selection() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    for ch in "hello".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Left,
            modifiers: Modifiers::shift(),
        },
    );
    assert!(
        matches!(effects.as_slice(), [Effect::Key(_)]),
        "搜索框的 Shift+左是裸按键，不是正文选区: {effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let width: u16 = ui
        .selection_spans(&shell.state, &frame)
        .iter()
        .map(|span| span.rect.width)
        .sum();
    assert_eq!(width, 1, "一个字形属于选区，且要画得出来");
}

#[test]
fn ctrl_c_clears_the_search_query_then_closes_the_screen() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('7'));
    assert!(
        render(&mut ui, &shell, 100, 30, 1)
            .snapshot()
            .text()
            .contains("⌕ 7"),
        "搜索词该先打进去"
    );

    // 第一下清词，不退出
    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: Modifiers::ctrl(),
        },
    );
    assert_eq!(effects, vec![Effect::ControlC]);
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(!text.contains("⌕ 7"), "搜索词该被清掉: {text}");

    // 第二下没有可清的内容：关掉会话管理屏，回到返回栈里的对话屏
    let outcome = ui.dispatch(&shell.state, &[Effect::ControlC]);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn ctrl_c_closes_a_confirmation_instead_of_ignoring_it() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('d'));

    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: Modifiers::ctrl(),
        },
    );
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(
        outcome.actions.is_empty(),
        "确认框握着键盘: {:?}",
        outcome.actions
    );
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(
        !text.contains("此操作不可撤销"),
        "Ctrl+C 该收起确认框: {text}"
    );
}

#[test]
fn hovering_the_new_row_lights_it_up_and_creates() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("sessions-new".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert_eq!(
        row_bg(&frame, "sessions-new"),
        Some(Theme::default().hover),
        "新建入口悬停铺底色"
    );

    let actions = press(&mut ui, &shell, click_once("sessions-new"));
    assert!(
        matches!(actions.as_slice(), [UiAction::NewSession { .. }]),
        "{actions:?}"
    );
}

#[test]
fn idle_rows_keep_the_meta_short_and_working_rows_show_the_status() {
    let mut shell = many_sessions();
    working(&mut shell);
    let mut ui = sessions_ui();
    let text = render(&mut ui, &shell, 100, 30, 60_000).snapshot().text();
    assert!(text.contains("运行中"), "非空闲状态要写出来: {text}");
}

#[test]
fn sessions_survive_degenerate_viewports() {
    let shell = many_sessions();
    let mut ui = sessions_ui();
    for (w, h) in [(1u16, 1u16), (10, 4), (20, 6), (30, 5), (200, 60)] {
        let frame = render(&mut ui, &shell, w, h, 0);
        assert_eq!(frame.snapshot().width, w);
    }
}

#[test]
fn clicking_the_magnifier_focuses_the_search() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let (x, y) = search_icon(&frame);
    assert!(frame.cursor().is_none(), "列表聚焦时没有输入光标");

    click_at(&mut ui, &shell, &frame, x, y);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let cursor = frame.cursor().expect("点放大镜要进搜索栏");
    assert_eq!(
        (cursor.x, cursor.y),
        (x + 2, y),
        "落点越过图标与前缀，停在正文开头"
    );
}

/// 面板抬头：分隔列右侧的「轨迹 · 标题」
///
/// 底栏提示也写着「t 轨迹」，所以认分隔列之后的那一段，不认字面
fn trace_header(ui: &mut Ui, shell: &Shell) -> Option<String> {
    let text = render(ui, shell, 120, 30, 1_000).snapshot().text();
    text.lines()
        .find(|line| has_trace_panel(line))
        .map(|line| line.trim_end().to_owned())
}

/// 一行里是否有面板抬头：分隔列右侧的「轨迹 · 标题」
fn has_trace_panel(line: &str) -> bool {
    line.rsplit_once('│')
        .is_some_and(|(_, tail)| tail.trim_start().starts_with("轨迹 ·"))
}

#[test]
fn pressing_t_puts_the_trace_to_the_right_of_the_list() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    assert!(trace_header(&mut ui, &shell).is_none(), "打开前不该有面板");

    let actions = type_key(&mut ui, &shell, KeyCode::Char('t'));
    // 面板只保活投影，不附着会话
    assert!(
        matches!(actions.as_slice(), [UiAction::View { .. }]),
        "{actions:?}"
    );
    let header = trace_header(&mut ui, &shell).expect("面板抬头");
    assert!(header.contains("轨迹 ·"), "{header:?}");
    let text = render(&mut ui, &shell, 120, 30, 1_000).snapshot().text();
    assert!(text.contains("新建会话"), "列表还在左边：{text}");
}

/// 从没打开过的会话没有投影：面板要说「载入中」，不是「没有轨迹」
#[test]
fn an_unloaded_session_says_it_is_loading_not_empty() {
    // 声明了回放，列出来的会话默认只有摘要，投影要等 `View` 去取
    let shell = sessions_shell_with(
        full_caps()
            .with(caps::SESSIONS_REPLAY)
            .with(caps::SESSIONS_TITLE)
            .with(caps::SESSIONS_DELETE),
    );
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 120, 30, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('t'));

    let text = render(&mut ui, &shell, 120, 30, 1_000).snapshot().text();
    assert!(text.contains("正在载入轨迹"), "{text}");
    assert!(!text.contains("暂无轨迹"), "{text}");
    assert!(!text.contains("0 轮"), "还没载入就别报统计：{text}");
}

#[test]
fn pressing_t_again_puts_the_trace_away() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 120, 30, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('t'));
    assert!(trace_header(&mut ui, &shell).is_some());

    type_key(&mut ui, &shell, KeyCode::Char('t'));
    assert!(trace_header(&mut ui, &shell).is_none(), "再按一次要收起");
}

#[test]
fn clicking_the_trace_footer_button_puts_the_panel_away() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 120, 30, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('t'));
    let frame = render(&mut ui, &shell, 120, 30, 1_000);
    assert!(trace_header(&mut ui, &shell).is_some());

    // 面板底栏的返回与 Esc 同一个落点：先按住面板拿到键盘，再收起
    let back = frame
        .hits()
        .iter()
        .find(|hit| hit.id.starts_with("hint:trajectory:") && hit.id.ends_with(":back"))
        .expect("面板底栏的返回按钮")
        .rect;
    click_at(&mut ui, &shell, &frame, back.x, back.y);
    assert!(trace_header(&mut ui, &shell).is_none(), "点返回要收起面板");
}

#[test]
fn the_trace_panel_follows_the_selected_session() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 120, 30, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('t'));
    let first = trace_header(&mut ui, &shell).expect("面板抬头");

    // 列表里换一行，面板跟着换；键盘始终留在列表
    type_key(&mut ui, &shell, KeyCode::Down);
    let second = trace_header(&mut ui, &shell).expect("面板抬头");
    assert_ne!(first, second, "选中项变了，面板要跟着换");
}

#[test]
fn the_trace_panel_keeps_the_session_from_the_selected_workspace() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 120, 30, 1_000);
    // 切到 agent-tui 再回列表：选中项是 s-1，不是默认组的 s-2
    type_key(&mut ui, &shell, KeyCode::Right);
    type_key(&mut ui, &shell, KeyCode::Tab);
    type_key(&mut ui, &shell, KeyCode::Char('t'));

    let header = trace_header(&mut ui, &shell).expect("面板抬头");
    assert!(header.contains("布局对话"), "{header:?}");
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(actions.as_slice(), [UiAction::Attach { session, .. }] if session == &SessionId::new("s-1")),
        "{actions:?}"
    );
}

#[test]
fn narrowing_the_column_returns_the_keyboard_and_t_closes_the_panel() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 120, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('t'));
    let frame = render(&mut ui, &shell, 120, 30, 1);
    click_at(&mut ui, &shell, &frame, 100, 6);
    assert_eq!(ui.route_info(&shell.state).screen, "trajectory");

    render(&mut ui, &shell, 62, 20, 2);
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "sessions",
        "面板没画出来，键盘要回到宿主"
    );
    type_key(&mut ui, &shell, KeyCode::Char('t'));
    let text = render(&mut ui, &shell, 62, 20, 3).snapshot().text();
    assert!(!text.contains("列太窄"), "面板还在，t 该收起: {text}");
    assert!(
        trace_header(&mut ui, &shell).is_none(),
        "收起后放宽不该冒回来"
    );
}

#[test]
fn q_after_a_selection_change_does_not_open_a_hidden_trace() {
    let mut shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 120, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('t'));
    let mut seq = 900;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: SessionId::new("s-9"),
                title: "新会话".to_owned(),
                cwd: Some("C:/work/docs".to_owned()),
                status: SessionStatus::Idle,
                updated_at_ms: 9,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );

    let actions = type_key(&mut ui, &shell, KeyCode::Char('q'));
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, UiAction::View { .. })),
        "新会话不该被挂成隐形面板: {actions:?}"
    );
}

#[test]
fn a_wide_column_keeps_the_rail_and_the_trace_panel() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 160, 30, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('t'));
    let text = render(&mut ui, &shell, 160, 30, 1_000).snapshot().text();
    // 宽度够时工作区栏与面板并存；窄下去先撤栏、再撤面板
    assert!(text.contains("工作区"), "{text}");
    assert!(text.lines().any(has_trace_panel), "{text}");
}

#[test]
fn a_column_too_narrow_refuses_the_trace_panel() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 62, 20, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('t'));
    let text = render(&mut ui, &shell, 62, 20, 1_000).snapshot().text();
    assert!(!text.lines().any(has_trace_panel), "放不下就别画：{text}");
    assert!(text.contains("列太窄"), "要说一句：{text}");
}
