//! 图片与 graphics 渲染

use super::*;

use tui_media::image::ResolvedImage;

#[test]
fn clicking_an_image_row_previews_it_and_a_missing_hit_leaves_a_notice() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("image:")))
        .cloned()
        .expect("image row must be hittable");
    assert_eq!(hit.id, s1("image:blob-1"));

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
    assert!(text.lines().any(|line| line.contains("╭─ 图片")), "{text}");
    assert!(text.contains("100%") && text.contains("Esc"), "{text}");

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char('+'),
            modifiers: Modifiers::NONE,
        }),
    );
    let text = render(&mut ui, &shell, 100, 30, 2_500).snapshot().text();
    assert!(text.contains("图片") && text.contains("125%"), "{text}");

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Esc,
            modifiers: Modifiers::NONE,
        }),
    );
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: "image:missing".to_owned(),
            action: None,

            count: 1,
        },
    );
    let text = render(&mut ui, &shell, 100, 30, 3_000).snapshot().text();
    assert!(text.contains("图片已不可用"), "{text}");
}

#[test]
fn protocol_none_reports_the_reason_instead_of_loading() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::None);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("图像协议未启用"), "{text}");
    assert!(!text.contains("加载中"), "{text}");
    assert!(
        ui.take_media_requests()
            .iter()
            .all(|request| !matches!(request.kind, MediaKind::Image { .. })),
        "protocol none must not request image work"
    );

    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("image:")))
        .cloned()
        .expect("image row must be hittable");
    assert_eq!(hit.rect.height, 2, "协议关闭只留一行提示加行尾留白");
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
    assert!(text.contains("图像协议未启用"), "{text}");
    assert!(!text.contains("加载中"), "{text}");
}

#[test]
fn a_pending_encode_paints_loading_and_a_failure_paints_the_reason() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    render(&mut ui, &shell, 100, 30, 1_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Thumbnail
                }
            )
        })
        .expect("the visible thumbnail must be requested");
    let surface = Arc::new(ImageSurface {
        width: 16,
        height: 32,
        rgba: vec![255; 16 * 32 * 4],
    });
    ready(
        &mut ui,
        &session,
        request.key,
        Artwork::Raster(Arc::clone(&surface)),
        request.cell_px,
    );

    // 编码中：文案打底，但图像照常登记，终端才会开始编码
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    assert!(
        frame.snapshot().text().contains("加载中"),
        "编码中要显示加载"
    );
    assert!(
        frame
            .images()
            .iter()
            .any(|placement| placement.id.starts_with("media:")),
        "编码中仍要把目标交给终端"
    );

    // 失败：换成原因，且不再登记图像，避免反复投递
    assert!(ui.image_encoded(
        request.key,
        Err(ImageEncodeError::TooLarge {
            bytes: 2_000_000,
            limit: 1_048_576,
        })
    ));
    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    assert!(
        frame.snapshot().text().contains("字节上限"),
        "{:?}",
        frame.snapshot().text()
    );
    assert!(
        !frame
            .images()
            .iter()
            .any(|placement| placement.id.starts_with("media:")),
        "编码失败后不再登记图像"
    );
}

