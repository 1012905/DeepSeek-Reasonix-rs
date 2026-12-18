//! 每个脚本的执行体：确定性地发内容、UI 请求与收尾事件

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde_json::json;
use tui_model::{
    AdapterError, AdapterEvent, BlobRef, ContentBlock, DiffStatus, ErrorCode, GoalPhase,
    GoalProgress, GoalState, RequestKind, SessionId, SubagentStatus, TurnId,
};

use crate::Config;

use super::super::fixtures::{
    GRADIENT_PNG, PIXEL_PNG, approval_options, fixture_blob, form_fields, mock_status_fields,
    mock_subagents, mock_todos, plan_options, question_options, trajectory_contexts,
};
use super::super::state::State;
use super::super::writer::Writer;
use super::emit::{
    complete_turn, complete_turn_at, emit_content, emit_content_at, emit_session_event, fail_turn,
    request_turn,
};
use super::{Script, echo_text};

/// 脚本直接声明耗时：mock 不真的等，也不让前端自己掐表
const MOCK_THINKING_MS: u64 = 10_000;

pub(super) fn echo(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

pub(super) fn tool(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::ToolCall {
            call_id: format!("call-{}", turn.as_str()),
            name: "mock.echo".to_owned(),
            arguments: json!({ "text": text }).to_string(),
            key_field: None,
        },
    ) {
        return;
    }
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::ToolResult {
            call_id: format!("call-{}", turn.as_str()),
            output: "mock tool ok".to_owned(),
            is_error: false,
        },
    ) {
        return;
    }
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

/// 过程帧脚本：同一张卡连发两帧进度，最后才给终态。折叠行先跟进度走，终态到达才收尾
pub(super) fn progress(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    let call_id = format!("call-progress-{}", turn.as_str());
    let mut blocks = vec![ContentBlock::ToolCall {
        call_id: call_id.clone(),
        name: "mock.scan".to_owned(),
        arguments: json!({ "path": text }).to_string(),
        key_field: Some("path".to_owned()),
    }];
    for step in ["扫描 1 / 3", "扫描 3 / 3"] {
        blocks.push(ContentBlock::ToolProgress {
            call_id: call_id.clone(),
            text: step.to_owned(),
        });
    }
    blocks.push(ContentBlock::ToolResult {
        call_id: call_id.clone(),
        output: "扫描完成，共 3 项".to_owned(),
        is_error: false,
    });
    for block in blocks {
        if !emit_content(state, pause, writer, config, session, turn, block) {
            return;
        }
    }
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

/// 子代理树脚本：声明归属，把两步工具挂在父卡下，再用过程帧刷新折叠行
pub(super) fn subagent_tree(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    let parent = format!("call-tree-{}", turn.as_str());
    let agent = format!("sub-{}", turn.as_str());
    let steps = [
        ("1", "list", json!({ "path": "C:\\Users\\rikka" })),
        ("2", "read", json!({ "path": "README.md" })),
    ];
    let mut blocks = vec![
        ContentBlock::ToolCall {
            call_id: parent.clone(),
            name: "subagent".to_owned(),
            arguments: json!({ "description": text }).to_string(),
            key_field: Some("description".to_owned()),
        },
        ContentBlock::Subagent {
            id: agent.clone(),
            parent_call_id: Some(parent.clone()),
        },
    ];
    for (index, name, arguments) in &steps {
        blocks.push(ContentBlock::Delegated {
            delegate: agent.clone(),
            block: Box::new(ContentBlock::ToolCall {
                call_id: format!("{parent}-{index}"),
                name: (*name).to_owned(),
                arguments: arguments.to_string(),
                key_field: Some("path".to_owned()),
            }),
        });
        blocks.push(ContentBlock::Delegated {
            delegate: agent.clone(),
            block: Box::new(ContentBlock::ToolResult {
                call_id: format!("{parent}-{index}"),
                output: format!("{name} 完成"),
                is_error: false,
            }),
        });
    }
    blocks.push(ContentBlock::ToolProgress {
        call_id: parent.clone(),
        text: "读取 AGENTS.md · 第 3 步".to_owned(),
    });
    blocks.push(ContentBlock::ToolResult {
        call_id: parent.clone(),
        output: "子代理结论：桌面共 9 个项目".to_owned(),
        is_error: false,
    });
    for block in blocks {
        if !emit_content(state, pause, writer, config, session, turn, block) {
            return;
        }
    }
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

pub(super) fn diff(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    let call_id = format!("call-diff-{}", turn.as_str());
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::ToolCall {
            call_id: call_id.clone(),
            name: "mock.edit".to_owned(),
            arguments: json!({ "path": "mock.txt" }).to_string(),
            key_field: Some("path".to_owned()),
        },
    ) {
        return;
    }
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::ToolResult {
            call_id: call_id.clone(),
            output: "edited 2 files".to_owned(),
            is_error: false,
        },
    ) {
        return;
    }
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::Diff {
            call_id: Some(call_id.clone()),
            path: "mock.txt".to_owned(),
            patch: "@@ -1,2 +1,2 @@\n-old\n+new\n keep\n".to_owned(),
            status: DiffStatus::Modified,
            additions: Some(1),
            deletions: Some(1),
        },
    ) {
        return;
    }
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::Diff {
            call_id: Some(call_id),
            path: "mock-new.txt".to_owned(),
            patch: "@@ -0,0 +1,2 @@\n+alpha\n+beta\n".to_owned(),
            status: DiffStatus::Added,
            additions: Some(2),
            deletions: Some(0),
        },
    ) {
        return;
    }
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn image(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
    large: bool,
) {
    let blob = if large {
        fixture_blob("blob-gradient", "gradient.png", GRADIENT_PNG)
    } else {
        fixture_blob("blob-pixel", "pixel.png", PIXEL_PNG)
    };
    let bytes = if large { GRADIENT_PNG } else { PIXEL_PNG };
    if let Some(entry) = state.lock().unwrap().sessions.get_mut(session) {
        entry.store_blob(&blob, bytes.to_vec());
    }
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::Image {
            blob,
            call_id: None,
        },
    ) {
        return;
    }
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

