//! 图片粘贴：能力门、chip、附件收集与限额

use std::time::Duration;

use tui_ui::MAX_ATTACHMENT_BYTES;

use crate::support::*;

fn image_caps() -> CapabilitySet {
    full_caps().with(caps::PROMPT_ATTACHMENTS)
}

#[test]
fn unsupported_adapter_never_reads_the_clipboard() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    // 空粘贴与键位两条触发都要被能力门挡住
    let empty_paste = press(&mut ui, &shell, paste(""));
    assert!(empty_paste.is_empty(), "{empty_paste:?}");
    let keyed = press(&mut ui, &shell, Effect::Action(Action::PasteImage));
    assert!(keyed.is_empty(), "{keyed:?}");

    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("该适配器不支持图片输入"), "{text}");
}

#[test]
fn one_physical_paste_reads_the_clipboard_once() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    let first = press(&mut ui, &shell, paste(""));
    assert!(
        matches!(first.as_slice(), [UiAction::PasteImage { session: requested }] if requested == &session),
        "{first:?}"
    );

    // 同一次物理粘贴的第二条触发落在窗口内：不再读
    let second = press(&mut ui, &shell, Effect::Action(Action::PasteImage));
    assert!(second.is_empty(), "{second:?}");

    // 窗口过去后是另一次粘贴
    std::thread::sleep(Duration::from_millis(600));
    let third = press(&mut ui, &shell, Effect::Action(Action::PasteImage));
    assert!(
        matches!(third.as_slice(), [UiAction::PasteImage { .. }]),
        "{third:?}"
    );
}

#[test]
fn an_attached_image_is_a_styled_chip_and_rides_the_prompt() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    assert!(ui.attach_image(&session, b"png-bytes".to_vec(), "image/png"));
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("[图片 #1]"), "{text}");

    // chip 段走强调色，和普通正文分得开
    let region = frame.texts().region(&s1("draft")).expect("draft region");
    let offset = region.text.find("[图片 #1]").expect("chip offset") + 1;
    let cell = frame
        .texts()
        .cell_for_offset(&tui_render::TextPoint {
            region: s1("draft"),
            offset,
        })
        .expect("chip cell");
    let painted = frame.canvas().get(cell.x, cell.y).expect("painted cell");
    assert_eq!(painted.style.fg, ui.theme().accent().fg);

    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [
        UiAction::Prompt {
            text, attachments, ..
        },
    ] = actions.as_slice()
    else {
        panic!("应带附件发送：{actions:?}");
    };
    assert_eq!(text, "[图片 #1]");
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].mime(), "image/png");
    assert_eq!(attachments[0].bytes(), b"png-bytes");
}

#[test]
fn deleting_the_chip_drops_the_attachment() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    assert!(ui.attach_image(&session, b"payload".to_vec(), "image/png"));
    // caret 在 chip 尾部，退格整枚销毁
    let outcome = ui.dispatch(
        &shell.state,
        &[Effect::Action(Action::Edit(EditCommand::Backspace))],
    );
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    assert_eq!(ui.draft_text(&session), Some(""));

    ui.dispatch(&shell.state, &[paste("plain text")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [UiAction::Prompt { attachments, .. }] = actions.as_slice() else {
        panic!("应照常发送文本：{actions:?}");
    };
    assert!(attachments.is_empty(), "{attachments:?}");
}

#[test]
fn deleted_chips_free_the_draft_quota() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    for _ in 0..8 {
        assert!(ui.attach_image(&session, vec![1, 2, 3], "image/png"));
    }
    for _ in 0..8 {
        press(
            &mut ui,
            &shell,
            Effect::Action(Action::Edit(EditCommand::Backspace)),
        );
    }
    assert_eq!(ui.draft_text(&session), Some(""));

    // 删掉的 chip 只留在撤销栈里，不再占下一次粘贴的张数
    assert!(ui.attach_image(&session, vec![1, 2, 3], "image/png"));
    assert_eq!(
        ui.draft_text(&session)
            .unwrap_or_default()
            .matches("[图片 #")
            .count(),
        1
    );
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(!text.contains("一次最多 8 张图片"), "{text}");
}

#[test]
fn undo_after_clearing_brings_the_chip_back_with_its_bytes() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    assert!(ui.attach_image(&session, b"payload".to_vec(), "image/png"));
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert_eq!(ui.draft_text(&session), Some(""));

    press(
        &mut ui,
        &shell,
        Effect::Action(Action::Edit(EditCommand::Undo)),
    );
    assert_eq!(ui.draft_text(&session), Some("[图片 #1]"));

    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [UiAction::Prompt { attachments, .. }] = actions.as_slice() else {
        panic!("撤销回来的 chip 应带字节：{actions:?}");
    };
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].bytes(), b"payload");
}

