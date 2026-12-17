//! shell、adapter 与 ui 之间的命令与事件搬运

use tui_adapter::AdapterHandle;
use tui_model::{AdapterEvent, AdapterRequest, SessionId, caps};
use tui_shell::{
    HostCallRequest, HostCallResult, NotificationCandidate, Shell, ShellChange, ShellError,
    TranscriptItem,
};
use tui_ui::{Ui, shell_error, skill_command_text};

use crate::host::clock::now_ms;
#[cfg(feature = "media")]
use crate::io::media::MediaEvent;
use crate::orch::host::{OrchHost, OrchNotice};

/// 把已到达的会话事件落到 shell；编辑器阻塞期间的通知也靠这里补上。
/// 返回是否消费过事件
pub(crate) fn drain_events(
    handle: &AdapterHandle,
    shell: &mut Shell,
    ui: &mut Ui,
    orch: &mut OrchHost,
    notifications: &mut Vec<NotificationCandidate>,
) -> bool {
    let mut drained = false;
    while let Ok(notification) = handle.events.try_recv() {
        drained = true;
        let session = notification.event.session_id().cloned();
        let rewound = rewound_prompt(shell, &notification.event);
        // 正文增量体量大，编排也不关心；其余事件留一份给宿主
        let observed = (!matches!(notification.event, AdapterEvent::ContentDelta { .. }))
            .then(|| notification.event.clone());
        let mut change = shell.apply_event(notification);
        if let Some(event) = observed {
            orch.observe_applied(&event, shell);
        }
        // 回退真的截掉了那一轮才回填草稿：过期或缓冲中的重复事件不能动草稿
        if let Some((session, text, at)) = rewound
            && shell
                .state
                .sessions
                .get(&session)
                .and_then(|entry| entry.projection.as_ref())
                .is_some_and(|projection| !projection.turns.iter().any(|turn| turn.turn == at))
        {
            ui.rewind_prompt(&session, &text);
        }
        notifications.append(&mut change.notifications);
        apply_change(handle, shell, ui, orch, change);
        send_catalogs(shell, handle);
        ui.catalog_updated(&shell.state);
        if let Some(session) = session {
            handle.ack(&session);
        }
    }
    drained
}

/// 回退事件到达时投影还没截断，先取出该轮第一条用户消息供草稿回填
fn rewound_prompt(
    shell: &Shell,
    event: &AdapterEvent,
) -> Option<(SessionId, String, tui_model::TurnId)> {
    let AdapterEvent::SessionRewound { session, at } = event else {
        return None;
    };
    let projection = shell.state.sessions.get(session)?.projection.as_ref()?;
    let turn = projection.turns.iter().find(|turn| &turn.turn == at)?;
    let text = turn.items.iter().find_map(|item| match item {
        TranscriptItem::User { text, skills, .. } => Some(draft_text(text, skills)),
        _ => None,
    })?;
    Some((session.clone(), text, at.clone()))
}

/// 回退到草稿：技能触发还原成还能再次提交的 `/skill:<name> 任务`
fn draft_text(text: &str, skills: &[String]) -> String {
    let Some(skill) = skills.first() else {
        return text.to_owned();
    };
    skill_command_text(skill, text)
}

/// 落一批前端变更：发命令、报错误，顺带把宿主调用执行掉并回灌。
/// 调用可能来自事件，也可能来自应答（附着收尾），两条路都要走这里
pub(crate) fn apply_change(
    handle: &AdapterHandle,
    shell: &mut Shell,
    ui: &mut Ui,
    orch: &mut OrchHost,
    mut change: ShellChange,
) {
    let calls = std::mem::take(&mut change.host_calls);
    send_change(handle, ui, change);
    if !calls.is_empty() {
        run_host_calls(handle, shell, ui, orch, calls);
    }
}

