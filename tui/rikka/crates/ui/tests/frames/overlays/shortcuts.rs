//! 快捷键速查：F1 开关、吞键与叠放次序

use crate::support::*;

/// 真实输入路径：F1 经 keymap 解析成动作，再开出面板
#[test]
fn the_f1_key_resolves_to_the_shortcut_action_through_the_router() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);

    let effects = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::F(1),
            modifiers: Modifiers::NONE,
        },
    );
    assert_eq!(effects, vec![Effect::Action(Action::OpenShortcuts)]);
    ui.dispatch(&shell.state, &effects);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("快捷键"), "F1 didn't open the sheet: {text}");
}

#[test]
fn the_sheet_lists_the_screen_window_and_global_groups() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 40, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    for needle in [
        "当前屏",
        "Tab",
        "排队 follow-up",
        "Ctrl+Enter",
        "窗口",
        "全局",
        "Alt+W",
        "Ctrl+D",
        "快捷键速查",
        "会话管理",
    ] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }
    // 别的屏的裸键不该漏到对话屏
    assert!(!text.contains("重命名"), "sessions key leaked: {text}");
}

/// 会话屏的 Enter 是「进入」，不是全局的「发送」：屏组先占，全局不再重复
#[test]
fn the_screen_group_wins_the_chord_it_shares_with_globals() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 40, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(text.contains("进入"), "screen Enter missing: {text}");
    assert!(!text.contains("发送"), "global Enter leaked: {text}");
    for needle in ["/", "新建", "重命名", "关闭这一屏"] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }
}

#[test]
fn rebinding_moves_the_key_shown_in_the_sheet() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let mut keymap = tui_shell::default_keymap();
    keymap
        .rebind(
            &Action::OpenShortcuts,
            &[Chord::new(KeyCode::F(2), Modifiers::NONE)],
        )
        .unwrap();
    ui.set_keymap(keymap);
    render(&mut ui, &shell, 100, 40, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(text.contains("F2"), "new key missing: {text}");
    assert!(!text.contains("F1"), "stale key still shown: {text}");
}

/// 矮终端不截断条目，改成滚动：标题右侧给进度，滚轮/方向/PgDn/Ctrl+End 都能走
#[test]
fn a_short_terminal_scrolls_the_sheet() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 80, 16, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let top = render(&mut ui, &shell, 80, 16, 0).snapshot().text();
    assert!(top.contains("快捷键"), "{top}");
    assert!(top.contains("当前屏"), "first group missing: {top}");
    // 条目全在，只是首屏只画得下一部分：末尾的全局项还没露面
    assert!(!top.contains("快捷键速查"), "sheet not scrolled: {top}");

    press(&mut ui, &shell, Effect::Action(Action::ScrollBottom));
    let bottom = render(&mut ui, &shell, 80, 16, 0).snapshot().text();
    assert!(
        bottom.contains("快捷键速查"),
        "bottom not reached: {bottom}"
    );
    // 媒体模式没有默认键，关掉 media 也不影响条目数
    assert!(bottom.contains("/50"), "progress missing: {bottom}");
}

/// 方向键在对话屏被键位表翻成编辑移动，面板占着键盘时也当滚动用
#[test]
fn the_arrow_keys_scroll_while_a_draft_owns_them() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 80, 16, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    let text = render(&mut ui, &shell, 80, 16, 0).snapshot().text();
    assert!(text.contains("11/"), "one row down not shown: {text}");
}

/// 够宽就两栏并排：同一行放得下两组键
#[test]
fn a_wide_terminal_lays_the_groups_in_two_columns() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 140, 40, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));

    let text = render(&mut ui, &shell, 140, 40, 0).snapshot().text();
    let paired = text
        .lines()
        .any(|line| line.contains("全选") && line.contains("撤销"));
    assert!(paired, "no two-column row: {text}");
}

/// 窄屏只说明放大窗口，不硬挤条目
#[test]
fn a_narrow_terminal_asks_for_more_room() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 60, 10, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 60, 10, 0).snapshot().text();
    assert!(text.contains("放大窗口以查看"), "{text}");
    assert!(!text.contains("当前屏"), "entries drawn anyway: {text}");
}

/// 编辑组只在有输入位时出现：会话管理屏没有编辑器，不该列编辑键
#[test]
fn the_edit_group_needs_a_text_slot() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 40, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    for needle in ["编辑", "逐字移动", "撤销", "全选"] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }

    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 40, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(!text.contains("逐字移动"), "edit keys leaked: {text}");
}

#[test]
fn f1_opens_the_shortcut_sheet_and_esc_closes_it() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("快捷键"), "sheet missing: {text}");
    assert!(text.contains("Esc"), "header esc missing: {text}");
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "shortcuts:panel")
        .expect("panel shield missing");
    let close = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "shortcuts:close")
        .expect("header esc must be clickable");
    assert_eq!(
        close.rect.y, panel.rect.y,
        "esc should sit on the top border"
    );
    assert_eq!(
        close.rect.right(),
        panel.rect.right() - 2,
        "esc should hug the top-right corner"
    );

    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(!text.contains("快捷键"), "Esc left the sheet open: {text}");
}

