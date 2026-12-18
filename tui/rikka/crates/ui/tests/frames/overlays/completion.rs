//! 命令与文件补全

use super::*;

/// 补全开着时左右键仍改对话草稿：真实路由必须给裸键，且落点跟着光标
#[test]
fn the_command_list_moves_the_draft_caret_with_left_and_right() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/".chars() {
        let effects = screen_effects(
            &mut ui,
            &shell,
            KeyEvent {
                code: KeyCode::Char(ch),
                modifiers: Modifiers::NONE,
            },
        );
        ui.dispatch(&shell.state, &effects);
    }
    let left = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Left,
            modifiers: Modifiers::NONE,
        },
    );
    assert!(
        matches!(
            left.as_slice(),
            [Effect::Key(KeyEvent {
                code: KeyCode::Left,
                ..
            })]
        ),
        "补全开着时左键必须是裸键: {left:?}"
    );
    ui.dispatch(&shell.state, &left);
    let typed = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('h'),
            modifiers: Modifiers::NONE,
        },
    );
    ui.dispatch(&shell.state, &typed);
    assert_eq!(ui.draft_text(&session), Some("h/"));

    // 左到行首再右一格，光标回到 `/` 后，敲 h 得到 `/h`
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    for code in [KeyCode::Left, KeyCode::Right] {
        let effects = screen_effects(
            &mut ui,
            &shell,
            KeyEvent {
                code,
                modifiers: Modifiers::NONE,
            },
        );
        ui.dispatch(&shell.state, &effects);
    }
    type_key(&mut ui, &shell, KeyCode::Char('h'));
    assert_eq!(ui.draft_text(&session), Some("/h"));
}

/// 命令形态换提示符：`⌘` 顶掉 `❯`，正文与光标仍对齐在两格之后
#[test]
fn a_command_draft_wears_the_command_prefix() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let row = draft_row(&frame);
    assert!(row.contains("⌘ /"), "命令形态要换提示符: {row}");

    // 列表收掉后光标回到草稿：前缀仍占两格，`/` 的下一列就是 caret
    press(&mut ui, &shell, Effect::ControlC);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let row = draft_row(&frame);
    let slash = row.chars().position(|ch| ch == '/').expect("draft text");
    assert_eq!(
        frame.cursor().expect("caret").x,
        u16::try_from(slash).unwrap() + 1,
        "光标紧跟 `/`: {row}"
    );
}

/// 输入卡正文那一行
fn draft_row(frame: &Frame) -> String {
    let snapshot = frame.snapshot();
    let top = snapshot
        .rows
        .iter()
        .rposition(|row| row.text.contains('╭'))
        .expect("输入卡上边框");
    snapshot.rows[top + 1].text.clone()
}

#[test]
fn typing_a_slash_opens_command_completion_and_enter_accepts_it() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("/help"), "{text}");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert_eq!(ui.draft_text(&session), Some("/help"));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(!text.contains("打开帮助"), "completion must close: {text}");
}

#[test]
fn file_completion_refreshes_after_the_adapter_reply() {
    let mut shell = shell(full_caps().with(caps::FILES_COMPLETE));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "src/ma".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let ctrl_space = KeyEvent {
        code: KeyCode::Char(' '),
        modifiers: Modifiers::ctrl(),
    };
    let outcome = press(&mut ui, &shell, Effect::Key(ctrl_space));
    let [UiAction::CompleteFiles { query, .. }] = outcome.as_slice() else {
        panic!("expected a file completion request, got {outcome:?}");
    };
    assert_eq!(query, "src/ma");
    let request = shell
        .complete_files(&session, "src/ma".to_owned(), Some(10))
        .expect("completion request");
    shell.apply_reply(tui_model::AdapterReplyEnvelope {
        id: request.id,
        reply: tui_model::AdapterReply::FileCompletions(vec![tui_model::CompletionItem {
            value: "src/main.rs".to_owned(),
            label: "main.rs".to_owned(),
            detail: None,
            kind: tui_model::CompletionKind::File,
        }]),
    });
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("main.rs"), "{text}");

    type_key(&mut ui, &shell, KeyCode::Char('i'));
    let outcome = ui.dispatch(
        &shell.state,
        &[Effect::Key(KeyEvent {
            code: KeyCode::Char('n'),
            modifiers: Modifiers::NONE,
        })],
    );
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::CompleteFiles { query, .. }] if query == "src/main"
        ),
        "{:?}",
        outcome.actions
    );
}

