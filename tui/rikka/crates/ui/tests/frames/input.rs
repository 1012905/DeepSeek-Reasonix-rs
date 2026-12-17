//! 草稿、键位、发送与队列

use tui_ui::AttachTarget;

use crate::support::*;

#[test]
fn focus_effects_track_the_terminal_focus() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    assert!(ui.focused());
    ui.dispatch(&shell.state, &[Effect::Focus(false)]);
    assert!(!ui.focused());
    ui.dispatch(&shell.state, &[Effect::Focus(true)]);
    assert!(ui.focused());
}

#[test]
fn slash_commands_open_help_and_doctor() {
    for (command, route) in [("/help", "help"), ("/doctor", "doctor")] {
        let mut shell = shell(full_caps());
        seed_chat(&mut shell);
        let mut ui = chat_ui(&shell);
        ui.dispatch(&shell.state, &[paste(command)]);
        let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
        assert!(actions.is_empty(), "{command}: {actions:?}");
        assert_eq!(ui.route_info(&shell.state).screen, route, "{command}");
    }
}

#[test]
fn slash_new_returns_to_the_launchpad() {
    for command in ["/new", "/clear"] {
        let mut shell = shell(full_caps());
        seed_chat(&mut shell);
        let mut ui = chat_ui(&shell);
        ui.dispatch(&shell.state, &[paste(command)]);
        let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
        assert!(actions.is_empty(), "{command}: {actions:?}");
        assert_eq!(ui.route_info(&shell.state).screen, "launchpad", "{command}");
    }
}

#[test]
fn slash_sessions_and_resume_open_the_sessions_screen() {
    for command in ["/sessions", "/resume"] {
        let mut shell = shell(full_caps());
        seed_chat(&mut shell);
        let mut ui = chat_ui(&shell);
        ui.dispatch(&shell.state, &[paste(command)]);
        let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
        assert!(actions.is_empty(), "{command}: {actions:?}");
        assert_eq!(ui.route_info(&shell.state).screen, "sessions", "{command}");
    }
}

#[test]
fn slash_resume_with_an_id_enters_that_session() {
    let shell = sessions_shell();
    let mut ui = Ui::new();
    render(&mut ui, &shell, 120, 30, 0);
    ui.dispatch(&shell.state, &[paste("/resume s-2")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [UiAction::Attach { session, target }] = actions.as_slice() else {
        panic!("应直达 s-2：{actions:?}");
    };
    assert_eq!(session, &SessionId::new("s-2"));
    let AttachTarget::PushColumn(_) = *target else {
        panic!("落地页应留在返回栈里：{actions:?}");
    };
    ui.attach(session, *target);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn f1_is_not_a_shortcut() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let actions = type_key(&mut ui, &shell, KeyCode::F(1));
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn a_long_draft_scrolls_the_input_card_to_the_caret() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 80, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(20))]);
    let frame = render(&mut ui, &shell, 80, 30, 1);
    let text = frame.snapshot().text();
    assert!(
        text.contains("line 19"),
        "caret row is not on screen: {text}"
    );
    assert!(!text.contains("line 0"), "the card did not scroll: {text}");
    assert!(frame.cursor().is_some(), "caret must stay visible: {text}");
}

#[test]
fn a_short_draft_keeps_the_first_row_visible() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 80, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(3))]);
    let frame = render(&mut ui, &shell, 80, 30, 1);
    let text = frame.snapshot().text();
    assert!(text.contains("line 0"), "{text}");
    assert!(text.contains("line 2"), "{text}");
    assert!(frame.cursor().is_some(), "{text}");
}

