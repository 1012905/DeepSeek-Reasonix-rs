//! diff 折叠摘要与展开统一/并排视图的黄金帧

use super::support::*;

fn diff_block(
    path: &str,
    patch: &str,
    status: DiffStatus,
    additions: Option<u32>,
    deletions: Option<u32>,
) -> ContentBlock {
    ContentBlock::Diff {
        call_id: Some("c-diff".to_owned()),
        path: path.to_owned(),
        patch: patch.to_owned(),
        status,
        additions,
        deletions,
    }
}

/// 给会话补一个工具回合：工具调用、结果、若干 diff 块
fn diff_turn(shell: &mut Shell, blocks: Vec<ContentBlock>) -> SessionId {
    let session = seed_chat(shell);
    let mut seq = 40u64;
    let turn = TurnId::new("t-diff");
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
                call_id: "c-diff".to_owned(),
                name: "edit".to_owned(),
                arguments: "{\"path\":\"src/main.rs\"}".to_owned(),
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
                call_id: "c-diff".to_owned(),
                output: "ok".to_owned(),
                is_error: false,
            },
        },
    );
    for block in blocks {
        let next = Seq(seq + 1);
        apply(
            shell,
            &mut seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: next,
                block,
            },
        );
    }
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

/// 补一个没有工具调用、只有独立 diff 条目的回合
fn standalone_turn(shell: &mut Shell, path: &str, patch: &str) -> SessionId {
    let session = seed_chat(shell);
    let mut seq = 40u64;
    let turn = TurnId::new("t-diff");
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
            block: ContentBlock::Diff {
                call_id: None,
                path: path.to_owned(),
                patch: patch.to_owned(),
                status: DiffStatus::Modified,
                additions: Some(1),
                deletions: Some(1),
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
fn a_collapsed_tool_card_keeps_its_diff_folded() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/main.rs",
            "@@ -1,2 +1,2 @@\n-old();\n+new();",
            DiffStatus::Modified,
            Some(1),
            Some(1),
        )],
    );
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 40, 1_000).snapshot().text();
    assert!(text.contains("● edit({"), "{text}");
    assert!(
        !text.contains("± src/main.rs"),
        "diff summary waits for expansion: {text}"
    );
    assert!(!text.contains("+new();"), "the body stays folded: {text}");
}

#[test]
fn expanded_diff_shows_hunks_numbers_and_colors() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/main.rs",
            "@@ -1,3 +1,3 @@ fn main\n context\n-old();\n+new();\n context 2\n@@ -10,2 +10,2 @@\n context 10\n-old2();\n+new2();",
            DiffStatus::Modified,
            Some(1),
            Some(1),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 100, 44, 1_000);
    let frame = render(&mut ui, &shell, 100, 44, 2_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("@@ -1,3 +1,3 @@ fn main"), "{text}");
    assert!(text.contains('⋯'), "hunks are separated: {text}");
    assert!(text.contains("-old();"), "{text}");
    assert!(text.contains("+new();"), "{text}");
    assert!(text.contains("2 +new();"), "new line number: {text}");

    let plus_row = (0..snapshot.height)
        .find(|y| snapshot.row(*y).is_some_and(|row| row.contains("+new();")))
        .expect("added line");
    let plus_line = snapshot.row(plus_row).expect("row");
    let plus = plus_line.find("+new").expect("marker");
    let plus_x = UnicodeWidthStr::width(&plus_line[..plus]) as u16;
    assert_eq!(
        snapshot
            .style_at(plus_x, plus_row)
            .and_then(|style| style.fg),
        Theme::default().accent().fg,
        "added lines keep the accent color on the marker"
    );
    assert_eq!(
        snapshot
            .style_at(plus_x + 1, plus_row)
            .and_then(|style| style.fg),
        Some(Theme::default().syntax_function),
        "the body behind the marker is highlighted: `new` is a function name"
    );
    let minus_row = (0..snapshot.height)
        .find(|y| snapshot.row(*y).is_some_and(|row| row.contains("-old();")))
        .expect("removed line");
    let minus_line = snapshot.row(minus_row).expect("row");
    let minus = minus_line.find("-old").expect("marker");
    let minus_x = UnicodeWidthStr::width(&minus_line[..minus]) as u16;
    assert_eq!(
        snapshot
            .style_at(minus_x, minus_row)
            .and_then(|style| style.fg),
        Theme::default().error().fg,
        "removed lines keep the error color on the marker"
    );
    assert_eq!(
        snapshot
            .style_at(minus_x + 1, minus_row)
            .and_then(|style| style.fg),
        Some(Theme::default().syntax_function),
        "the body behind the marker is highlighted: `old` is a function name"
    );
}