/// 未回包的空列表也要画出来：面板在，键盘才有明确去处
#[test]
fn file_completion_shows_a_waiting_row_before_the_reply() {
    let mut shell = shell(full_caps().with(caps::FILES_COMPLETE));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "src/ma".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let outcome = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char(' '),
            modifiers: Modifiers::ctrl(),
        }),
    );
    let [UiAction::CompleteFiles { query, .. }] = outcome.as_slice() else {
        panic!("expected a file completion request, got {outcome:?}");
    };
    assert_eq!(query, "src/ma");

    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("正在补全"), "{text}");
    assert!(
        !text.contains("main.rs"),
        "the waiting panel must not show stale candidates: {text}"
    );

    let request = shell
        .complete_files(&session, "src/ma".to_owned(), Some(10))
        .expect("completion request");
    shell.apply_reply(tui_model::AdapterReplyEnvelope {
        id: request.id,
        reply: tui_model::AdapterReply::FileCompletions(vec![tui_model::CompletionItem {
            value: "src/main.rs".to_owned(),
            label: "main.rs".to_owned(),
            detail: None,
            kind: tui_model::CompletionKind::File,
        }]),
    });
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("main.rs"), "{text}");

    // 再敲一个字符，旧回包不再对应当前 token：候选先清掉，回车不能替错
    type_key(&mut ui, &shell, KeyCode::Char('i'));
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(text.contains("正在补全"), "{text}");
    assert!(
        !text.contains("main.rs"),
        "a changed token must drop the previous reply: {text}"
    );
    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.draft_text(&session), Some("src/mai"));
}

/// 回包为空时列表写明“无匹配”，而不是留一个看不见的模态
#[test]
fn an_empty_file_completion_reply_draws_no_matches() {
    let mut shell = shell(full_caps().with(caps::FILES_COMPLETE));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "src/ma".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char(' '),
            modifiers: Modifiers::ctrl(),
        }),
    );
    let request = shell
        .complete_files(&session, "src/ma".to_owned(), Some(10))
        .expect("completion request");
    shell.apply_reply(tui_model::AdapterReplyEnvelope {
        id: request.id,
        reply: tui_model::AdapterReply::FileCompletions(Vec::new()),
    });

    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("（无匹配）"), "{text}");
    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.draft_text(&session), Some("src/ma"));
}

#[test]
fn a_command_completion_closes_when_the_token_stops_being_a_command() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/nope hello".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = frame.snapshot().text();
    assert!(!text.contains("打开帮助"), "completion must close: {text}");
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::Prompt { text, .. }] if text == "/nope hello"),
        "{outcome:?}"
    );
    assert_eq!(ui.draft_text(&session), Some("/nope hello"));
}

#[test]
fn wheeling_a_completion_list_moves_the_window_not_the_selection() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    if let Some(entry) = shell.state.sessions.get_mut(&session) {
        entry.commands = (1..=12)
            .map(|index| CommandSpec {
                name: format!("cmd{index}"),
                description: format!("命令 {index}"),
                args_hint: None,
            })
            .collect();
    }
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let before = row_hits(&frame, "completion:");
    assert!(before.contains(&"completion:0".to_owned()), "{before:?}");
    assert!(!before.contains(&"completion:8".to_owned()), "{before:?}");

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
    let (x, y) = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "completion-panel")
        .map(|hit| (hit.rect.x + 2, hit.rect.y + 2))
        .expect("the completion panel must be hittable");
    let effects = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::ScrollDown,
            x,
            y,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        Instant::now(),
    );
    ui.dispatch(&shell.state, &effects);

    let frame = render(&mut ui, &shell, 100, 30, 2);
    let after = row_hits(&frame, "completion:");
    assert!(!after.contains(&"completion:0".to_owned()), "{after:?}");
    assert!(after.contains(&"completion:8".to_owned()), "{after:?}");

    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(outcome.is_empty(), "{outcome:?}");
    assert_eq!(
        ui.draft_text(&session),
        Some("/help"),
        "the wheel must not move the selection"
    );
}