#[test]
fn graphics_protocol_paints_raster_placements_instead_of_halfblocks() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    render(&mut ui, &shell, 100, 30, 1_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Thumbnail
                }
            )
        })
        .expect("the visible thumbnail must be requested");
    assert_eq!(request.cell_px, (8, 16));

    let surface = Arc::new(ImageSurface {
        width: 16,
        height: 32,
        rgba: vec![255; 16 * 32 * 4],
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
        .expect("graphics protocol must register a placement");
    assert!(frame.image_payload(&placement.id).is_some());
    assert_eq!((placement.rect.width, placement.rect.height), (2, 2));
    assert!(!frame.snapshot().text().contains('▀'));
}

#[test]
fn resolved_images_carry_preencoded_payload_and_quality_into_the_frame() {
    use tui_media::image::ResolvedImage;

    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    render(&mut ui, &shell, 100, 30, 1_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Thumbnail
                }
            )
        })
        .expect("the visible thumbnail must be requested");

    let surface = Arc::new(ImageSurface {
        width: 16,
        height: 32,
        rgba: vec![255; 16 * 32 * 4],
    });
    let resolved = ResolvedImage {
        surface: Arc::clone(&surface),
        source: (surface.width, surface.height),
        sixel: Some(Arc::from("\x1bPENCODED")),
        ladder: Some(32),
        quality: ImageQuality::Icon,
    };
    ready(
        &mut ui,
        &session,
        request.key,
        Artwork::Image(Arc::new(resolved)),
        request.cell_px,
    );

    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    let placement = frame
        .images()
        .iter()
        .find(|placement| placement.id.starts_with("media:"))
        .expect("graphics protocol must register a placement");
    let payload = frame
        .image_payload(&placement.id)
        .expect("resolved pixels must be registered");
    assert_eq!(payload.encoded.as_deref(), Some("\x1bPENCODED"));
    assert_eq!(payload.quality, ImageQuality::Icon);
    assert_eq!(payload.class, ImageClass::Photo);
}

#[test]
fn graphics_protocol_previews_through_a_raster_placement() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("image:")))
        .cloned()
        .expect("image row must be hittable");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        },
    );
    render(&mut ui, &shell, 100, 30, 2_000);
    let preview = ui
        .take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Preview { .. }
                }
            )
        })
        .expect("the preview must be requested");
    let surface = Arc::new(ImageSurface {
        width: 32,
        height: 32,
        rgba: vec![255; 32 * 32 * 4],
    });
    ready(
        &mut ui,
        &session,
        preview.key,
        Artwork::Raster(Arc::clone(&surface)),
        preview.cell_px,
    );
    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    // 预览的 placement 跨缩放稳定；载荷仍按 media key，编码结果才能回到这张图
    let payload_id = format!("media:{}", preview.key.0);
    let placement = frame
        .images()
        .iter()
        .find(|placement| placement.id == "preview:s-1")
        .expect("the preview panel must register a placement");
    assert_eq!(placement.payload.as_deref(), Some(payload_id.as_str()));
    assert!(frame.image_payload(&payload_id).is_some());
    assert_eq!((placement.rect.width, placement.rect.height), (4, 2));
    let text = frame.snapshot().text();
    assert!(text.contains("图片") && text.contains("100%"), "{text}");
}

#[test]
fn clicking_outside_the_image_preview_dismisses_it_and_inside_keeps_it() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("image:")))
        .cloned()
        .expect("image row must be hittable");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        },
    );
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "image-panel")
        .map(|hit| hit.rect)
        .expect("the preview panel must shield its padding");

    // 面板留白：算里面，预览不收起
    click_at(&mut ui, &shell, &frame, panel.x + 1, panel.y + 1);
    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    assert!(
        frame.hits().iter().any(|hit| hit.id == "image-panel"),
        "clicking the panel padding must keep the preview"
    );

    // 面板下方一行：正文空白或文字都算外面
    click_at(&mut ui, &shell, &frame, panel.x + 2, panel.bottom() + 1);
    let frame = render(&mut ui, &shell, 100, 30, 4_000);
    assert!(
        !frame.hits().iter().any(|hit| hit.id == "image-panel"),
        "clicking outside must dismiss the preview"
    );
}

fn take_thumbnail(ui: &mut Ui) -> (u16, u16) {
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Thumbnail
                }
            )
        })
        .expect("the visible thumbnail must be requested");
    (request.width, request.height)
}

#[test]
fn the_configured_thumbnail_box_drives_the_request() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    ui.set_image_geometry(ImageGeometry {
        thumbnail: (64, 20),
        ..ImageGeometry::default()
    });

    render(&mut ui, &shell, 100, 30, 1_000);
    assert_eq!(take_thumbnail(&mut ui), (64, 20));
}

