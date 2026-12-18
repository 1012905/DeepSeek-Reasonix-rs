//! 状态行：上下文字段的按钮与 token 用量浮层

use crate::support::*;

fn seed_context(shell: &mut Shell, mode: Option<UsageMode>) -> SessionId {
    let session = SessionId::new("s-context");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "上下文".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    attach_and_settle(shell, &session);
    apply(
        shell,
        &mut seq,
        AdapterEvent::StatusFields {
            session: session.clone(),
            fields: vec![StatusField {
                id: "ctx".to_owned(),
                label: "ctx".to_owned(),
                value: "3780/∞".to_owned(),
                tone: StatusTone::Dim,
                priority: 2,
            }],
        },
    );
    if let Some(mode) = mode {
        apply(
            shell,
            &mut seq,
            AdapterEvent::StatusUsage {
                session: session.clone(),
                mode,
                usage: None,
            },
        );
    }
    session
}

fn complete_turn(
    shell: &mut Shell,
    seq: &mut u64,
    session: &SessionId,
    turn: &str,
    usage: Option<Usage>,
    text: Option<&str>,
) {
    let turn = TurnId::new(turn);
    apply(
        shell,
        seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        shell,
        seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "hello world".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    if let Some(text) = text {
        apply(
            shell,
            seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: Seq(1),
                block: ContentBlock::Text {
                    text: text.to_owned(),
                },
            },
        );
    }
    apply(
        shell,
        seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage,
            ended_at_ms: None,
        },
    );
}

fn context_hit(session: &SessionId) -> String {
    chat_id(session, "status-context")
}

fn click_context(ui: &mut Ui, shell: &Shell, session: &SessionId) -> String {
    // 命中区来自上一帧，先渲染一次再点
    let _ = render(ui, shell, 100, 30, 1_000);
    press(
        ui,
        shell,
        Effect::Hit {
            id: context_hit(session),
            action: None,
            count: 1,
        },
    );
    let frame = render(ui, shell, 100, 30, 2_000);
    frame.snapshot().text().to_owned()
}

#[test]
fn context_status_accumulates_turn_usage() {
    let mut shell = shell(full_caps());
    let session = seed_context(&mut shell, Some(UsageMode::Accumulate));
    let mut seq = 10u64;
    complete_turn(
        &mut shell,
        &mut seq,
        &session,
        "t1",
        Some(Usage {
            input_tokens: 100,
            cache_hit_tokens: Some(60),
            cache_miss_tokens: Some(40),
            output_tokens: 10,
            cost_usd: None,
        }),
        None,
    );
    complete_turn(
        &mut shell,
        &mut seq,
        &session,
        "t2",
        Some(Usage {
            input_tokens: 200,
            cache_hit_tokens: Some(150),
            cache_miss_tokens: Some(50),
            output_tokens: 20,
            cost_usd: None,
        }),
        None,
    );
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let id = context_hit(&session);
    assert!(
        frame.hits().iter().any(|hit| hit.id == id),
        "声明口径后上下文字段是按钮"
    );
    assert!(!frame.snapshot().text().contains("缓存命中输入"));

    let text = click_context(&mut ui, &shell, &session);
    assert!(text.contains("输入"), "{text}");
    assert!(text.contains("300"), "{text}");
    assert!(text.contains("210"), "{text}");
    assert!(text.contains("90"), "{text}");
    assert!(text.contains("30"), "{text}");
    assert!(text.contains("70.0%"), "{text}");
}

#[test]
fn context_status_reports_adapter_total() {
    let mut shell = shell(full_caps());
    let session = seed_context(&mut shell, Some(UsageMode::Reported));
    let mut seq = 10u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::StatusUsage {
            session: session.clone(),
            mode: UsageMode::Reported,
            usage: Some(Usage {
                input_tokens: 500,
                cache_hit_tokens: Some(400),
                cache_miss_tokens: Some(100),
                output_tokens: 50,
                cost_usd: None,
            }),
        },
    );
    let mut ui = chat_ui(&shell);
    let text = click_context(&mut ui, &shell, &session);
    assert!(text.contains("500"), "{text}");
    assert!(text.contains("400"), "{text}");
    assert!(text.contains("100"), "{text}");
    assert!(text.contains("80.0%"), "{text}");
}

#[test]
fn context_status_compacts_large_token_counts() {
    let mut shell = shell(full_caps());
    let session = seed_context(&mut shell, Some(UsageMode::Reported));
    let mut seq = 10u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::StatusUsage {
            session: session.clone(),
            mode: UsageMode::Reported,
            usage: Some(Usage {
                input_tokens: 105_917,
                cache_hit_tokens: Some(95_616),
                cache_miss_tokens: Some(10_301),
                output_tokens: 3_153,
                cost_usd: None,
            }),
        },
    );
    let mut ui = chat_ui(&shell);
    let text = click_context(&mut ui, &shell, &session);
    assert!(text.contains("105.9k"), "{text}");
    assert!(text.contains("95.6k"), "{text}");
    assert!(text.contains("10.3k"), "{text}");
    assert!(text.contains("3153"), "不足 10k 保持原样: {text}");
    assert!(text.contains("90.3%"), "{text}");
}

