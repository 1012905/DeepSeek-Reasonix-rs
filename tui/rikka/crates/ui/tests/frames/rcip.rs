//! 能力说明注入：命令落到 app、草稿保留、帮助页的能力门禁，以及说明在正文里的样子

use tui_rcip::{CallResult, Registry, Status, brief_with, result_message};

use crate::support::*;

/// 一个空会话：测试自己往上叠回合
fn seed_empty(shell: &mut Shell) -> (SessionId, u64) {
    let session = SessionId::new("s-1");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "画图".to_owned(),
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
    shell.attach(&session).expect("attach");
    (session, seq)
}

/// 一整轮：一条用户提示词、一句回复、收尾
fn turn_with(
    shell: &mut Shell,
    session: &SessionId,
    seq: &mut u64,
    id: &str,
    user: String,
    reply: &str,
) {
    let turn = TurnId::new(id);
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
            text: user,
            delivery: PromptDelivery::Steer,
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
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: reply.to_owned(),
            },
        },
    );
    apply(
        shell,
        seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage: None,
            ended_at_ms: None,
        },
    );
}

#[test]
fn the_protocol_brief_folds_into_one_line_and_keeps_the_request() {
    let mut shell = shell(full_caps());
    let (session, mut seq) = seed_empty(&mut shell);
    turn_with(
        &mut shell,
        &session,
        &mut seq,
        "t-1",
        brief_with(&Registry::default(), "画一张 TCP 握手图"),
        "开始画",
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("↳ 上下文注入：RCIP 基本信息"), "{text}");
    assert!(
        !text.contains("rcip_brief_start"),
        "协议原文不进正文: {text}"
    );
    assert!(
        text.contains("▌ 画一张 TCP 握手图"),
        "随行要求仍是普通用户消息: {text}"
    );
    // 说明与随行要求是两条记录，中间空一行
    let rows: Vec<&str> = snapshot.rows.iter().map(|row| row.text.as_str()).collect();
    let at = rows
        .iter()
        .position(|row| row.contains("上下文注入"))
        .expect("注入行");
    assert!(
        is_blank_content(rows[at + 1]),
        "注入行后要空一行: {:?}",
        rows.get(at + 1)
    );
    assert!(
        rows[at + 2].contains("▌ 画一张 TCP 握手图"),
        "空行之后才是随行要求: {:?}",
        rows.get(at + 2)
    );
}

#[test]
fn the_time_context_folds_into_one_line_and_keeps_the_message() {
    let mut shell = shell(full_caps());
    let (session, mut seq) = seed_empty(&mut shell);
    let time = tui_rcip::time_context("2026-12-06T16:11:57+08:00[Asia/Shanghai]");
    turn_with(
        &mut shell,
        &session,
        &mut seq,
        "t-1",
        format!("{time}\n画个图"),
        "开始画",
    );

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("↳ 上下文注入：系统时间"), "{text}");
    assert!(
        !text.contains("system-reminder"),
        "注入原文不进正文: {text}"
    );
    assert!(text.contains("▌ 画个图"), "用户正文保持干净: {text}");
}

#[test]
fn the_host_event_folds_into_one_line_without_a_user_message() {
    let mut shell = shell(full_caps());
    let (session, mut seq) = seed_empty(&mut shell);
    let event = tui_rcip::orch_event_message("多智能体事件：\n- 子会话 s-2 回合 t-1 完成");
    turn_with(&mut shell, &session, &mut seq, "t-1", event, "收到");

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("↳ 上下文注入：多智能体事件"), "{text}");
    assert!(
        !text.contains("system-reminder"),
        "注入原文不进正文: {text}"
    );
    assert!(!text.contains("▌"), "事件不是用户消息: {text}");
    assert!(text.contains("收到"), "{text}");
}

#[test]
fn clicking_the_injection_line_shows_the_raw_brief() {
    let mut shell = shell(full_caps());
    let (session, mut seq) = seed_empty(&mut shell);
    turn_with(
        &mut shell,
        &session,
        &mut seq,
        "t-1",
        brief_with(&Registry::default(), ""),
        "明白",
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let before = frame.snapshot().text();
    assert!(!before.contains("rcip_brief_start"), "{before}");
    let hit = row_hits(&frame, &s1("note:"))
        .into_iter()
        .last()
        .expect("注入行要登记命中区");

    ui.dispatch(&shell.state, &[click_once(&hit)]);
    let after = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        after.contains("rcip_brief_start"),
        "展开后铺信封原文: {after}"
    );
    assert!(after.contains("NOTE：以下由系统自动发送"), "{after}");
}

#[test]
fn a_host_result_envelope_stays_out_of_the_transcript() {
    let mut shell = shell(full_caps());
    let (session, mut seq) = seed_empty(&mut shell);
    let result = result_message([(
        "t-1:0",
        &CallResult {
            tool: "echo".to_owned(),
            status: Status::Ok,
            text: "回路是通的".to_owned(),
        },
    )]);
    turn_with(&mut shell, &session, &mut seq, "t-1", result, "继续");

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(
        !text.contains("rcip_result_start"),
        "信封原文不进正文: {text}"
    );
    assert!(
        !text.contains("上下文注入"),
        "工具结果不是注入，不画注入入口: {text}"
    );
    assert!(text.contains("继续"), "回复照常显示: {text}");
}

#[test]
fn the_capability_command_reaches_the_app_as_a_brief() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("/rikkatui 画个图")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    // 前端接受前草稿不清：发送失败时用户还能改
    assert_eq!(ui.draft_text(&session), Some("/rikkatui 画个图"));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::RcipBrief { session: target, text, delivery: PromptDelivery::Steer }]
                if target == &session && text == "画个图"
        ),
        "{actions:?}"
    );
}

#[test]
fn the_capability_command_is_offered_where_a_prompt_can_be_sent() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in ['/', 'r', 'i', 'k'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 100).snapshot().text();
    assert!(text.contains("/rikkatui"), "{text}");
}

/// 落地页没有会话，但能开新会话：命令照样进候选
#[test]
fn the_capability_command_is_offered_on_the_launchpad() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in ['/', 'r', 'i', 'k'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 100).snapshot().text();
    assert!(text.contains("/rikkatui"), "{text}");
}

/// 落地页提交 `/rikkatui`：说明并进首句，等会话建好一起发
#[test]
fn the_capability_command_rides_on_the_first_prompt() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("/rikkatui 画个图")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::StartPrompt { text, brief: true, .. }] if text == "画个图"
        ),
        "{actions:?}"
    );
}

#[test]
fn help_lists_the_capability_command_only_when_prompts_can_be_sent() {
    let ready = shell(full_caps());
    let mut ui = Ui::new();
    ui.show(Screen::Help);
    let text = render(&mut ui, &ready, 100, 32, 0).snapshot().text();
    assert!(text.contains("/rikkatui"), "{text}");

    // 只有 chat.stream 的适配器发不出提示词，注入没有通道
    let gated = shell(CapabilitySet::new().with(caps::CHAT_STREAM));
    let mut ui = Ui::new();
    ui.show(Screen::Help);
    let text = render(&mut ui, &gated, 100, 32, 0).snapshot().text();
    assert!(!text.contains("/rikkatui"), "{text}");
}
