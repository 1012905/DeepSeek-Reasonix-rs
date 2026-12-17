//! `UiAction` 到 shell、终端与适配器的分派

use std::collections::BTreeMap;
use std::path::PathBuf;

use tui_adapter::AdapterHandle;
use tui_fs::git::{BranchTarget, Resolved, WorktreeChoice};
use tui_model::{AdapterReply, AdapterRequest, CommandId, PromptDelivery, SessionId, caps};
use tui_shell::{NotificationCandidate, Shell, ShellError};
use tui_terminal::{TerminalSession, clipboard};
#[cfg(feature = "vim")]
use tui_ui::t;
use tui_ui::{FilePickMode, GoalCommand, Ui, UiAction, WindowId, git_error, shell_error, tf};

use crate::app::bridge::{drain_events, send_result};
use crate::config;
#[cfg(feature = "media")]
use crate::config::settings::media_setting;
use crate::config::settings::{
    ConfigSave, language_setting, notification_setting, resolve_language,
};
use crate::host::clock::{self, now_ms};
use crate::io::branch::{BranchHub, BranchOutcome};
use crate::io::clipboard::ClipboardImages;
use crate::io::editor;
use crate::io::native_picker::{NativePicker, PickKind};
use crate::io::upload::{UploadStep, Uploads};
use crate::orch::host::OrchHost;

/// 新会话建好后要做什么：落地页的首句直接发，`/goal` 先设目标，分叉只切过去并提示一句
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PendingStart {
    Prompt(String),
    Goal {
        objective: String,
        token_budget: Option<u64>,
    },
    /// 首句是技能触发：会话建好后要挂上技能再跑
    Skill {
        skill: String,
        text: String,
    },
    Fork,
}

/// 建会话的请求还在路上：记下它要落到哪一列，以及建好后要做什么
///
/// 应答只带命令 id，所以按命令记；同一列可以同时挂着多条请求（落地页连续
/// 提交、提交后切到会话屏点「新建」），不能按列互相覆盖
#[derive(Debug, Default)]
pub(crate) struct PendingStarts {
    pending: BTreeMap<CommandId, (WindowId, Option<PendingStart>)>,
}

impl PendingStarts {
    /// 记下一条建会话请求；`start` 为空表示建完只切过去（会话屏的「新建」）
    fn register(&mut self, request: CommandId, column: WindowId, start: Option<PendingStart>) {
        self.pending.insert(request, (column, start));
    }

    /// 应答到了：取出目标列与建好后的动作。没记过或已经取走就返回 `None`
    pub(crate) fn settle(
        &mut self,
        request: CommandId,
    ) -> Option<(WindowId, Option<PendingStart>)> {
        self.pending.remove(&request)
    }
}

/// 分支落地还在路上的首句：git 完成之后才建会话
#[derive(Debug)]
pub(crate) struct BranchLaunch {
    pub column: WindowId,
    pub start: PendingStart,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub effort: Option<String>,
    /// 用户选的目标：成功回执要区分切换、新建与复用
    pub target: WorktreeChoice,
}

/// 按 git worker 的作业编号记下待建会话；结果回来才取走
#[derive(Debug, Default)]
pub(crate) struct BranchLaunches {
    next_id: u64,
    pending: BTreeMap<u64, BranchLaunch>,
}

impl BranchLaunches {
    fn register(&mut self, launch: BranchLaunch) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        self.pending.insert(id, launch);
        id
    }

    /// 结果到了：取出这一条；过期的编号（已结算或不属于本进程）返回 `None`
    pub(crate) fn settle(&mut self, id: u64) -> Option<BranchLaunch> {
        self.pending.remove(&id)
    }
}

/// 建会话并登记建好后的首句；cwd 是最终目录（分支落地后的路径）
#[allow(clippy::too_many_arguments)]
fn begin_start(
    shell: &mut Shell,
    handle: &AdapterHandle,
    pending_start: &mut PendingStarts,
    column: WindowId,
    cwd: Option<String>,
    model: Option<String>,
    agent: Option<String>,
    effort: Option<String>,
    start: PendingStart,
) -> Result<(), tui_shell::ShellError> {
    let request = shell.create_session(cwd, model, agent, effort)?;
    pending_start.register(request.id, column, Some(start));
    let _ = handle.commands.send(request);
    Ok(())
}

/// 分支落地：先记首句，git 成功后由 [`apply_branch_result`] 建会话
#[allow(clippy::too_many_arguments)]
fn queue_branch_start(
    branches: &mut BranchLaunches,
    branch_hub: &BranchHub,
    column: WindowId,
    cwd: Option<PathBuf>,
    target: BranchTarget,
    start: PendingStart,
    model: Option<String>,
    agent: Option<String>,
    effort: Option<String>,
) {
    let dir = cwd.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let id = branches.register(BranchLaunch {
        column,
        start,
        model,
        agent,
        effort,
        target: target.target.clone(),
    });
    branch_hub.submit_resolve(id, &dir, target);
}

