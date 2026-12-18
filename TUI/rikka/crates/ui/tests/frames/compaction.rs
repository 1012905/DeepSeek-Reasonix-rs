//! 压缩入口

use crate::support::*;

#[test]
fn slash_compact_reaches_the_shell_with_the_draft_delivery() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_COMPACT));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("/compact")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Compact { session: target, delivery: PromptDelivery::Steer }]
                if target == &session
        ),
        "{actions:?}"
    );
    // 运行中按 Tab 排队：投递方式跟着手势走，前端不自己判断忙闲
    let mut seq = 900;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionUpdated {
            meta: SessionMeta {
                id: session.clone(),
                title: "布局对话".to_owned(),
                cwd: Some("C:/work/agent-tui".to_owned()),
                status: SessionStatus::Working,
                updated_at_ms: 3,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    render(&mut ui, &shell, 100, 30, 100);
    ui.dispatch(&shell.state, &[paste("/compact")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::QueueFollowUp));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Compact {
                delivery: PromptDelivery::FollowUp,
                ..
            }]
        ),
        "{actions:?}"
    );
}

#[test]
fn compact_completion_follows_the_capability() {
    let mut rich = shell(full_caps().with(caps::SESSIONS_COMPACT));
    let session = seed_chat(&mut rich);
    let mut ui = chat_ui(&rich);
    render(&mut ui, &rich, 100, 30, 0);
    for ch in ['/', 'c', 'o', 'm'] {
        type_key(&mut ui, &rich, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &rich, 100, 30, 100).snapshot().text();
    assert!(text.contains("/compact"), "{text}");
    assert_eq!(ui.draft_text(&session), Some("/com"));

    let mut gated = shell(full_caps());
    seed_chat(&mut gated);
    let mut ui = chat_ui(&gated);
    render(&mut ui, &gated, 100, 30, 0);
    for ch in ['/', 'c', 'o', 'm'] {
        type_key(&mut ui, &gated, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &gated, 100, 30, 100).snapshot().text();
    assert!(!text.contains("/compact"), "{text}");
}

#[test]
fn help_lists_compact_only_when_the_adapter_compacts() {
    let rich = shell(full_caps().with(caps::SESSIONS_COMPACT));
    let mut ui = Ui::new();
    ui.show(Screen::Help);
    let text = render(&mut ui, &rich, 100, 32, 0).snapshot().text();
    assert!(text.contains("/compact"), "{text}");

    let gated = shell(full_caps());
    let mut ui = Ui::new();
    ui.show(Screen::Help);
    let text = render(&mut ui, &gated, 100, 32, 0).snapshot().text();
    assert!(!text.contains("/compact"), "{text}");
}

#[test]
fn compaction_entry_settles_and_expands_to_the_summary() {
    fn frame(
        shell: &mut Shell,
        seq: &mut u64,
        session: &SessionId,
        status: tui_model::CompactionStatus,
        summary: Option<&str>,
        after: Option<u64>,
    ) {
        *seq += 1;
        shell.apply_event(EventNotification::session(
            Seq(*seq),
            AdapterEvent::Compaction {
                session: session.clone(),
                compaction: tui_model::CompactionState {
                    id: "k-1".to_owned(),
                    reason: tui_model::CompactionReason::Manual,
                    status,
                    summary: summary.map(str::to_owned),
                    tokens_before: Some(48_000),
                    tokens_after: after,
                    error: None,
                },
            },
        ));
    }

    let mut shell = shell(full_caps().with(caps::SESSIONS_COMPACT));
    let session = seed_chat(&mut shell);
    let mut seq = 500;
    frame(
        &mut shell,
        &mut seq,
        &session,
        tui_model::CompactionStatus::Running,
        None,
        None,
    );
    let mut ui = chat_ui(&shell);
    let running = render(&mut ui, &shell, 100, 30, 0);
    let text = running.snapshot().text();
    assert!(text.contains("压缩上下文 · 手动 · 运行中"), "{text}");

    frame(
        &mut shell,
        &mut seq,
        &session,
        tui_model::CompactionStatus::Completed,
        Some("早先的对话已折叠为要点。"),
        Some(6_400),
    );
    let settled = render(&mut ui, &shell, 100, 30, 100);
    let snapshot = settled.snapshot();
    let text = snapshot.text();
    assert!(text.contains("压缩上下文 · 手动 · 已完成"), "{text}");
    assert!(text.contains("48000 → 6400 tokens"), "{text}");
    assert!(
        !text.contains("早先的对话已折叠为要点。"),
        "折叠态不画摘要: {text}"
    );
    let header = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("压缩上下文"))
        .expect("压缩条目");
    // 去掉右侧 gutter 后，压缩条目的上一行必须是空的
    let content = |index: usize| {
        snapshot.rows[index]
            .text
            .trim_end_matches('▕')
            .trim()
            .to_owned()
    };
    assert!(content(header - 1).is_empty(), "压缩条目前要空一行: {text}");
    assert!(
        content(header - 2).contains('⧉'),
        "空行只隔开落款与压缩条目: {text}"
    );

    let hit = settled
        .hits()
        .iter()
        .find(|region| region.id.starts_with(&s1("note:")))
        .cloned()
        .expect("压缩条目要可点");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,

            count: 1,
        }],
    );
    let expanded = render(&mut ui, &shell, 100, 30, 200).snapshot().text();
    assert!(expanded.contains("早先的对话已折叠为要点。"), "{expanded}");
}

/// 落地页没有会话：`/compact` 既不能执行，也不能当成首条提示词发出去
#[test]
fn a_session_command_on_the_launchpad_is_not_sent_as_a_prompt() {
    let shell = shell(full_caps().with(caps::SESSIONS_COMPACT));
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("/compact")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(actions.is_empty(), "{actions:?}");
}