/// 上行附件：把第一张附件回显成图片块，再照常回显正文
#[allow(clippy::too_many_arguments)]
pub(super) fn image_input(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
    attachments: &[BlobRef],
) {
    for blob in attachments.iter().take(1) {
        if !emit_content(
            state,
            pause,
            writer,
            config,
            session,
            turn,
            ContentBlock::Image {
                blob: blob.clone(),
                call_id: None,
            },
        ) {
            return;
        }
    }
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

/// 工具读图：调用、结果与图片共用同一个 `call_id`，视图会把图排进卡片
#[allow(clippy::too_many_arguments)]
pub(super) fn tool_image(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    let call_id = format!("call-{}", turn.as_str());
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::ToolCall {
            call_id: call_id.clone(),
            name: "mock.read".to_owned(),
            arguments: json!({ "path": "pixel.png" }).to_string(),
            key_field: Some("path".to_owned()),
        },
    ) {
        return;
    }
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::ToolResult {
            call_id: call_id.clone(),
            output: "Image read successfully".to_owned(),
            is_error: false,
        },
    ) {
        return;
    }
    let blob = fixture_blob("blob-pixel", "pixel.png", PIXEL_PNG);
    if let Some(entry) = state.lock().unwrap().sessions.get_mut(session) {
        entry.store_blob(&blob, PIXEL_PNG.to_vec());
    }
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::Image {
            blob,
            call_id: Some(call_id),
        },
    ) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

pub(super) fn thinking(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::Thinking {
            segment: format!("{turn}:thinking"),
            text: format!("thinking about {text}"),
            elapsed_ms: None,
        },
    ) {
        return;
    }
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    // 收尾帧故意排在正文之后：适配器就是这么发的，前端不能靠位置猜归属
    if !emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::Thinking {
            segment: format!("{turn}:thinking"),
            text: String::new(),
            elapsed_ms: Some(MOCK_THINKING_MS),
        },
    ) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

/// 固定时间线：模型的读、工具的执行、再次成文各占一段，供泳道与耗时验收
///
/// 时刻从回合开始往后推，不按真实墙钟等待；步骤之间的间隔是脚本的一部分
pub(super) fn trajectory(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    let base = super::super::now_ms();
    let segment = format!("{turn}:thinking");
    let contexts = trajectory_contexts();
    let steps: [(u64, ContentBlock); 8] = [
        (
            base,
            ContentBlock::Context {
                source: contexts[0].0.clone(),
                text: contexts[0].1.clone(),
            },
        ),
        (
            base + 1_000,
            ContentBlock::Thinking {
                segment: segment.clone(),
                text: "先看投影，再定泳道".to_owned(),
                elapsed_ms: None,
            },
        ),
        (
            base + 2_500,
            ContentBlock::Thinking {
                segment,
                text: String::new(),
                elapsed_ms: Some(1_500),
            },
        ),
        (
            base + 3_000,
            ContentBlock::Text {
                text: "轨迹屏只读投影，时长从事件时刻来。".to_owned(),
            },
        ),
        (
            base + 4_000,
            ContentBlock::Context {
                source: contexts[1].0.clone(),
                text: contexts[1].1.clone(),
            },
        ),
        (
            base + 5_000,
            ContentBlock::ToolCall {
                call_id: format!("{turn}-c-1"),
                name: "read".to_owned(),
                arguments: json!({ "path": "crates/ui/src/trajectory/mod.rs" }).to_string(),
                key_field: Some("path".to_owned()),
            },
        ),
        (
            base + 8_000,
            ContentBlock::ToolResult {
                call_id: format!("{turn}-c-1"),
                output: "行表、选中与展开都在这里".to_owned(),
                is_error: false,
            },
        ),
        (
            base + 9_000,
            ContentBlock::Text {
                text: format!("三段泳道就这样铺开：{text}"),
            },
        ),
    ];
    for (at_ms, block) in steps {
        if !emit_content_at(state, pause, writer, config, session, turn, block, at_ms) {
            return;
        }
    }
    complete_turn_at(state, writer, session, turn, text, base + 10_000);
}