/// 首句正文：`/rikkatui` 的要求前面要拼上协议说明，时间上下文在最前
fn first_prompt(
    text: String,
    brief: bool,
    time: Option<&str>,
    shell: &Shell,
    policy: &tui_orch::OrchPolicy,
) -> String {
    let text = if brief {
        crate::host::rcip::brief_with(shell, policy, &text)
    } else {
        text
    };
    with_time(text, time)
}

/// 落地页首句是否带说明：用户显式 `/rikkatui` 或开启自动注入；没有注册工具时
/// 自动注入只会发一份空清单
fn wants_brief(explicit: bool, auto: bool, has_tools: bool) -> bool {
    explicit || (auto && has_tools)
}

/// 可选的注入时间上下文；开启时每条用户消息都单独占一行
fn time_prefix(config: &config::Config, local_time: &clock::LocalTime) -> Option<String> {
    config
        .inject
        .time_context
        .then(|| tui_rcip::time_context(&local_time.timestamp()))
}

/// 用户正文加上前置的时间上下文；`/` 开头是适配器命令，命令名必须留在首行，整条不注入
fn with_time(text: String, time: Option<&str>) -> String {
    match time {
        Some(time) if !text.starts_with('/') => format!("{time}\n{text}"),
        _ => text,
    }
}

/// 发一条提示词：前端接受后才清空草稿，失败时原文留在输入框。
/// 用户开口即打断阻塞等待；扣住的注册事件不丢，消息发出后放行注入
#[allow(clippy::too_many_arguments)]
fn send_prompt(
    shell: &mut Shell,
    handle: &AdapterHandle,
    ui: &mut Ui,
    orch: &mut OrchHost,
    session: &SessionId,
    text: String,
    delivery: PromptDelivery,
    time: Option<&str>,
) {
    let held = crate::orch::blocking::interrupt(shell, orch, session);
    match shell.prompt(session, with_time(text, time), delivery, Vec::new()) {
        Ok(request) => {
            let _ = handle.commands.send(request);
            ui.prompt_sent(session);
        }
        Err(error) => ui.send_failed(&shell_error(&error)),
    }
    if let Some(held) = held {
        crate::app::bridge::inject_orch_notices(handle, shell, ui, held);
    }
}

/// 上传层交回的一步：推块、发提示词或中止
pub(crate) fn apply_upload_step(
    step: UploadStep,
    shell: &mut Shell,
    handle: &AdapterHandle,
    ui: &mut Ui,
    orch: &mut OrchHost,
) {
    match step {
        UploadStep::Command(request) => {
            let _ = handle.commands.send(request);
        }
        UploadStep::Prompt { session, request } => {
            // 附件传完才轮到用户消息：发出即打断阻塞等待，扣住的事件随后放行
            let held = crate::orch::blocking::interrupt(shell, orch, &session);
            let _ = handle.commands.send(request);
            ui.prompt_accepted(&session);
            if let Some(held) = held {
                crate::app::bridge::inject_orch_notices(handle, shell, ui, held);
            }
        }
        UploadStep::Failed { session, message } => {
            ui.prompt_rejected(&session);
            ui.send_failed(&message);
        }
        UploadStep::Idle => {}
    }
}

