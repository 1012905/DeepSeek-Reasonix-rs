//! 动作与按键：命令、快捷键、发送与代理切换
//!
//! 这些全是对话视图自己的语义：草稿、正文滚动与展开状态都在 `ChatView` 上，
//! 宿主状态只经 `Cx` 读，跨屏的落点（开浮层、发命令）写进 `Outcome`

use tui_input::{EditCommand, Motion};
use tui_input::{KeyCode, KeyEvent};
use tui_model::{PromptDelivery, caps};
use tui_render::{TextCache, VirtualPosition};
use tui_shell::Action;
use tui_shell::SessionEntry;

use super::running;
use crate::input::{CaretTarget, apply_edit, cut_text};
use crate::popups;
use crate::screens::chat;
use crate::screens::chat::ChatView;
use crate::view::Cx;
use crate::{
    KernelCommand, KernelEntry, Outcome, Screen, SkillCommand, UiAction, adapter_command,
    kernel_command, next_agent_id, reserved_command, skill_by_alias, skill_command, t, tf,
};
use rikka_tui::editor::Editor;
use rikka_tui::list::ListCursor;

impl ChatView {
    pub(crate) fn handle_action(
        &mut self,
        cx: &Cx<'_>,
        entry: &SessionEntry,
        action: &Action,
        outcome: &mut Outcome,
        cache: &mut TextCache,
    ) {
        let capabilities = &cx.app.resolved;
        let delivery = capabilities.has(caps::PROMPT_DELIVERY);
        let session = self.session.clone();
        match action {
            Action::PasteImage => self.request_image(capabilities, outcome),
            Action::SendPrompt => self.submit(
                &entry.skills,
                &entry.commands,
                capabilities,
                cx.kernels,
                PromptDelivery::Steer,
                outcome,
            ),
            Action::QueueFollowUp => {
                if delivery && running(entry) {
                    self.submit(
                        &entry.skills,
                        &entry.commands,
                        capabilities,
                        cx.kernels,
                        PromptDelivery::FollowUp,
                        outcome,
                    );
                } else {
                    self.open_completion(cx, entry, outcome);
                }
            }
            Action::OpenHistory => {
                outcome.overlay(Some(session), Box::new(popups::open_history()));
            }
            Action::OpenExternalEditor => {
                outcome.actions.push(UiAction::ExternalEditor {
                    session: Some(session),
                    text: self.draft.text().to_owned(),
                });
            }
            Action::ExpandDraft => self.toggle_full_draft(cx, outcome),
            Action::OpenTrajectory => {
                outcome.open(Screen::Trajectory(session));
            }
            Action::OpenRequest(request) => {
                if let Some(pending) = entry.pending_requests.get(request)
                    && !pending.responding
                    && tui_shell::request_surfaces_available(capabilities, pending.request.kind)
                {
                    let namespace = self.namespace.clone();
                    self.panel = Some(crate::screens::chat::request::RequestPanel::new(
                        &pending.request,
                        &namespace,
                    ));
                }
            }
            Action::OpenModel => outcome.actions.push(UiAction::OpenModel { query: None }),
            Action::OpenAgents => outcome.actions.push(UiAction::OpenAgents { query: None }),
            Action::OpenPermission => outcome
                .actions
                .push(UiAction::OpenPermission { query: None }),
            Action::OpenEffort => outcome.actions.push(UiAction::OpenEffort { query: None }),
            Action::CycleAgent => self.cycle_agent(cx, entry, outcome),
            Action::InterruptAndSend => {
                if delivery {
                    let delivery = if running(entry) {
                        PromptDelivery::Interrupt
                    } else {
                        PromptDelivery::Steer
                    };
                    self.submit(
                        &entry.skills,
                        &entry.commands,
                        capabilities,
                        cx.kernels,
                        delivery,
                        outcome,
                    );
                }
            }
            Action::Edit(command) => {
                self.handle_edit_command(command.clone(), outcome, cache);
            }
            Action::Escape => {
                if running(entry) {
                    // 适配器不支持打断时 Esc 什么也不做：没有可发的命令
                    if capabilities.has(caps::SESSIONS_INTERRUPT) {
                        outcome.actions.push(UiAction::Interrupt { session });
                    }
                } else if !self.draft.text().is_empty() {
                    self.edit_draft(Editor::clear);
                } else if self.message_focus.take().is_some() {
                    // 消息聚焦先让 Esc 收掉，再按一次才退层
                } else {
                    // 草稿空着才是「退一层」：从会话屏进来的列带着返回栈，回列表；
                    // 没有返回栈的对话列什么也不做
                    outcome.back();
                }
            }
            Action::ScrollUp => self.scroll_by(-1, cache),
            Action::ScrollDown => self.scroll_by(1, cache),
            Action::PageUp => {
                let page = i32::from(half_page(self.last_viewport));
                self.scroll_by(-page, cache);
            }
            Action::PageDown => {
                let page = i32::from(half_page(self.last_viewport));
                self.scroll_by(page, cache);
            }
            Action::ScrollTop => {
                self.scroll_to(VirtualPosition::Row { index: 0, cut: 0 });
            }
            Action::ScrollBottom => self.scroll_to(VirtualPosition::Bottom),
            _ => {}
        }
    }