#[test]
fn hovering_a_completion_row_highlights_it_without_moving_the_selection() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let theme = Theme::default();
    let accent_soft = Some(theme.accent_soft);
    assert_eq!(row_bg(&frame, "completion:0"), accent_soft);

    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("completion:1".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(
        row_bg(&frame, "completion:1"),
        Some(theme.hover),
        "悬停只铺弱底"
    );
    assert_eq!(row_bg(&frame, "completion:0"), accent_soft, "选中项不动");

    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(outcome.is_empty(), "{outcome:?}");
    assert_eq!(ui.draft_text(&session), Some("/help"), "Enter 只认选中项");
}

#[test]
fn arrows_move_from_the_selected_completion_row() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    render(&mut ui, &shell, 100, 30, 1);
    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("completion:3".to_owned()))],
    );

    type_key(&mut ui, &shell, KeyCode::Down);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let theme = Theme::default();
    assert_eq!(
        row_bg(&frame, "completion:1"),
        Some(theme.accent_soft),
        "↓ 从选中行 0 走到 1"
    );
    assert_eq!(
        row_bg(&frame, "completion:3"),
        Some(theme.hover),
        "悬停留在指针下"
    );

    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert_eq!(ui.draft_text(&session), Some("/settings"));
}

#[test]
fn shrinking_completion_candidates_drops_the_stale_hover() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    render(&mut ui, &shell, 100, 30, 1);
    let theme = Theme::default();
    let accent_soft = Some(theme.accent_soft);

    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("completion:1".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(row_bg(&frame, "completion:1"), Some(theme.hover));

    // 候选从 5 项缩到 2 项，面板变矮并下移，指针已不在原来的行上
    type_key(&mut ui, &shell, KeyCode::Char('s'));
    type_key(&mut ui, &shell, KeyCode::Char('e'));
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_eq!(row_hits(&frame, "completion:").len(), 2);
    assert_eq!(row_bg(&frame, "completion:0"), accent_soft);
    assert_ne!(row_bg(&frame, "completion:1"), Some(theme.hover));

    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(outcome.is_empty(), "{outcome:?}");
    assert_eq!(
        ui.draft_text(&session),
        Some("/settings"),
        "Enter must not adopt a row the pointer left"
    );
}

#[test]
fn wheeling_outside_a_completion_list_scrolls_the_transcript() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    grow_chat(&mut shell, &session, 6, 8);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let before = frame.snapshot().text();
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
    let effects = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::ScrollUp,
            x: 10,
            y: 5,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        Instant::now(),
    );
    ui.dispatch(&shell.state, &effects);
    let after = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(after.contains("打开帮助"), "completion must stay: {after}");
    assert_ne!(
        after, before,
        "the wheel must move the transcript instead of the list: {after}"
    );
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(outcome.is_empty(), "{outcome:?}");
    assert_eq!(
        ui.draft_text(&session),
        Some("/help"),
        "the wheel outside the list must not move its selection"
    );
}

#[test]
fn ctrl_c_closes_a_completion_list_without_quitting() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    render(&mut ui, &shell, 100, 30, 1);

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "补全窗口里 Ctrl+C 不退出: {actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(!text.contains("打开帮助"), "补全窗口该收起: {text}");
    assert!(text.contains("⌘ /"), "草稿不该被清空: {text}");
}

#[test]
fn clicking_outside_a_completion_list_dismisses_it() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(
        frame.snapshot().text().contains("打开帮助"),
        "the completion must be open first"
    );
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
    for kind in [
        tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
        tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
    ] {
        let event = InputEvent::Mouse(tui_input::MouseEvent {
            kind,
            // 提示行没有命中区也没有可选文字，单击只能靠原始事件上报
            x: 10,
            y: 28,
            modifiers: Modifiers::NONE,
        });
        let effects = router.handle(&event, &frame, &context, now);
        ui.dispatch(&shell.state, &effects);
    }
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(!text.contains("打开帮助"), "completion must close: {text}");
}