/// 附着后补两份会话目录：命令与技能各自只拉一次，能力没声明就跳过。
/// 补全首帧才有候选，`/` 里出现的东西也才按得动
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply(
    actions: Vec<UiAction>,
    shell: &mut Shell,
    handle: &AdapterHandle,
    ui: &mut Ui,
    orch: &mut OrchHost,
    clipboard: &mut ClipboardImages,
    uploads: &mut Uploads,
    terminal: &mut TerminalSession,
    pending_start: &mut PendingStarts,
    branches: &mut BranchLaunches,
    branch_hub: &BranchHub,
    native_picker: &NativePicker,
    quit: &mut bool,
    config: &mut config::Config,
    local_time: &clock::LocalTime,
    save: &mut ConfigSave,
    startup: &config::startup::StartupCatalog,
    restart: &mut Option<config::startup::KernelLaunch>,
    notifications: &mut Vec<NotificationCandidate>,
) {
    for action in actions {
        match action {
            UiAction::Prompt {
                session,
                text,
                delivery,
                attachments,
            } => {
                let time = time_prefix(config, local_time);
                if attachments.is_empty() {
                    send_prompt(
                        shell,
                        handle,
                        ui,
                        orch,
                        &session,
                        text,
                        delivery,
                        time.as_deref(),
                    );
                } else {
                    let text = with_time(text, time.as_deref());
                    apply_upload_step(
                        uploads.begin(shell, &session, text, delivery, attachments),
                        shell,
                        handle,
                        ui,
                        orch,
                    );
                }
            }
            UiAction::PasteImage { session } => clipboard.submit(&session),
            UiAction::RefreshSkills { session } => match shell.refresh_skills(&session) {
                Ok(Some(request)) => {
                    let _ = handle.commands.send(request);
                }
                Ok(None) => {}
                Err(error) => ui.action_failed(shell_error(&error)),
            },
            UiAction::LoadDirSkills { cwd } => {
                // 能力没声明时不提示：候选里不会出现技能，这一条只是对账的余波
                if let Ok(Some(request)) = shell.ensure_dir_skills(cwd) {
                    let _ = handle.commands.send(request);
                }
            }
            UiAction::RefreshDirSkills { cwd } => match shell.refresh_dir_skills(cwd) {
                Ok(Some(request)) => {
                    let _ = handle.commands.send(request);
                }
                Ok(None) => {}
                Err(error) => ui.action_failed(shell_error(&error)),
            },
            UiAction::StartSkill {
                skill,
                text,
                cwd,
                model,
                agent,
                effort,
                branch,
                column,
            } => {
                if !shell.state.has(caps::SKILLS_INVOKE) {
                    ui.skill_unsupported();
                    continue;
                }
                let start = PendingStart::Skill { skill, text };
                if let Some(target) = branch {
                    queue_branch_start(
                        branches, branch_hub, column, cwd, target, start, model, agent, effort,
                    );
                } else {
                    let cwd = cwd.map(|path| path.to_string_lossy().into_owned());
                    if let Err(error) = begin_start(
                        shell,
                        handle,
                        pending_start,
                        column,
                        cwd,
                        model,
                        agent,
                        effort,
                        start,
                    ) {
                        ui.action_failed(shell_error(&error));
                    }
                }
            }
            UiAction::Skill {
                session,
                skill,
                text,
                delivery,
            } => {
                // `/skill:` 后面还没写名字：只说用法，不发回合
                if skill.is_empty() {
                    ui.skill_usage();
                } else if !shell.state.has(caps::SKILLS_INVOKE) {
                    ui.skill_unsupported();
                    ui.skill_rejected(&session);
                } else {
                    // 技能消息也是用户开口：同一条打断规则
                    let held = crate::orch::blocking::interrupt(shell, orch, &session);
                    match shell.skill_invoke(&session, skill, text, delivery) {
                        Ok(request) => {
                            let _ = handle.commands.send(request);
                        }
                        Err(error) => {
                            ui.action_failed(shell_error(&error));
                            ui.skill_rejected(&session);
                        }
                    }
                    if let Some(held) = held {
                        crate::app::bridge::inject_orch_notices(handle, shell, ui, held);
                    }
                }
            }
            UiAction::Invoke {
                session,
                command,
                args,
            } => {
                let result = shell.invoke(&session, command, args);
                send_result(handle, ui, result);
            }
            UiAction::Interrupt { session } => {
                let result = shell.interrupt(&session, false);
                send_result(handle, ui, result);
            }
            UiAction::Compact { session, delivery } => {
                if !shell.state.has(caps::SESSIONS_COMPACT) {
                    ui.compact_unsupported();
                    continue;
                }
                let result = shell.compact(&session, delivery);
                send_result(handle, ui, result);
            }
            UiAction::Goal { session, args } => {
                match tui_ui::parse_goal_command(&args) {
                    // 看状态只要求目标事件；控制四个动作还要 goal.control
                    GoalCommand::Status => {
                        if !shell.state.has(caps::GOAL_STATE) {
                            ui.goal_unsupported();
                            continue;
                        }
                        let goal = shell
                            .state
                            .sessions
                            .get(&session)
                            .and_then(|entry| entry.goal.as_ref());
                        ui.goal_status(goal);
                    }
                    GoalCommand::Invalid(reason) => ui.goal_invalid(reason),
                    GoalCommand::Set {
                        objective,
                        token_budget,
                    } => {
                        if !shell.state.has(caps::GOAL_CONTROL) {
                            ui.goal_control_unsupported();
                            continue;
                        }
                        // 预算另有能力位：适配器不声明就别发，省得它按 -32011 拒
                        if token_budget.is_some() && !shell.state.has(caps::GOAL_BUDGET) {
                            ui.goal_budget_unsupported();
                            continue;
                        }
                        let result = shell.goal_set(&session, objective, token_budget);
                        send_result(handle, ui, result);
                    }
                    GoalCommand::Pause => {
                        if !shell.state.has(caps::GOAL_CONTROL) {
                            ui.goal_control_unsupported();
                            continue;
                        }
                        let result = shell.goal_pause(&session);
                        send_result(handle, ui, result);
                    }
                    GoalCommand::Resume => {
                        if !shell.state.has(caps::GOAL_CONTROL) {
                            ui.goal_control_unsupported();
                            continue;
                        }
                        let result = shell.goal_resume(&session);
                        send_result(handle, ui, result);
                    }
                    GoalCommand::Clear => {
                        if !shell.state.has(caps::GOAL_CONTROL) {
                            ui.goal_control_unsupported();
                            continue;
                        }
                        let result = shell.goal_clear(&session);
                        send_result(handle, ui, result);
                    }
                }
            }
            UiAction::RcipBrief {
                session,
                text,
                delivery,
            } => {
                let policy = config.orch.policy();
                let brief = crate::host::rcip::brief_with(shell, &policy, &text);
                let time = time_prefix(config, local_time);
                send_prompt(
                    shell,
                    handle,
                    ui,
                    orch,
                    &session,
                    brief,
                    delivery,
                    time.as_deref(),
                );
            }
            UiAction::Copy(text) => {
                if let Err(error) = clipboard::copy(text, &mut std::io::stdout()) {
                    ui.action_failed(tf("error.clipboard", &[("detail", &error.to_string())]));
                } else {
                    ui.copied();
                }
            }
            UiAction::ExternalEditor { session, text } => {
                let Some(argv) = editor::resolve() else {
                    ui.external_editor_unavailable();
                    continue;
                };
                if let Err(error) = terminal.suspend() {
                    ui.action_failed(tf("error.terminal", &[("detail", &error.to_string())]));
                    continue;
                }
                let edit = editor::edit(&argv, &text);
                if let Err(error) = terminal.resume() {
                    *quit = true;
                    ui.action_failed(tf("error.terminal", &[("detail", &error.to_string())]));
                    return;
                }
                // 编辑期间到达的 SessionRemoved 排队在这里；先落盘再判断会话是否还在，
                // 否则草稿会写进已删除的会话，还弹出成功提示
                let _ = drain_events(handle, shell, ui, orch, notifications);
                let _ = crate::app::bridge::deliver_orch_notices(handle, shell, orch, ui);
                match edit {
                    editor::Outcome::Edited(text) => match session {
                        Some(session) => {
                            if shell.state.sessions.get(&session).is_some() {
                                ui.replace_draft(&session, &text);
                                ui.external_editor_saved();
                            } else {
                                ui.external_editor_session_gone();
                            }
                        }
                        // 落地页没有会话：读回的文本直接落回首页草稿
                        None => {
                            ui.replace_launchpad_draft(&text);
                            ui.external_editor_saved();
                        }
                    },
                    editor::Outcome::Failed(detail) => {
                        ui.external_editor_failed(&detail);
                    }
                    editor::Outcome::Unchanged => {}
                }
            }
            UiAction::Quit => *quit = true,
            UiAction::KernelRestart { id } => match startup.launch(&id) {
                Some(launch) => *restart = Some(launch),
                None => ui.action_failed(format!("unknown kernel `{id}`")),
            },
            UiAction::StartPrompt {
                text,
                brief,
                cwd,
                model,
                agent,
                effort,
                branch,
                column,
            } => {
                let time = time_prefix(config, local_time);
                let policy = config.orch.policy();
                let has_tools = crate::host::rcip::has_tools(shell, &policy);
                let text = first_prompt(
                    text,
                    wants_brief(brief, config.inject.rcip_brief, has_tools),
                    time.as_deref(),
                    shell,
                    &policy,
                );
                let start = PendingStart::Prompt(text);
                if let Some(target) = branch {
                    queue_branch_start(
                        branches, branch_hub, column, cwd, target, start, model, agent, effort,
                    );
                } else {
                    let cwd = cwd.map(|path| path.to_string_lossy().into_owned());
                    // 首句跟着请求走：created 回来时才知道该发到哪一列
                    if let Err(error) = begin_start(
                        shell,
                        handle,
                        pending_start,
                        column,
                        cwd,
                        model,
                        agent,
                        effort,
                        start,
                    ) {
                        ui.action_failed(shell_error(&error));
                    }
                }
            }
            UiAction::StartGoal {
                args,
                cwd,
                model,
                agent,
                effort,
                branch,
                column,
            } => {
                match tui_ui::parse_goal_command(&args) {
                    GoalCommand::Set {
                        objective,
                        token_budget,
                    } => {
                        if !shell.state.has(caps::GOAL_CONTROL) {
                            ui.goal_control_unsupported();
                            continue;
                        }
                        if token_budget.is_some() && !shell.state.has(caps::GOAL_BUDGET) {
                            ui.goal_budget_unsupported();
                            continue;
                        }
                        let start = PendingStart::Goal {
                            objective,
                            token_budget,
                        };
                        if let Some(target) = branch {
                            queue_branch_start(
                                branches, branch_hub, column, cwd, target, start, model, agent,
                                effort,
                            );
                        } else {
                            let cwd = cwd.map(|path| path.to_string_lossy().into_owned());
                            if let Err(error) = begin_start(
                                shell,
                                handle,
                                pending_start,
                                column,
                                cwd,
                                model,
                                agent,
                                effort,
                                start,
                            ) {
                                ui.action_failed(shell_error(&error));
                            }
                        }
                    }
                    GoalCommand::Invalid(reason) => ui.goal_invalid(reason),
                    // 落地页没有会话：看状态与控制词都没有落点，给一句提示
                    _ if shell.state.has(caps::GOAL_CONTROL) => ui.goal_start_hint(),
                    _ if shell.state.has(caps::GOAL_STATE) => ui.goal_read_hint(),
                    _ => ui.goal_unsupported(),
                }
            }
            UiAction::NewSession {
                model,
                agent,
                effort,
            } => match shell.create_session(None, model, agent, effort) {
                Ok(request) => {
                    let column = ui.focused_column();
                    pending_start.register(request.id, column, None);
                    let _ = handle.commands.send(request);
                }
                Err(error) => ui.action_failed(shell_error(&error)),
            },
            UiAction::OpenModel { query } => {
                if !shell.state.has(caps::MODELS_LIST) {
                    ui.model_unsupported();
                } else if ui.focused_session(&shell.state).is_some()
                    && !shell.state.has(caps::MODELS_SWITCH)
                {
                    ui.model_switch_unsupported();
                } else {
                    ui.open_model(&shell.state, query);
                    if let Ok(Some(request)) = shell.refresh_models() {
                        let _ = handle.commands.send(request);
                    }
                }
            }
            UiAction::SetModel { session, model } => {
                let result = shell.set_model(&session, model);
                send_result(handle, ui, result);
            }
            UiAction::OpenAgents { query } => {
                if !shell.state.has(caps::AGENTS_LIST) {
                    ui.agents_unsupported();
                } else if ui.focused_session(&shell.state).is_some()
                    && !shell.state.has(caps::AGENTS_SWITCH)
                {
                    ui.agents_switch_unsupported();
                } else {
                    ui.open_agents(&shell.state, query);
                    if let Ok(Some(request)) = shell.refresh_agents() {
                        let _ = handle.commands.send(request);
                    }
                }
            }
            UiAction::OpenPermission { query } => {
                if !shell.state.has(caps::INTERACTION_PERMISSION) {
                    ui.permission_unsupported();
                } else if ui.focused_session(&shell.state).is_none() {
                    ui.permission_session_required();
                } else {
                    ui.open_permission(&shell.state, query);
                }
            }
            UiAction::OpenEffort { query } => {
                if !shell.state.has(caps::MODELS_EFFORT) {
                    ui.effort_unsupported();
                } else {
                    ui.open_effort(&shell.state, query);
                    if let Ok(Some(request)) = shell.refresh_models() {
                        let _ = handle.commands.send(request);
                    }
                }
            }
            UiAction::SetEffort { session, effort } => {
                let result = shell.set_effort(&session, effort);
                send_result(handle, ui, result);
            }
            UiAction::OpenCwdPicker { start } => {
                ui.open_file_picker(FilePickMode::Dir, start);
            }
            UiAction::OpenBranches { dir } => {
                branch_hub.submit_list(&dir);
            }
            UiAction::RevealPath { path } => crate::io::reveal::open(&path),
            UiAction::OpenSystemPicker {
                request,
                mode,
                start,
                title,
            } => {
                let kind = match mode {
                    FilePickMode::Dir => PickKind::Dir,
                    FilePickMode::File => PickKind::File,
                };
                native_picker.submit(request, kind, start, title);
            }
            UiAction::OpenFiles { session, path } => {
                // 基准根：会话取它的 cwd，落地页取底角选中的 cwd；都没有时交给
                // UI 按程序 cwd 兜底。默认根与显式相对路径共用这一个基准
                let base = match &session {
                    Some(session) => shell
                        .state
                        .sessions
                        .get(session)
                        .and_then(|entry| entry.meta.cwd.clone())
                        .map(std::path::PathBuf::from),
                    None => ui.launchpad_cwd(),
                };
                let start = match path {
                    Some(path) if path.is_absolute() => Some(path),
                    Some(path) => base.map(|base| base.join(&path)).or(Some(path)),
                    None => base,
                };
                ui.open_files(start);
            }
            UiAction::SetAgent { session, agent } => {
                let result = shell.set_agent(&session, agent);
                send_result(handle, ui, result);
            }
            UiAction::SetPermission { session, mode } => {
                let result = shell.set_permission(&session, mode);
                send_result(handle, ui, result);
            }
            UiAction::Attach { session, target } => match shell.attach(&session) {
                Ok(commands) => {
                    for command in commands {
                        let _ = handle.commands.send(command);
                    }
                    crate::app::bridge::send_session_catalogs(shell, handle, &session);
                    if let Some(displaced) = ui.attach(&session, target) {
                        shell.detach(&displaced);
                    }
                    ui.clear_pending_selection();
                }
                Err(error) => ui.action_failed(shell_error(&error)),
            },
            UiAction::Detach { session } => {
                shell.detach(&session);
            }
            UiAction::View { session } => match shell.view(&session) {
                Ok(commands) => {
                    for command in commands {
                        let _ = handle.commands.send(command);
                    }
                }
                Err(error) => ui.action_failed(shell_error(&error)),
            },
            UiAction::Unview { session } => {
                shell.unview(&session);
            }
            UiAction::Fork { session, at } => {
                match shell.fork(&session, &at) {
                    Ok(request) => {
                        // 分叉沿用发起列：新会话就地落到那一列
                        let column = ui.focused_column();
                        pending_start.register(request.id, column, Some(PendingStart::Fork));
                        let _ = handle.commands.send(request);
                    }
                    Err(error) => ui.action_failed(shell_error(&error)),
                }
            }
            UiAction::OpenRewind { session, at } => {
                let entry = shell.state.sessions.get(&session);
                let running = entry.is_some_and(|entry| {
                    matches!(
                        entry.meta.status,
                        tui_model::SessionStatus::Working | tui_model::SessionStatus::Waiting
                    )
                });
                let loaded =
                    entry.is_some_and(|entry| !entry.incomplete && entry.projection.is_some());
                if !shell.state.has(caps::SESSIONS_REWIND) {
                    ui.action_failed(shell_error(&tui_shell::ShellError::CapabilityUnavailable(
                        caps::SESSIONS_REWIND,
                    )));
                } else if running {
                    ui.action_failed(shell_error(&tui_shell::ShellError::RewindWhileRunning));
                } else if !loaded {
                    ui.action_failed(shell_error(&tui_shell::ShellError::RewindUnavailable));
                } else {
                    ui.open_rewind(&shell.state, &session, at);
                }
            }
            UiAction::Rewind { session, at } => {
                // 草稿等 `session_rewound` 到达后由 bridge 回填；失败时保持原样
                match shell.rewind(&session, &at) {
                    Ok(request) => {
                        let _ = handle.commands.send(request);
                    }
                    Err(error) => ui.action_failed(shell_error(&error)),
                }
            }
            UiAction::Rename { session, title } => {
                let result = shell.rename(&session, title);
                send_result(handle, ui, result);
            }
            UiAction::Delete { session } => {
                let result = shell.delete(&session);
                send_result(handle, ui, result);
            }
            UiAction::Respond {
                session,
                request,
                value,
            } => {
                let result = shell.respond(&session, &request, value);
                send_result(handle, ui, result);
            }
            UiAction::Dismiss { session, request } => {
                let result = shell.dismiss(&session, &request);
                send_result(handle, ui, result);
            }
            UiAction::CompleteFiles {
                session,
                query,
                limit,
            } => {
                let result = shell.complete_files(&session, query, limit);
                send_result(handle, ui, result);
            }
            UiAction::SetTheme { name } => {
                let theme = ui
                    .theme_catalog()
                    .iter()
                    .find(|choice| choice.name == name)
                    .map(|choice| choice.theme);
                if let Some(theme) = theme {
                    ui.set_theme(theme);
                }
                config.ui.theme = name;
                save.touch(now_ms());
            }
            UiAction::SetLanguage { language } => {
                let language = language_setting(language);
                config.ui.language = language;
                ui.set_language(resolve_language(language));
                save.touch(now_ms());
            }
            #[cfg(feature = "media")]
            UiAction::SetMediaMode { mode } => {
                ui.set_media_mode(mode);
                config.ui.media_mode = media_setting(mode);
                save.touch(now_ms());
            }
            UiAction::SetNotifications { policy } => {
                config.ui.notifications = notification_setting(policy);
                save.touch(now_ms());
            }
            UiAction::SetMouse { enabled } => {
                config.ui.mouse = enabled;
                save.touch(now_ms());
            }
            UiAction::SetRcipBrief { enabled } => {
                config.inject.rcip_brief = enabled;
                save.touch(now_ms());
            }
            UiAction::SetTimeContext { enabled } => {
                config.inject.time_context = enabled;
                save.touch(now_ms());
            }
            #[cfg(feature = "vim")]
            UiAction::SetVim { enabled } => {
                let enabled = enabled.unwrap_or(!ui.vim_enabled());
                ui.set_vim(enabled);
                config.ui.vim = enabled;
                save.touch(now_ms());
                ui.info(t(if enabled {
                    "notice.vim_on"
                } else {
                    "notice.vim_off"
                }));
            }
            UiAction::LoadManageSupport => {
                send_manage(handle, ui, shell.manage_support());
            }
            UiAction::LoadProviders => {
                send_manage(handle, ui, shell.list_providers());
            }
            UiAction::SaveProvider { provider, api_key } => {
                send_manage(handle, ui, shell.save_provider(provider, api_key));
            }
            UiAction::RemoveProvider { id } => {
                send_manage(handle, ui, shell.remove_provider(id));
            }
            UiAction::ProbeProvider {
                provider,
                protocol,
                base_url,
                headers,
                api_key,
            } => {
                send_manage(
                    handle,
                    ui,
                    shell.probe_provider(provider, protocol, base_url, headers, api_key),
                );
            }
            UiAction::SaveModel { model } => {
                send_manage(handle, ui, shell.save_model(model));
            }
        }
    }
}

