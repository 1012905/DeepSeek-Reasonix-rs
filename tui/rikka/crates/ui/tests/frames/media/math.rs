//! 数学块

use super::*;

#[test]
fn display_math_stays_textual_without_a_graphics_protocol() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_math_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::None);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("公式 · 渲染中"), "{text}");

    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::BlockMath { .. }))
        .expect("visible display math must be requested");
    assert!(
        matches!(request.kind, MediaKind::BlockMath { raster: false }),
        "{:?}",
        request.kind
    );
    let artwork = tui_media::math::text::artwork(r"\frac{a+b}{c}", request.width).unwrap();
    ready(&mut ui, &session, request.key, artwork, request.cell_px);
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(text.contains("(a+b)/c"), "{text}");
    assert!(!text.contains("渲染中"), "{text}");
}

#[test]
fn display_math_uses_a_raster_placement_on_graphics_terminals() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_math_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    render(&mut ui, &shell, 100, 30, 1_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::BlockMath { .. }))
        .expect("visible display math must be requested");
    assert!(
        matches!(request.kind, MediaKind::BlockMath { raster: true }),
        "{:?}",
        request.kind
    );
    assert_eq!(request.cell_px, (8, 16));

    let surface = Arc::new(ImageSurface {
        width: 40,
        height: 20,
        rgba: vec![255; 40 * 20 * 4],
    });
    ready(
        &mut ui,
        &session,
        request.key,
        Artwork::Raster(Arc::clone(&surface)),
        request.cell_px,
    );
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    let placement = frame
        .images()
        .iter()
        .find(|placement| placement.id.starts_with("media:"))
        .expect("math raster must register a placement");
    assert!(frame.image_payload(&placement.id).is_some());
    assert_eq!(
        frame.image_payload(&placement.id).unwrap().class,
        ImageClass::Math
    );
    assert_eq!((placement.rect.width, placement.rect.height), (5, 2));
}

#[test]
fn failed_math_falls_back_to_its_source() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_math_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::BlockMath { .. }))
        .expect("visible display math must be requested");
    ui.media_failed(
        &session,
        request.key,
        tui_media::MediaError::new(
            tui_media::MediaErrorKind::Unsupported,
            tui_media::error_code::MATH_PARSE,
        ),
    );
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(text.contains(r"\frac{a+b}{c}"), "{text}");
    assert!(text.contains("公式解析失败"), "{text}");
}

#[test]
fn inline_math_waits_for_the_worker_then_replaces_the_source() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 20u64;
    let turn = TurnId::new("t-inline-math");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "查一下".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: "能量 $E=mc^2$ 结束".to_owned(),
            },
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn,
            usage: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("$E=mc^2$"), "{text}");

    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::InlineMath))
        .expect("visible inline math must be requested");
    ready(
        &mut ui,
        &session,
        request.key,
        Artwork::Lines(vec![StyledLine {
            text: "E = mc²".to_owned(),
            style: MediaStyle::default(),
        }]),
        request.cell_px,
    );
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(text.contains("E = mc²"), "{text}");
    assert!(!text.contains("$E=mc^2$"), "{text}");
}

#[test]
fn clicking_a_math_block_toggles_its_path() {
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

    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id.clone(),
            action: None,

            count: 1,
        },
    );
    render(&mut ui, &shell, 100, 30, 2_000);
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
    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    assert!(
        frame
            .images()
            .iter()
            .any(|placement| placement.id.starts_with("media:")),
        "the second click must return to the cached raster"
    );
}