#[test]
fn shift_ctrl_z_redoes_through_the_keymap() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("draft text")]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(frame.snapshot().text().contains("draft text"));

    let keys = [
        (
            KeyCode::Char('z'),
            Modifiers::ctrl(),
            Action::Edit(EditCommand::Undo),
        ),
        (
            KeyCode::Char('Z'),
            Modifiers {
                shift: true,
                ctrl: true,
                alt: false,
            },
            Action::Edit(EditCommand::Redo),
        ),
    ];
    for (code, modifiers, action) in keys {
        let effects = effects_for(&mut ui, &shell, KeyEvent { code, modifiers });
        assert_eq!(effects, vec![Effect::Action(action)]);
        ui.dispatch(&shell.state, &effects);
    }
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("draft text"), "redo lost the text: {text}");
}

#[test]
fn ctrl_c_clears_the_draft_then_asks_to_confirm_the_close() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("draft text")]);
    let key = KeyEvent {
        code: KeyCode::Char('c'),
        modifiers: Modifiers::ctrl(),
    };

    // 第一下清空草稿：既不退出，也不当成正文选区
    let effects = effects_for(&mut ui, &shell, key);
    assert_eq!(effects, vec![Effect::ControlC]);
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(!text.contains("draft text"), "草稿该被清空: {text}");
    assert!(
        !text.contains("再次按下Ctrl+C关闭界面"),
        "清稿不该要求确认: {text}"
    );

    // 第二下没有可清的内容：只弹信息提示，不关屏
    let outcome = ui.dispatch(&shell.state, &[Effect::ControlC]);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("i 再次按下Ctrl+C关闭界面"), "{text}");
    assert_eq!(ui.route_info(&shell.state).screen, "chat");

    // 第三下在 2.914s 内：关屏；最后一列先 detach 会话再退出
    let outcome = ui.dispatch(&shell.state, &[Effect::ControlC]);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Detach { .. }, UiAction::Quit]
        ),
        "{:?}",
        outcome.actions
    );
}

#[test]
fn ctrl_c_while_working_clears_the_draft_instead_of_cancelling() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    working(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("steer text")]);

    let key = KeyEvent {
        code: KeyCode::Char('c'),
        modifiers: Modifiers::ctrl(),
    };
    let effects = effects_for(&mut ui, &shell, key);
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(!text.contains("steer text"), "草稿该被清空: {text}");
    assert!(
        !text.contains("再次按下Ctrl+C关闭界面"),
        "清稿不该要求确认: {text}"
    );
}

#[test]
fn esc_while_waiting_cancels_the_turn() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    waiting(&mut shell);
    let mut ui = chat_ui(&shell);

    let actions = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Interrupt { session }] if session.as_str() == "s-1"
        ),
        "{actions:?}"
    );
}

#[test]
fn esc_without_interrupt_capability_does_nothing() {
    let mut shell = shell(caps_without_interrupt());
    seed_chat(&mut shell);
    waiting(&mut shell);
    let mut ui = chat_ui(&shell);

    let actions = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(actions.is_empty(), "{actions:?}");
}

#[test]
fn ctrl_c_close_confirmation_expires_after_2914_ms() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);

    // 2914ms 整：仍在窗口内，关屏
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 1_001).snapshot().text();
    assert!(text.contains("i 再次按下Ctrl+C关闭界面"), "{text}");
    render(&mut ui, &shell, 100, 30, 1_000 + 2_914);
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Detach { .. }, UiAction::Quit]
        ),
        "2914ms 边界该关屏: {actions:?}"
    );

    // 2915ms：窗口已过期，只重新计时并再弹一次提示
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    press(&mut ui, &shell, Effect::ControlC);
    render(&mut ui, &shell, 100, 30, 1_000 + 2_915);
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "超时不该关屏: {actions:?}");
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
    let text = render(&mut ui, &shell, 100, 30, 1_000 + 2_916)
        .snapshot()
        .text();
    assert!(text.contains("再次按下Ctrl+C关闭界面"), "{text}");
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Detach { .. }, UiAction::Quit]
        ),
        "重新计时后的下一次该关屏: {actions:?}"
    );
}

