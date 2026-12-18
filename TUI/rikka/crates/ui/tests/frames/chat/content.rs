//! 正文 Markdown 与代码高亮

use crate::support::*;

#[test]
fn a_code_block_band_ends_with_its_last_line() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 30;
    let turn = TurnId::new("t-code");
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
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: "已配置：\n\n```text\nfetch  https://example.com/a.git\npush   https://example.com/b.git\n```\n\n完成".to_owned(),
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
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let code = Some(Theme::default().code_background);
    let last = (0..snapshot.height)
        .find(|y| {
            snapshot
                .row(*y)
                .is_some_and(|row| row.contains("push   https://example.com/b.git"))
        })
        .expect("last code line");
    assert_eq!(
        snapshot.style_at(4, last - 1).and_then(|style| style.bg),
        code,
        "the first code line shares the band"
    );
    assert_eq!(snapshot.style_at(4, last).and_then(|style| style.bg), code);
    assert_ne!(
        snapshot.style_at(4, last + 1).and_then(|style| style.bg),
        code,
        "no empty band row after the last code line"
    );
}

/// 围栏标签认得出语言时，关键字与字符串按语法色上屏
#[test]
fn a_fenced_code_block_takes_the_syntax_colors_of_its_tag() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 60;
    let turn = TurnId::new("t-syntax");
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
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: "```rust\nfn main() {\n    let url = \"x\";\n}\n```".to_owned(),
            },
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session,
            turn,
            usage: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let theme = Theme::default();
    let fg_at = |needle: &str| {
        let y = snapshot
            .rows
            .iter()
            .position(|row| row.text.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing: {}", snapshot.text()))
            as u16;
        let row = &snapshot.rows[usize::from(y)].text;
        let byte = row.find(needle).expect("needle");
        snapshot
            .style_at(row[..byte].width() as u16, y)
            .and_then(|style| style.fg)
    };
    assert_eq!(fg_at("fn main"), Some(theme.syntax_keyword));
    assert_eq!(fg_at("let"), Some(theme.syntax_keyword));
    assert_eq!(fg_at("\"x\""), Some(theme.syntax_string));

    // 关掉开关后同一个块回落正文色：语言线索被丢弃，与未接入高亮时逐字节一致
    ui.set_syntax(false);
    let plain = render(&mut ui, &shell, 100, 30, 2_000).snapshot();
    let row = plain
        .rows
        .iter()
        .position(|row| row.text.contains("fn main"))
        .expect("code block row") as u16;
    let line = &plain.rows[usize::from(row)].text;
    let byte = line.find("fn").expect("needle");
    assert_eq!(
        plain
            .style_at(line[..byte].width() as u16, row)
            .and_then(|style| style.fg),
        Some(theme.text),
        "关掉语法高亮后整块回落正文色"
    );
}

/// 工具结果按关键字段里的路径着色：折叠态只看首行，展开才分词
#[test]
fn an_expanded_tool_result_takes_the_language_of_its_key_field() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 70;
    let turn = TurnId::new("t-tool-syntax");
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
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::ToolCall {
                call_id: "c-syntax".to_owned(),
                name: "read".to_owned(),
                arguments: "{\"path\":\"src/main.rs\"}".to_owned(),
                key_field: Some("path".to_owned()),
            },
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
            block: ContentBlock::ToolResult {
                call_id: "c-syntax".to_owned(),
                output: "fn main() {\n    let x = 1;\n}".to_owned(),
                is_error: false,
            },
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session,
            turn,
            usage: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let hit = frame
        .hits()
        .iter()
        .filter(|region| region.id.starts_with(&s1("tool:")))
        .last()
        .cloned()
        .expect("tool card must be hittable");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,
            count: 1,
        }],
    );

    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    let snapshot = frame.snapshot();
    let theme = Theme::default();
    let row = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("fn main()"))
        .expect("expanded result row") as u16;
    let line = &snapshot.rows[usize::from(row)].text;
    let byte = line.find("fn").expect("needle");
    assert_eq!(
        snapshot
            .style_at(line[..byte].width() as u16, row)
            .and_then(|style| style.fg),
        Some(theme.syntax_keyword),
        "关键字段的路径决定语言：{line}"
    );
}

/// Markdown 三色落到帧上：行内代码浅绿、无序列表符号天蓝、标题与强调浅棕
#[test]
fn markdown_takes_the_theme_markup_colors() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 40;
    let turn = TurnId::new("t-markdown");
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
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: "## 标题\n\n- 列表项 `cargo doc`\n\n**加粗**".to_owned(),
            },
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session,
            turn,
            usage: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let theme = Theme::default();
    let color_at = |needle: &str| {
        let y = snapshot
            .rows
            .iter()
            .position(|row| row.text.contains(needle))
            .unwrap_or_else(|| panic!("{needle} missing: {}", snapshot.text()))
            as u16;
        let row = &snapshot.rows[usize::from(y)].text;
        let byte = row.find(needle).expect("needle");
        let x = row[..byte].width() as u16;
        snapshot.style_at(x, y).and_then(|style| style.fg)
    };
    assert_eq!(color_at("## 标题"), Some(theme.markup));
    assert_eq!(color_at("• "), Some(theme.bullet));
    assert_eq!(color_at("cargo doc"), Some(theme.code));
    assert_eq!(color_at("加粗"), Some(theme.markup));
}

/// 列表项折行后，续行从正文列起：符号或编号只占首行
#[test]
fn a_wrapped_list_item_lines_up_under_its_text() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 80;
    let turn = TurnId::new("t-list-hang");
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
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: "1. 这是一条中文，但是内容过长所以会软换行，续行必须和正文对齐。\n\n\
                       - 无序列表也一样，文本长了以后续行不能贴在最左边，要和正文对齐。"
                    .to_owned(),
            },
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session,
            turn,
            usage: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 40, 60, 1_000);
    let snapshot = frame.snapshot();
    let rows = &snapshot.rows;
    let aligned = |marker: &str, opening: &str| {
        let y = rows
            .iter()
            .position(|row| row.text.contains(opening))
            .unwrap_or_else(|| panic!("{opening} missing: {}", snapshot.text()));
        let row = &rows[y].text;
        let content = row.find(marker).expect("marker") + marker.width();
        let wrapped = &rows[y + 1].text;
        let indent = wrapped.chars().take_while(|ch| *ch == ' ').count();
        assert_eq!(indent, content, "续行应让出符号列: {row:?} / {wrapped:?}");
        assert!(!wrapped.trim().is_empty(), "续行不能是空行");
    };
    aligned("1. ", "1. 这是一条中文");
    aligned("• ", "• 无序列表也一样");
}
