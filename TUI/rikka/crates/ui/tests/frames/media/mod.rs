//! 媒体模式与协议降级

use crate::support::*;

mod host;
mod image;
mod math;
mod mermaid;

/// 模拟媒体 worker：成品占格由请求格像素算出
pub(crate) fn ready(
    ui: &mut Ui,
    session: &SessionId,
    key: tui_media::MediaKey,
    artwork: Artwork,
    cell_px: (u16, u16),
) {
    let artwork = Arc::new(artwork);
    let cells = artwork.cells(cell_px);
    ui.media_ready(session, key, artwork, cells);
}

pub(crate) fn append_image_turn(shell: &mut Shell, session: &SessionId) {
    let mut seq = 20u64;
    let turn = TurnId::new("t-image");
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
            text: "看图".to_owned(),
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

/// 工具读图：图片带 `call_id`，视图把它排进卡片
pub(crate) fn append_tool_image_turn(shell: &mut Shell, session: &SessionId) {
    let mut seq = 40u64;
    let turn = TurnId::new("t-tool-image");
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
            text: "看图".to_owned(),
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
            block: ContentBlock::ToolCall {
                call_id: "call-1".to_owned(),
                name: "read".to_owned(),
                arguments: r#"{"path":"logo.png"}"#.to_owned(),
                key_field: None,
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
            block: ContentBlock::ToolResult {
                call_id: "call-1".to_owned(),
                output: "Image read successfully".to_owned(),
                is_error: false,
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
            block: ContentBlock::Image {
                blob: BlobRef {
                    id: "blob-tool".to_owned(),
                    mime: "image/png".to_owned(),
                    size: 4,
                    sha256: "0".repeat(64),
                    name: Some("logo.png".to_owned()),
                },
                call_id: Some("call-1".to_owned()),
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

pub(crate) fn append_math_turn(shell: &mut Shell, session: &SessionId) {
    let mut seq = 20u64;
    append_math_turn_seq(shell, session, "t-math", &mut seq);
}

pub(crate) fn append_math_turn_seq(
    shell: &mut Shell,
    session: &SessionId,
    id: &str,
    seq: &mut u64,
) {
    const SOURCE: &str = r"\frac{a+b}{c}";
    let turn = TurnId::new(id);
    apply(
        shell,
        seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        shell,
        seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "算一下".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(*seq + 1);
    apply(
        shell,
        seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: format!("推导：\n\n$${SOURCE}$$"),
            },
        },
    );
    apply(
        shell,
        seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn,
            usage: None,
        },
    );
}

pub(crate) fn append_mermaid_turn(shell: &mut Shell, session: &SessionId) {
    const SOURCE: &str = "flowchart LR\n  A[Start] --> B[End]";
    let mut seq = 20u64;
    let turn = TurnId::new("t-mermaid");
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
            text: "画个流程".to_owned(),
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
            block: ContentBlock::Text {
                text: format!("流程如下：\n\n```mermaid\n{SOURCE}\n```"),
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
fn cycling_the_media_mode_requeues_blocks() {
    const SOURCE: &str = r"\frac{a+b}{c}";
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_math_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);

    render(&mut ui, &shell, 100, 30, 1_000);
    let raster = take_math_request(&mut ui);
    assert!(matches!(raster.kind, MediaKind::BlockMath { raster: true }));
    let surface = Arc::new(ImageSurface {
        width: 80,
        height: 32,
        rgba: vec![255; 80 * 32 * 4],
    });
    ready(
        &mut ui,
        &session,
        raster.key,
        Artwork::Raster(surface),
        raster.cell_px,
    );

    press_cycle_media(&mut ui, &shell);
    assert_eq!(ui.media_mode(), tui_ui::MediaMode::Text);
    render(&mut ui, &shell, 100, 30, 2_000);
    let text = take_math_request(&mut ui);
    assert!(matches!(text.kind, MediaKind::BlockMath { raster: false }));
    let artwork = tui_media::math::text::artwork(SOURCE, text.width).unwrap();
    ready(&mut ui, &session, text.key, artwork, text.cell_px);

    press_cycle_media(&mut ui, &shell);
    assert_eq!(ui.media_mode(), tui_ui::MediaMode::Graphics);
    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    assert!(
        frame
            .images()
            .iter()
            .any(|placement| placement.id.starts_with("media:")),
        "Graphics mode must reuse the cached raster"
    );

    press_cycle_media(&mut ui, &shell);
    assert_eq!(ui.media_mode(), tui_ui::MediaMode::Auto);
    let frame = render(&mut ui, &shell, 100, 30, 4_000);
    assert!(
        frame
            .images()
            .iter()
            .any(|placement| placement.id.starts_with("media:")),
        "Auto must keep the raster-first math path"
    );
}

pub(crate) fn take_math_request(ui: &mut Ui) -> tui_media::MediaRequest {
    ui.take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::BlockMath { .. }))
        .expect("math block must be requested")
}

#[test]
fn graphics_mode_without_a_protocol_reports_the_fallback() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_mermaid_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Halfblocks);
    render(&mut ui, &shell, 100, 30, 1_000);
    press_cycle_media(&mut ui, &shell);
    press_cycle_media(&mut ui, &shell);
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(text.contains("图形模式不可用"), "{text}");
}