    /// 编辑命令的统一入口：纵向移动要软换行几何，其余直接落到缓冲区
    pub(crate) fn handle_edit_command(
        &mut self,
        command: EditCommand,
        outcome: &mut Outcome,
        cache: &mut TextCache,
    ) {
        let visual = match &command {
            EditCommand::Move {
                motion: Motion::VisualUp,
                extend,
            } => Some((true, *extend)),
            EditCommand::Move {
                motion: Motion::VisualDown,
                extend,
            } => Some((false, *extend)),
            _ => None,
        };
        if let Some((up, extend)) = visual {
            if let Some(offset) = self.visual_move(up, cache) {
                self.edit_draft(|draft| draft.move_to(offset, extend));
            } else if !extend {
                // 首末视觉行转历史召回；扩选时不召回，否则选中的内容会整体跳走
                self.edit_draft(|draft| {
                    if up {
                        draft.history_prev();
                    } else {
                        draft.history_next();
                    }
                });
            }
            return;
        }
        // 剪切（Kill 选区）与 Ctrl+C 同一条出口：文本交给前端写系统剪贴板
        let cut = cut_text(&command, &self.draft);
        self.edit_draft(|draft| draft.apply(command));
        if let Some(text) = cut {
            outcome.actions.push(UiAction::Copy(text));
        }
    }

    /// 统一编辑入口：命令、字符、粘贴与落点都从这里落到草稿
    pub(crate) fn apply_editor_effect(&mut self, effect: &crate::Effect) -> bool {
        let target = CaretTarget {
            region: &self.draft_region,
            window: chat::draft_field(&self.draft_region, &self.draft).window(),
            len: self.draft.text().len(),
        };
        if !apply_edit(effect, &mut self.draft, Some(target)) {
            return false;
        }
        self.field.touch();
        true
    }

    pub(crate) fn handle_key(
        &mut self,
        cx: &Cx<'_>,
        entry: &SessionEntry,
        key: KeyEvent,
        outcome: &mut Outcome,
        _cache: &mut TextCache,
    ) {
        if crate::global_navigation(key, outcome) {
            return;
        }
        let capabilities = &cx.app.resolved;
        if key.modifiers.ctrl && key.code == KeyCode::Char(' ') {
            if !capabilities.has(caps::FILES_COMPLETE) {
                return;
            }
            let anchor = popups::token_anchor(self.draft.text(), self.draft.caret());
            let query = self.draft.text()[anchor..].trim().to_owned();
            if query.is_empty() {
                return;
            }
            outcome.overlay(
                Some(self.session.clone()),
                Box::new(popups::CompletionOverlay {
                    items: Vec::new(),
                    cursor: ListCursor::default(),
                    anchor,
                    file_mode: true,
                    query: query.clone(),
                    waiting: true,
                }),
            );
            outcome.actions.push(UiAction::CompleteFiles {
                session: self.session.clone(),
                query,
                limit: Some(10),
            });
            return;
        }
        // 走到这里的只剩键位表没接管的裸按键；移动与删除都由 `Action::Edit` 覆盖，
        // 这里只接字符，避免同一动作两套语义
        if key.modifiers.ctrl || key.modifiers.alt {
            return;
        }
        let typed = matches!(key.code, KeyCode::Char(_));
        if self.apply_editor_effect(&crate::Effect::Key(key)) && typed {
            self.open_completion(cx, entry, outcome);
        }
    }

    /// 发送类动作把正文跟到底部，别停在上次滚走的位置
    fn follow_bottom(&mut self) {
        self.virtual_state.borrow_mut().position = VirtualPosition::Bottom;
    }

