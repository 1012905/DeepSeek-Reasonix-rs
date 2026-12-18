//! 对话屏整屏拼装、页眉名片与屏宽屏高降级

use tui_render::Color;

use crate::support::*;

#[test]
fn chat_frame_keeps_transcript_input_and_status() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 32, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("harbor@reef"), "{text}");
    assert!(text.contains("Session: s-1"), "{text}");
    assert!(text.contains("Test Terminal"), "{text}");
    let snapshot = frame.snapshot();
    let bottom = snapshot
        .rows
        .iter()
        .position(|row| {
            row.styles
                .iter()
                .any(|style| style.bg == Some(Color::Ansi(8)))
        })
        .expect("palette bottom row");
    let start = snapshot.rows[bottom]
        .styles
        .iter()
        .position(|style| style.bg == Some(Color::Ansi(8)))
        .expect("first color block");
    let top = bottom - 1;
    assert_eq!(
        snapshot
            .style_at(start as u16, top as u16)
            .and_then(|s| s.bg),
        Some(Color::Ansi(0))
    );
    assert_eq!(
        snapshot
            .style_at((start + 14) as u16, top as u16)
            .and_then(|s| s.bg),
        Some(Color::Ansi(7))
    );
    assert_eq!(
        snapshot
            .style_at((start + 14) as u16, bottom as u16)
            .and_then(|s| s.bg),
        Some(Color::Ansi(15))
    );
    assert!(text.contains("你好，布局"), "{text}");
    assert!(text.contains("先定"), "{text}");
    assert!(text.contains("bash"), "{text}");
    assert!(text.contains("Mock 0.1.0"), "{text}");
    assert!(text.contains("❯"), "{text}");
    assert!(text.contains('╭'), "{text}");
    let cursor = frame.cursor().expect("caret");
    assert_eq!(cursor.shape, CursorShape::Bar);
}

#[test]
fn chat_frame_at_120x32_keeps_full_chrome() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    working(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 120, 32, 1_000);
    assert_eq!(frame.canvas().height(), 32);
    let text = frame.snapshot().text();
    assert!(text.contains("▕"), "gutter missing: {text}");
    assert!(text.contains("少女祈愿中"), "working line missing: {text}");
    assert!(
        text.contains("✓") || text.contains("●"),
        "todos missing: {text}"
    );
}

#[test]
fn tiny_frame_20x10_still_renders_the_input() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 20, 10, 1_000);
    assert_eq!(frame.canvas().width(), 20);
    let text = frame.snapshot().text();
    assert!(text.contains("❯"), "{text}");
    assert!(
        !text.contains("▕"),
        "gutter must yield at 20 columns: {text}"
    );
}

#[test]
fn narrow_frame_hides_gutter_and_keeps_input() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 40, 16, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("❯"), "{text}");
    assert!(text.contains("Mock"), "{text}");
    assert!(!text.contains("▕"), "{text}");
}

#[test]
fn capability_missing_tools_hides_tool_card_and_status_fields() {
    let mut shell = shell(
        CapabilitySet::new()
            .with(caps::CHAT_STREAM)
            .with(caps::PROMPT_DELIVERY)
            .with(caps::SESSIONS_CREATE),
    );
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(!text.contains("bash"), "{text}");
    assert!(!text.contains("mock-1"), "{text}");
}

#[test]
fn core_capabilities_hide_model_and_usage() {
    let mut shell = shell(
        CapabilitySet::new()
            .with(caps::CHAT_STREAM)
            .with(caps::SESSIONS_CREATE),
    );
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(!text.contains("mock-1"), "{text}");
    assert!(!text.contains("↑12"), "{text}");
}
