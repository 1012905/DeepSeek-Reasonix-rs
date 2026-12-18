//! 编排通知：按收件人聚合，渲染成注入正文
//!
//! 只认 [`OrchNotice`]，不碰路由与效果执行；信封由投递端补

use std::collections::BTreeMap;

use tui_model::{ErrorCode, RequestKind, SessionId};
use tui_orch::{OrchEvent, OrchFailure};
use tui_shell::Shell;

use crate::orch::host::OrchNotice;

/// 同一收件人一次最多投递这么多条，超出只报剩余数
const MAX_NOTICES: usize = 8;
/// 一次投递的正文上限
const MAX_BODY_BYTES: usize = 8 * 1024;
/// 回合最后输出的截断上限
const MAX_LAST_TEXT_BYTES: usize = 2 * 1024;

/// 一个收件人的一批通知正文；信封由调用方加
pub(crate) struct NoticeBatch {
    pub session: SessionId,
    pub body: String,
}

/// 按收件人聚合；同一收件人的通知保持到达顺序
pub(crate) fn batches(shell: &Shell, notices: Vec<OrchNotice>) -> Vec<NoticeBatch> {
    let mut grouped: BTreeMap<SessionId, Vec<OrchNotice>> = BTreeMap::new();
    for notice in notices {
        grouped
            .entry(notice.recipient().clone())
            .or_default()
            .push(notice);
    }
    grouped
        .into_iter()
        .map(|(session, notices)| NoticeBatch {
            session,
            body: body(shell, &notices),
        })
        .collect()
}

fn body(shell: &Shell, notices: &[OrchNotice]) -> String {
    let mut blocks = Vec::new();
    let mut used = 0usize;
    for notice in notices {
        if blocks.len() >= MAX_NOTICES {
            break;
        }
        let block = render(shell, notice);
        if block.is_empty() {
            continue;
        }
        // 至少留一条：单条过大时截断交给渲染侧的字段上限
        if !blocks.is_empty() && used + block.len() + 1 > MAX_BODY_BYTES {
            break;
        }
        used += block.len() + 1;
        blocks.push(block);
    }
    let mut text = format!("多智能体事件（{} 条）：", blocks.len());
    for block in &blocks {
        text.push_str("\n- ");
        text.push_str(block);
    }
    let remaining = notices.len().saturating_sub(blocks.len());
    if remaining > 0 {
        text.push_str(&format!("\n- 还有 {remaining} 条，请用 agent_list 查看"));
    }
    text
}

fn render(shell: &Shell, notice: &OrchNotice) -> String {
    match notice {
        OrchNotice::Event { event, .. } => event_line(shell, event),
        // 派遣结果回填成工具结果，不渲染成注入正文
        OrchNotice::BlockingResult { .. } => String::new(),
        OrchNotice::EffectFailed {
            tool,
            session,
            failure,
            ..
        } => format!(
            "工具 {tool} 在会话 {session} 上失败：{}{}",
            failure.code.as_str(),
            detail_suffix(failure)
        ),
    }
}

/// 一条事件正文；监听事件把内层事件接在命中/结束前缀后面
fn event_line(shell: &Shell, event: &OrchEvent) -> String {
    match event {
        OrchEvent::WatchFired { watch, event, .. } => {
            format!("监听 {watch} 命中：{}", plain_line(shell, event))
        }
        OrchEvent::WatchResolved { watch, event, .. } => {
            format!("监听 {watch} 结束：{}", plain_line(shell, event))
        }
        _ => plain_line(shell, event),
    }
}