#[test]
fn a_tool_image_stays_inside_the_card_until_expanded() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_tool_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);

    let text = frame.snapshot().text();
    assert!(
        text.contains("1 图"),
        "collapsed card counts its images: {text}"
    );
    assert!(
        !frame
            .images()
            .iter()
            .any(|placement| placement.id.starts_with("media:")),
        "collapsed card must not place the thumbnail"
    );
    assert!(
        ui.take_media_requests()
            .iter()
            .all(|request| !matches!(request.kind, MediaKind::Image { .. })),
        "collapsed card must not request the image"
    );

    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id == s1("tool:call:call-1"))
        .cloned()
        .expect("tool card must be hittable");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        },
    );
    render(&mut ui, &shell, 100, 30, 2_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::Image { .. }))
        .expect("expanded card must request the image");
    let surface = Arc::new(ImageSurface {
        width: 16,
        height: 32,
        rgba: vec![255; 16 * 32 * 4],
    });
    ready(
        &mut ui,
        &session,
        request.key,
        Artwork::Raster(surface),
        request.cell_px,
    );

    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    let placement = frame
        .images()
        .iter()
        .find(|placement| placement.id.starts_with("media:"))
        .expect("expanded card must place the thumbnail");
    assert!(frame.image_payload(&placement.id).is_some());
    assert!(
        frame
            .hits()
            .iter()
            .any(|region| region.id == s1("image:blob-tool")),
        "the thumbnail keeps its own hit so it still opens the preview"
    );

    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: s1("image:blob-tool"),
            action: None,

            count: 1,
        },
    );
    let text = render(&mut ui, &shell, 100, 30, 4_000).snapshot().text();
    assert!(text.contains("图片") && text.contains("100%"), "{text}");
}

#[test]
fn a_preview_keeps_its_placement_identity_across_zoom() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);

    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("image:")))
        .cloned()
        .expect("image row must be hittable");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        },
    );
    render(&mut ui, &shell, 100, 30, 2_000);
    let first = ui
        .take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Preview { .. }
                }
            )
        })
        .expect("the preview must be requested");
    let surface = Arc::new(ImageSurface {
        width: 32,
        height: 32,
        rgba: vec![255; 32 * 32 * 4],
    });
    ready(
        &mut ui,
        &session,
        first.key,
        Artwork::Raster(surface),
        first.cell_px,
    );
    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    let first_payload = format!("media:{}", first.key.0);
    let before = frame
        .images()
        .iter()
        .find(|placement| placement.id == "preview:s-1")
        .expect("the preview placement is stable");
    assert_eq!(before.payload.as_deref(), Some(first_payload.as_str()));

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char('+'),
            modifiers: Modifiers::NONE,
        }),
    );
    render(&mut ui, &shell, 100, 30, 4_000);
    let second = ui
        .take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Preview { .. }
                }
            )
        })
        .expect("zooming re-requests the preview");
    assert_ne!(second.key, first.key);
    let surface = Arc::new(ImageSurface {
        width: 16,
        height: 16,
        rgba: vec![128; 16 * 16 * 4],
    });
    ready(
        &mut ui,
        &session,
        second.key,
        Artwork::Raster(surface),
        second.cell_px,
    );
    let frame = render(&mut ui, &shell, 100, 30, 5_000);
    let second_payload = format!("media:{}", second.key.0);
    let after = frame
        .images()
        .iter()
        .find(|placement| placement.id == "preview:s-1")
        .expect("the placement id must survive the zoom");
    assert_eq!(after.payload.as_deref(), Some(second_payload.as_str()));
    assert!(frame.image_payload(&second_payload).is_some());
}