#[test]
fn clicking_a_block_without_a_graphics_protocol_keeps_the_text_path() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_math_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::None);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("media:math:")))
        .cloned()
        .expect("math block must be hittable");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        },
    );
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(text.contains("当前终端不支持图形路径"), "{text}");
    assert_eq!(ui.media_mode(), tui_ui::MediaMode::Auto);
}

pub(crate) fn press_cycle_media(ui: &mut Ui, shell: &Shell) {
    press(ui, shell, Effect::Action(Action::CycleMediaMode));
}

#[test]
fn a_shared_media_key_rebuilds_every_turn_that_contains_it() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 20u64;
    append_math_turn_seq(&mut shell, &session, "t-math-1", &mut seq);
    append_math_turn_seq(&mut shell, &session, "t-math-2", &mut seq);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    render(&mut ui, &shell, 100, 80, 1_000);
    let request = take_math_request(&mut ui);
    let surface = Arc::new(ImageSurface {
        width: 40,
        height: 64,
        rgba: vec![255; 40 * 64 * 4],
    });
    ready(
        &mut ui,
        &session,
        request.key,
        Artwork::Raster(surface),
        request.cell_px,
    );
    let frame = render(&mut ui, &shell, 100, 80, 2_000);
    let id = format!("media:{}", request.key.0);
    let heights: Vec<u16> = frame
        .images()
        .iter()
        .filter(|placement| placement.id == id)
        .map(|placement| placement.rect.height)
        .collect();
    assert_eq!(
        heights,
        vec![4, 4],
        "every turn sharing the media key must use the rendered height"
    );
}

#[test]
fn a_failed_raster_path_cannot_be_selected_again() {
    const SOURCE: &str = r"\frac{a+b}{c}";
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_math_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("media:math:")))
        .cloned()
        .expect("math block must be hittable");

    let raster = take_math_request(&mut ui);
    assert!(matches!(raster.kind, MediaKind::BlockMath { raster: true }));
    ui.media_failed(
        &session,
        raster.key,
        tui_media::MediaError::new(
            tui_media::MediaErrorKind::Unsupported,
            tui_media::error_code::MATH_PARSE,
        ),
    );
    render(&mut ui, &shell, 100, 30, 2_000);

    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id.clone(),
            action: None,

            count: 1,
        },
    );
    render(&mut ui, &shell, 100, 30, 3_000);
    let text = take_math_request(&mut ui);
    assert!(matches!(text.kind, MediaKind::BlockMath { raster: false }));
    let artwork = tui_media::math::text::artwork(SOURCE, text.width).unwrap();
    ready(&mut ui, &session, text.key, artwork, text.cell_px);

    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        },
    );
    let text = render(&mut ui, &shell, 100, 30, 4_000).snapshot().text();
    assert!(text.contains("该块不支持切换到另一路径"), "{text}");
}

#[test]
fn media_cycle_waits_while_a_request_overlay_is_open() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    append_math_turn(&mut shell, &session);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    press_cycle_media(&mut ui, &shell);
    assert_eq!(ui.media_mode(), tui_ui::MediaMode::Auto);
}

#[test]
fn the_header_portrait_needs_a_graphics_protocol() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);

    // Sixel：名片发一条预编码图片，右侧信息同屏
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let frame = render(&mut ui, &shell, 100, 40, 1_000);
    assert!(
        frame
            .images()
            .iter()
            .any(|placement| placement.id.starts_with("portrait:")),
        "Sixel 下名片要发头像"
    );
    let text = frame.snapshot().text();
    assert!(text.contains("harbor@reef"), "{text}");
    assert!(text.contains("Test CPU"), "{text}");

    // 半块：不画图，也不留图位，信息从行首起排
    use_protocol(&mut ui, ImageProtocol::Halfblocks);
    let frame = render(&mut ui, &shell, 100, 40, 2_000);
    assert!(frame.images().is_empty(), "非图形协议不画图");
    let text = frame.snapshot().text();
    assert!(text.contains("harbor@reef"), "{text}");
    assert!(text.contains("Test CPU"), "{text}");
}

#[test]
fn a_narrow_column_drops_the_portrait_and_keeps_the_text() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let frame = render(&mut ui, &shell, 60, 40, 1_000);
    assert!(frame.images().is_empty(), "窄列不并排，只给文字");
    assert!(frame.snapshot().text().contains("harbor@reef"));
}

#[test]
fn the_header_uses_the_host_configured_avatar() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = Ui::new();
    ui.set_system_info(fixture_system());
    let column = ui.focused_column();
    ui.open_chat(&session, column);
    use_protocol(&mut ui, ImageProtocol::Sixel);

    let frame = render(&mut ui, &shell, 100, 40, 1_000);
    assert!(frame.images().is_empty(), "未配置头像时名片只排文字");

    let rikka = tui_media::asset::find("portraits", "rikka").expect("generated rikka");
    ui.set_avatar(rikka);
    let frame = render(&mut ui, &shell, 100, 40, 2_000);
    assert!(
        frame
            .images()
            .iter()
            .any(|placement| placement.id.starts_with("portrait:")),
        "配置头像后名片要发图"
    );
}