#[test]
fn oversized_images_are_refused_without_touching_the_draft() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    assert!(ui.attach_image(&session, vec![0; MAX_ATTACHMENT_BYTES + 1], "image/png"));
    assert_eq!(ui.draft_text(&session), Some(""));
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("图片超过 8 MiB 上限"), "{text}");
}

#[test]
fn a_draft_takes_at_most_eight_images() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    for _ in 0..8 {
        assert!(ui.attach_image(&session, vec![1, 2, 3], "image/png"));
    }
    assert!(ui.attach_image(&session, vec![1, 2, 3], "image/png"));
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("一次最多 8 张图片"), "{text}");
    assert_eq!(
        ui.draft_text(&session)
            .unwrap_or_default()
            .matches("[图片 #")
            .count(),
        8
    );
}

#[test]
fn the_total_image_budget_is_enforced() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    // 三张 8 MiB 正好顶满 24 MiB，再一张小的就超合计
    for _ in 0..3 {
        assert!(ui.attach_image(&session, vec![0; MAX_ATTACHMENT_BYTES], "image/png"));
    }
    assert!(ui.attach_image(&session, vec![0], "image/png"));
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("图片合计超过 24 MiB"), "{text}");
}

#[cfg(feature = "media")]
#[test]
fn a_user_message_attachment_requests_a_thumbnail() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let blob = BlobRef {
        id: "up-0123456789abcdef".to_owned(),
        mime: "image/png".to_owned(),
        size: 3,
        sha256: "a".repeat(64),
        name: Some("clip.png".to_owned()),
    };
    let mut seq = 100;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: TurnId::new("t-2"),
            text: "[图片 #1]".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: vec![blob.clone()],
            skills: Vec::new(),
        },
    );
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    assert!(frame.snapshot().text().contains("[图片 #1]"));
    assert!(
        ui.take_media_requests().iter().any(|request| matches!(
            &request.source,
            tui_media::MediaSource::Blob(source) if source.id == blob.id
        )),
        "the user attachment must request a thumbnail"
    );
}

#[test]
fn replacing_or_finishing_the_draft_keeps_old_chips_out_of_the_prompt() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    // 整稿替换（外部编辑器、补全重建）只回填文字：草稿里没有 chip，发送就不带附件
    assert!(ui.attach_image(&session, b"payload".to_vec(), "image/png"));
    ui.replace_draft(&session, "plain");
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [UiAction::Prompt { attachments, .. }] = actions.as_slice() else {
        panic!("应照常发送文本：{actions:?}");
    };
    assert!(attachments.is_empty(), "{attachments:?}");

    // 送达后撤销栈清空，字节随之释放，下一稿不再带到旧图
    let mut ui = chat_ui(&shell);
    assert!(ui.attach_image(&session, b"payload".to_vec(), "image/png"));
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(actions.as_slice(), [UiAction::Prompt { attachments, .. }] if attachments.len() == 1),
        "{actions:?}"
    );
    ui.prompt_accepted(&session);
    assert_eq!(ui.draft_text(&session), Some(""));
    ui.dispatch(&shell.state, &[paste("next")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [UiAction::Prompt { attachments, .. }] = actions.as_slice() else {
        panic!("应照常发送文本：{actions:?}");
    };
    assert!(attachments.is_empty(), "{attachments:?}");
}

#[test]
fn a_pending_image_send_keeps_what_is_typed_while_it_uploads() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    ui.dispatch(&shell.state, &[paste("first")]);
    assert!(ui.attach_image(&session, b"payload".to_vec(), "image/png"));
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(actions.as_slice(), [UiAction::Prompt { attachments, .. }] if attachments.len() == 1),
        "{actions:?}"
    );
    assert_eq!(ui.draft_text(&session), Some(""));

    // 收下时不碰窗口里新输入的内容
    ui.dispatch(&shell.state, &[paste("second")]);
    ui.prompt_accepted(&session);
    assert_eq!(ui.draft_text(&session), Some("second"));
}

#[test]
fn a_failed_image_send_puts_the_draft_and_the_chip_back() {
    let mut shell = shell(image_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    ui.dispatch(&shell.state, &[paste("first")]);
    assert!(ui.attach_image(&session, b"payload".to_vec(), "image/png"));
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(actions.as_slice(), [UiAction::Prompt { attachments, .. }] if attachments.len() == 1),
        "{actions:?}"
    );

    ui.prompt_rejected(&session);
    let text = ui.draft_text(&session).unwrap_or_default();
    assert!(
        text.contains("first") && text.contains("[图片 #1]"),
        "{text}"
    );

    // 恢复后的图仍是可发送的附件
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(actions.as_slice(), [UiAction::Prompt { attachments, .. }] if attachments.len() == 1),
        "{actions:?}"
    );
}