#[test]
fn the_wheel_zooms_the_preview_through_the_router() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);

    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("image:")))
        .cloned()
        .expect("image row must be hittable");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        },
    );
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    assert!(
        frame.snapshot().text().contains("100%"),
        "preview opens at 100%"
    );

    // 指针落在面板中央：滚轮向上放大一步
    let effects = InputRouter::new(tui_shell::default_keymap()).handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::ScrollUp,
            x: 50,
            y: 12,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &chat_context(),
        Instant::now(),
    );
    assert!(
        matches!(effects.as_slice(), [Effect::Scroll { lines, .. }] if *lines < 0),
        "the wheel must arrive as a negative Scroll: {effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    let text = render(&mut ui, &shell, 100, 30, 3_000).snapshot().text();
    assert!(text.contains("115%"), "wheel up must zoom in: {text}");

    let frame = render(&mut ui, &shell, 100, 30, 4_000);
    let effects = InputRouter::new(tui_shell::default_keymap()).handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::ScrollDown,
            x: 50,
            y: 12,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &chat_context(),
        Instant::now(),
    );
    ui.dispatch(&shell.state, &effects);
    let text = render(&mut ui, &shell, 100, 30, 5_000).snapshot().text();
    assert!(text.contains("100%"), "wheel down must zoom out: {text}");
}

/// 打开预览并交一张正好铺满正文的成品；返回面板矩形
fn preview_filled(ui: &mut Ui, shell: &Shell, session: &SessionId) -> tui_render::Rect {
    let frame = render(ui, shell, 100, 30, 1_000);
    let row = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("image:")))
        .cloned()
        .expect("image row must be hittable");
    press(
        ui,
        shell,
        Effect::Hit {
            id: row.id,
            action: None,
            count: 1,
        },
    );
    render(ui, shell, 100, 30, 2_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Preview { .. }
                }
            )
        })
        .expect("the preview must be requested");
    let width = u32::from(request.width) * u32::from(request.cell_px.0);
    let height = u32::from(request.height) * u32::from(request.cell_px.1);
    let surface = Arc::new(ImageSurface {
        width,
        height,
        rgba: vec![255; width as usize * height as usize * 4],
    });
    let resolved = ResolvedImage {
        surface: Arc::clone(&surface),
        source: (width, height),
        sixel: None,
        ladder: None,
        quality: ImageQuality::Photo,
    };
    ready(
        ui,
        session,
        request.key,
        Artwork::Image(Arc::new(resolved)),
        request.cell_px,
    );
    let frame = render(ui, shell, 100, 30, 3_000);
    frame
        .hits()
        .iter()
        .find(|hit| hit.id == "image-panel")
        .map(|hit| hit.rect)
        .expect("the preview panel must shield its padding")
}

#[test]
fn the_preview_image_stays_inside_the_panel_padding() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let panel = preview_filled(&mut ui, &shell, &session);
    let frame = render(&mut ui, &shell, 100, 30, 4_000);
    let placement = frame
        .images()
        .iter()
        .find(|placement| placement.id.starts_with("preview:"))
        .expect("the preview panel must register a placement");
    assert!(
        placement.rect.right() <= i32::from(panel.right()) - 2,
        "右缘不能压到边框与内边距: {:?} / {:?}",
        placement.rect,
        panel
    );
    assert!(
        placement.rect.bottom() <= i32::from(panel.bottom()) - 2,
        "底边要给提示行让位: {:?} / {:?}",
        placement.rect,
        panel
    );
}

#[test]
fn the_wheel_anchors_the_zoom_at_the_pointer() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let panel = preview_filled(&mut ui, &shell, &session);
    let frame = render(&mut ui, &shell, 100, 30, 4_000);

    // 指针压在正文右半边：放大之后视图要往右挪
    wheel_at(
        &mut ui,
        &shell,
        &frame,
        panel.right() - 6,
        panel.y + 6,
        tui_input::MouseEventKind::ScrollUp,
    );
    let frame = render(&mut ui, &shell, 100, 30, 5_000);
    assert!(
        frame.snapshot().text().contains("115%"),
        "滚轮一格走 15%: {}",
        frame.snapshot().text()
    );
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Preview { .. }
                }
            )
        })
        .expect("zooming re-requests the preview");
    let MediaKind::Image { purpose } = request.kind else {
        panic!("preview requests must carry an image purpose");
    };
    let ImagePurpose::Preview {
        zoom_percent,
        pan_x_percent,
        ..
    } = purpose
    else {
        panic!("preview requests must carry a preview purpose");
    };
    assert_eq!(zoom_percent, 115);
    assert!(
        pan_x_percent > 0,
        "锚在右半边，视图要往右移: {pan_x_percent}"
    );
}