#[test]
fn typing_during_the_close_window_does_not_disarm_it() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "{actions:?}");
    render(&mut ui, &shell, 100, 30, 1_001);

    // 窗口内打字、删字都不该把待关闭状态作废
    ui.dispatch(&shell.state, &[paste("typing")]);
    ui.dispatch(
        &shell.state,
        &[Effect::Action(Action::Edit(EditCommand::SelectAll))],
    );
    ui.dispatch(
        &shell.state,
        &[Effect::Action(Action::Edit(EditCommand::Backspace))],
    );
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(!text.contains("typing"), "草稿该已删掉: {text}");
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Detach { .. }, UiAction::Quit]
        ),
        "输入不该作废待关闭: {actions:?}"
    );
}

#[test]
fn ctrl_c_confirmation_pops_a_chat_with_a_back_stack() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = Ui::new();
    render(&mut ui, &shell, 100, 30, 0);
    let column = ui.focused_column();
    ui.attach(&SessionId::new("s-1"), AttachTarget::PushColumn(column));
    render(&mut ui, &shell, 100, 30, 1);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "{actions:?}");
    render(&mut ui, &shell, 100, 30, 2);
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        matches!(actions.as_slice(), [UiAction::Detach { session }] if session.as_str() == "s-1"),
        "确认后只弹栈并 detach，不退出: {actions:?}"
    );
    assert_eq!(ui.route_info(&shell.state).screen, "launchpad");
}

#[test]
fn ctrl_d_quits_without_touching_the_draft() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("draft text")]);

    let effects = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('d'),
            modifiers: Modifiers::ctrl(),
        },
    );
    assert_eq!(effects, vec![Effect::Action(Action::Quit)]);
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(matches!(outcome.actions.as_slice(), [UiAction::Quit]));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("draft text"), "退出键不该清稿: {text}");
}

#[test]
fn ctrl_c_copies_the_draft_selection_instead_of_quitting() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("draft text")]);
    ui.dispatch(
        &shell.state,
        &[Effect::Action(Action::Edit(EditCommand::SelectAll))],
    );

    let effects = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: Modifiers::ctrl(),
        },
    );
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(
        matches!(outcome.actions.as_slice(), [UiAction::Copy(text)] if text == "draft text"),
        "{:?}",
        outcome.actions
    );
    // 复制把选区一并消费掉：下一次 Ctrl+C 落到清空，而不是再复制一遍
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        ui.selection_spans(&shell.state, &frame).is_empty(),
        "复制后选区该收起"
    );
}

#[test]
fn ctrl_q_is_not_a_shortcut() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[Effect::Action(Action::OpenHistory)]);

    let key = KeyEvent {
        code: KeyCode::Char('q'),
        modifiers: Modifiers::ctrl(),
    };
    let effects = effects_for(&mut ui, &shell, key);
    assert_eq!(effects, vec![Effect::Key(key)]);
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
}

#[test]
fn ctrl_n_does_not_create_a_session() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);

    let key = KeyEvent {
        code: KeyCode::Char('n'),
        modifiers: Modifiers::ctrl(),
    };
    let effects = effects_for(&mut ui, &shell, key);
    assert_eq!(effects, vec![Effect::Key(key)]);
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
}

#[test]
fn ctrl_g_requests_the_external_editor_with_the_draft() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("draft text")]);

    let effects = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('g'),
            modifiers: Modifiers::ctrl(),
        },
    );
    assert_eq!(effects, vec![Effect::Action(Action::OpenExternalEditor)]);

    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::ExternalEditor { session: requested, text }]
                if requested.as_ref() == Some(&session) && text == "draft text"
        ),
        "{:?}",
        outcome.actions
    );
}

#[test]
fn the_editor_command_matches_ctrl_g() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("/editor")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::ExternalEditor { session: requested, text }]
                if requested.as_ref() == Some(&session) && text.is_empty()
        ),
        "{actions:?}"
    );
}

