//! 提示词投递：用户消息、宿主结果回灌、编排事件与技能触发。

use tui_model::{AdapterCommand, AdapterRequest, PromptDelivery, SessionId, SessionStatus, caps};
use tui_rcip::{result_message, result_with_events_message};

use crate::projection::HostCallResult;

use super::super::{CommandKind, FeedbackSend, MAX_RCIP_ROUNDS, Shell, ShellError};

impl Shell {
    pub fn prompt(
        &mut self,
        session: &SessionId,
        text: String,
        delivery: PromptDelivery,
        attachments: Vec<tui_model::BlobRef>,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::CHAT_STREAM)?;
        self.require(caps::PROMPT_SEND)?;
        if !attachments.is_empty() {
            self.require(caps::PROMPT_ATTACHMENTS)?;
        }
        self.require_session(session)?;
        let delivery = self.running_delivery(session, delivery);
        if delivery != PromptDelivery::Steer {
            self.require(caps::PROMPT_DELIVERY)?;
        }
        let request = self.start_command(
            CommandKind::Prompt {
                session: session.clone(),
                delivery,
                text: text.clone(),
                feedback: None,
            },
            AdapterCommand::Prompt {
                session: session.clone(),
                text,
                delivery,
                attachments,
            },
        );
        // 用户自己开口，自动回灌的轮次从头算
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.rcip_rounds = 0;
        }
        Ok(request)
    }

    /// 会话是否正在跑一轮。注入要等这一轮收尾：回合中间插进去的提示词会排在
    /// 回灌前面，模型就看不到自己刚发起的调用的结果。
    /// 适配器不推状态变更，`meta.status` 多数时候停在 `Idle`，以投影里的回合为准
    pub fn is_running(&self, session: &SessionId) -> bool {
        let Some(entry) = self.state.sessions.get(session) else {
            return false;
        };
        matches!(
            entry.meta.status,
            SessionStatus::Working | SessionStatus::Waiting
        ) || entry
            .projection
            .as_ref()
            .is_some_and(|projection| projection.is_running())
    }

    /// 空闲没有可注入或可打断的执行，排队与打断都折成直接发送
    fn running_delivery(&self, session: &SessionId, delivery: PromptDelivery) -> PromptDelivery {
        if self.is_running(session) {
            delivery
        } else {
            PromptDelivery::Steer
        }
    }

    /// 把一批需要回灌的宿主调用结果送回模型：合成一条提示词，`FollowUp` 投递。
    /// `events` 是阻塞交付期间扣住的事件正文，接在结果信封后面一起送回
    ///
    /// 调用方只传需要回灌的结果，并保证非空；全静默时不要调用，否则会发出空信封
    /// 并白白占掉一轮自动回灌。连续回灌超过 [`MAX_RCIP_ROUNDS`] 轮就停下——结果
    /// 已经在卡片上，再送回去只会让模型自己转圈；用户发一句话即重新计数
    pub fn submit_host_results(
        &mut self,
        session: &SessionId,
        reports: &[HostCallResult],
        events: Option<&str>,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::CHAT_STREAM)?;
        self.require(caps::PROMPT_SEND)?;
        self.require(caps::PROMPT_DELIVERY)?;
        self.require_session(session)?;
        let rounds = self
            .state
            .sessions
            .get(session)
            .map_or(0, |entry| entry.rcip_rounds);
        if rounds >= MAX_RCIP_ROUNDS {
            return Err(ShellError::RcipRoundLimit);
        }
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.rcip_rounds = rounds.saturating_add(1);
        }
        // 先标等待，再组命令：UI 在同一个事件批次里就会按「等下一回合」收落款
        let awaiting = self
            .state
            .sessions
            .get_mut(session)
            .and_then(|entry| entry.projection.as_mut())
            .map(|projection| projection.mark_awaiting(reports))
            .unwrap_or_default();
        let result = result_message(
            reports
                .iter()
                .map(|report| (report.id.as_str(), &report.result)),
        );
        let text = match events.map(str::trim).filter(|events| !events.is_empty()) {
            Some(events) => result_with_events_message(&result, events),
            None => result,
        };
        Ok(self.start_command(
            CommandKind::Prompt {
                session: session.clone(),
                delivery: PromptDelivery::FollowUp,
                text: text.clone(),
                feedback: Some(FeedbackSend { awaiting }),
            },
            AdapterCommand::Prompt {
                session: session.clone(),
                text,
                delivery: PromptDelivery::FollowUp,
                attachments: Vec::new(),
            },
        ))
    }

    /// 多智能体事件作为一条普通提示词注入：运行中排队、空闲直发，不占回灌轮次
    pub fn submit_orch_event(
        &mut self,
        session: &SessionId,
        text: String,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::CHAT_STREAM)?;
        self.require(caps::PROMPT_SEND)?;
        self.require_session(session)?;
        let delivery = self.running_delivery(session, PromptDelivery::FollowUp);
        if delivery != PromptDelivery::Steer {
            self.require(caps::PROMPT_DELIVERY)?;
        }
        // 事件是新信息：自动回灌的轮次从头算
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.rcip_rounds = 0;
        }
        Ok(self.start_command(
            CommandKind::Prompt {
                session: session.clone(),
                delivery,
                text: text.clone(),
                feedback: None,
            },
            AdapterCommand::Prompt {
                session: session.clone(),
                text,
                delivery,
                attachments: Vec::new(),
            },
        ))
    }

    /// 触发一次技能。`text` 允许为空（只加载技能），回合与投递规则全按 `prompt` 走
    pub fn skill_invoke(
        &mut self,
        session: &SessionId,
        skill: String,
        text: String,
        delivery: PromptDelivery,
    ) -> Result<AdapterRequest, ShellError> {
        self.require(caps::SKILLS_INVOKE)?;
        self.require_session(session)?;
        let delivery = self.running_delivery(session, delivery);
        if delivery != PromptDelivery::Steer {
            self.require(caps::PROMPT_DELIVERY)?;
        }
        let request = self.start_command(
            CommandKind::Skill {
                session: session.clone(),
            },
            AdapterCommand::InvokeSkill {
                session: session.clone(),
                skill,
                text,
                delivery: Some(delivery),
            },
        );
        // 技能也是用户自己开口：自动回灌的轮次从头算
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.rcip_rounds = 0;
        }
        Ok(request)
    }
}
