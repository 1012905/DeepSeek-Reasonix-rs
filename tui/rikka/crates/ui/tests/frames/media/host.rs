//! 宿主 SVG：卡片正文交给媒体层，失败时只留类型名与原因

use super::*;

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="#3b82f6"/></svg>"##;

/// 宿主目录由 app 下发；测试里等价于启动时的 `set_host_tools`
fn host_ui(shell: &Shell) -> Ui {
    let mut ui = chat_ui(shell);
    ui.set_host_tools([(
        "svg_viewer",
        HostTool {
            kind: "svg",
            key_field: None,
        },
    )]);
    ui
}

/// 回合收尾后 app 会执行工具并回填结局；这里直接给一个成功
fn settle(shell: &mut Shell, session: &SessionId, tool: &str) {
    assert!(
        shell.settle_host_calls(
            session,
            &[HostCallResult {
                id: "t-1:0".to_owned(),
                result: tui_rcip::CallResult {
                    tool: tool.to_owned(),
                    status: tui_rcip::Status::Ok,
                    text: String::new(),
                },
            }],
            None,
        ),
        "the call must be waiting for its outcome"
    );
}

#[test]
fn an_svg_host_call_requests_a_raster_and_paints_it() {
    let mut shell = shell(full_caps());
    let session = seed_host_call_with_tool(&mut shell, "svg_viewer", SVG, true);
    settle(&mut shell, &session, "svg_viewer");
    let mut ui = host_ui(&shell);
    let text = render(&mut ui, &shell, 100, 40, 1_000).snapshot().text();
    assert!(text.contains("● svg_viewer"), "{text}");
    assert!(text.contains("SVG · 渲染中"), "{text}");
    assert!(!text.contains("<svg"), "折叠态不该把源码摊在正文里: {text}");

    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::Svg))
        .expect("svg body must be requested");
    assert_eq!(request.width, 88, "content 92 minus the 4-column inset");
    assert_eq!(request.height, tui_media::SVG_MAX_ROWS);
    let surface = Arc::new(ImageSurface {
        width: 80,
        height: 40,
        rgba: vec![255; 80 * 40 * 4],
    });
    ready(
        &mut ui,
        &session,
        request.key,
        Artwork::Raster(surface),
        request.cell_px,
    );
    let text = render(&mut ui, &shell, 100, 40, 2_000).snapshot().text();
    assert!(!text.contains("渲染中"), "{text}");
    assert!(text.contains('▀'), "非图形终端要画出半块: {text}");
}

#[test]
fn a_failed_svg_keeps_the_type_name_and_the_reason() {
    let mut shell = shell(full_caps());
    let session = seed_host_call_with_tool(&mut shell, "svg_viewer", SVG, true);
    settle(&mut shell, &session, "svg_viewer");
    let mut ui = host_ui(&shell);
    render(&mut ui, &shell, 100, 40, 1_000);
    let request = ui
        .take_media_requests()
        .into_iter()
        .find(|request| matches!(request.kind, MediaKind::Svg))
        .expect("svg body must be requested");
    ui.media_failed(
        &session,
        request.key,
        tui_media::MediaError::new(
            tui_media::MediaErrorKind::Unsupported,
            tui_media::error_code::SVG_REJECTED,
        )
        .with_detail("image"),
    );
    let text = render(&mut ui, &shell, 100, 40, 2_000).snapshot().text();
    assert!(text.contains("SVG · "), "{text}");
    assert!(text.contains("不允许的写法"), "{text}");
    assert!(text.contains("image"), "{text}");
}

#[test]
fn expanding_an_svg_host_call_reveals_the_source() {
    let mut shell = shell(full_caps());
    seed_host_call_with_tool(&mut shell, "svg_viewer", SVG, true);
    let mut ui = host_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 40, 1_000);
    let hit = frame
        .hits()
        .iter()
        .filter(|hit| hit.id == s1("host:t-1:0"))
        .last()
        .cloned()
        .expect("host card row");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,
            count: 1,
        }],
    );
    let text = render(&mut ui, &shell, 100, 60, 2_000).snapshot().text();
    assert!(text.contains("<svg"), "展开后要能看到源码: {text}");
}

/// 目录里没有这个工具时按文本走：协议之外的能力不会凭空渲染
#[test]
fn an_unknown_kind_falls_back_to_the_text_body() {
    let mut shell = shell(full_caps());
    seed_host_call_with_tool(&mut shell, "svg_viewer", SVG, true);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 40, 1_000).snapshot().text();
    assert!(text.contains("<svg"), "{text}");
    assert!(
        ui.take_media_requests().is_empty(),
        "没有 kind 就不该请求媒体"
    );
}

/// 终端没有图像协议：只报一句，不画半块，也不去排队
#[test]
fn a_terminal_without_a_protocol_says_so_instead_of_rendering() {
    let mut shell = shell(full_caps());
    seed_host_call_with_tool(&mut shell, "svg_viewer", SVG, true);
    let mut ui = host_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::None);
    let text = render(&mut ui, &shell, 100, 40, 1_000).snapshot().text();
    assert!(text.contains("SVG · 图像协议未启用"), "{text}");
    assert!(!text.contains('▀'), "{text}");
    assert!(
        ui.take_media_requests().is_empty(),
        "没有协议就不该请求栅格"
    );
}
