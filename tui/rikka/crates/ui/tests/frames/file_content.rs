//! 文件正文工具卡：折叠态只留标题与结果，展开后铺摘要与带行号的正文

use super::support::*;

fn tool_turn(
    shell: &mut Shell,
    name: &str,
    call_id: &str,
    arguments: String,
    content: (&str, &str, Option<u32>, Option<bool>),
    result: &str,
) -> SessionId {
    let session = seed_chat(shell);
    let mut seq = 40u64;
    let turn = TurnId::new(format!("t-{name}"));
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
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
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                arguments,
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
            block: ContentBlock::FileContent {
                call_id: Some(call_id.to_owned()),
                path: content.0.to_owned(),
                text: content.1.to_owned(),
                start_line: content.2,
                truncated: content.3,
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
                call_id: call_id.to_owned(),
                output: result.to_owned(),
                is_error: false,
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
    session
}

fn write_turn(shell: &mut Shell, source: &str) -> SessionId {
    tool_turn(
        shell,
        "write",
        "c-write",
        format!(
            "{{\"path\":\"snake.py\",\"content\":\"{}\"}}",
            source.replace('\n', "\\n")
        ),
        ("snake.py", source, None, None),
        "Wrote file",
    )
}

fn read_turn(shell: &mut Shell, source: &str) -> SessionId {
    tool_turn(
        shell,
        "read",
        "c-read",
        "{\"path\":\"src/big.rs\",\"offset\":100}".to_owned(),
        ("src/big.rs", source, Some(100), Some(true)),
        "",
    )
}

fn expand_last_tool(ui: &mut Ui, shell: &Shell, width: u16, height: u16, now: u64) {
    let frame = render(ui, shell, width, height, now);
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
}

#[test]
fn a_collapsed_write_card_keeps_the_header_and_the_result() {
    let mut shell = shell(full_caps());
    let source = "import random\n\nfor i in range(3):\n    print(i)\n";
    let _session = write_turn(&mut shell, source);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 40, 1_000).snapshot().text();
    assert!(text.contains("● write({"), "{text}");
    assert!(text.contains("└ Wrote file"), "{text}");
    assert!(
        !text.contains("[文件] snake.py"),
        "文件摘要等展开再铺: {text}"
    );
    assert!(!text.contains("  1  import random"), "{text}");
}

#[test]
fn expanded_write_card_shows_summary_and_numbered_content() {
    let mut shell = shell(full_caps());
    let source = "import random\n\nfor i in range(3):\n    print(i)\n";
    let _session = write_turn(&mut shell, source);
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 100, 43, 1_000);
    let text = render(&mut ui, &shell, 100, 43, 2_000).snapshot().text();
    assert!(text.contains("[文件] snake.py · 4 行"), "{text}");
    assert!(text.contains("  1  import random"), "{text}");
    assert!(text.contains("  4      print(i)"), "{text}");
}

/// 正文按文件后缀分词：行号仍是暗色，关键字与函数名换成语法色
#[test]
fn expanded_body_is_highlighted_by_the_file_suffix() {
    let mut shell = shell(full_caps());
    let source = "import random\n\ndef run(n):\n    return n\n";
    let _session = write_turn(&mut shell, source);
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 100, 44, 1_000);
    let snapshot = render(&mut ui, &shell, 100, 44, 2_000).snapshot();
    let theme = Theme::default();
    // 工具标题的参数摘要里也有正文，按「所在行 + 行内位置」两段定位，别撞上它
    let fg_in = |row_needle: &str, needle: &str| {
        let y = snapshot
            .rows
            .iter()
            .position(|row| row.text.contains(row_needle))
            .unwrap_or_else(|| panic!("{row_needle} missing: {}", snapshot.text()))
            as u16;
        let row = &snapshot.rows[usize::from(y)].text;
        let byte = row.find(needle).expect("needle");
        snapshot
            .style_at(row[..byte].width() as u16, y)
            .and_then(|style| style.fg)
    };
    assert_eq!(
        fg_in("  1  import", "  1 "),
        Some(theme.muted),
        "行号仍是暗色"
    );
    assert_eq!(fg_in("  3  def run", "def"), Some(theme.syntax_keyword));
    assert_eq!(fg_in("  3  def run", "run"), Some(theme.syntax_function));
}

#[test]
fn expanded_read_card_numbers_rows_from_the_real_start_line() {
    let mut shell = shell(full_caps());
    let _session = read_turn(&mut shell, "first\nsecond\nthird");
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 100, 41, 1_000);
    let text = render(&mut ui, &shell, 100, 41, 2_000).snapshot().text();
    assert!(
        text.contains("[文件] src/big.rs · 100-102 行 · 已截断"),
        "{text}"
    );
    assert!(text.contains("100  first"), "{text}");
    assert!(text.contains("102  third"), "{text}");
}