#[test]
fn f1_toggles_the_sheet() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(!text.contains("快捷键"), "second F1 left it open: {text}");
}

/// 面板在任何屏都开得出来：它是屏幕级浮层，不挑宿主
#[test]
fn the_sheet_opens_on_a_page_screen_too() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    render(&mut ui, &shell, 100, 40, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    for needle in ["快捷键", "设置", "移动选中", "改值"] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }
}

#[test]
fn the_sheet_on_the_launchpad_lists_its_own_keys() {
    // 切 agent 要适配器声明 agents；Tab 要有最近会话可去
    let mut shell = shell(agent_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Launchpad);
    render(&mut ui, &shell, 100, 40, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    for needle in ["当前屏", "切换焦点", "覆盖模式", "切换 Agent"] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }

    // 关掉面板，Tab 到最近会话：屏组换成列表自己的键
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    type_key(&mut ui, &shell, KeyCode::Tab);
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    for needle in ["移动选中", "进入", "回到输入", "切换焦点"] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }
}

#[test]
fn the_sheet_on_the_file_tree_lists_its_own_keys() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.txt"), b"a\n").unwrap();
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    // 200 列：树按来源列 30% 开列，快捷键面板要放得下
    render(&mut ui, &shell, 200, 50, 0);
    ui.open_files(Some(dir.path().to_path_buf()));
    render(&mut ui, &shell, 200, 50, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 200, 50, 0).snapshot().text();
    for needle in ["当前屏", "插入 @ 提及", "只看改动", "隐藏项", "刷新"] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }
}

#[test]
fn the_sheet_on_the_trajectory_lists_its_own_keys() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 120, 50, 0);
    ui.show(Screen::Trajectory(session));
    render(&mut ui, &shell, 120, 50, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 120, 50, 0).snapshot().text();
    for needle in ["当前屏", "展开或收起", "移动选中"] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }
}

#[test]
fn the_sheet_swallows_plain_keys_instead_of_reaching_the_screen() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    render(&mut ui, &shell, 100, 30, 0);

    // 会话屏的 `n` 是新建；面板盖着时它不能漏下去
    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char('n'),
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(
        actions.is_empty(),
        "`n` leaked through the sheet: {actions:?}"
    );
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(
        text.contains("快捷键"),
        "plain key closed the sheet: {text}"
    );
}

#[test]
fn the_confirm_dialog_stays_above_the_sheet() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    render(&mut ui, &shell, 100, 30, 0);
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char('d'),
            modifiers: Modifiers::NONE,
        }),
    );
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));

    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    for needle in ["确认", "此操作不可撤销", "↵ 确认"] {
        assert!(
            text.contains(needle),
            "sheet covered the confirm dialog ({needle}): {text}"
        );
    }
}

#[test]
fn clicking_inside_keeps_the_sheet_and_its_close_button_closes_it() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let frame = render(&mut ui, &shell, 100, 30, 0);

    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "shortcuts:panel")
        .expect("panel shield missing");
    let (x, y) = (panel.rect.x + 2, panel.rect.y + 1);
    click_at(&mut ui, &shell, &frame, x, y);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(
        text.contains("快捷键"),
        "clicking inside closed the sheet: {text}"
    );

    press(&mut ui, &shell, click_once("shortcuts:close"));
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(
        !text.contains("快捷键"),
        "close button left the sheet open: {text}"
    );
}

/// 请求面板在时它的键进「当前屏」组，且排在最前
#[test]
fn the_panel_keys_lead_the_sheet_while_an_approval_is_open() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 140, 50, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 140, 50, 0).snapshot().text();
    for needle in [
        "快捷键",
        "当前屏",
        "Ctrl+P",
        "直接提交",
        "提交",
        "拒绝",
    ] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }
    let screen = text.find("当前屏").expect("screen group missing");
    let window = text.find("窗口").expect("window group missing");
    assert!(screen < window, "screen group must lead: {text}");
}

/// 编辑类浮层（全屏草稿）的键位也进面板，且不吞掉下层屏的键
#[test]
fn the_full_draft_lists_its_close_key() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 120, 40, 0);

    press(&mut ui, &shell, Effect::Action(Action::ExpandDraft));
    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 120, 40, 0).snapshot().text();
    assert!(text.contains("收起全屏草稿"), "{text}");
    assert!(text.contains("当前屏"), "{text}");
}

/// 文本页列字段操作，不列序号选择
#[test]
fn a_form_panel_lists_field_keys_instead_of_numbers() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, form_request());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 140, 50, 0);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 140, 50, 0).snapshot().text();
    for needle in ["当前屏", "切换字段", "提交", "取消", "文本字段直接输入"] {
        assert!(text.contains(needle), "`{needle}` missing: {text}");
    }
    assert!(!text.contains("按序号选择"), "option key leaked: {text}");
}