/// 管理面应答：数据交给 UI，必要时补拉供应商目录或模型目录
pub(crate) fn apply_manage_reply(
    handle: &AdapterHandle,
    shell: &mut Shell,
    ui: &mut Ui,
    reply: AdapterReply,
) {
    match reply {
        AdapterReply::ManageSupport(support) => {
            let providers = support.provider.is_some();
            ui.manage_support_loaded(support);
            if providers {
                send_manage(handle, ui, shell.list_providers());
            } else {
                refresh_models(handle, shell);
                ui.manage_models_refreshed();
            }
        }
        AdapterReply::ProviderList(providers) => ui.providers_loaded(providers),
        AdapterReply::ProviderSaved(provider) => {
            ui.provider_saved(provider);
            send_manage(handle, ui, shell.list_providers());
            refresh_models(handle, shell);
        }
        AdapterReply::ProviderRemoved => {
            ui.provider_removed();
            send_manage(handle, ui, shell.list_providers());
            refresh_models(handle, shell);
        }
        AdapterReply::ProviderProbe(result) => ui.provider_probed(result),
        AdapterReply::ModelSaved(model) => {
            ui.model_saved(model);
            refresh_models(handle, shell);
        }
        AdapterReply::Failed(error) => ui.manage_failed(&error.message),
        AdapterReply::TimedOut(method) => ui.manage_failed(&format!("{method} timed out")),
        _ => {}
    }
}