/// 执行宿主调用并把结果送回模型。先落全部结果，再按工具的回灌策略挑出要送的：
/// 静默工具只更新卡片，不产生提示词；派遣受理先挂起卡片，结果齐了再由阻塞窗口
/// 一次交付；窗口开着时后续结果与注入都进窗口
fn run_host_calls(
    handle: &AdapterHandle,
    shell: &mut Shell,
    ui: &mut Ui,
    orch: &mut OrchHost,
    calls: Vec<HostCallRequest>,
) {
    struct Batch {
        session: SessionId,
        all: Vec<HostCallResult>,
        deliver: Vec<HostCallResult>,
        spawns: Vec<tui_orch::SpawnId>,
    }

    let mut grouped: Vec<Batch> = Vec::new();
    for call in calls {
        // 每条调用拿一次宿主状态：读工具直接查投影与拓扑，补历史只排命令
        let (result, deferred) = {
            let mut send = |request: tui_model::AdapterRequest| {
                let _ = handle.commands.send(request);
            };
            let mut ctx = crate::orch::tools::ToolContext {
                shell: &mut *shell,
                orch: &mut *orch,
                session: call.session.clone(),
                call_id: call.id.clone(),
                deferred: None,
                send: &mut send,
            };
            let result = crate::host::rcip::execute(&call.tool, &call.body, Some(&mut ctx));
            (result, ctx.deferred)
        };
        let index = if let Some(index) = grouped
            .iter()
            .position(|batch| batch.session == call.session)
        {
            index
        } else {
            grouped.push(Batch {
                session: call.session,
                all: Vec::new(),
                deliver: Vec::new(),
                spawns: Vec::new(),
            });
            grouped.len() - 1
        };
        // 派遣把结果留到管线收尾：卡片保持执行中，这一轮不落结果
        if let Some(spawn) = deferred {
            grouped[index].spawns.push(spawn);
            continue;
        }
        let report = HostCallResult {
            id: call.id,
            result,
        };
        let deliver = crate::host::rcip::should_feedback(&call.tool, &report.result);
        if deliver {
            grouped[index].deliver.push(report.clone());
        }
        grouped[index].all.push(report);
    }
    for batch in grouped {
        shell.settle_host_calls(&batch.session, &batch.all, Some(now_ms()));
        if !batch.spawns.is_empty() {
            orch.blocking_open(&batch.session, batch.spawns, batch.deliver);
            // 回合中途扣住的注入并进窗口，跟随派遣结果一次交付
            for notice in orch.take_held_notices(&batch.session) {
                orch.blocking_enqueue(&batch.session, notice);
            }
        } else if orch.blocking_is_open(&batch.session) {
            orch.blocking_push_results(&batch.session, batch.deliver);
        } else if !batch.deliver.is_empty() {
            // 本回合扣住的注入随结果一起送回：结果永远排在注入前面
            let notices = orch.take_held_notices(&batch.session);
            let events = notice_body(shell, &notices);
            let result =
                shell.submit_host_results(&batch.session, &batch.deliver, events.as_deref());
            match result {
                Ok(request) => {
                    let _ = handle.commands.send(request);
                }
                Err(error) => {
                    // 结果没送出去（例如撞上自动回灌上限）：扣住的注入退回单独投递
                    ui.action_failed(shell_error(&error));
                    inject_orch_notices(handle, shell, ui, notices);
                }
            }
        }
    }
}

/// 把宿主编排通知投给发起会话：按收件人聚合，逐批注入；阻塞窗口开着、或者
/// 收件会话正跑着一回合时先扣住，等这一批的结果一起交付
pub(crate) fn deliver_orch_notices(
    handle: &AdapterHandle,
    shell: &mut Shell,
    orch: &mut OrchHost,
    ui: &mut Ui,
) -> bool {
    let notices = orch.take_notices();
    if notices.is_empty() {
        return false;
    }
    let mut injected = Vec::new();
    for notice in notices {
        match notice {
            OrchNotice::BlockingResult {
                recipient,
                spawn,
                result,
            } => {
                // 收件会话已删除：窗口与结果都没有落点
                if shell.state.sessions.get(&recipient).is_none() {
                    orch.blocking_forget(&recipient);
                    continue;
                }
                // 不是当前窗口的派遣（用户打断后新开窗口时旧派遣迟到）：
                // 结果作废，既不再回填卡片也不再回灌
                if !orch.blocking_owns(&recipient, spawn) {
                    continue;
                }
                shell.settle_host_calls(&recipient, std::slice::from_ref(&result), Some(now_ms()));
                if let Some(closed) = orch.blocking_complete(&recipient, spawn, result) {
                    deliver_blocking(handle, shell, ui, &recipient, closed);
                }
            }
            notice => {
                let recipient = notice.recipient().clone();
                // 收件会话已删除：这批没有落点
                if shell.state.sessions.get(&recipient).is_none() {
                    orch.blocking_forget(&recipient);
                    continue;
                }
                if orch.blocking_is_open(&recipient) {
                    orch.blocking_enqueue(&recipient, notice);
                } else if shell.is_running(&recipient) {
                    // 回合在跑：先扣住，等本回合的回灌一起交付
                    orch.hold_notice(&recipient, notice);
                } else {
                    injected.push(notice);
                }
            }
        }
    }
    inject_orch_notices(handle, shell, ui, injected);
    true
}

/// 把一批编排通知按收件会话聚合成事件注入
pub(crate) fn inject_orch_notices(
    handle: &AdapterHandle,
    shell: &mut Shell,
    ui: &mut Ui,
    notices: Vec<OrchNotice>,
) {
    for batch in crate::orch::notices::batches(shell, notices) {
        let text = tui_rcip::orch_event_message(&batch.body);
        match shell.submit_orch_event(&batch.session, text) {
            Ok(request) => {
                let _ = handle.commands.send(request);
            }
            Err(error) => ui.action_failed(shell_error(&error)),
        }
    }
}