#[test]
fn multiple_files_open_together_with_one_header_each() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![
            diff_block(
                "src/a.rs",
                "@@ -1 +1 @@\n-a\n+b",
                DiffStatus::Modified,
                Some(1),
                Some(1),
            ),
            diff_block(
                "src/b.rs",
                "@@ -1 +1 @@\n-c\n+d",
                DiffStatus::Modified,
                Some(1),
                Some(1),
            ),
        ],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 100, 50, 1_500);
    let text = render(&mut ui, &shell, 100, 50, 2_000).snapshot().text();
    assert!(text.contains("± src/a.rs · 修改 (+1 -1)"), "{text}");
    assert!(text.contains("± src/b.rs · 修改 (+1 -1)"), "{text}");
    assert!(text.contains("+b"), "{text}");
    assert!(text.contains("+d"), "{text}");
}

#[test]
fn an_added_file_says_so_and_has_new_numbers() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/new.rs",
            "@@ -0,0 +1,2 @@\n+alpha\n+beta",
            DiffStatus::Added,
            Some(2),
            Some(0),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 100, 41, 1_000);
    let text = render(&mut ui, &shell, 100, 41, 2_000).snapshot().text();
    assert!(text.contains("± src/new.rs · 新增 (+2 -0)"), "{text}");
    assert!(text.contains("+alpha"), "{text}");
    assert!(text.contains("+beta"), "{text}");
    assert!(text.contains("1 +alpha"), "new numbers start at 1: {text}");
}

#[test]
fn a_deleted_file_says_so_and_has_old_numbers() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/old.rs",
            "@@ -1,2 +0,0 @@\n-alpha\n-beta",
            DiffStatus::Deleted,
            Some(0),
            Some(2),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 100, 41, 1_000);
    let text = render(&mut ui, &shell, 100, 41, 2_000).snapshot().text();
    assert!(text.contains("± src/old.rs · 删除 (+0 -2)"), "{text}");
    assert!(text.contains("-alpha"), "{text}");
    assert!(text.contains("-beta"), "{text}");
    assert!(text.contains("1 -alpha"), "old numbers start at 1: {text}");
}

#[test]
fn a_long_diff_stops_at_the_line_cap_and_says_how_many_remain() {
    let mut patch = String::from("@@ -0,0 +1,401 @@\n");
    for index in 0..401 {
        patch.push_str(&format!("+line {index}\n"));
    }
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/long.rs",
            &patch,
            DiffStatus::Added,
            Some(401),
            Some(0),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 80, 500, 1_000);
    let text = render(&mut ui, &shell, 80, 500, 2_000).snapshot().text();
    assert!(
        text.contains("± src/long.rs · 新增 (+401 -0)"),
        "the full stats survive the cap: {text}"
    );
    assert!(text.contains("+line 397"), "first 400 rows fit: {text}");
    assert!(!text.contains("+line 398"), "{text}");
    assert!(text.contains("还有 3 行"), "{text}");
}

#[test]
fn cjk_diff_lines_are_truncated_by_columns() {
    let long = "这是一段很长的中文改动内容，用来验证按显示列宽截断而不是按字节切，结尾";
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/中文文件.rs",
            &format!("@@ -1 +1 @@\n-旧值\n+{long}"),
            DiffStatus::Modified,
            Some(1),
            Some(1),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 60, 40, 1_000);
    let frame = render(&mut ui, &shell, 60, 40, 2_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains('…'), "the long line is clipped: {text}");
    assert!(
        !text.contains("结尾"),
        "the tail is cut, not wrapped: {text}"
    );
    for row in 0..snapshot.height {
        if let Some(line) = snapshot.row(row) {
            assert!(
                UnicodeWidthStr::width(line) <= 60,
                "row {row} overflows: {line:?}"
            );
        }
    }
}