#[test]
fn tab_queues_a_follow_up_only_while_the_turn_runs() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("queued")]);

    let idle = ui.dispatch(&shell.state, &[Effect::Action(Action::QueueFollowUp)]);
    assert!(idle.actions.is_empty(), "idle Tab must not send");
    assert!(
        render(&mut ui, &shell, 100, 30, 1)
            .snapshot()
            .text()
            .contains("queued")
    );

    let mut seq = 100;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionUpdated {
            meta: SessionMeta {
                id: session.clone(),
                title: "布局对话".to_owned(),
                cwd: Some("C:/work/agent-tui".to_owned()),
                status: SessionStatus::Working,
                updated_at_ms: 1,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    let working = ui.dispatch(&shell.state, &[Effect::Action(Action::QueueFollowUp)]);
    assert!(
        matches!(
            working.actions.as_slice(),
            [UiAction::Prompt {
                delivery: PromptDelivery::FollowUp,
                ..
            }]
        ),
        "{:?}",
        working.actions
    );
}

#[cfg(feature = "vim")]
#[test]
fn a_vim_draft_shows_its_mode_before_the_text() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.set_vim(true);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("abc")]);

    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("❯ NORMAL abc"), "普通模式要先标出来: {text}");

    type_key(&mut ui, &shell, KeyCode::Char('i'));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("❯ INSERT abc"), "插入模式要先标出来: {text}");
}

#[cfg(feature = "vim")]
#[test]
fn vim_normal_mode_edits_the_draft_and_enter_still_sends() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.set_vim(true);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("abc")]);

    type_key(&mut ui, &shell, KeyCode::Char('0'));
    type_key(&mut ui, &shell, KeyCode::Char('x'));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("bc"), "普通模式该删掉行首字符: {text}");
    assert!(!text.contains("abc"), "普通模式不该把 x 打进草稿: {text}");

    let enter = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        },
    );
    let outcome = ui.dispatch(&shell.state, &enter);
    assert!(
        matches!(outcome.actions.as_slice(), [UiAction::Prompt { text, .. }] if text == "bc"),
        "正常模式下的 Enter 仍该发送: {:?}",
        outcome.actions
    );
}

#[cfg(feature = "vim")]
#[test]
fn vim_normal_mode_lets_a_slash_command_through() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.set_vim(true);
    render(&mut ui, &shell, 100, 30, 0);

    for ch in ['/', 'v', 'i', 'm'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    assert_eq!(ui.draft_text(&session).as_deref(), Some("/vim"));
}

#[cfg(feature = "vim")]
#[test]
fn vim_escape_leaves_insert_before_the_draft_escape() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.set_vim(true);
    render(&mut ui, &shell, 100, 30, 0);

    type_key(&mut ui, &shell, KeyCode::Char('i'));
    type_key(&mut ui, &shell, KeyCode::Char('x'));
    let actions = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains('x'), "第一次 Esc 只该退出插入模式: {text}");

    let actions = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(!text.contains('x'), "普通模式下的 Esc 该清掉草稿: {text}");
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn enter_sends_steer_and_ctrl_enter_interrupts() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    working(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("now")]);

    let enter = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        },
    );
    let outcome = ui.dispatch(&shell.state, &enter);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Prompt {
                delivery: PromptDelivery::Steer,
                ..
            }]
        ),
        "{:?}",
        outcome.actions
    );

    let ctrl_enter = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::ctrl(),
        },
    );
    let outcome = ui.dispatch(&shell.state, &ctrl_enter);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Prompt {
                delivery: PromptDelivery::Interrupt,
                ..
            }]
        ),
        "{:?}",
        outcome.actions
    );
}

#[test]
fn history_recall_runs_after_a_prompt_is_confirmed() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("first")]);
    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::SendPrompt)]);
    assert!(matches!(
        outcome.actions.as_slice(),
        [UiAction::Prompt { .. }]
    ));
    ui.prompt_sent(&session);
    assert_eq!(ui.draft_text(&session), Some(""));

    let up = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Up,
            modifiers: Modifiers::NONE,
        },
    );
    ui.dispatch(&shell.state, &up);
    assert_eq!(ui.draft_text(&session), Some("first"));
}

