//! Mermaid 块

use super::*;

#[test]
fn mermaid_fences_request_the_text_path_and_paint_the_result() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_mermaid_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("图表 · 渲染中"), "{text}");

    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::Mermaid { .. }))
        .expect("visible mermaid fence must be requested");
    assert!(
        matches!(request.kind, MediaKind::Mermaid { raster: false }),
        "{:?}",
        request.kind
    );
    let artwork =
        tui_media::mermaid::text::artwork("flowchart LR\n  A[Start] --> B[End]", request.width)
            .unwrap();
    ready(&mut ui, &session, request.key, artwork, request.cell_px);
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(text.contains("Start"), "{text}");
    assert!(text.contains("End"), "{text}");
    assert!(!text.contains("渲染中"), "{text}");
}

#[test]
fn mermaid_raster_uses_the_shared_vector_box() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_mermaid_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    ui.set_media_mode(tui_ui::MediaMode::Graphics);
    render(&mut ui, &shell, 120, 40, 1_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::Mermaid { raster: true }))
        .expect("graphics mode must request the raster path");
    assert_eq!(request.width, 108, "content 112 minus the 4-column inset");
    assert_eq!(request.height, tui_media::MERMAID_RASTER_MAX_ROWS);
}

#[test]
fn mermaid_raster_keeps_its_natural_size_in_the_transcript() {
    let source = "flowchart LR\n  A[Start] --> B[End]";
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_mermaid_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    ui.set_media_mode(tui_ui::MediaMode::Graphics);
    render(&mut ui, &shell, 120, 40, 1_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::Mermaid { raster: true }))
        .expect("graphics mode must request the raster path");
    let box_w = u32::from(request.width) * u32::from(request.cell_px.0);
    let box_h = u32::from(request.height) * u32::from(request.cell_px.1);
    let surface =
        tui_media::mermaid::raster::render(source, box_w, box_h, request.cell_px.1, request.theme)
            .unwrap();
    assert!(
        surface.width < box_w,
        "natural {}px must not fill {box_w}px",
        surface.width
    );
    ready(
        &mut ui,
        &session,
        request.key,
        Artwork::Raster(Arc::new(surface)),
        request.cell_px,
    );
    let frame = render(&mut ui, &shell, 120, 40, 2_000);
    let id = format!("media:{}", request.key.0);
    let placement = frame
        .images()
        .iter()
        .find(|placement| placement.id == id)
        .expect("the natural raster must be placed");
    assert!(placement.rect.width < request.width);
    assert!(placement.rect.height < request.height);
}

#[test]
fn failed_mermaid_falls_back_to_the_fence_source() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    append_mermaid_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::Mermaid { .. }))
        .expect("visible mermaid fence must be requested");
    ui.media_failed(
        &session,
        request.key,
        tui_media::MediaError::new(
            tui_media::MediaErrorKind::Parse,
            tui_media::error_code::DIAGRAM_PARSE,
        )
        .with_detail("语法错误"),
    );
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(text.contains("flowchart LR"), "{text}");
    assert!(text.contains("图表解析失败"), "{text}");
    assert!(text.contains("语法错误"), "{text}");
}