#[test]
fn a_long_summary_is_clipped_by_columns() {
    let path = format!("src/{}/尾部目标.rs", "很长的目录/".repeat(8));
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            &path,
            "@@ -1 +1 @@\n-old\n+new",
            DiffStatus::Modified,
            Some(1),
            Some(1),
        )],
    );
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 60, 30, 1_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains('…'), "the summary is clipped: {text}");
    assert!(!text.contains("尾部目标"), "the tail is cut: {text}");
    for row in 0..snapshot.height {
        if let Some(line) = snapshot.row(row) {
            assert!(
                UnicodeWidthStr::width(line) <= 60,
                "row {row} overflows: {line:?}"
            );
        }
    }
}

#[test]
fn a_standalone_diff_uses_the_same_unified_rows() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = standalone_turn(&mut shell, "src/main.rs", "@@ -1 +1 @@\n-old\n+new");
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 40, 1_000).snapshot().text();
    assert!(text.contains("± src/main.rs · 修改 (+1 -1)"), "{text}");
    assert!(text.contains("@@ -1 +1 @@"), "{text}");
    assert!(text.contains("+new"), "{text}");
    assert!(text.contains("-old"), "{text}");
}

#[test]
fn wide_diff_splits_into_aligned_columns() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/main.rs",
            "@@ -1,3 +1,3 @@ fn main\n context\n-old\n+new\n tail",
            DiffStatus::Modified,
            Some(1),
            Some(1),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 120, 45, 1_500);
    let snapshot = render(&mut ui, &shell, 120, 45, 2_000).snapshot();
    let text = snapshot.text();
    let separator_columns = column_rules(&snapshot, &["context", "old", "new", "tail"]);
    assert!(
        !separator_columns.is_empty(),
        "wide diff has a column rule: {text}"
    );
    assert!(text.contains("2 -old"), "{text}");
    assert!(text.contains("2 +new"), "{text}");
    let old_at = row_with(&snapshot, "-old").expect("removed line");
    let new_at = row_with(&snapshot, "+new").expect("added line");
    assert_eq!(
        old_at, new_at,
        "a change pair starts on the same screen row: {text}"
    );
    let minus_line = snapshot.row(old_at).expect("row");
    let minus = minus_line.find("-old").expect("marker");
    assert_eq!(
        snapshot
            .style_at(UnicodeWidthStr::width(&minus_line[..minus]) as u16, old_at)
            .and_then(|style| style.fg),
        Theme::default().error().fg,
        "the left removed cell uses the error color"
    );
    let plus_line = snapshot.row(new_at).expect("row");
    let plus = plus_line.find("+new").expect("marker");
    assert_eq!(
        snapshot
            .style_at(UnicodeWidthStr::width(&plus_line[..plus]) as u16, new_at)
            .and_then(|style| style.fg),
        Theme::default().accent().fg,
        "the right added cell uses the accent color"
    );
    assert!(
        separator_columns.len() >= 3,
        "one rule per paired row: {text}"
    );
    assert!(
        separator_columns.windows(2).all(|pair| pair[0] == pair[1]),
        "the column rule stays put: {text}"
    );
    assert!(
        (0..snapshot.height).all(|row| snapshot
            .row(row)
            .is_none_or(|line| UnicodeWidthStr::width(line) <= 120)),
        "wide diff stays inside the frame: {text}"
    );
}

#[test]
fn a_wide_standalone_diff_uses_the_same_columns() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = standalone_turn(&mut shell, "src/main.rs", "@@ -1 +1 @@\n-old\n+new");
    let mut ui = chat_ui(&shell);
    let snapshot = render(&mut ui, &shell, 120, 45, 1_000).snapshot();
    let text = snapshot.text();
    assert!(text.contains("± src/main.rs · 修改 (+1 -1)"), "{text}");
    assert!(text.contains("1 -old"), "{text}");
    assert!(text.contains("1 +new"), "{text}");
    let separator_columns = column_rules(&snapshot, &["old", "new"]);
    assert!(
        !separator_columns.is_empty(),
        "standalone card splits: {text}"
    );
    assert!(
        separator_columns.windows(2).all(|pair| pair[0] == pair[1]),
        "standalone columns stay aligned: {text}"
    );
}