/// 管理面命令发出前就被 shell 拒绝（能力缺失、前置不满足）时也回管理屏：
/// 底栏就地报错并解除等待，不能落到全局 toast，更不能把表单卡在 `awaiting`
fn send_manage(handle: &AdapterHandle, ui: &mut Ui, result: Result<AdapterRequest, ShellError>) {
    match result {
        Ok(request) => {
            let _ = handle.commands.send(request);
        }
        Err(error) => ui.manage_failed(&shell_error(&error)),
    }
}

fn refresh_models(handle: &AdapterHandle, shell: &mut Shell) {
    if let Ok(Some(request)) = shell.refresh_models() {
        let _ = handle.commands.send(request);
    }
}

/// 分支落地成功的回执：worktree 带路径，普通切换只报分支
fn branch_toast(resolved: &Resolved, target: &WorktreeChoice) -> String {
    let path = tui_fs::display_path(&resolved.cwd);
    match target {
        WorktreeChoice::Current => tf("branch.switched", &[("branch", &resolved.branch)]),
        WorktreeChoice::Existing(_) => tf(
            "branch.worktree_reused",
            &[("branch", &resolved.branch), ("path", &path)],
        ),
        WorktreeChoice::New => tf(
            "branch.worktree_created",
            &[("branch", &resolved.branch), ("path", &path)],
        ),
    }
}