    pub(crate) fn submit(
        &mut self,
        skills: &[tui_model::SkillSpec],
        commands: &[tui_model::CommandSpec],
        capabilities: &tui_model::ResolvedCapabilities,
        kernels: &[KernelEntry],
        delivery: PromptDelivery,
        outcome: &mut Outcome,
    ) {
        // 图片 chip 不展开（回调返回 None，显示文字留在正文）；附件另按原子收集
        let text = self.draft.expand(|_| None).trim().to_owned();
        if text.is_empty() {
            return;
        }
        // 上一次技能没送达的原文留到回执；新的提交不再等它
        self.pending_skill = None;
        let session = self.session.clone();
        if let Some(command) = kernel_command(&text, kernels) {
            match command {
                KernelCommand::Open => {
                    self.take_draft();
                    self.follow_bottom();
                    outcome.overlay(Some(session), Box::new(popups::open_kernels(kernels)));
                }
                KernelCommand::Switch(id) => {
                    self.take_draft();
                    self.follow_bottom();
                    outcome.confirm(popups::ConfirmOverlay::kernel_restart(&id));
                }
                KernelCommand::Unknown(id) => {
                    let ids = kernels
                        .iter()
                        .map(|kernel| kernel.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    outcome.reject(tf("kernel.unknown", &[("id", &id), ("ids", &ids)]));
                }
                KernelCommand::Invalid => outcome.reject(t("kernel.usage").to_owned()),
            }
            return;
        }
        if let Some(command) = reserved_command(&text, Some(&session), delivery) {
            // `/rikkatui` 也是发送：草稿等到 `prompt_sent` 再清，失败时原样保留
            if command.keeps_draft() {
                self.follow_bottom();
            } else {
                self.take_draft();
            }
            outcome.reserved(command);
            return;
        }
        // 技能先进：`/skill:` 是前端命名空间，适配器命令不占这个名字
        if let Some(command) = skill_command(&text) {
            // 真正的触发才留原文：半截形态只报用法，没有正文可还
            if matches!(command, SkillCommand::Call { .. }) {
                self.pending_skill = Some(text.clone());
            }
            self.take_draft();
            self.follow_bottom();
            match command {
                // 裸 `/skill` 只做本地列举，不跑模型；顺手重取一次目录
                SkillCommand::List => {
                    outcome.overlay(Some(session.clone()), Box::new(popups::open_skills()));
                    outcome.actions.push(UiAction::RefreshSkills { session });
                }
                SkillCommand::Call { skill, text } => {
                    outcome.actions.push(UiAction::Skill {
                        session,
                        skill,
                        text,
                        delivery,
                    });
                }
                SkillCommand::Unnamed => outcome.actions.push(UiAction::Skill {
                    session,
                    skill: String::new(),
                    text: String::new(),
                    delivery,
                }),
            }
            return;
        }
        // `/name` 是已注册的技能别名：与 `/skill:<name>` 等价
        if let Some((skill, task)) = skill_by_alias(&text, skills, commands, !kernels.is_empty()) {
            self.pending_skill = Some(text.clone());
            self.take_draft();
            self.follow_bottom();
            outcome.actions.push(UiAction::Skill {
                session,
                skill,
                text: task,
                delivery,
            });
            return;
        }
        // 适配器命令不进模型：目录里有这个名字就交给适配器执行
        if let Some((command, args)) = adapter_command(&text, commands, capabilities) {
            self.take_draft();
            self.follow_bottom();
            outcome.actions.push(UiAction::Invoke {
                session,
                command,
                args,
            });
            return;
        }
        // 纯文字在 `prompt_sent` 才清空；带附件的上传要跨多个来回，草稿先收进
        // `pending_prompt`，发出后才记历史，失败时整体放回
        self.follow_bottom();
        let attachments = self.live_attachments();
        if !attachments.is_empty() {
            if self.pending_prompt.is_some() {
                outcome.reject(t("error.upload_busy"));
                return;
            }
            self.pending_prompt = Some((self.draft.clone(), self.attachments.clone()));
            self.take_draft();
        }
        outcome.actions.push(UiAction::Prompt {
            session,
            text,
            delivery,
            attachments,
        });
    }

    /// Shift+Tab：切到目录里的下一个 agent；当前 agent 不在目录里时从头开始
    pub(crate) fn cycle_agent(&mut self, cx: &Cx<'_>, entry: &SessionEntry, outcome: &mut Outcome) {
        let Some(agent) = next_agent_id(&cx.app.agents, entry.meta.agent.as_deref()) else {
            return;
        };
        outcome.actions.push(UiAction::SetAgent {
            session: self.session.clone(),
            agent: agent.to_owned(),
        });
    }
}

/// 翻页步长：正文可视区的一半，至少一行
fn half_page(viewport: u16) -> u16 {
    (viewport / 2).max(1)
}

#[cfg(test)]
mod tests {
    use super::half_page;

    #[test]
    fn paging_steps_half_the_viewport() {
        assert_eq!(half_page(0), 1, "还没渲染过也要走一行");
        assert_eq!(half_page(1), 1, "一行高只能走一行");
        assert_eq!(half_page(30), 15);
        assert_eq!(half_page(31), 15, "奇数向下取半");
    }
}
