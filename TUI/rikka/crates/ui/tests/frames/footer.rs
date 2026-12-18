//! 回合落款

use tui_rcip::{CallResult, Status, result_message};

use crate::support::*;

/// 落款用例的会话 id：命中 id 都带着它
fn s9(name: &str) -> String {
    chat_id(&SessionId::new("s-9"), name)
}

/// 一个带结束时刻的单回合会话，用来断言落款的四段
pub(crate) fn seed_timed_turn(shell: &mut Shell) -> SessionId {
    let session = SessionId::new("s-9");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: tui_model::SessionMeta {
                id: session.clone(),
                title: "落款".to_owned(),
                cwd: None,
                status: tui_model::SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    attach_and_settle(shell, &session);
    let turn = TurnId::new("t-9");
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "重画一版".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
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
            block: ContentBlock::Text {
                text: "好了。".to_owned(),
            },
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage: Some(Usage {
                input_tokens: 3_780,
                output_tokens: 271,
                cost_usd: None,
                ..Default::default()
            }),
            ended_at_ms: Some(1_794_567_480_000),
        },
    );
    session
}

#[test]
fn turn_footer_carries_copy_fork_usage_and_local_time() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_FORK));
    seed_timed_turn(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.set_utc_offset(8 * 3600);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(
        text.contains("⧉  · Y · ↑3780 ↓271 · 18:58"),
        "落款四段齐备: {text}"
    );
    let ids: Vec<&str> = frame.hits().iter().map(|hit| hit.id.as_str()).collect();
    assert!(ids.contains(&s9("copy:t-9").as_str()), "{ids:?}");
    assert!(ids.contains(&s9("fork:t-9").as_str()), "{ids:?}");
}

#[test]
fn turn_footer_hides_fork_without_the_capability() {
    let mut shell = shell(full_caps());
    seed_timed_turn(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(
        text.contains("⧉  · ↑3780 ↓271"),
        "没有 sessions.fork 时复制后面直接是用量: {text}"
    );
    let ids: Vec<&str> = frame.hits().iter().map(|hit| hit.id.as_str()).collect();
    assert!(
        !ids.iter().any(|id| id.starts_with(&s9("fork:"))),
        "{ids:?}"
    );
}

#[test]
fn hovering_a_footer_button_lights_it_up() {
    let mut shell = shell(
        full_caps()
            .with(caps::SESSIONS_FORK)
            .with(caps::SESSIONS_REWIND),
    );
    seed_timed_turn(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);

    // 符号字形缺字时会被回退字体画出格，复制与回退都要留一列才盖得住
    for (id, label) in [(s9("copy:t-9"), "复制"), (s9("rewind:t-9"), "回退")] {
        ui.dispatch(&shell.state, &[Effect::Hover(Some(id.clone()))]);
        let frame = render(&mut ui, &shell, 100, 30, 2_000);
        let hit = frame
            .hits()
            .iter()
            .find(|hit| hit.id == id)
            .unwrap_or_else(|| panic!("{label} hit"));
        assert_eq!(
            hit.rect.width, 2,
            "{label}按钮右侧留一列给溢出的字形: {hit:?}"
        );
        for x in hit.rect.x..hit.rect.right() {
            let bg = frame
                .snapshot()
                .style_at(x, hit.rect.y)
                .and_then(|style| style.bg);
            assert_eq!(
                bg,
                Some(Theme::default().hover),
                "悬停底色要盖满整格: x={x}"
            );
        }
    }
}

#[test]
fn footer_keeps_copy_when_the_turn_has_no_text() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_FORK));
    let session = SessionId::new("s-cancel");
    let turn = TurnId::new("t-cancel");
    let mut seq = 0u64;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "取消".to_owned(),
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
    attach_and_settle(&mut shell, &session);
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
            session: session.clone(),
            turn: turn.clone(),
            text: "跑一下测试".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnFailed {
            session: session.clone(),
            turn: turn.clone(),
            error: tui_model::AdapterError {
                code: tui_model::ErrorCode::Cancelled,
                message: "Step interrupted".to_owned(),
                retryable: false,
                session: Some(session.clone()),
                turn: Some(turn.clone()),
            },
            ended_at_ms: Some(1_794_567_480_000),
        },
    );

    let mut ui = chat_ui(&shell);
    ui.set_utc_offset(8 * 3600);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    let content = |index: usize| {
        snapshot.rows[index]
            .text
            .trim_end_matches('▕')
            .trim()
            .to_owned()
    };
    let error = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("✗ cancelled"))
        .expect("错误行");
    assert!(content(error - 1).is_empty(), "错误行前要空一行: {text}");
    assert!(
        content(error - 2).contains('⧉'),
        "空行只隔开落款与错误行: {text}"
    );
    assert!(
        text.contains("⧉  · Y · 18:58"),
        "没有正文的回合照样有复制，用量与时刻之外一段不少: {text}"
    );
    let ids: Vec<&str> = frame.hits().iter().map(|hit| hit.id.as_str()).collect();
    assert!(
        ids.contains(&chat_id(&SessionId::new("s-cancel"), "copy:t-cancel").as_str()),
        "{ids:?}"
    );

    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: chat_id(&SessionId::new("s-cancel"), "copy:t-cancel"),
            action: None,

            count: 1,
        },
    );
    assert!(actions.is_empty(), "没有正文可复制，不送动作: {actions:?}");
}