#[test]
fn diff_view_follows_width_changes() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/main.rs",
            "@@ -1,3 +1,3 @@ fn main\n context\n-old\n+new\n tail",
            DiffStatus::Modified,
            Some(1),
            Some(1),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 120, 45, 1_500);
    let wide = render(&mut ui, &shell, 120, 45, 2_000).snapshot();
    assert!(
        !column_rules(&wide, &["context", "old", "new", "tail"]).is_empty(),
        "120 columns split the diff"
    );
    for width in [95, 60, 120] {
        let snapshot = render(&mut ui, &shell, width, 45, 2_000).snapshot();
        let rules = column_rules(&snapshot, &["context", "old", "new", "tail"]);
        if width == 120 {
            assert!(
                !rules.is_empty(),
                "120 columns split again: {}",
                snapshot.text()
            );
        } else {
            assert!(
                rules.is_empty(),
                "{width} columns fall back: {}",
                snapshot.text()
            );
        }
        assert!(
            snapshot.text().contains("@"),
            "{width} columns keep the patch header"
        );
    }
}

#[test]
fn wide_long_diff_caps_visual_rows_and_reports_the_rest() {
    let patch = format!(
        "@@ -1,250 +1,250 @@\n{}",
        (0..250)
            .map(|index| format!("+l{index}{}", "x".repeat(60)))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/long.rs",
            &patch,
            DiffStatus::Modified,
            Some(250),
            Some(0),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 120, 500, 1_500);
    let text = render(&mut ui, &shell, 120, 500, 2_000).snapshot().text();
    assert!(
        text.contains("+l198"),
        "the 400 row cap lands inside 198: {text}"
    );
    assert!(!text.contains("+l199"), "the next line is capped: {text}");
    assert!(
        text.contains("还有 102 行"),
        "the remaining visual rows are counted: {text}"
    );
}

#[test]
fn very_long_diff_stops_counting_and_says_more() {
    let patch = format!(
        "@@ -1,600 +1,600 @@\n{}",
        (0..600)
            .map(|index| format!("+l{index}{}", "x".repeat(60)))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/long.rs",
            &patch,
            DiffStatus::Modified,
            Some(600),
            Some(0),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 120, 500, 1_500);
    let text = render(&mut ui, &shell, 120, 500, 2_000).snapshot().text();
    assert!(
        text.contains("还有更多行"),
        "the count stops at twice the row cap: {text}"
    );
}

#[test]
fn unmatched_changes_fill_only_the_left_column() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/main.rs",
            "@@ -1,3 +1,2 @@\n-a\n-b\n+x",
            DiffStatus::Modified,
            Some(1),
            Some(2),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 120, 45, 1_500);
    let snapshot = render(&mut ui, &shell, 120, 45, 2_000).snapshot();
    let text = snapshot.text();
    let first_left = row_with(&snapshot, "-a").expect("first removed line");
    let first_right = row_with(&snapshot, "+x").expect("first added line");
    assert_eq!(
        first_left, first_right,
        "the first del/add pair shares a row"
    );
    let unmatched = row_with(&snapshot, "-b").expect("unmatched removed line");
    let row = snapshot.row(unmatched).expect("row");
    assert!(
        row.contains('│'),
        "the unmatched row keeps the rule: {text}"
    );
    assert!(!row.contains('+'), "the right side stays empty: {row:?}");
}

#[test]
fn wide_files_are_separated_by_a_blank_row() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![
            diff_block(
                "src/a.rs",
                "@@ -1 +1 @@\n-old-a\n+new-a",
                DiffStatus::Modified,
                Some(1),
                Some(1),
            ),
            diff_block(
                "src/b.rs",
                "@@ -1 +1 @@\n-old-b\n+new-b",
                DiffStatus::Modified,
                Some(1),
                Some(1),
            ),
        ],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 120, 45, 1_500);
    let snapshot = render(&mut ui, &shell, 120, 45, 2_000).snapshot();
    let text = snapshot.text();
    let second_head = row_with(&snapshot, "± src/b.rs").expect("second file header");
    assert!(
        snapshot.row(second_head - 1).is_none_or(is_blank_content),
        "files are separated by a blank row: {text}"
    );
    assert!(text.contains("src/a.rs"), "{text}");
    assert!(text.contains("src/b.rs"), "{text}");
}