/// 窗口关闭：结果与期间扣住的注入合成一条提示词一次交付。轮次超限时结果已经
/// 在卡片上，扣住的事件退回去单独注入，不让它们凭空消失
fn deliver_blocking(
    handle: &AdapterHandle,
    shell: &mut Shell,
    ui: &mut Ui,
    session: &SessionId,
    closed: crate::orch::blocking::Closed,
) {
    let events = notice_body(shell, &closed.events);
    match shell.submit_host_results(session, &closed.results, events.as_deref()) {
        Ok(request) => {
            let _ = handle.commands.send(request);
        }
        Err(error) => {
            ui.action_failed(shell_error(&error));
            if let Some(body) = events {
                let text = tui_rcip::orch_event_message(&body);
                if let Ok(request) = shell.submit_orch_event(session, text) {
                    let _ = handle.commands.send(request);
                }
            }
        }
    }
}

/// 把一批通知渲染成注入正文；空批次返回 `None`。多条收件人的正文按空行拼接
fn notice_body(shell: &Shell, notices: &[OrchNotice]) -> Option<String> {
    if notices.is_empty() {
        return None;
    }
    Some(
        crate::orch::notices::batches(shell, notices.to_vec())
            .into_iter()
            .map(|batch| batch.body)
            .collect::<Vec<_>>()
            .join("\n\n"),
    )
}

/// 回合收尾后放行扣住的注入：本回合没有结果要回灌的会话单独发一条事件提示词
pub(crate) fn flush_held_events(
    handle: &AdapterHandle,
    shell: &mut Shell,
    ui: &mut Ui,
    orch: &mut OrchHost,
) -> bool {
    let mut released = Vec::new();
    for session in orch.held_sessions() {
        if shell.state.sessions.get(&session).is_none() {
            orch.blocking_forget(&session);
            continue;
        }
        if shell.is_running(&session) {
            continue;
        }
        released.extend(orch.take_held_notices(&session));
    }
    let released_any = !released.is_empty();
    inject_orch_notices(handle, shell, ui, released);
    released_any
}

pub(crate) fn send_result(
    handle: &AdapterHandle,
    ui: &mut Ui,
    result: Result<AdapterRequest, ShellError>,
) {
    match result {
        Ok(request) => {
            let _ = handle.commands.send(request);
        }
        Err(error) => ui.action_failed(shell_error(&error)),
    }
}

pub(crate) fn send_change(handle: &AdapterHandle, ui: &mut Ui, change: ShellChange) {
    for request in change.commands {
        let _ = handle.commands.send(request);
    }
    if let Some(error) = change.last_error {
        ui.action_failed(shell_error(&error));
    }
    // 技能被拒：正文回到草稿，错误照旧进通知
    if let Some(session) = change.skill_rejected {
        ui.skill_rejected(&session);
    }
}

pub(crate) fn send_catalogs(shell: &mut Shell, handle: &AdapterHandle) {
    if shell.state.has(caps::MODELS_LIST)
        && let Ok(Some(request)) = shell.ensure_models()
    {
        let _ = handle.commands.send(request);
    }
    if shell.state.has(caps::AGENTS_LIST)
        && let Ok(Some(request)) = shell.ensure_agents()
    {
        let _ = handle.commands.send(request);
    }
    // 注入面：启动与能力变更后各对齐一轮，幂等
    for request in shell.ensure_inject() {
        let _ = handle.commands.send(request);
    }
}

/// 会话目录：附着后补命令与技能两份目录，各自只拉一次。
/// 补全首帧因此才有候选，适配器命令也才按得动
pub(crate) fn send_session_catalogs(
    shell: &mut Shell,
    handle: &AdapterHandle,
    session: &tui_model::SessionId,
) {
    for request in [
        shell.ensure_commands(session).ok().flatten(),
        shell.ensure_skills(session).ok().flatten(),
    ]
    .into_iter()
    .flatten()
    {
        let _ = handle.commands.send(request);
    }
}

#[cfg(feature = "media")]
pub(crate) fn apply_media_events(events: Vec<MediaEvent>, handle: &AdapterHandle, ui: &mut Ui) {
    for event in events {
        match event {
            MediaEvent::Command(request) => {
                let _ = handle.commands.send(request);
            }
            MediaEvent::Failed {
                session,
                key,
                error,
                prefetch,
            } => {
                // 预取的失败没有行等它：不记错误条目
                if !prefetch {
                    ui.media_failed(&session, key, error);
                }
            }
            MediaEvent::Dropped { key } => ui.media_dropped(key),
        }
    }
}