#[test]
fn footer_buttons_copy_the_reply_and_fork_at_the_turn() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_FORK));
    let session = seed_timed_turn(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);

    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: "copy:t-9".to_owned(),
            action: None,

            count: 1,
        },
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::Copy(text)] if text == "好了。"),
        "{actions:?}"
    );

    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: "fork:t-9".to_owned(),
            action: None,

            count: 1,
        },
    );
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Fork { session: target, at }]
                if target == &session && at == &TurnId::new("t-9")
        ),
        "{actions:?}"
    );
}

#[test]
fn a_rcip_chain_carries_the_footer_across_more_than_one_continuation() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_FORK));
    let (session, mut seq, result) = seed_awaiting_rcip_chain(&mut shell);
    let mut ui = chat_ui(&shell);

    // 第二个回合也是回灌续回合，并且又调了一次宿主工具
    let second = TurnId::new("t-2");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: second.clone(),
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: second.clone(),
            text: result_message([("t-1:0", &result)]),
            delivery: PromptDelivery::FollowUp,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: second.clone(),
            seq: next,
            block: ContentBlock::Text {
                text:
                    "中途\n<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n"
                        .to_owned(),
            },
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn: second.clone(),
            usage: Some(Usage {
                input_tokens: 500,
                output_tokens: 50,
                cost_usd: None,
                ..Default::default()
            }),
            ended_at_ms: Some(1_794_567_520_000),
        },
    );
    let second_result = CallResult {
        tool: "echo".to_owned(),
        status: Status::Ok,
        text: "ok2".to_owned(),
    };
    let reports = [HostCallResult {
        id: "t-2:0".to_owned(),
        result: second_result.clone(),
    }];
    shell.settle_host_calls(&session, &reports, Some(1_794_567_521_000));
    shell
        .submit_host_results(&session, &reports, None)
        .expect("第二轮反馈");
    let awaiting = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(
        !awaiting.contains('⧉'),
        "第二轮等待期间仍然不画落款: {awaiting}"
    );

    let third = TurnId::new("t-3");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: third.clone(),
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: third.clone(),
            text: result_message([("t-2:0", &second_result)]),
            delivery: PromptDelivery::FollowUp,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: third.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: "完成".to_owned(),
            },
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn: third,
            usage: Some(Usage {
                input_tokens: 700,
                output_tokens: 70,
                cost_usd: None,
                ..Default::default()
            }),
            ended_at_ms: Some(1_794_567_640_000),
        },
    );

    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    let text = frame.snapshot().text();
    assert_eq!(text.matches('⧉').count(), 1, "三回合仍只有一个落款: {text}");
    assert!(text.contains("↑2200 ↓220"), "三次用量求和: {text}");
    let ids: Vec<&str> = frame.hits().iter().map(|hit| hit.id.as_str()).collect();
    assert!(
        ids.contains(&chat_id(&session, "copy:t-1").as_str()),
        "复制始终锚组首: {ids:?}"
    );
    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: chat_id(&session, "copy:t-1"),
            action: None,
            count: 1,
        },
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::Copy(text)] if text == "先看看\n\n中途\n\n完成"),
        "复制整条链的正文: {actions:?}"
    );
}

