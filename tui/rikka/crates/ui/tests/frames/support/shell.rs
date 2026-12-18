//! Shell 与会话夹具

use super::prelude::*;
use super::ui::numbered_lines;

pub(crate) fn shell(capabilities: CapabilitySet) -> Shell {
    Shell::new(
        AdapterInfo {
            id: "mock".to_owned(),
            name: "Mock".to_owned(),
            version: "0.1.0".to_owned(),
        },
        capabilities.with_hard_deps(),
    )
}

/// 原样声明：阻断、降级与未知 id 用例从这里进
pub(crate) fn raw_shell(capabilities: CapabilitySet) -> Shell {
    Shell::new(
        AdapterInfo {
            id: "mock".to_owned(),
            name: "Mock".to_owned(),
            version: "0.1.0".to_owned(),
        },
        capabilities,
    )
}

/// 附着并在有分页请求时回一页空历史：含 `sessions.replay` 的能力集会真的发请求，
/// 不回包就会把后续实时事件一直缓冲在附着态
pub(crate) fn attach_and_settle(shell: &mut Shell, session: &SessionId) {
    let resume_from = shell
        .state
        .sessions
        .get(session)
        .map_or(Seq::ZERO, |entry| entry.last_seq);
    let commands = shell.attach(session).expect("attach");
    if let Some(request) = commands.first() {
        let meta = shell
            .state
            .sessions
            .get(session)
            .expect("session")
            .meta
            .clone();
        shell.apply_reply(AdapterReplyEnvelope {
            id: request.id,
            reply: AdapterReply::History {
                session: meta,
                events: Vec::new(),
                next_cursor: None,
            },
        });
        // 空历史页把 last_seq 拉回 0；夹具后续的实时事件从原序号继续，
        // 不还原的话会被当成缺口再触发一次分页
        if let Some(entry) = shell.state.sessions.get_mut(session) {
            entry.last_seq = resume_from;
        }
    }
}

pub(crate) fn full_caps() -> CapabilitySet {
    caps_without_interrupt().with(caps::SESSIONS_INTERRUPT)
}
pub(crate) fn caps_without_interrupt() -> CapabilitySet {
    CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND)
        .with(caps::PROMPT_DELIVERY)
        .with(caps::CHAT_TOOLS)
        .with(caps::SESSIONS_LIST)
        .with(caps::SESSIONS_CREATE)
        .with(caps::STATUS_FIELDS)
        .with(caps::STATUS_USAGE)
        .with(caps::TASKS_TODOS)
}

pub(crate) fn model_caps() -> CapabilitySet {
    full_caps()
        .with(caps::MODELS_LIST)
        .with(caps::MODELS_SWITCH)
}

pub(crate) fn replay_caps() -> CapabilitySet {
    full_caps().with(caps::SESSIONS_REPLAY)
}

pub(crate) fn goal_caps() -> CapabilitySet {
    full_caps().with(caps::GOAL_STATE).with(caps::GOAL_CONTROL)
}

pub(crate) fn agent_caps() -> CapabilitySet {
    full_caps()
        .with(caps::AGENTS_LIST)
        .with(caps::AGENTS_SWITCH)
}

pub(crate) fn permission_caps() -> CapabilitySet {
    full_caps().with(caps::INTERACTION_PERMISSION)
}

pub(crate) fn permission_state(mode: &str) -> PermissionState {
    PermissionState {
        mode: mode.to_owned(),
        modes: [
            ("readOnly", "Read only"),
            ("dontAsk", "Don't ask"),
            ("ask", "Ask"),
            ("auto", "Auto"),
            ("yolo", "YOLO"),
        ]
        .into_iter()
        .map(|(id, label)| PermissionMode {
            id: id.to_owned(),
            label: label.to_owned(),
            description: None,
        })
        .collect(),
    }
}

pub(crate) fn agents() -> Vec<AgentSpec> {
    vec![
        AgentSpec {
            id: "mock-build".to_owned(),
            label: "Build".to_owned(),
            description: Some("执行与修改".to_owned()),
            is_default: true,
        },
        AgentSpec {
            id: "mock-plan".to_owned(),
            label: "Plan".to_owned(),
            description: Some("只读规划".to_owned()),
            is_default: false,
        },
    ]
}

