//! 子代理卡：子树、展开与配额报数

use crate::support::*;

/// 子代理卡长出子树：折叠行只跟结果区，展开才铺子条目，点哪条展开哪条
#[test]
fn a_subagent_card_grows_a_tree_of_child_calls() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 2_300;
    let turn = TurnId::new("t-tree");
    let push = |shell: &mut Shell, seq: &mut u64, block: ContentBlock| {
        let value = Seq(*seq + 1);
        *seq += 1;
        apply(
            shell,
            seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: value,
                block,
            },
        );
    };
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    push(
        &mut shell,
        &mut seq,
        ContentBlock::ToolCall {
            call_id: "c-parent".to_owned(),
            name: "subagent".to_owned(),
            arguments: "{\"description\":\"探索桌面\"}".to_owned(),
            key_field: Some("description".to_owned()),
        },
    );
    push(
        &mut shell,
        &mut seq,
        ContentBlock::Subagent {
            id: "sub-1".to_owned(),
            parent_call_id: Some("c-parent".to_owned()),
        },
    );
    for (call_id, name, path, output) in [
        ("c-1", "list", "C:/Users", "3 项"),
        (
            "c-2",
            "read",
            "README.md",
            "read 完成
共 42 行",
        ),
    ] {
        push(
            &mut shell,
            &mut seq,
            ContentBlock::Delegated {
                delegate: "sub-1".to_owned(),
                block: Box::new(ContentBlock::ToolCall {
                    call_id: call_id.to_owned(),
                    name: name.to_owned(),
                    arguments: format!("{{\"path\":\"{path}\"}}"),
                    key_field: Some("path".to_owned()),
                }),
            },
        );
        push(
            &mut shell,
            &mut seq,
            ContentBlock::Delegated {
                delegate: "sub-1".to_owned(),
                block: Box::new(ContentBlock::ToolResult {
                    call_id: call_id.to_owned(),
                    output: output.to_owned(),
                    is_error: false,
                }),
            },
        );
    }
    push(
        &mut shell,
        &mut seq,
        ContentBlock::ToolProgress {
            call_id: "c-parent".to_owned(),
            text: "读取 AGENTS.md · 第 3 步".to_owned(),
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn: turn.clone(),
            usage: None,
            ended_at_ms: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains(r#"● subagent("探索桌面")"#), "{text}");
    assert!(text.contains("└ 读取 AGENTS.md · 第 3 步"), "{text}");
    assert!(!text.contains("list("), "折叠态不铺子条目: {text}");

    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-parent"))]);
    let frame = render(&mut ui, &shell, 100, 30, 1_100);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains(r#"├ ● list("C:/Users")"#), "{text}");
    assert!(text.contains(r#"└ ● read("README.md")"#), "{text}");
    assert!(!text.contains("3 项"), "子条目的结果先收起: {text}");
    assert!(!text.contains("共 42 行"), "子条目的结果先收起: {text}");
    let column = |needle: &str, marker: char| {
        let row = snapshot
            .rows
            .iter()
            .find(|row| row.text.contains(needle))
            .expect("tree row");
        let index = row.text.find(marker).expect("marker");
        row.text[..index].width()
    };
    let list_dot = column("● list", '●');
    assert_eq!(
        column("├ ● list", '├'),
        column("● subagent", '●'),
        "子行从标题的缩进起"
    );

    // 单行短结果也要能展开，展开体续上引导线
    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-parent/c-1"))]);
    let snapshot = render(&mut ui, &shell, 100, 45, 1_200).snapshot();
    let text = snapshot.text();
    assert!(text.contains("│ └ 3 项"), "单行短结果也要能展开: {text}");
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.text.contains("3 项"))
        .expect("child body");
    let index = row.text.find('└').expect("glyph");
    assert_eq!(
        row.text[..index].width(),
        list_dot,
        "结果前缀对齐状态点: {}",
        row.text
    );

    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-parent/c-2"))]);
    let text = render(&mut ui, &shell, 100, 45, 1_300).snapshot().text();
    assert!(text.contains("└ read 完成"), "点哪条展开哪条: {text}");
    assert!(text.contains("共 42 行"), "点哪条展开哪条: {text}");
}

/// 子条目按配额封顶：多出来的不丢内容，只在树末报数
#[test]
fn a_subagent_tree_counts_the_children_it_dropped() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 2_600;
    let turn = TurnId::new("t-cap");
    let push = |shell: &mut Shell, seq: &mut u64, block: ContentBlock| {
        let value = Seq(*seq + 1);
        *seq += 1;
        apply(
            shell,
            seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: value,
                block,
            },
        );
    };
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    push(
        &mut shell,
        &mut seq,
        ContentBlock::ToolCall {
            call_id: "c-parent".to_owned(),
            name: "subagent".to_owned(),
            arguments: "{\"description\":\"探索\"}".to_owned(),
            key_field: Some("description".to_owned()),
        },
    );
    push(
        &mut shell,
        &mut seq,
        ContentBlock::Subagent {
            id: "sub-1".to_owned(),
            parent_call_id: Some("c-parent".to_owned()),
        },
    );
    for index in 0..201 {
        push(
            &mut shell,
            &mut seq,
            ContentBlock::Delegated {
                delegate: "sub-1".to_owned(),
                block: Box::new(ContentBlock::ToolCall {
                    call_id: format!("c-{index}"),
                    name: "read".to_owned(),
                    arguments: format!("{{\"path\":\"f{index}.rs\"}}"),
                    key_field: Some("path".to_owned()),
                }),
            },
        );
    }
    push(
        &mut shell,
        &mut seq,
        ContentBlock::ToolResult {
            call_id: "c-parent".to_owned(),
            output: "结论".to_owned(),
            is_error: false,
        },
    );

    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-parent"))]);
    let text = render(&mut ui, &shell, 100, 260, 2_700).snapshot().text();
    assert!(text.contains("还有 1 步"), "{text}");
    assert!(text.contains("f199.rs"), "前 200 条都在: {text}");
    assert!(!text.contains("f200.rs"), "第 201 条只报数: {text}");
}
