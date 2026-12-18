//! 落地页的 `/goal`：设定形态、补全前提与提交动作

use std::path::PathBuf;

use super::support::*;

/// 落地页没有会话，但能建会话也能设定：`/goal` 进候选，说明写设定形态
#[test]
fn the_goal_command_is_offered_on_the_launchpad() {
    let shell = shell(goal_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in ['/', 'g', 'o'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 100).snapshot().text();
    assert!(text.contains("/goal"), "{text}");
    assert!(text.contains("设置会话目标"), "{text}");
}

/// 只有状态快照时，落地页没有可看的目标，候选里不该出现
#[test]
fn the_goal_command_stays_off_the_launchpad_without_control() {
    let shell = shell(full_caps().with(caps::GOAL_STATE));
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in ['/', 'g', 'o'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 100).snapshot().text();
    assert!(!text.contains("/goal"), "{text}");
}

/// 会话里仍只看快照：只有 `goal.state` 也照常出现
#[test]
fn the_goal_command_stays_in_the_session_without_control() {
    let mut shell = shell(full_caps().with(caps::GOAL_STATE));
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in ['/', 'g', 'o'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 100).snapshot().text();
    assert!(text.contains("/goal"), "{text}");
}

/// 落地页提交 `/goal <目标>`：交给 app 建会话，草稿与 cwd 一起带走
#[test]
fn the_goal_command_on_the_launchpad_starts_a_session() {
    let shell = shell(goal_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.set_launchpad_cwd(PathBuf::from("/tmp/goal-project"));
    ui.dispatch(&shell.state, &[paste("/goal 收掉契约")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [
        UiAction::StartGoal {
            args,
            cwd: Some(cwd),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("{actions:?}");
    };
    assert_eq!(args, "收掉契约");
    assert!(cwd.ends_with("goal-project"), "{cwd:?}");
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(!text.contains("收掉契约"), "草稿应清空: {text}");
}