pub(crate) fn models() -> Vec<ModelSpec> {
    vec![
        ModelSpec {
            id: "mock-1".to_owned(),
            label: "Mock 1".to_owned(),
            provider: None,
            description: Some("快速".to_owned()),
            is_default: true,
            efforts: ["default", "low", "high"].map(str::to_owned).to_vec(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        },
        ModelSpec {
            id: "mock-2".to_owned(),
            label: "Mock 2".to_owned(),
            provider: None,
            description: Some("精确".to_owned()),
            is_default: false,
            efforts: Vec::new(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        },
    ]
}

pub(crate) fn apply(shell: &mut Shell, seq: &mut u64, event: AdapterEvent) {
    *seq += 1;
    shell.apply_event(EventNotification::session(Seq(*seq), event));
}

/// 带投递时刻的事件：泳道与行尾时间只认它
pub(crate) fn apply_at(shell: &mut Shell, seq: &mut u64, at_ms: u64, event: AdapterEvent) {
    *seq += 1;
    shell.apply_event(EventNotification::session(Seq(*seq), event).with_at_ms(Some(at_ms)));
}

/// 声明了事件时间戳的适配器
pub(crate) fn timed_caps() -> CapabilitySet {
    full_caps().with(caps::EVENTS_TIMESTAMP)
}

fn timed_delta(
    shell: &mut Shell,
    seq: &mut u64,
    session: &SessionId,
    turn: &TurnId,
    at_ms: u64,
    block: ContentBlock,
) {
    let next = Seq(*seq + 1);
    apply_at(
        shell,
        seq,
        at_ms,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block,
        },
    );
}

/// 一轮 10 秒的会话：思考 2→3.5s、工具 6→9s，供泳道与耗时验收
pub(crate) fn seed_timed_chat(shell: &mut Shell) -> SessionId {
    let session = SessionId::new("s-1");
    let mut seq = 0u64;
    apply_at(
        shell,
        &mut seq,
        0,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "计时对话".to_owned(),
                cwd: Some("C:/work/agent-tui".to_owned()),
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
    let turn = TurnId::new("t-1");
    apply_at(
        shell,
        &mut seq,
        1_000,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply_at(
        shell,
        &mut seq,
        1_000,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "给轨迹加时间".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    timed_delta(
        shell,
        &mut seq,
        &session,
        &turn,
        2_000,
        ContentBlock::Thinking {
            segment: "seg-1".to_owned(),
            text: "先看投影".to_owned(),
            elapsed_ms: None,
        },
    );
    timed_delta(
        shell,
        &mut seq,
        &session,
        &turn,
        3_500,
        ContentBlock::Thinking {
            segment: "seg-1".to_owned(),
            text: String::new(),
            elapsed_ms: Some(1_500),
        },
    );
    timed_delta(
        shell,
        &mut seq,
        &session,
        &turn,
        4_000,
        ContentBlock::Text {
            text: "时长从事件时刻来".to_owned(),
        },
    );
    timed_delta(
        shell,
        &mut seq,
        &session,
        &turn,
        6_000,
        ContentBlock::ToolCall {
            call_id: "c-1".to_owned(),
            name: "read".to_owned(),
            arguments: "{\"path\":\"src/lib.rs\"}".to_owned(),
            key_field: None,
        },
    );
    timed_delta(
        shell,
        &mut seq,
        &session,
        &turn,
        9_000,
        ContentBlock::ToolResult {
            call_id: "c-1".to_owned(),
            output: "ok".to_owned(),
            is_error: false,
        },
    );
    timed_delta(
        shell,
        &mut seq,
        &session,
        &turn,
        9_500,
        ContentBlock::Text {
            text: "泳道铺好了".to_owned(),
        },
    );
    apply_at(
        shell,
        &mut seq,
        11_000,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage: None,
            ended_at_ms: Some(11_000),
        },
    );
    session
}

pub(crate) fn seed_chat(shell: &mut Shell) -> SessionId {
    let session = SessionId::new("s-1");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "布局对话".to_owned(),
                cwd: Some("C:/work/agent-tui".to_owned()),
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::StatusFields {
            session: session.clone(),
            fields: vec![StatusField {
                id: "model".to_owned(),
                label: "model".to_owned(),
                value: "mock-1".to_owned(),
                tone: StatusTone::Accent,
                priority: 4,
            }],
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::Todos {
            session: session.clone(),
            todos: vec![TodoItem {
                id: "t-1".to_owned(),
                content: "画布局".to_owned(),
                status: TodoStatus::InProgress,
                active_form: None,
            }],
        },
    );
    attach_and_settle(shell, &session);
    let turn = TurnId::new("t-1");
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
            text: "你好，布局".to_owned(),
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
                text: "先定**骨架**。\n\n- 正文\n- 输入簇".to_owned(),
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
            block: ContentBlock::ToolCall {
                call_id: "c-1".to_owned(),
                name: "bash".to_owned(),
                arguments: "{\"cmd\":\"cargo test\"}".to_owned(),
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
                call_id: "c-1".to_owned(),
                output: "ok".to_owned(),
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
            usage: Some(Usage {
                input_tokens: 12,
                output_tokens: 34,
                cost_usd: None,
                ..Default::default()
            }),
        },
    );
    session
}

/// 会话屏的常用起点：两个工作区、标题与删除能力齐备
pub(crate) fn sessions_shell() -> Shell {
    sessions_shell_with(
        full_caps()
            .with(caps::SESSIONS_TITLE)
            .with(caps::SESSIONS_DELETE),
    )
}

pub(crate) fn sessions_shell_with(capabilities: CapabilitySet) -> Shell {
    let mut shell = shell(capabilities);
    seed_chat(&mut shell);
    let mut seq = next_seq(&shell, &SessionId::new("s-1"));
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: SessionId::new("s-2"),
                title: "另一个会话".to_owned(),
                cwd: Some("C:/work/docs".to_owned()),
                status: SessionStatus::Idle,
                updated_at_ms: 2,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell
}

/// 会话当前事件序号：声明了 replay 时，硬编码的大跨度序号会被当成缺口
pub(crate) fn next_seq(shell: &Shell, session: &SessionId) -> u64 {
    shell
        .state
        .sessions
        .get(session)
        .map_or(0, |entry| entry.last_seq.0)
}

pub(crate) fn working(shell: &mut Shell) {
    let mut seq = next_seq(shell, &SessionId::new("s-1"));
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionUpdated {
            meta: SessionMeta {
                id: SessionId::new("s-1"),
                title: "布局对话".to_owned(),
                cwd: Some("C:/work/agent-tui".to_owned()),
                status: SessionStatus::Working,
                updated_at_ms: 1,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
}

/// 会话在等用户应答（审批、提问）：仍算运行中
pub(crate) fn waiting(shell: &mut Shell) {
    let mut seq = next_seq(shell, &SessionId::new("s-1"));
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionUpdated {
            meta: SessionMeta {
                id: SessionId::new("s-1"),
                title: "布局对话".to_owned(),
                cwd: Some("C:/work/agent-tui".to_owned()),
                status: SessionStatus::Waiting,
                updated_at_ms: 1,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
}

/// 追加若干回合，把正文撑过一屏
pub(crate) fn grow_chat(shell: &mut Shell, session: &SessionId, turns: usize, lines: usize) {
    let mut seq = next_seq(shell, session);
    for index in 0..turns {
        let turn = TurnId::new(format!("t-grow-{index}"));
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
                block: ContentBlock::Text {
                    text: numbered_lines(lines),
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
    }
}

/// 补一个工具回合：调用、结果与收尾，供卡面、展开与滚动用例复用
pub(crate) fn push_tool_turn(
    shell: &mut Shell,
    seq: &mut u64,
    session: &SessionId,
    turn_id: &str,
    call_id: &str,
    output: &str,
) {
    let turn = TurnId::new(turn_id);
    apply(
        shell,
        seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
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
            block: ContentBlock::ToolCall {
                call_id: call_id.to_owned(),
                name: "bash".to_owned(),
                arguments: "{\"cmd\":\"run\"}".to_owned(),
                key_field: None,
            },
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
            block: ContentBlock::ToolResult {
                call_id: call_id.to_owned(),
                output: output.to_owned(),
                is_error: false,
            },
        },
    );
    apply(
        shell,
        seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn,
            usage: None,
        },
    );
}

/// 一轮里带一次 RCIP 宿主调用：正文、包裹、收尾正文
/// 宿主调用会话；`completed` 为假时回合失败，调用停在未送达
pub(crate) fn seed_host_call_chat(shell: &mut Shell, completed: bool) -> SessionId {
    seed_host_call_with_body(shell, "hi", completed)
}

/// 正文可换的版本：展开态要验多行载荷
pub(crate) fn seed_host_call_with_body(
    shell: &mut Shell,
    body: &str,
    completed: bool,
) -> SessionId {
    seed_host_call_with_tool(shell, "echo", body, completed)
}

/// 工具名可换：媒体类型的工具名要和 app 下发的目录对上
pub(crate) fn seed_host_call_with_tool(
    shell: &mut Shell,
    tool: &str,
    body: &str,
    completed: bool,
) -> SessionId {
    seed_host_text(
        shell,
        &format!(
            "画好了\n<｜rcip_start｜>\n<｜{tool}_start｜>\n{body}\n<｜{tool}_end｜>\n<｜rcip_end｜>\n"
        ),
        completed,
    )
}

/// 原样送一段助手正文：未闭合的包裹要靠它造
pub(crate) fn seed_host_text(shell: &mut Shell, text: &str, completed: bool) -> SessionId {
    let session = SessionId::new("s-1");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "宿主调用".to_owned(),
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
    let turn = TurnId::new("t-1");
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
            text: "画个图".to_owned(),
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
                text: text.to_owned(),
            },
        },
    );
    apply(
        shell,
        &mut seq,
        if completed {
            AdapterEvent::TurnCompleted {
                ended_at_ms: None,
                session: session.clone(),
                turn,
                usage: None,
            }
        } else {
            AdapterEvent::TurnFailed {
                ended_at_ms: None,
                session: session.clone(),
                turn,
                error: tui_model::AdapterError {
                    code: tui_model::ErrorCode::Internal,
                    message: "boom".to_owned(),
                    retryable: false,
                    session: None,
                    turn: None,
                },
            }
        },
    );
    session
}

/// 历史回放的宿主调用会话：回合已收尾，但调用从未在本进程交付
pub(crate) fn seed_replayed_host_call_chat(shell: &mut Shell) -> SessionId {
    let session = SessionId::new("s-1");
    let turn = TurnId::new("t-1");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "回放调用".to_owned(),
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
    let mut requests = shell.attach(&session).expect("attach");
    let attach = requests.remove(0);
    shell.apply_reply(AdapterReplyEnvelope {
        id: attach.id,
        reply: AdapterReply::History {
            session: SessionMeta {
                id: session.clone(),
                title: "回放调用".to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
            events: vec![
                ReplayEvent {
                    at_ms: None,
                    seq: Seq(2),
                    event: AdapterEvent::TurnStarted {
                        session: session.clone(),
                        turn: turn.clone(),
                    },
                },
                ReplayEvent {
                    at_ms: None,
                    seq: Seq(3),
                    event: AdapterEvent::ContentDelta {
                        session: session.clone(),
                        turn: turn.clone(),
                        seq: Seq(3),
                        block: ContentBlock::Text {
                            text: "画好了\n<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n"
                                .to_owned(),
                        },
                    },
                },
                ReplayEvent {
                    at_ms: None,
                    seq: Seq(4),
                    event: AdapterEvent::TurnCompleted {
                        session: session.clone(),
                        turn,
                        usage: None,
                        ended_at_ms: None,
                    },
                },
            ],
            next_cursor: None,
        },
    });
    session
}

/// 声明了上下文注入的适配器
pub(crate) fn injected_caps() -> CapabilitySet {
    full_caps().with(caps::CONTEXT_INJECT)
}

/// 一条系统提示词 + 一段上下文注入的会话
pub(crate) fn seed_injected_chat(shell: &mut Shell) -> SessionId {
    let session = SessionId::new("s-1");
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "注入对话".to_owned(),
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
    apply(
        shell,
        &mut seq,
        AdapterEvent::SystemPrompt {
            session: session.clone(),
            text: "You are the mock coding agent.\nKeep diffs small.".to_owned(),
        },
    );
    attach_and_settle(shell, &session);
    let turn = TurnId::new("t-1");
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
            text: "看看注入".to_owned(),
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
            block: ContentBlock::Context {
                source: "system_reminder".to_owned(),
                text: "<system-reminder>先读投影</system-reminder>".to_owned(),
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
            block: ContentBlock::Text {
                text: "注入只进轨迹".to_owned(),
            },
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage: None,
            ended_at_ms: None,
        },
    );
    session
}