/// 正文里写一个 RCIP 包裹：前端把它落成宿主调用，回合结束后执行并回灌
pub(super) fn rcip(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    let body = "好，我来试一次宿主能力。\n<｜rcip_start｜>\n<｜echo_start｜>\nRCIP 回路已连通\n<｜echo_end｜>\n<｜rcip_end｜>\n";
    if !echo_text(state, pause, writer, config, session, turn, body) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

/// 收到回灌的结果消息：说明回路闭合，别再发包裹，否则会一直转
pub(super) fn rcip_result(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    let body = "宿主把结果送回来了，回路是通的。\n";
    if !echo_text(state, pause, writer, config, session, turn, body) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

/// 宿主 SVG：发一次 `svg_viewer`，宿主渲染成图；成功即回合终点，失败才由 `rcip_result` 收尾
pub(super) fn svg(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    let body = "画一个进度条。\n<｜rcip_start｜>\n<｜svg_viewer_start｜>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"320\" height=\"48\" viewBox=\"0 0 320 48\">\n  <rect x=\"0\" y=\"16\" width=\"320\" height=\"16\" rx=\"8\" fill=\"currentColor\" opacity=\"0.15\"/>\n  <rect x=\"0\" y=\"16\" width=\"192\" height=\"16\" rx=\"8\" fill=\"#3b82f6\"/>\n  <text x=\"0\" y=\"10\" font-family=\"sans-serif\" font-size=\"12\" fill=\"currentColor\">进度 60%</text>\n</svg>\n<｜svg_viewer_end｜>\n<｜rcip_end｜>\n";
    if !echo_text(state, pause, writer, config, session, turn, body) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

/// 多智能体：派遣一个子代理；子会话按普通 echo 脚本跑，完成后事件会回注到这里
pub(super) fn orch(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    // 派遣缺省落在调用者 cwd：显式带上适配器进程的当前目录，测试不依赖会话元数据
    let cwd = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    let args = json!({ "prompt": "echo 子会话开工", "cwd": cwd });
    let body = format!(
        "派一个子代理去看看。\n<｜rcip_start｜>\n<｜agent_spawn_start｜>\n{args}\n<｜agent_spawn_end｜>\n<｜rcip_end｜>\n"
    );
    if !echo_text(state, pause, writer, config, session, turn, &body) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

/// 收到多智能体事件：回一句，再调一次 `agent_list` 确认拓扑
pub(super) fn orch_event(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    let body = "收到子代理的状态变化。\n<｜rcip_start｜>\n<｜agent_list_start｜>\n{\"scope\":\"children\"}\n<｜agent_list_end｜>\n<｜rcip_end｜>\n";
    if !echo_text(state, pause, writer, config, session, turn, body) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

pub(super) fn notice(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    emit_session_event(
        state,
        writer,
        session,
        AdapterEvent::Notice {
            session: Some(session.clone()),
            code: "mock.notice".to_owned(),
            params: BTreeMap::from([("text".to_owned(), text.to_owned())]),
        },
    );
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

pub(super) fn fail(state: &Arc<Mutex<State>>, writer: &Writer, session: &SessionId, turn: &TurnId) {
    fail_turn(
        state,
        writer,
        session,
        turn,
        AdapterError {
            code: ErrorCode::ToolFailed,
            message: "mock tool failed".to_owned(),
            retryable: true,
            session: Some(session.clone()),
            turn: Some(turn.clone()),
        },
    );
}

pub(super) fn slow(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    for index in 0..20 {
        if !emit_content(
            state,
            pause,
            writer,
            config,
            session,
            turn,
            ContentBlock::Text {
                text: format!("{text}#{index}"),
            },
        ) {
            return;
        }
    }
    complete_turn(state, writer, session, turn, text);
}

pub(super) fn cancel(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    for index in 0..40 {
        if !emit_content(
            state,
            pause,
            writer,
            config,
            session,
            turn,
            ContentBlock::Text {
                text: format!("{text}#{index}"),
            },
        ) {
            return;
        }
    }
    complete_turn(state, writer, session, turn, text);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn request(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
    script: Script,
) {
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    let (kind, title, body, options, fields, timeout) = match script {
        Script::Approval => (
            RequestKind::Approval,
            "Approve mock tool",
            "Allow the mock tool to run?",
            approval_options(),
            Vec::new(),
            Duration::from_secs(30),
        ),
        Script::ApprovalTimeout => (
            RequestKind::Approval,
            "Approve mock tool",
            "This request expires quickly.",
            approval_options(),
            Vec::new(),
            Duration::from_millis(100),
        ),
        Script::Question => (
            RequestKind::Question,
            "Mock question",
            "Pick a mock answer.",
            question_options(),
            Vec::new(),
            Duration::from_secs(30),
        ),
        Script::Form => (
            RequestKind::Form,
            "Mock form",
            "Fill the mock fields.",
            Vec::new(),
            form_fields(),
            Duration::from_secs(30),
        ),
        _ => (
            RequestKind::PlanReview,
            "Review mock plan",
            "Approve or revise this plan.",
            plan_options(),
            Vec::new(),
            Duration::from_secs(30),
        ),
    };
    request_turn(
        state, pause, writer, session, turn, kind, title, body, options, fields, timeout,
    );
}

pub(super) fn status(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    emit_session_event(
        state,
        writer,
        session,
        AdapterEvent::StatusFields {
            session: session.clone(),
            fields: mock_status_fields(),
        },
    );
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    complete_turn(state, writer, session, turn, text);
}

pub(super) fn todo(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    emit_session_event(
        state,
        writer,
        session,
        AdapterEvent::Todos {
            session: session.clone(),
            todos: mock_todos(false),
        },
    );
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    emit_session_event(
        state,
        writer,
        session,
        AdapterEvent::Todos {
            session: session.clone(),
            todos: mock_todos(true),
        },
    );
    complete_turn(state, writer, session, turn, text);
}

pub(super) fn subagent(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) {
    emit_session_event(
        state,
        writer,
        session,
        AdapterEvent::Subagents {
            session: session.clone(),
            subagents: mock_subagents(SubagentStatus::Running),
        },
    );
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    emit_session_event(
        state,
        writer,
        session,
        AdapterEvent::Subagents {
            session: session.clone(),
            subagents: mock_subagents(SubagentStatus::Completed),
        },
    );
    complete_turn(state, writer, session, turn, text);
}

/// 目标脚本：轮次形态走 active → blocked → complete，预算形态走 active → complete。
/// 阶段切换发生在同一回合里，前端要能只按快照覆盖，不做推断。
/// 注入提示词和真实适配器一样落成 `context` 块，正文里不算用户发言
#[allow(clippy::too_many_arguments)]
pub(super) fn goal(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
    budget: bool,
) {
    emit_content(
        state,
        pause,
        writer,
        config,
        session,
        turn,
        ContentBlock::Context {
            source: tui_model::SOURCE_GOAL.to_owned(),
            text: "继续推进目标：把 goal 契约从我这边收掉".to_owned(),
        },
    );
    let progress = if budget {
        GoalProgress::Budget {
            tokens_used: 12_300,
            token_budget: Some(50_000),
            time_used_s: Some(252),
        }
    } else {
        GoalProgress::Rounds {
            started: 3,
            max: Some(50),
        }
    };
    let snapshot = |phase: GoalPhase, reason: Option<&str>| AdapterEvent::Goal {
        session: session.clone(),
        goal: Some(GoalState {
            id: "goal-script".to_owned(),
            objective: "把 goal 契约从我这边收掉".to_owned(),
            phase,
            label: None,
            reason: reason.map(str::to_owned),
            progress: Some(progress),
        }),
    };

    emit_session_event(state, writer, session, snapshot(GoalPhase::Active, None));
    if !budget {
        emit_session_event(
            state,
            writer,
            session,
            snapshot(GoalPhase::Blocked, Some("额度不够再跑一轮")),
        );
    }
    if !echo_text(state, pause, writer, config, session, turn, text) {
        return;
    }
    emit_session_event(
        state,
        writer,
        session,
        snapshot(GoalPhase::Complete, Some("目标达成")),
    );
    complete_turn(state, writer, session, turn, text);
}