#[test]
fn a_failed_send_keeps_the_draft_and_shows_the_error() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("keep me")]);
    ui.send_failed("adapter offline");

    assert_eq!(ui.draft_text(&session), Some("keep me"));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("adapter offline"), "{text}");
    assert!(text.contains("keep me"), "{text}");
}

#[test]
fn queueing_needs_prompt_delivery() {
    let mut shell = shell(
        CapabilitySet::new()
            .with(caps::CHAT_STREAM)
            .with(caps::SESSIONS_CREATE),
    );
    seed_chat(&mut shell);
    working(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("queued")]);
    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::QueueFollowUp)]);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
}

#[test]
fn clicking_the_input_card_moves_the_caret_there() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("hello world")]);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let target = tui_render::TextPoint {
        region: s1("draft"),
        offset: 2 + 3,
    };
    let cell = frame.texts().cell_for_offset(&target).expect("draft cell");
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let now = Instant::now();
    for kind in [
        tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
        tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
    ] {
        let event = InputEvent::Mouse(tui_input::MouseEvent {
            kind,
            x: cell.x,
            y: cell.y,
            modifiers: Modifiers::NONE,
        });
        let effects = router.handle(&event, &frame, &chat_context(), now);
        ui.dispatch(&shell.state, &effects);
    }
    let after = render(&mut ui, &shell, 100, 30, 1);
    assert_eq!(after.cursor().map(|cursor| cursor.x), Some(cell.x));
}

#[test]
fn wheeling_over_the_input_scrolls_the_card() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(20))]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let area = frame
        .texts()
        .region(&s1("draft"))
        .expect("draft region")
        .rect;
    let caret = ui.route_info(&shell.state).caret.expect("caret");
    // 走真实路由：指针落在草稿文字上，不再直接塞一条 Scroll
    let effects = InputRouter::new(tui_shell::default_keymap()).handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::ScrollUp,
            x: area.x,
            y: area.y,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &chat_context(),
        Instant::now(),
    );
    assert!(
        matches!(effects.as_slice(), [Effect::Scroll { .. }]),
        "{effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    let after = render(&mut ui, &shell, 100, 30, 2);
    let text = after.snapshot().text();
    assert!(
        text.contains("line 9"),
        "the card did not scroll up: {text}"
    );
    assert!(
        !text.contains("line 19"),
        "the last row should be gone: {text}"
    );
    assert_eq!(
        ui.route_info(&shell.state).caret,
        Some(caret),
        "the wheel must not move the caret"
    );
}

#[test]
fn wheeling_past_the_card_top_keeps_the_body_still() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    grow_chat(&mut shell, &session, 5, 8);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(20))]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let area = frame
        .texts()
        .region(&s1("draft"))
        .expect("draft region")
        .rect;
    // 指针压在草稿上连滚五格：第一格把窗口滚到顶，后面几格不许带走正文
    for step in 0..5 {
        ui.dispatch(
            &shell.state,
            &[Effect::Scroll {
                point: tui_input::Point {
                    x: area.x,
                    y: area.y,
                },
                target: Some(s1("draft")),
                lines: -3,
            }],
        );
        let text = render(&mut ui, &shell, 100, 30, 2 + step).snapshot().text();
        assert!(
            !text.contains("已离开底部"),
            "step {step}: the wheel left the card: {text}"
        );
    }
    let text = render(&mut ui, &shell, 100, 30, 8).snapshot().text();
    assert!(
        text.contains("line 0"),
        "the card did not reach its top: {text}"
    );
}