#[test]
fn context_status_shows_dashes_when_reported_usage_is_missing() {
    let mut shell = shell(full_caps());
    let session = seed_context(&mut shell, Some(UsageMode::Reported));
    let mut ui = chat_ui(&shell);
    let text = click_context(&mut ui, &shell, &session);
    assert!(
        text.matches('—').count() >= 5,
        "没有数据时输入、缓存两行、输出与命中率都是破折号: {text}"
    );
}

#[test]
fn context_status_marks_partial_accumulation() {
    let mut shell = shell(full_caps());
    let session = seed_context(&mut shell, Some(UsageMode::Accumulate));
    let mut seq = 10u64;
    complete_turn(
        &mut shell,
        &mut seq,
        &session,
        "t1",
        Some(Usage {
            input_tokens: 100,
            cache_hit_tokens: Some(60),
            cache_miss_tokens: Some(40),
            output_tokens: 10,
            cost_usd: None,
        }),
        None,
    );
    complete_turn(&mut shell, &mut seq, &session, "t2", None, None);
    let mut ui = chat_ui(&shell);
    let text = click_context(&mut ui, &shell, &session);
    assert!(text.contains("（部分）"), "{text}");
    assert!(text.contains("100"), "{text}");
    assert!(text.contains("60.0%"), "{text}");
}

#[test]
fn context_status_estimates_tokens_without_adapter_usage() {
    let mut shell = shell(full_caps());
    let session = seed_context(&mut shell, Some(UsageMode::Estimate));
    let mut seq = 10u64;
    complete_turn(&mut shell, &mut seq, &session, "t1", None, Some("你好世界"));
    let mut ui = chat_ui(&shell);
    let text = click_context(&mut ui, &shell, &session);
    assert!(
        text.lines()
            .any(|line| line.contains("输入") && line.contains("3（估计）")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|line| line.contains("输出") && line.contains("4（估计）")),
        "{text}"
    );
    assert!(text.contains("缓存命中输入"), "{text}");
    assert!(
        text.matches('—').count() >= 3,
        "估算模式的缓存两行与命中率没有数据: {text}"
    );
}

#[test]
fn context_status_is_plain_text_without_usage_mode() {
    let mut shell = shell(full_caps());
    let session = seed_context(&mut shell, None);
    let mut seq = 10u64;
    complete_turn(
        &mut shell,
        &mut seq,
        &session,
        "t1",
        Some(Usage {
            input_tokens: 100,
            cache_hit_tokens: Some(60),
            cache_miss_tokens: Some(40),
            output_tokens: 10,
            cost_usd: None,
        }),
        None,
    );
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    assert!(
        !frame
            .hits()
            .iter()
            .any(|hit| hit.id == context_hit(&session)),
        "没有声明口径时不登记按钮命中区"
    );
    assert!(frame.snapshot().text().contains("3780/∞"));
}

#[test]
fn context_status_is_plain_text_without_status_usage_capability() {
    let full = full_caps();
    let mut caps = CapabilitySet::new();
    for id in full.ids() {
        if id != caps::STATUS_USAGE {
            caps.insert(id);
        }
    }
    let mut shell = shell(caps);
    let session = seed_context(&mut shell, Some(UsageMode::Accumulate));
    let mut seq = 10u64;
    complete_turn(
        &mut shell,
        &mut seq,
        &session,
        "t1",
        Some(Usage {
            input_tokens: 100,
            cache_hit_tokens: Some(60),
            cache_miss_tokens: Some(40),
            output_tokens: 10,
            cost_usd: None,
        }),
        None,
    );
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    assert!(
        !frame
            .hits()
            .iter()
            .any(|hit| hit.id == context_hit(&session)),
        "没有 status.usage 时上下文字段保持纯文本"
    );
    assert!(frame.snapshot().text().contains("3780/∞"));
}
#[test]
fn permission_chip_opens_the_picker() {
    let mut shell = shell(permission_caps());
    let session = SessionId::new("s-permission");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "权限".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: Some(permission_state("ask")),
            },
        },
    );
    attach_and_settle(&mut shell, &session);

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    assert!(frame.snapshot().text().contains("每次询问"));
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == chat_id(&session, "status-permission"))
        .cloned()
        .expect("权限段必须可点");
    let outcome = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id,
            action: hit.action,
            count: 1,
        },
    );
    assert!(
        matches!(outcome.as_slice(), [UiAction::OpenPermission { .. }]),
        "{outcome:?}"
    );
    ui.open_permission(&shell.state, None);
    assert!(
        render(&mut ui, &shell, 100, 30, 1_001)
            .snapshot()
            .text()
            .contains("权限档位")
    );
}