/// 分支 worker 的结果：列表开浮层，落地结果建会话或还原草稿
pub(crate) fn apply_branch_result(
    result: BranchOutcome,
    shell: &mut Shell,
    handle: &AdapterHandle,
    ui: &mut Ui,
    pending_start: &mut PendingStarts,
    branches: &mut BranchLaunches,
) {
    match result {
        BranchOutcome::List { dir, result } => match result {
            Ok(catalog) => {
                ui.open_branch_manager(&shell.state, &dir, catalog);
            }
            Err(error) => ui.action_failed(git_error(&error)),
        },
        BranchOutcome::Resolve { id, result } => {
            let Some(launch) = branches.settle(id) else {
                return;
            };
            match result {
                Ok(resolved) => {
                    let toast = branch_toast(&resolved, &launch.target);
                    let cwd = resolved.cwd.to_string_lossy().into_owned();
                    ui.set_launchpad_cwd(resolved.cwd);
                    match begin_start(
                        shell,
                        handle,
                        pending_start,
                        launch.column,
                        Some(cwd),
                        launch.model,
                        launch.agent,
                        launch.effort,
                        launch.start,
                    ) {
                        Ok(()) => ui.toast(toast),
                        Err(error) => ui.branch_start_failed(&shell_error(&error)),
                    }
                }
                Err(error) => ui.branch_start_failed(&git_error(&error)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(text: &str) -> Option<PendingStart> {
        Some(PendingStart::Prompt(text.to_owned()))
    }

    fn bare_shell() -> Shell {
        Shell::new(
            tui_model::AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            tui_model::CapabilitySet::new(),
        )
    }

    #[test]
    fn a_first_prompt_keeps_its_briefing_when_asked_to() {
        let shell = bare_shell();
        let policy = tui_orch::OrchPolicy::default();
        let text = first_prompt("画个图".to_owned(), true, None, &shell, &policy);
        assert!(text.contains("<｜rcip_brief_start｜>"), "{text}");
        #[cfg(feature = "echo")]
        assert!(text.contains("- echo — "), "{text}");
        #[cfg(feature = "media")]
        assert!(text.contains("- svg_viewer — "), "{text}");
        // 读工具总能出现在清单里，不需要额外能力
        assert!(text.contains("- agent_list — "), "{text}");
        assert!(text.ends_with("画个图"), "{text}");
        assert_eq!(
            first_prompt("画个图".to_owned(), false, None, &shell, &policy),
            "画个图"
        );
    }

    #[test]
    fn a_time_context_goes_before_the_brief() {
        let time = tui_rcip::time_context("2026-12-06T16:11:57+08:00[Asia/Shanghai]");
        let shell = bare_shell();
        let policy = tui_orch::OrchPolicy::default();
        let text = first_prompt("画个图".to_owned(), true, Some(&time), &shell, &policy);
        assert!(text.starts_with(&time), "{text}");
        let brief = text
            .find("<｜rcip_brief_start｜>")
            .expect("说明紧随时间上下文");
        assert!(time.len() < brief, "{text}");
        assert!(text.ends_with("画个图"), "{text}");
        assert_eq!(with_time("画个图".to_owned(), None), "画个图");
    }

    #[test]
    fn auto_brief_only_counts_when_tools_are_registered() {
        assert!(
            wants_brief(true, false, false),
            "显式 `/rikkatui` 不受配置影响"
        );
        assert!(!wants_brief(false, false, true));
        assert!(wants_brief(false, true, true));
        assert!(!wants_brief(false, true, false));
    }

    #[test]
    fn same_column_starts_settle_in_command_order() {
        let column = Ui::new().focused_column();
        let mut pending = PendingStarts::default();
        pending.register(CommandId(1), column, prompt("first"));
        pending.register(CommandId(2), column, prompt("second"));

        assert_eq!(
            pending.settle(CommandId(1)),
            Some((column, prompt("first")))
        );
        assert_eq!(
            pending.settle(CommandId(2)),
            Some((column, prompt("second")))
        );
        assert_eq!(pending.settle(CommandId(3)), None);
    }

    #[test]
    fn a_new_session_register_does_not_drop_a_pending_prompt() {
        let column = Ui::new().focused_column();
        let mut pending = PendingStarts::default();
        pending.register(CommandId(1), column, prompt("first"));
        pending.register(CommandId(2), column, None);

        assert_eq!(
            pending.settle(CommandId(1)),
            Some((column, prompt("first")))
        );
        assert_eq!(pending.settle(CommandId(2)), Some((column, None)));
    }

    #[test]
    fn branch_results_report_what_the_launch_did() {
        let cwd = PathBuf::from("/w/feat-x");
        let worktree = Resolved {
            cwd: cwd.clone(),
            branch: "feat/x".to_owned(),
            worktree: true,
        };
        let switched = branch_toast(
            &Resolved {
                cwd: PathBuf::from("/repo"),
                branch: "dev".to_owned(),
                worktree: false,
            },
            &WorktreeChoice::Current,
        );
        assert!(switched.contains("dev"), "{switched}");
        let created = branch_toast(&worktree, &WorktreeChoice::New);
        let reused = branch_toast(&worktree, &WorktreeChoice::Existing(cwd));
        for toast in [&created, &reused] {
            assert!(toast.contains("feat/x"), "{toast}");
            assert!(toast.contains("/w/feat-x"), "{toast}");
        }
        assert_ne!(created, reused, "新建与复用要分开说");
    }

    /// 分支落地后建会话的宿主链路：真实仓库解析 + 真实 mock 适配器收 `sessions.create`
    ///
    /// mock 适配器是另一个包的产物，没构建时跳过；PTY 用例也是同一条约定
    #[test]
    fn a_branch_launch_creates_the_session_in_the_resolved_worktree() {
        let Some(mock) = mock_adapter() else {
            return;
        };
        if !git_available() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let worktrees = root.path().join("worktrees");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.email", "probe@example.com"]);
        git(&repo, &["config", "user.name", "probe"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&repo, &["branch", "feat/x"]);

        let hub = BranchHub::new(worktrees.clone());
        let handle = tui_adapter::start(
            &tui_adapter::AdapterSpec::new(mock.to_string_lossy().into_owned())
                .with_args(["--serve"]),
            tui_adapter::AdapterOptions::default(),
        )
        .expect("start mock adapter");
        let mut shell = Shell::new(handle.info.clone(), handle.capabilities.clone());
        let mut ui = Ui::new();
        ui.set_launchpad_cwd(repo.clone());
        let column = ui.focused_column();
        let mut pending = PendingStarts::default();
        let mut branches = BranchLaunches::default();
        queue_branch_start(
            &mut branches,
            &hub,
            column,
            Some(repo.clone()),
            BranchTarget {
                branch: tui_fs::git::BranchRef::Local("feat/x".to_owned()),
                target: WorktreeChoice::New,
            },
            PendingStart::Prompt("hello".to_owned()),
            None,
            None,
            None,
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let result = loop {
            if let Some(result) = hub.try_result() {
                break result;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "branch worker timed out"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        apply_branch_result(
            result,
            &mut shell,
            &handle,
            &mut ui,
            &mut pending,
            &mut branches,
        );
        let cwd = ui.launchpad_cwd().expect("落地页 cwd 跟随 worktree");
        assert!(cwd.starts_with(&worktrees), "{}", cwd.display());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let created = loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match handle.events.recv_timeout(left) {
                Ok(notification) => {
                    if let tui_model::AdapterEvent::SessionCreated { meta } = notification.event {
                        break meta;
                    }
                }
                Err(_) => panic!("adapter never created the session"),
            }
        };
        assert_eq!(
            created.cwd.as_deref().map(std::path::Path::new),
            Some(cwd.as_path()),
            "会话 cwd 要用解析结果"
        );
    }

    fn mock_adapter() -> Option<PathBuf> {
        let path = std::env::current_exe()
            .ok()?
            .parent()?
            .parent()?
            .join(if cfg!(windows) {
                "mock-adapter.exe"
            } else {
                "mock-adapter"
            });
        path.exists().then_some(path)
    }

    fn git_available() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed in {}", dir.display());
    }

    #[test]
    fn branch_launches_settle_once_per_id() {
        let column = Ui::new().focused_column();
        let launch = |text: &str| BranchLaunch {
            column,
            start: PendingStart::Prompt(text.to_owned()),
            model: None,
            agent: None,
            effort: None,
            target: WorktreeChoice::Current,
        };
        let mut launches = BranchLaunches::default();
        let first = launches.register(launch("first"));
        let second = launches.register(launch("second"));
        assert_ne!(first, second);
        assert_eq!(
            launches.settle(first).map(|launch| launch.start),
            prompt("first")
        );
        assert!(launches.settle(first).is_none());
        assert_eq!(
            launches.settle(second).map(|launch| launch.start),
            prompt("second")
        );
        assert!(launches.settle(u64::MAX).is_none());
    }
}
