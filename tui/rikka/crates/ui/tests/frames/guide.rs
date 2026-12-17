//! 引导屏：空屏、必选的启动组选择器与启动确认

use crate::support::*;

fn guide_ui(kernels: Vec<(&str, Option<&str>)>) -> Ui {
    let mut ui = Ui::new();
    ui.set_kernels(
        kernels
            .into_iter()
            .map(|(id, description)| tui_ui::KernelEntry {
                id: id.to_owned(),
                description: description.map(str::to_owned),
            }),
    );
    ui.start_guide();
    ui
}

fn sample_guide() -> Ui {
    guide_ui(vec![
        ("work", Some("工作环境")),
        ("acp-opencode", Some("ACP · OpenCode")),
    ])
}

#[test]
fn guide_is_blank_with_a_centered_startup_selector() {
    let shell = shell(CapabilitySet::new());
    let mut ui = sample_guide();
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("work · 工作环境"), "{text}");
    assert!(!text.contains("esc"), "引导屏选择器不该有关闭入口: {text}");
    let lines: Vec<&str> = text.lines().collect();
    let top = lines
        .iter()
        .position(|line| line.contains('╭'))
        .expect("选择器面板");
    assert!(
        lines[..top].iter().all(|line| line.trim().is_empty()),
        "空屏上不该画任何内容: {text}"
    );
    assert!(
        (8..=13).contains(&top),
        "选择器应垂直居中: top={top}\n{text}"
    );
    assert_eq!(ui.window_title(&shell.state), "RIKKA TUI");
    assert_eq!(ui.route_info(&shell.state).screen, "guide");
}

#[test]
fn startup_selector_ignores_escape_outside_click_and_close_hit() {
    let shell = shell(CapabilitySet::new());
    let mut ui = sample_guide();
    render(&mut ui, &shell, 100, 30, 0);

    press(&mut ui, &shell, Effect::Action(Action::Escape));
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Esc,
            modifiers: Modifiers::NONE,
        }),
    );
    press(&mut ui, &shell, click_once("body"));
    press(&mut ui, &shell, click_once("kernel:close"));
    let text = render(&mut ui, &shell, 100, 30, 100).snapshot().text();
    assert!(text.contains("work · 工作环境"), "{text}");
}

#[test]
fn startup_selection_confirms_with_start_wording_and_emits_restart() {
    let shell = shell(CapabilitySet::new());
    let mut ui = sample_guide();
    set_language(Lang::ZhCn);
    render(&mut ui, &shell, 100, 30, 0);

    // 选中第一项：关闭选择器并压入启动确认框
    type_key(&mut ui, &shell, KeyCode::Down);
    type_key(&mut ui, &shell, KeyCode::Up);
    type_key(&mut ui, &shell, KeyCode::Enter);
    let text = render(&mut ui, &shell, 100, 30, 100).snapshot().text();
    assert!(text.contains("将使用启动组"), "{text}");
    assert!(text.contains("启动 rikka-tui"), "{text}");
    assert!(!text.contains("重启"), "{text}");

    // 取消确认回到选择器，仍是必选浮层
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let text = render(&mut ui, &shell, 100, 30, 200).snapshot().text();
    assert!(text.contains("work · 工作环境"), "{text}");

    // 再选一次并确认：发出重启命令
    type_key(&mut ui, &shell, KeyCode::Enter);
    let actions = type_key(&mut ui, &shell, KeyCode::Enter);
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::KernelRestart { id }] if id == "work"
        ),
        "{actions:?}"
    );
}

#[test]
fn guide_input_routes_arrows_and_ctrl_c_to_the_selector() {
    let shell = shell(CapabilitySet::new());
    let mut ui = sample_guide();
    let bare = |code| KeyEvent {
        code,
        modifiers: Modifiers::NONE,
    };
    let down = screen_effects(&mut ui, &shell, bare(KeyCode::Down));
    assert!(
        matches!(down.as_slice(), [Effect::Key(key)] if key.code == KeyCode::Down),
        "{down:?}"
    );
    let effects = screen_effects(&mut ui, &shell, bare(KeyCode::Enter));
    ui.dispatch(&shell.state, &effects);
    let text = render(&mut ui, &shell, 100, 30, 100).snapshot().text();
    assert!(text.contains("work"), "确认框应带上启动组 id: {text}");
    assert!(
        text.matches("work").count() == 1,
        "选择器应已换成绩确认框: {text}"
    );

    let ctrl_c = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: Modifiers::ctrl(),
        },
    );
    assert!(
        matches!(ctrl_c.as_slice(), [Effect::ControlC]),
        "{ctrl_c:?}"
    );
    ui.dispatch(&shell.state, &ctrl_c);
    let text = render(&mut ui, &shell, 100, 30, 200).snapshot().text();
    assert!(text.contains("work · 工作环境"), "{text}");
}

#[test]
fn control_c_closes_the_selector_and_then_quits_from_the_blank_guide() {
    let shell = shell(CapabilitySet::new());
    let mut ui = sample_guide();
    render(&mut ui, &shell, 100, 30, 0);

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 100).snapshot().text();
    assert!(text.trim().is_empty(), "浮层收起后应只剩空屏: {text}");

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        matches!(actions.as_slice(), [UiAction::Quit]),
        "{actions:?}"
    );
}