#[test]
fn dragging_the_preview_pans_and_reverses_immediately() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let panel = preview_filled(&mut ui, &shell, &session);
    let frame = render(&mut ui, &shell, 100, 30, 4_000);
    let at = (panel.x + panel.width / 2, panel.y + panel.height / 2);

    // 适屏没有可平移的余量：拖动不动，也不重算预览；提示改说「放大后」
    let text = frame.snapshot().text();
    assert!(text.contains("放大后可平移"), "{text}");
    drag_through(
        &mut ui,
        &shell,
        &frame,
        &[at, (at.0 + 8, at.1), (at.0 + 16, at.1)],
    );
    assert!(
        ui.take_media_requests().iter().all(|request| !matches!(
            request.kind,
            MediaKind::Image {
                purpose: ImagePurpose::Preview { .. }
            }
        )),
        "适屏拖动不该重算预览"
    );

    // 放大到 156%：左右各有近一半的余量
    for _ in 0..2 {
        press(
            &mut ui,
            &shell,
            Effect::Key(KeyEvent {
                code: KeyCode::Char('+'),
                modifiers: Modifiers::NONE,
            }),
        );
    }
    let frame = render(&mut ui, &shell, 100, 30, 5_000);
    let text = frame.snapshot().text();
    assert!(text.contains("156%"), "{text}");
    assert!(text.contains("方向键/拖动 平移"), "{text}");

    // 按住图往右拖 12 格：画面跟着指针，看的是更左边，pan_x 往负走
    drag_through(
        &mut ui,
        &shell,
        &frame,
        &[at, (at.0 + 6, at.1), (at.0 + 12, at.1)],
    );
    let frame = render(&mut ui, &shell, 100, 30, 6_000);
    let right = last_preview_pan(&mut ui);
    assert!(right < -20, "右拖要往左看: {right}");

    // 紧接着往左拖 6 格：立刻反向离开，贴边不留死区
    drag_through(&mut ui, &shell, &frame, &[at, (at.0 - 6, at.1)]);
    render(&mut ui, &shell, 100, 30, 7_000);
    let back = last_preview_pan(&mut ui);
    assert!(back > right && back < 0, "反向要立刻动: {right} -> {back}");
}

/// 最近一次预览请求的横向平移
fn last_preview_pan(ui: &mut Ui) -> i16 {
    ui.take_media_requests()
        .into_iter()
        .filter_map(|request| match request.kind {
            MediaKind::Image {
                purpose: ImagePurpose::Preview { pan_x_percent, .. },
            } => Some(pan_x_percent),
            _ => None,
        })
        .next_back()
        .expect("拖动必须重算预览")
}

#[test]
fn the_wheel_outside_the_panel_leaves_the_preview_alone() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let panel = preview_filled(&mut ui, &shell, &session);
    let frame = render(&mut ui, &shell, 100, 30, 4_000);

    // 面板下方一行：正文的滚轮，预览不缩放
    wheel_at(
        &mut ui,
        &shell,
        &frame,
        panel.x + 2,
        panel.bottom() + 1,
        tui_input::MouseEventKind::ScrollUp,
    );
    let text = render(&mut ui, &shell, 100, 30, 5_000).snapshot().text();
    assert!(text.contains("100%"), "面板外的滚轮不该缩放: {text}");
}