#[test]
fn a_long_line_wraps_inside_its_column() {
    let long = format!("{} 结束标记", "word ".repeat(36));
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/main.rs",
            &format!("@@ -1 +1 @@\n-short\n+{long}"),
            DiffStatus::Modified,
            Some(1),
            Some(1),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 120, 60, 1_500);
    let snapshot = render(&mut ui, &shell, 120, 60, 2_000).snapshot();
    let text = snapshot.text();
    assert!(
        text.contains("结束标记"),
        "the wrapped tail is visible: {text}"
    );
    let separator_columns = column_rules(&snapshot, &["short", "word", "结束标记"]);
    assert!(
        separator_columns.len() > 3,
        "the long side wraps into several rows: {text}"
    );
    assert!(
        separator_columns.windows(2).all(|pair| pair[0] == pair[1]),
        "wrapped rows keep the rule aligned: {text}"
    );
    assert!(
        (0..snapshot.height).all(|row| snapshot
            .row(row)
            .is_none_or(|line| UnicodeWidthStr::width(line) <= 120)),
        "wrapped rows stay inside the frame: {text}"
    );
}

#[test]
fn cjk_wrapped_columns_keep_the_rule_aligned() {
    let long = format!("{}结束", "这是很长的中文改动内容".repeat(10));
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/main.rs",
            &format!("@@ -1 +1 @@\n-旧\n+{long}"),
            DiffStatus::Modified,
            Some(1),
            Some(1),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 120, 60, 1_500);
    let snapshot = render(&mut ui, &shell, 120, 60, 2_000).snapshot();
    let text = snapshot.text();
    assert!(text.contains("结束"), "the CJK tail is visible: {text}");
    let separator_columns = column_rules(&snapshot, &["旧", "改动", "结束"]);
    assert!(
        separator_columns.len() > 3,
        "the CJK side wraps into several rows: {text}"
    );
    assert!(
        separator_columns.windows(2).all(|pair| pair[0] == pair[1]),
        "CJK width does not shift the rule: {text}"
    );
}

#[test]
fn narrow_diff_falls_back_to_the_unified_view() {
    let mut shell = shell(full_caps().with(caps::CHAT_DIFF));
    let _session = diff_turn(
        &mut shell,
        vec![diff_block(
            "src/main.rs",
            "@@ -1,3 +1,3 @@ fn main\n context\n-old\n+new\n tail",
            DiffStatus::Modified,
            Some(1),
            Some(1),
        )],
    );
    let mut ui = chat_ui(&shell);
    expand_last_tool(&mut ui, &shell, 95, 45, 1_500);
    let snapshot = render(&mut ui, &shell, 95, 45, 2_000).snapshot();
    let text = snapshot.text();
    assert!(
        column_rules(&snapshot, &["context", "old", "new", "tail"]).is_empty(),
        "narrow columns keep one view: {text}"
    );
    assert!(text.contains("@@ -1,3 +1,3 @@ fn main"), "{text}");
    assert!(text.contains("-old"), "{text}");
    assert!(text.contains("+new"), "{text}");
    assert!(
        (0..snapshot.height).all(|row| snapshot
            .row(row)
            .is_none_or(|line| UnicodeWidthStr::width(line) <= 95)),
        "narrow diff stays inside the frame: {text}"
    );
}

fn row_with(snapshot: &tui_render::Snapshot, needle: &str) -> Option<u16> {
    (0..snapshot.height).find(|row| snapshot.row(*row).is_some_and(|line| line.contains(needle)))
}

fn column_rules(snapshot: &tui_render::Snapshot, needles: &[&str]) -> Vec<usize> {
    let mut columns = Vec::new();
    for row in 0..snapshot.height {
        let Some(line) = snapshot.row(row) else {
            continue;
        };
        if !needles.iter().any(|needle| line.contains(needle)) {
            continue;
        }
        let Some(byte) = line.find('│') else {
            continue;
        };
        columns.push(UnicodeWidthStr::width(&line[..byte]));
    }
    columns
}