fn plain_line(shell: &Shell, event: &OrchEvent) -> String {
    match event {
        OrchEvent::SpawnProgress { spawn, stage, .. } => {
            format!("spawn {spawn} 进行中：{}", stage.as_str())
        }
        OrchEvent::Spawned { spawn, session, .. } => {
            let mut line = format!("spawn {spawn} → 会话 {session} 已创建");
            if let Some(meta) = shell.state.sessions.get(session).map(|entry| &entry.meta) {
                let mut parts = Vec::new();
                let title = meta.title.trim();
                if !title.is_empty() {
                    parts.push(format!("标题：{title}"));
                }
                if let Some(cwd) = meta.cwd.as_deref() {
                    parts.push(format!("cwd：{cwd}"));
                }
                if !parts.is_empty() {
                    line.push_str(&format!("（{}）", parts.join("，")));
                }
            }
            line
        }
        OrchEvent::SpawnFailed {
            spawn,
            failure,
            session,
        } => {
            let mut line = format!(
                "spawn {spawn} 失败：{}{}",
                failure.code.as_str(),
                detail_suffix(failure)
            );
            if let Some(session) = session {
                line.push_str(&format!("，会话 {session} 已保留"));
            }
            line
        }
        OrchEvent::TurnCompleted { session, turn, .. } => {
            let mut line = format!("子会话 {session} 回合 {turn} 完成");
            if let Some(text) = shell.last_text(session, turn) {
                line.push_str("\n  最后输出：");
                push_indented(&mut line, text);
            }
            line
        }
        OrchEvent::TurnFailed {
            session,
            turn,
            error,
            cancelled,
        } => {
            // 失败码本来就是 cancelled 时不再重复「已取消」
            let cancelled = if *cancelled && *error != ErrorCode::Cancelled {
                "，已取消"
            } else {
                ""
            };
            format!(
                "子会话 {session} 回合 {turn} 失败（{}{cancelled}）",
                error_name(*error)
            )
        }
        OrchEvent::RequestPending {
            session,
            request,
            kind,
            title,
        } => {
            let mut line = format!(
                "子会话 {session} 有待处理请求 {request}（{}：{title}）",
                request_kind(*kind)
            );
            let options = shell
                .state
                .sessions
                .get(session)
                .and_then(|entry| entry.pending_requests.get(request))
                .map(|pending| &pending.request.options);
            if let Some(options) = options
                && !options.is_empty()
            {
                let options = options
                    .iter()
                    .map(|option| format!("{}（{}）", option.id, option.label))
                    .collect::<Vec<_>>()
                    .join("、");
                line.push_str(&format!("\n  选项：{options}"));
            }
            line
        }
        OrchEvent::RequestResolved { session, request } => {
            format!("子会话 {session} 的请求 {request} 已处理")
        }
        OrchEvent::SessionRemoved { session } => format!("会话 {session} 已删除"),
        OrchEvent::ViewReady { session, complete } => {
            if *complete {
                format!("会话 {session} 的上下文已就绪")
            } else {
                format!("会话 {session} 的上下文仍不完整")
            }
        }
        // 其余事件不单独投递，只在路由表里出现
        _ => String::new(),
    }
}

/// 多行文本缩进到列表项的第二行：首行接在冒号后，后续行各加两格
fn push_indented(out: &mut String, text: &str) {
    let text = truncate(text, MAX_LAST_TEXT_BYTES);
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            out.push_str("\n  ");
        }
        out.push_str(line);
    }
}

/// 按字符边界截断，末尾补省略号
fn truncate(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    let mut end = bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_owned();
    out.push('…');
    out
}

fn detail_suffix(failure: &OrchFailure) -> String {
    let detail = failure.detail.trim();
    if detail.is_empty() {
        String::new()
    } else {
        format!("（{detail}）")
    }
}

fn error_name(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Auth => "auth",
        ErrorCode::RateLimit => "rate_limit",
        ErrorCode::ContextOverflow => "context_overflow",
        ErrorCode::Cancelled => "cancelled",
        ErrorCode::ToolFailed => "tool_failed",
        ErrorCode::Protocol => "protocol",
        ErrorCode::Internal => "internal",
    }
}

fn request_kind(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Approval => "approval",
        RequestKind::Question => "question",
        RequestKind::PlanReview => "plan_review",
        RequestKind::Select => "select",
        RequestKind::Confirm => "confirm",
        RequestKind::Form => "form",
    }
}