#[test]
fn clicking_a_completion_row_accepts_it() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "completion:1")
        .cloned()
        .expect("every completion row must be hittable");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        },
    );
    assert_eq!(ui.draft_text(&session), Some("/settings"));
}

/// 同一批里两条回车：第一条接受补全，第二条必须真的发出去，不能被丢掉
#[test]
fn accepting_a_completion_and_sending_in_one_batch_both_land() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_COMPACT));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    let mut now = 0;
    for ch in ['/', 'c', 'o', 'm', 'p', 'a', 'c', 't'] {
        now += 100;
        type_key(&mut ui, &shell, KeyCode::Char(ch));
        render(&mut ui, &shell, 100, 30, now);
    }
    let actions = ui
        .dispatch(
            &shell.state,
            &[
                Effect::Action(Action::SendPrompt),
                Effect::Action(Action::SendPrompt),
            ],
        )
        .actions;
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Compact { session: target, .. }] if target == &session
        ),
        "{actions:?}"
    );
    assert_eq!(ui.draft_text(&session), Some(""));
}

/// 不是前缀也能找到：`mdl` 按序命中 `/model`
#[test]
fn a_subsequence_query_finds_the_command() {
    let mut shell = shell(
        full_caps()
            .with(caps::COMMANDS_LIST)
            .with(caps::MODELS_SWITCH),
    );
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/mdl".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("/model"), "{text}");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert_eq!(ui.draft_text(&session), Some("/model"));
}

/// 别名只参与匹配：列表显示主名，选中后写回主名
#[test]
fn an_alias_completes_to_the_canonical_command() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/ex".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("/quit"), "{text}");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert_eq!(ui.draft_text(&session), Some("/quit"));
}

/// 技能别名不占行；敲前缀时用 `/skill:<name>` 指路，回车采纳主命令
#[test]
fn a_skill_prefix_completes_to_the_canonical_skill_command() {
    let mut shell = shell(
        full_caps()
            .with(caps::COMMANDS_LIST)
            .with(caps::SKILLS_INVOKE)
            .with(caps::SKILLS_LIST),
    );
    let session = seed_chat(&mut shell);
    if let Some(entry) = shell.state.sessions.get_mut(&session) {
        entry.skills = vec![tui_model::SkillSpec {
            name: "download-by-mirror".to_owned(),
            description: "从镜像下载资源".to_owned(),
            ..Default::default()
        }];
    }
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/down".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("/skill:download-by-mirror"), "{text}");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert_eq!(
        ui.draft_text(&session),
        Some("/skill:download-by-mirror"),
        "前缀应采纳主命令，而不是别名行"
    );
}

/// 轨迹是会话级命令：会话里才进命令面板，别名也只显示主名
#[test]
fn the_trace_command_is_offered_in_a_chat() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/trac".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("/trace"), "{text}");
}

/// 描述能兜底找回命令：`/压` 命中 `/compact` 的“压缩当前会话上下文”
#[test]
fn a_description_word_finds_the_command() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_COMPACT));
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('压'));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("/compact"), "{text}");
}

/// 会话级的别名同样只匹配、不占行：`/compress` 补成 `/compact`
#[test]
fn a_session_alias_completes_to_compact() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_COMPACT));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/compress".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("/compact"), "{text}");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert_eq!(ui.draft_text(&session), Some("/compact"));
}

/// 有查询时候选封顶 10 条；第 11 条之后按不动
#[test]
fn a_query_stops_the_candidate_list_at_ten() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    if let Some(entry) = shell.state.sessions.get_mut(&session) {
        entry.commands = (1..=12)
            .map(|index| CommandSpec {
                name: format!("cmd{index}"),
                description: format!("命令 {index}"),
                args_hint: None,
            })
            .collect();
    }
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/cmd".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    for _ in 0..12 {
        type_key(&mut ui, &shell, KeyCode::Down);
    }
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert_eq!(
        ui.draft_text(&session),
        Some("/cmd10"),
        "第 11、12 条不该进候选"
    );
}