#[test]
fn typing_after_wheeling_away_pulls_the_window_back() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(20))]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let area = frame
        .texts()
        .region(&s1("draft"))
        .expect("draft region")
        .rect;
    for step in 0..4 {
        ui.dispatch(
            &shell.state,
            &[Effect::Scroll {
                point: tui_input::Point {
                    x: area.x,
                    y: area.y,
                },
                target: Some(s1("draft")),
                lines: -3,
            }],
        );
        render(&mut ui, &shell, 100, 30, 2 + step);
    }
    assert!(
        render(&mut ui, &shell, 100, 30, 6)
            .snapshot()
            .text()
            .contains("line 0"),
        "the wheel must have left the caret behind"
    );
    // 光标还在末尾：原行打字不换行，窗口也得吸附回去，不然是盲打
    type_key(&mut ui, &shell, KeyCode::Char('x'));
    let text = render(&mut ui, &shell, 100, 30, 7).snapshot().text();
    assert!(
        text.contains("line 19x"),
        "typing must pull the window back to the caret: {text}"
    );
}

#[test]
fn wheeling_over_the_body_leaves_the_card_alone() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(20))]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let effects = InputRouter::new(tui_shell::default_keymap()).handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::ScrollUp,
            x: 2,
            y: 1,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &chat_context(),
        Instant::now(),
    );
    ui.dispatch(&shell.state, &effects);
    let after = render(&mut ui, &shell, 100, 30, 2);
    assert!(
        after.snapshot().text().contains("line 19"),
        "a wheel over the body must not scroll the draft"
    );
}

#[test]
fn dragging_past_the_top_edge_scrolls_the_card() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(20))]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let area = frame
        .texts()
        .region(&s1("draft"))
        .expect("draft region")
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
    let mut effects = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
            x: area.x + 2,
            y: area.y + 1,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        now,
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Press { .. }, Effect::Caret { .. }]
        ),
        "{effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    effects = router.handle(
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
    let text = after.snapshot().text();
    assert!(
        !text.contains("line 19"),
        "the drag edge did not advance the card: {text}"
    );
}

#[test]
fn select_all_paints_the_draft_selection() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("hello")]);
    ui.dispatch(
        &shell.state,
        &[Effect::Action(Action::Edit(EditCommand::SelectAll))],
    );
    let mut frame = render(&mut ui, &shell, 60, 20, 0);
    let spans = ui.selection_spans(&shell.state, &frame);
    assert!(!spans.is_empty(), "select all must yield spans");
    let style = ui.theme().selection();
    frame.highlight(&spans, style);
    let cell = frame
        .canvas()
        .get(spans[0].rect.x, spans[0].rect.y)
        .expect("the span sits on the canvas");
    assert!(cell.style.reverse, "selection must invert the cell");
}

#[test]
fn shift_left_extends_the_draft_selection() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("hello")]);
    let effects = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Left,
            modifiers: Modifiers {
                shift: true,
                ctrl: false,
                alt: false,
            },
        },
    );
    assert!(
        matches!(effects.as_slice(), [Effect::Action(Action::Edit(_))]),
        "shift+left must reach the editor: {effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    let frame = render(&mut ui, &shell, 60, 20, 0);
    let width: u16 = ui
        .selection_spans(&shell.state, &frame)
        .iter()
        .map(|span| span.rect.width)
        .sum();
    assert_eq!(width, 1, "one grapheme belongs to the selection");
}

#[test]
fn dragging_inside_the_input_selects_text() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("hello world")]);
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let regions: Vec<&str> = frame
        .texts()
        .regions()
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    let draft = s1("draft");
    assert!(regions.contains(&draft.as_str()), "regions: {regions:?}");
    let cell = |offset: usize| {
        frame
            .texts()
            .cell_for_offset(&tui_render::TextPoint {
                region: s1("draft"),
                offset,
            })
            .unwrap_or_else(|| panic!("draft cell at {offset}"))
    };
    let start = cell(4);
    let end = cell(10);
    drag(&mut ui, &shell, &frame, (start.x, start.y), (end.x, end.y));
    let after = render(&mut ui, &shell, 80, 24, 1);
    let width: u16 = ui
        .selection_spans(&shell.state, &after)
        .iter()
        .map(|span| span.rect.width)
        .sum();
    assert_eq!(width, 6, "the drag must cover `hello `");
}

