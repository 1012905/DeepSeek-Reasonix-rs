//! 回合执行：脚本选择、等待/暂停、内容发射与队列收尾

mod emit;
mod script;

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tui_model::{
    AdapterEvent, BlobRef, ContentBlock, PromptDelivery, SessionId, SessionMeta, SessionStatus,
    TurnId, caps,
};

use crate::Config;

use super::now_ms;
use super::state::{State, is_cancelled};
use super::writer::Writer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Script {
    Echo,
    Tool,
    Diff,
    Image,
    ImageLarge,
    ImageInput,
    ToolImage,
    Thinking,
    Notice,
    Fail,
    Slow,
    Cancel,
    Approval,
    ApprovalTimeout,
    Question,
    Plan,
    Form,
    Status,
    Todo,
    Subagent,
    SubagentTree,
    Progress,
    Goal,
    GoalBudget,
    Trajectory,
    Rcip,
    RcipResult,
    Svg,
    Orch,
    OrchEvent,
}

impl Script {
    pub(super) fn parse(text: &str) -> Self {
        let text = text.trim_start();
        // 多智能体事件信封带空格，不能按首词认
        if text.starts_with(tui_rcip::ORCH_START) {
            return Self::OrchEvent;
        }
        // 阻塞交付把结果与多智能体事件合成一条：带事件段的按事件唤醒处理
        if text.starts_with(tui_rcip::RESULT_START) {
            return if text.contains(tui_rcip::ORCH_START) {
                Self::OrchEvent
            } else {
                Self::RcipResult
            };
        }
        match text.split_whitespace().next().unwrap_or("") {
            "tool" => Self::Tool,
            "diff" => Self::Diff,
            "image" => Self::Image,
            "image-large" => Self::ImageLarge,
            "image-input" => Self::ImageInput,
            "tool-image" => Self::ToolImage,
            "think" => Self::Thinking,
            "notice" => Self::Notice,
            "fail" => Self::Fail,
            "slow" => Self::Slow,
            "cancel" => Self::Cancel,
            "approve-timeout" => Self::ApprovalTimeout,
            "approve" => Self::Approval,
            "question" => Self::Question,
            "plan" => Self::Plan,
            "form" => Self::Form,
            "status" => Self::Status,
            "todo" => Self::Todo,
            "subagent" => Self::Subagent,
            "tree" => Self::SubagentTree,
            "progress" => Self::Progress,
            "goal" => Self::Goal,
            "goal-budget" => Self::GoalBudget,
            "trajectory" => Self::Trajectory,
            "rcip" => Self::Rcip,
            "svg" => Self::Svg,
            "orch" => Self::Orch,
            // 回灌的结果消息以结果信封开头：直接认它，不再回一个包裹
            tui_rcip::RESULT_START => Self::RcipResult,
            _ => Self::Echo,
        }
    }

    /// 目标脚本的提示词由适配器注入：回合里不发用户消息，只落一条上下文注入
    pub(super) fn injects_goal(self) -> bool {
        matches!(self, Self::Goal | Self::GoalBudget)
    }

