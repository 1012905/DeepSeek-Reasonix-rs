//! 正文行：回合空行、提示行版式与用户消息竖条

use crate::support::*;

#[test]
fn a_new_turn_opens_a_blank_line_before_its_prompt() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 200;
    let turn = TurnId::new("t-2");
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
            session,
            turn,
            text: "再画一次".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let content = |index: usize| {
        snapshot.rows[index]
            .text
            .trim_end_matches('▕')
            .trim()
            .to_owned()
    };
    let prompt = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("▌ 再画一次"))
        .unwrap_or_else(|| panic!("second prompt missing: {}", snapshot.text()));
    assert!(
        content(prompt - 1).is_empty(),
        "上一回合的 usage 与下一回合之间要空一行"
    );
    assert!(content(prompt - 2).contains('⧉'), "空行紧接上一回合的落款");
}

/// 对话里的提示共用一套版式：缩进、前缀宽度一致，正文与用户消息对齐
#[test]
fn chat_hints_share_one_layout() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 900u64;
    let turn = TurnId::new("t-hint");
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
            block: ContentBlock::FileRef {
                path: "src/lib.rs".to_owned(),
            },
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn,
            seq: next,
            block: ContentBlock::Notice {
                code: "shell.history_unavailable".to_owned(),
                params: BTreeMap::new(),
            },
        },
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let rows: Vec<&str> = snapshot.rows.iter().map(|row| row.text.as_str()).collect();
    let file = rows
        .iter()
        .find(|row| row.contains("src/lib.rs"))
        .unwrap_or_else(|| panic!("文件引用缺失: {}", snapshot.text()));
    let notice = rows
        .iter()
        .find(|row| row.contains("历史不可用"))
        .unwrap_or_else(|| panic!("通知缺失: {}", snapshot.text()));
    assert!(file.starts_with("    [文件] "), "文件引用版式: {file}");
    assert!(notice.starts_with("    · "), "通知版式: {notice}");
}

/// 通知折叠行只放译文：上游原文（重试原因之类）点开才铺
#[test]
fn a_notice_keeps_the_upstream_detail_behind_the_fold() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 960u64;
    let turn = TurnId::new("t-retry");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    let mut params = BTreeMap::new();
    params.insert("attempt".to_owned(), "2".to_owned());
    params.insert(
        "message".to_owned(),
        "OpenAI Chat stream ended without finish_reason".to_owned(),
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session,
            turn,
            seq: next,
            block: ContentBlock::Notice {
                code: "opencode.retry".to_owned(),
                params,
            },
        },
    );

    let mut ui = chat_ui(&shell);
    let folded = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = folded.snapshot();
    let row = snapshot
        .rows
        .iter()
        .find(|row| row.text.contains("正在自动重试"))
        .unwrap_or_else(|| panic!("重试通知缺失: {}", snapshot.text()));
    assert!(row.text.contains("第 2 次"), "折叠行留着次数: {}", row.text);
    assert!(
        !row.text.contains("finish_reason"),
        "折叠行只放译文: {}",
        row.text
    );

    let hit = folded
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("note:")))
        .cloned()
        .expect("通知要能点开");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,
            count: 1,
        }],
    );
    let expanded = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        expanded.contains("finish_reason"),
        "展开后铺上游原文: {expanded}"
    );
}

#[test]
fn user_messages_carry_a_thick_bar_and_model_text_starts_clear() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let rows: Vec<&str> = snapshot.rows.iter().map(|row| row.text.as_str()).collect();
    let prompt = rows
        .iter()
        .find(|row| row.contains("你好，布局"))
        .unwrap_or_else(|| panic!("user message missing: {}", snapshot.text()));
    assert!(prompt.starts_with("  ▌ "), "用户消息要带粗竖条: {prompt}");
    let reply = rows
        .iter()
        .find(|row| row.contains("先定骨架"))
        .unwrap_or_else(|| panic!("reply missing: {}", snapshot.text()));
    assert!(!reply.contains('▌'), "模型消息未聚焦不画竖条: {reply}");
    assert!(
        reply.starts_with("    先定"),
        "模型正文与用户消息对齐: {reply}"
    );
}