#[test]
fn a_right_click_copies_the_input_selection_and_cancels_it() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("hello world")]);
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let region = frame.texts().region(&s1("draft")).expect("draft region");
    // 区域偏移是显示串的字节偏移：提示符在前，正文从 `hello` 开始
    let from = region.text.find("hello").expect("body offset");
    let to = from + "hello".len();
    let cell = |offset: usize| {
        frame
            .texts()
            .cell_for_offset(&tui_render::TextPoint {
                region: s1("draft"),
                offset,
            })
            .unwrap_or_else(|| panic!("draft cell at {offset}"))
    };
    let start = cell(from);
    let end = cell(to);
    let actions = drag_copy(&mut ui, &shell, &frame, (start.x, start.y), (end.x, end.y));
    assert!(
        matches!(actions.as_slice(), [UiAction::Copy(text)] if text == "hello"),
        "{actions:?}"
    );
    let after = render(&mut ui, &shell, 80, 24, 1);
    assert!(
        ui.selection_spans(&shell.state, &after).is_empty(),
        "复制后选区该收起"
    );
}

#[test]
fn ctrl_x_cuts_the_selection_to_the_clipboard() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("hello")]);
    ui.dispatch(
        &shell.state,
        &[Effect::Action(Action::Edit(EditCommand::SelectAll))],
    );
    let effects = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('x'),
            modifiers: Modifiers {
                shift: false,
                ctrl: true,
                alt: false,
            },
        },
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Action(Action::Edit(EditCommand::Kill(_)))]
        ),
        "ctrl+x must reach the kill command: {effects:?}"
    );
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(
        outcome
            .actions
            .iter()
            .any(|action| matches!(action, UiAction::Copy(text) if text == "hello")),
        "cut must copy the selection: {outcome:?}"
    );
    assert_eq!(ui.draft_text(&session), Some(""), "cut clears the draft");
}

#[test]
fn the_insert_key_switches_the_cursor_to_replace_mode() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("hello")]);
    let effects = effects_for(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Insert,
            modifiers: Modifiers::NONE,
        },
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Action(Action::Edit(EditCommand::ToggleReplace))]
        ),
        "insert must toggle the replace mode: {effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    let frame = render(&mut ui, &shell, 60, 20, 0);
    let cursor = frame.cursor().expect("caret");
    assert_eq!(cursor.shape, CursorShape::Block);
}

#[test]
fn the_insert_key_switches_the_launchpad_cursor_to_replace_mode() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let info = ui.route_info(&shell.state);
    assert_eq!(info.screen, "launchpad");
    let context = RouteContext {
        overlays: &info.overlays,
        screen: info.screen,
        editing: info.editing,
        edit_keys: info.edit_keys,
        allow_hover: false,
        caret: info.caret.as_ref(),
    };
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let effects = router.handle(
        &InputEvent::Key(KeyEvent {
            code: KeyCode::Insert,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        Instant::now(),
    );
    ui.dispatch(&shell.state, &effects);
    let after = render(&mut ui, &shell, 100, 30, 1);
    assert_eq!(after.cursor().expect("caret").shape, CursorShape::Block);
}

#[test]
fn a_structural_change_mid_batch_is_visible_to_the_next_message() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);

    // Ctrl+S 把这一列换成会话屏；同批的下一条按键必须落在新屏上，
    // 不能按这一批开头的旧焦点继续投给对话
    ui.dispatch(
        &shell.state,
        &[
            ctrl_key('s'),
            Effect::Key(KeyEvent {
                code: KeyCode::Char('x'),
                modifiers: Modifiers::NONE,
            }),
        ],
    );
    assert_eq!(ui.route_info(&shell.state).screen, "sessions");
    assert!(
        ui.draft_text(&session).unwrap_or_default().is_empty(),
        "旧对话不该收到下一条按键"
    );
}
