//! 语言与文案

use crate::support::*;

#[test]
fn english_settings_and_help_use_the_selected_language() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    set_language(Lang::EnUs);
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(text.contains("Settings"), "{text}");
    assert!(text.contains("Theme"), "{text}");
    assert!(text.contains("Mouse  on"), "{text}");

    let mut keymap = tui_shell::default_keymap();
    let chord = Chord::new(KeyCode::Char('u'), Modifiers::ctrl());
    keymap.rebind(&Action::OpenHistory, &[chord]).unwrap();
    ui.set_keymap(keymap);
    ui.show(Screen::Help);
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(text.contains("Ctrl+U"), "{text}");
    assert!(text.contains("Editing and delivery"), "{text}");
    set_language(Lang::ZhCn);
}

/// 落地页提示语跟随语言，而不是只维护一份中文
#[test]
fn the_launchpad_tip_follows_the_selected_language() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.set_language(Lang::EnUs);
    let en = rikka_tui::tips::all();
    let text = render(&mut ui, &shell, 120, 30, 0).snapshot().text();
    assert!(en.iter().any(|tip| text.contains(tip)), "{text}");

    ui.set_language(Lang::ZhCn);
    let zh = rikka_tui::tips::all();
    let text = render(&mut ui, &shell, 120, 30, 1).snapshot().text();
    assert!(zh.iter().any(|tip| text.contains(tip)), "{text}");
}

/// 切语言必须让已缓存的正文行整块重建，否则存量条目会停在旧语言
#[test]
fn language_switch_rebuilds_cached_transcript_rows() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 90u64;
    let turn = TurnId::new("t-file");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session,
            turn,
            seq: next,
            block: ContentBlock::FileRef {
                path: "src/lib.rs".to_owned(),
            },
        },
    );

    let mut ui = chat_ui(&shell);
    let zh = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(zh.contains("[文件] src/lib.rs"), "{zh}");

    ui.set_language(Lang::EnUs);
    let en = render(&mut ui, &shell, 100, 40, 100).snapshot().text();
    assert!(en.contains("[File] src/lib.rs"), "{en}");
    assert!(!en.contains("[文件]"), "{en}");
    ui.set_language(Lang::ZhCn);
}

/// 前端自造 notice 的 code 不能直接上屏
#[test]
fn shell_notice_codes_are_localized() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 100u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::Notice {
            session: Some(session),
            code: "shell.history_unavailable".to_owned(),
            params: BTreeMap::new(),
        },
    );
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("历史不可用"), "{text}");
    assert!(!text.contains("shell.history_unavailable"), "{text}");
}

/// 重命名提示的冒号属于文案，英文下必须是 ASCII 边界
#[test]
fn rename_prompt_uses_the_locale_separator() {
    let shell = sessions_shell();
    let mut ui = sessions_ui();
    set_language(Lang::EnUs);
    render(&mut ui, &shell, 70, 20, 1_000);
    type_key(&mut ui, &shell, KeyCode::Char('r'));
    let text = render(&mut ui, &shell, 70, 20, 1_000).snapshot().text();
    assert!(text.contains("Rename session: "), "{text}");
    assert!(!text.contains("Rename session："), "{text}");
    set_language(Lang::ZhCn);
}