#[test]
fn a_feedback_wait_hides_the_footer_until_the_next_turn_speaks() {
    let mut shell = shell(full_caps().with(caps::SESSIONS_FORK));
    let (session, mut seq, _) = seed_awaiting_rcip_chain(&mut shell);
    let mut ui = chat_ui(&shell);

    // 新回合先开跑、用户消息还没到：这时还分不清是回灌还是真人，
    // 落款必须继续压着，不能闪出来
    let second = TurnId::new("t-2");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: second.clone(),
        },
    );
    let started = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(
        !started.contains('⧉'),
        "新回合起步时仍然不画落款: {started}"
    );

    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: second,
            text: "换一版".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let released = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert_eq!(
        released.matches('⧉').count(),
        1,
        "真人续话后落款回到组末: {released}"
    );
    assert!(
        released.contains("↑1000 ↓100"),
        "用量仍是原回合的: {released}"
    );
}

/// 一条用户回合 + 一个宿主调用，回灌已送出；返回会话、下一个事件序号与调用结果
fn seed_awaiting_rcip_chain(shell: &mut Shell) -> (SessionId, u64, CallResult) {
    let session = SessionId::new("s-chain");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "回灌链".to_owned(),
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
    let first = TurnId::new("t-1");
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: first.clone(),
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: first.clone(),
            text: "先画一版".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: first.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: "先看看\n<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n"
                    .to_owned(),
            },
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn: first,
            usage: Some(Usage {
                input_tokens: 1_000,
                output_tokens: 100,
                cost_usd: None,
                ..Default::default()
            }),
            ended_at_ms: Some(1_794_567_480_000),
        },
    );
    let result = CallResult {
        tool: "echo".to_owned(),
        status: Status::Ok,
        text: "ok".to_owned(),
    };
    let reports = [HostCallResult {
        id: "t-1:0".to_owned(),
        result: result.clone(),
    }];
    shell.settle_host_calls(&session, &reports, Some(1_794_567_481_000));
    shell
        .submit_host_results(&session, &reports, None)
        .expect("反馈命令");
    (session, seq, result)
}

fn complete_rcip_chain(shell: &mut Shell, session: &SessionId, seq: &mut u64, result: &CallResult) {
    let second = TurnId::new("t-2");
    apply(
        shell,
        seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: second.clone(),
        },
    );
    apply(
        shell,
        seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: second.clone(),
            text: result_message([("t-1:0", result)]),
            delivery: PromptDelivery::FollowUp,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(*seq + 1);
    apply(
        shell,
        seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: second.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: "指南如下".to_owned(),
            },
        },
    );
    apply(
        shell,
        seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn: second,
            usage: Some(Usage {
                input_tokens: 2_000,
                output_tokens: 200,
                cost_usd: None,
                ..Default::default()
            }),
            ended_at_ms: Some(1_794_567_600_000),
        },
    );
}

#[test]
fn a_rcip_chain_waits_without_a_footer_then_carries_one_to_the_end() {
    let mut shell = shell(
        full_caps()
            .with(caps::SESSIONS_FORK)
            .with(caps::SESSIONS_REWIND),
    );
    let (session, mut seq, result) = seed_awaiting_rcip_chain(&mut shell);
    let mut ui = chat_ui(&shell);

    complete_rcip_chain(&mut shell, &session, &mut seq, &result);
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    let text = frame.snapshot().text();
    assert_eq!(text.matches('⧉').count(), 1, "整条链只有一个落款: {text}");
    assert!(text.contains("↑3000 ↓300"), "组内用量求和: {text}");

    let ids: Vec<&str> = frame.hits().iter().map(|hit| hit.id.as_str()).collect();
    assert!(
        ids.contains(&chat_id(&session, "copy:t-1").as_str()),
        "复制锚组首: {ids:?}"
    );
    assert!(
        ids.contains(&chat_id(&session, "fork:t-1").as_str()),
        "分叉锚组首: {ids:?}"
    );
    assert!(
        ids.contains(&chat_id(&session, "rewind:t-1").as_str()),
        "回退锚组首: {ids:?}"
    );

    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: chat_id(&session, "copy:t-1"),
            action: None,
            count: 1,
        },
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::Copy(text)] if text == "先看看\n\n指南如下"),
        "复制整组助手正文: {actions:?}"
    );

    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: chat_id(&session, "fork:t-1"),
            action: None,
            count: 1,
        },
    );
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Fork { session: target, at }]
                if target == &session && at == &TurnId::new("t-1")
        ),
        "分叉仍是组首用户回合: {actions:?}"
    );
}