    pub(super) fn required_capabilities(self) -> &'static [&'static str] {
        match self {
            Self::Tool | Self::Progress => &[caps::CHAT_TOOLS],
            Self::SubagentTree => &[caps::CHAT_TOOLS, caps::TASKS_SUBAGENTS],
            Self::Diff => &[caps::CHAT_DIFF],
            Self::Image | Self::ImageLarge | Self::ToolImage => &[caps::CHAT_IMAGES],
            // 上行附件的演示脚本：先要求附件能力；图片块本身的前端渲染不归它管
            Self::ImageInput => &[caps::PROMPT_ATTACHMENTS],
            Self::Thinking => &[caps::CHAT_REASONING],
            Self::Approval | Self::ApprovalTimeout => &[caps::INTERACTION_APPROVALS],
            Self::Question | Self::Form => &[caps::INTERACTION_QUESTIONS],
            Self::Plan => &[caps::INTERACTION_PLAN_REVIEW],
            Self::Status => &[caps::STATUS_FIELDS],
            Self::Todo => &[caps::TASKS_TODOS],
            Self::Subagent => &[caps::TASKS_SUBAGENTS],
            // 目标脚本的注入走 `context` 块，和真实适配器一样要求 `context.inject`
            Self::Goal | Self::GoalBudget => &[caps::GOAL_STATE, caps::CONTEXT_INJECT],
            // 轨迹脚本同时演示真实时长与上下文注入
            Self::Trajectory => &[caps::EVENTS_TIMESTAMP, caps::CONTEXT_INJECT],
            Self::Echo
            | Self::Notice
            | Self::Fail
            | Self::Slow
            | Self::Cancel
            | Self::Rcip
            | Self::RcipResult
            | Self::Svg
            | Self::Orch
            | Self::OrchEvent => &[],
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_turn(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: SessionId,
    mut turn: TurnId,
    mut text: String,
    mut attachments: Vec<BlobRef>,
    mut script: Script,
) {
    loop {
        if !wait_turn(state, pause, &session, &turn) {
            return;
        }

        match script {
            Script::Echo => script::echo(state, pause, writer, config, &session, &turn, &text),
            Script::Tool => script::tool(state, pause, writer, config, &session, &turn, &text),
            Script::Progress => {
                script::progress(state, pause, writer, config, &session, &turn, &text)
            }
            Script::SubagentTree => {
                script::subagent_tree(state, pause, writer, config, &session, &turn, &text)
            }
            Script::Diff => script::diff(state, pause, writer, config, &session, &turn, &text),
            Script::Image => {
                script::image(state, pause, writer, config, &session, &turn, &text, false)
            }
            Script::ImageLarge => {
                script::image(state, pause, writer, config, &session, &turn, &text, true)
            }
            Script::ImageInput => script::image_input(
                state,
                pause,
                writer,
                config,
                &session,
                &turn,
                &text,
                &attachments,
            ),
            Script::ToolImage => {
                script::tool_image(state, pause, writer, config, &session, &turn, &text)
            }
            Script::Thinking => {
                script::thinking(state, pause, writer, config, &session, &turn, &text)
            }
            Script::Notice => script::notice(state, pause, writer, config, &session, &turn, &text),
            Script::Fail => script::fail(state, writer, &session, &turn),
            Script::Slow => script::slow(state, pause, writer, config, &session, &turn, &text),
            Script::Cancel => script::cancel(state, pause, writer, config, &session, &turn, &text),
            Script::Approval
            | Script::ApprovalTimeout
            | Script::Question
            | Script::Plan
            | Script::Form => {
                script::request(state, pause, writer, config, &session, &turn, &text, script)
            }
            Script::Status => script::status(state, pause, writer, config, &session, &turn, &text),
            Script::Todo => script::todo(state, pause, writer, config, &session, &turn, &text),
            Script::Subagent => {
                script::subagent(state, pause, writer, config, &session, &turn, &text)
            }
            Script::Goal => {
                script::goal(state, pause, writer, config, &session, &turn, &text, false)
            }
            Script::GoalBudget => {
                script::goal(state, pause, writer, config, &session, &turn, &text, true)
            }
            Script::Trajectory => {
                script::trajectory(state, pause, writer, config, &session, &turn, &text)
            }
            Script::Rcip => script::rcip(state, pause, writer, config, &session, &turn, &text),
            Script::RcipResult => {
                script::rcip_result(state, pause, writer, config, &session, &turn, &text)
            }
            Script::Svg => script::svg(state, pause, writer, config, &session, &turn, &text),
            Script::Orch => script::orch(state, pause, writer, config, &session, &turn, &text),
            Script::OrchEvent => {
                script::orch_event(state, pause, writer, config, &session, &turn, &text)
            }
        }

        // 当前回合已收尾；排队项就在这里开成新回合，排在它后面的继续等
        let Some((next_turn, next_text, next_attachments, next_skills, meta)) =
            next_queued(state, &session, &turn)
        else {
            return;
        };
        let next_script = Script::parse(&next_text);
        let mut opening = vec![
            AdapterEvent::SessionUpdated { meta },
            AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: next_turn.clone(),
            },
        ];
        // 目标脚本的提示词由适配器注入：排队开回合也不能补一条用户消息
        if !next_script.injects_goal() {
            opening.push(AdapterEvent::UserMessage {
                session: session.clone(),
                turn: next_turn.clone(),
                text: next_text.clone(),
                delivery: PromptDelivery::FollowUp,
                attachments: next_attachments.clone(),
                skills: next_skills.clone(),
            });
        }
        for event in opening {
            if !emit::emit_session_event(state, writer, &session, event) {
                return;
            }
        }
        turn = next_turn;
        text = next_text;
        attachments = next_attachments;
        script = next_script;
    }
}

/// 立成当前回合后要带走的整包：回合 id、正文、附件、技能与会话快照
type Admitted = (TurnId, String, Vec<BlobRef>, Vec<String>, SessionMeta);

/// 收尾后取一个排队项并把它立成当前回合；已有别的回合在跑就不抢
fn next_queued(state: &Arc<Mutex<State>>, session: &SessionId, turn: &TurnId) -> Option<Admitted> {
    let mut guard = state.lock().unwrap();
    let entry = guard.sessions.get_mut(session)?;
    if entry.active_turn.as_ref() == Some(turn) {
        return None;
    }
    let (next, text, attachments, skills) = entry.queued.first().cloned()?;
    entry.queued.remove(0);
    entry.active_turn = Some(next.clone());
    entry.meta.status = SessionStatus::Working;
    entry.meta.updated_at_ms = now_ms();
    Some((next, text, attachments, skills, entry.meta.clone()))
}

fn wait_turn(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    session: &SessionId,
    turn: &TurnId,
) -> bool {
    let mut guard = state.lock().unwrap();
    loop {
        if !guard.sessions.contains_key(session) || is_cancelled(&guard, session, turn) {
            return false;
        }
        if guard.paused.contains(session) {
            let (next, _) = pause
                .wait_timeout(guard, Duration::from_millis(20))
                .expect("state lock");
            guard = next;
        } else {
            return true;
        }
    }
}

fn echo_text(
    state: &Arc<Mutex<State>>,
    pause: &Arc<Condvar>,
    writer: &Writer,
    config: &Config,
    session: &SessionId,
    turn: &TurnId,
    text: &str,
) -> bool {
    for chunk in split_chunks(text, 3) {
        if !emit::emit_content(
            state,
            pause,
            writer,
            config,
            session,
            turn,
            ContentBlock::Text { text: chunk },
        ) {
            return false;
        }
    }
    true
}

fn split_chunks(text: &str, count: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return vec![String::new()];
    }
    let count = count.max(1);
    let per = chars.len().div_ceil(count).max(1);
    chars
        .chunks(per)
        .map(|chunk| chunk.iter().collect())
        .collect()
}
