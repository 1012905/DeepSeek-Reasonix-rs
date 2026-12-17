//! 适配器生命周期浮层：挂起锁输入、退出只确认、toast 让位

use crate::support::*;

fn suspend_event() -> AdapterEvent {
    AdapterEvent::Suspend {
        id: "handover-1".to_owned(),
        title: Some("Studio".to_owned()),
        text: "正在切换连接…".to_owned(),
    }
}

fn resume_event() -> AdapterEvent {
    AdapterEvent::Resume {
        id: "handover-1".to_owned(),
    }
}

fn exit_event() -> AdapterEvent {
    AdapterEvent::ExitRequest {
        id: "exit-1".to_owned(),
        title: None,
        text: "Studio 已接管宿主，请退出 TUI".to_owned(),
    }
}

fn with_lifecycle() -> CapabilitySet {
    full_caps()
        .with(caps::INTERACTION_SUSPEND)
        .with(caps::INTERACTION_EXIT)
}

#[test]
fn suspend_shows_the_adapter_copy_and_blocks_all_input() {
    let mut shell = shell(with_lifecycle());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    shell.apply_event(EventNotification::global(suspend_event()));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        text.contains("正在切换连接…"),
        "adapter copy missing: {text}"
    );
    assert!(text.contains("请稍候"), "suspend panel missing: {text}");

    for effect in [
        Effect::Action(Action::Quit),
        Effect::Action(Action::OpenShortcuts),
        ctrl_key('c'),
        paste("hello"),
    ] {
        let actions = press(&mut ui, &shell, effect);
        assert!(
            actions.is_empty(),
            "suspend must swallow input: {actions:?}"
        );
    }
    assert!(
        !ui.dispatch(&shell.state, &[Effect::Action(Action::Quit)])
            .actions
            .iter()
            .any(|action| matches!(action, UiAction::Quit))
    );

    shell.apply_event(EventNotification::global(resume_event()));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        !text.contains("正在切换连接…"),
        "resume did not clear the overlay: {text}"
    );
    assert!(
        press(&mut ui, &shell, Effect::Action(Action::Quit))
            .iter()
            .any(|action| matches!(action, UiAction::Quit))
    );
}

#[test]
fn exit_request_only_accepts_confirmation() {
    let mut shell = shell(with_lifecycle());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    shell.apply_event(EventNotification::global(exit_event()));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        text.contains("Studio 已接管宿主，请退出 TUI"),
        "adapter copy missing: {text}"
    );

    for effect in [
        Effect::Action(Action::Quit),
        Effect::Key(KeyEvent {
            code: KeyCode::Esc,
            modifiers: Modifiers::NONE,
        }),
        ctrl_key('c'),
        ctrl_key('d'),
    ] {
        let actions = press(&mut ui, &shell, effect);
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, UiAction::Quit)),
            "exit prompt must not cancel: {actions:?}"
        );
    }
    // 取消键不能把确认框收起：再画一帧仍然在
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        text.contains("请退出 TUI"),
        "exit prompt disappeared: {text}"
    );

    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(matches!(actions.as_slice(), [UiAction::Quit]));
}

#[test]
fn exit_confirmation_button_confirms_the_quit() {
    let mut shell = shell(with_lifecycle());
    let mut ui = chat_ui(&shell);
    shell.apply_event(EventNotification::global(exit_event()));
    render(&mut ui, &shell, 100, 30, 1_000);
    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: "exit:yes".to_owned(),
            action: None,
            count: 1,
        },
    );
    assert!(matches!(actions.as_slice(), [UiAction::Quit]));
}

#[test]
fn a_suspend_hides_toasts_and_the_exit_prompt_sits_above_it() {
    let mut shell = shell(with_lifecycle());
    let mut ui = chat_ui(&shell);
    ui.toast("已复制");
    shell.apply_event(EventNotification::global(suspend_event()));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        !text.contains("已复制"),
        "toast covered the suspend: {text}"
    );

    shell.apply_event(EventNotification::global(exit_event()));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        text.contains("请退出 TUI") && !text.contains("正在切换连接…"),
        "exit prompt must sit above the suspend: {text}"
    );
}