#[test]
fn the_preview_header_closes_and_the_hint_row_resets() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let row = frame
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("image:")))
        .cloned()
        .expect("image row must be hittable");
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: row.id,
            action: None,
            count: 1,
        },
    );

    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    let text = frame.snapshot().text();
    assert!(text.contains("Esc") && text.contains("0 复位"), "{text}");
    let close = frame
        .hits()
        .iter()
        .find(|region| region.id == "overlay:image:close")
        .cloned()
        .expect("上边框的 esc 必须可点");
    let panel = frame
        .hits()
        .iter()
        .find(|region| region.id == "image-panel")
        .expect("预览遮罩缺失");
    assert_eq!(close.rect.y, panel.rect.y, "esc 应在上边框");
    assert_eq!(
        close.rect.right(),
        panel.rect.right() - 2,
        "esc 应贴面板右上角"
    );
    let reset = frame
        .hits()
        .iter()
        .find(|region| region.id == "overlay:image:reset")
        .cloned()
        .expect("复位提示必须可点");
    assert_eq!(close.cursor, tui_render::CursorIcon::Pointer);

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char('+'),
            modifiers: Modifiers::NONE,
        }),
    );
    let text = render(&mut ui, &shell, 100, 30, 2_500).snapshot().text();
    assert!(text.contains("125%"), "{text}");

    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: reset.id,
            action: reset.action,
            count: 1,
        },
    );
    let text = render(&mut ui, &shell, 100, 30, 3_000).snapshot().text();
    assert!(text.contains("100%"), "复位按钮要回到 100%:\n{text}");

    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: close.id,
            action: close.action,
            count: 1,
        },
    );
    let text = render(&mut ui, &shell, 100, 30, 3_500).snapshot().text();
    assert!(!text.contains("0 复位"), "关闭按钮要收起预览:\n{text}");
}

fn thumbnail_request(ui: &mut Ui) -> tui_media::MediaRequest {
    ui.take_media_requests()
        .into_iter()
        .find(|request| {
            matches!(
                request.kind,
                MediaKind::Image {
                    purpose: ImagePurpose::Thumbnail
                }
            )
        })
        .expect("the visible thumbnail must be requested")
}

#[test]
fn a_loading_image_draws_a_placeholder_box_the_size_of_the_request() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 40, 1_000);
    let request = thumbnail_request(&mut ui);

    let text = frame.snapshot().text();
    assert!(text.contains("logo.png · 加载中"), "{text}");
    let lines: Vec<&str> = text.lines().collect();
    let top = lines
        .iter()
        .position(|line| line.contains('╭'))
        .expect("加载中要有占位框");
    let bottom = lines
        .iter()
        .position(|line| line.contains('╰'))
        .expect("占位框要有下边框");
    assert_eq!(
        lines[top].matches('─').count(),
        usize::from(request.width.saturating_sub(2)),
        "框宽要跟缩略图盒一致:\n{text}"
    );
    assert_eq!(
        bottom - top,
        usize::from(request.height.saturating_sub(1)),
        "框高要跟缩略图盒一致:\n{text}"
    );
}

#[test]
fn a_failed_image_falls_back_to_one_line() {
    let mut shell = shell(full_caps().with(caps::CHAT_IMAGES));
    let session = seed_chat(&mut shell);
    append_image_turn(&mut shell, &session);
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    render(&mut ui, &shell, 100, 50, 1_000);
    let request = thumbnail_request(&mut ui);
    ui.media_failed(
        &session,
        request.key,
        tui_media::MediaError::new(
            tui_media::MediaErrorKind::Blob,
            tui_media::error_code::IMAGE_READ,
        ),
    );

    let frame = render(&mut ui, &shell, 100, 50, 2_000);
    let text = frame.snapshot().text();
    let lines: Vec<&str> = text.lines().collect();
    let error_line = lines
        .iter()
        .position(|line| line.contains("图片读取失败"))
        .unwrap_or_else(|| panic!("失败要有原因:\n{text}"));
    assert!(
        !lines[error_line..]
            .iter()
            .take(usize::from(request.height))
            .any(|line| line.contains('╭') || line.contains('╰')),
        "失败不画占位框:\n{text}"
    );
    let hit = frame
        .hits()
        .iter()
        .find(|region| region.id == s1("image:blob-1"))
        .cloned()
        .expect("image row must stay hittable");
    assert_eq!(hit.rect.height, 2, "失败塌成一行文案加行尾留白");
}
