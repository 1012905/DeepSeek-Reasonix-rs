//! 无媒体构建的黄金帧：正文占位、设置与帮助不再出现媒体项

use crate::support::*;

use tui_model::ContentBlock;

/// 追加一回合：图片块 + 行内/块级公式 + Mermaid
fn append_media_turn(shell: &mut Shell, session: &SessionId) {
    let mut seq = 20u64;
    let turn = TurnId::new("t-media-off");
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
            text: "看看图片与公式".to_owned(),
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
            block: ContentBlock::Image {
                blob: BlobRef {
                    id: "blob-1".to_owned(),
                    mime: "image/png".to_owned(),
                    size: 4,
                    sha256: "0".repeat(64),
                    name: Some("logo.png".to_owned()),
                },
                call_id: None,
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
            block: ContentBlock::Text {
                text: "行内 $\\frac{a+b}{c}$ 与块级：\n\n$$\n\\frac{a+b}{c}\n$$\n\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```"
                    .to_owned(),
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
}

#[test]
fn media_blocks_keep_their_slots_with_dashed_placeholders() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_media_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);

    let frame = render(&mut ui, &shell, 100, 60, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("logo.png · 媒体渲染已停用"), "{text}");
    assert!(text.contains("公式 · 媒体渲染已停用"), "{text}");
    assert!(text.contains("图表 · 媒体渲染已停用"), "{text}");
    // 行内公式不留 `$` 分隔符，直接显示源码
    assert!(text.contains(r"\frac{a+b}{c}"), "{text}");
    assert!(!text.contains('$'), "{text}");
    // 虚线框：上边框的三连短横，证明位置被保留成框而不是一行提示
    assert!(text.contains('┄'), "{text}");
    assert!(frame.images().is_empty(), "{:?}", frame.images());
}

#[test]
fn host_svg_body_is_folded_as_text() {
    let mut shell = shell(full_caps());
    let body = "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"8\" height=\"8\"/></svg>";
    seed_host_call_with_tool(&mut shell, "svg_viewer", body, true);
    let mut ui = chat_ui(&shell);

    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("<svg"), "{text}");
    assert!(!text.contains("媒体渲染已停用"), "{text}");
}
