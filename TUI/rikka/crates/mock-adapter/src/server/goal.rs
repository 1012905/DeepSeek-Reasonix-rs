//! 目标请求面：设置、暂停、恢复与清除
//!
//! 四个方法只表达意图，应答一律 `null`；状态一律由 `goal` 事件回传，与真实
//! 适配器一致（真源在适配器，前端不数轮次）。mock 自己也不另存一份：当前目标
//! 就是回放里最后一条 `goal` 快照，脚本与控制方法写的是同一份状态

use serde_json::Value;
use tui_model::{AdapterEvent, GoalPhase, GoalProgress, GoalState, SessionId, caps};
use tui_protocol::{
    GoalClearParams, GoalPauseParams, GoalResumeParams, GoalSetParams, ResponseError, error_code,
};

use super::state::{State, session_event};
use super::{After, Control, Server, business_error, decode_params, reply, unknown_session};

/// mock 的轮次预算；真实后端各有自己的上限
const MAX_ROUNDS: u32 = 50;

impl Server {
    /// 设置或替换目标：旧目标直接作废，新 id 从零计轮次
    pub(super) fn goal_set(&self, params: Value) -> Result<Control, ResponseError> {
        let params: GoalSetParams = decode_params(params)?;
        self.require_cap(caps::GOAL_CONTROL, Some(&params.session))?;
        if params.token_budget.is_some() {
            self.require_cap(caps::GOAL_BUDGET, Some(&params.session))?;
        }
        if params.objective.trim().is_empty() {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                "goal objective must not be empty",
            ));
        }

        let mut state = self.state.lock().unwrap();
        if !state.sessions.contains_key(&params.session) {
            return Err(unknown_session(&params.session));
        }
        state.next_goal += 1;
        let progress = match params.token_budget {
            Some(token_budget) => GoalProgress::Budget {
                tokens_used: 0,
                token_budget: Some(token_budget),
                time_used_s: Some(0),
            },
            None => GoalProgress::Rounds {
                started: 0,
                max: Some(MAX_ROUNDS),
            },
        };
        let goal = GoalState {
            id: format!("goal-{}", state.next_goal),
            objective: params.objective,
            phase: GoalPhase::Active,
            label: None,
            reason: None,
            progress: Some(progress),
        };
        let events = update(&mut state, &params.session, Some(goal));
        Ok(done(events))
    }

    /// 暂停活动中的目标；没有可暂停的按业务错误拒绝，与真实适配器一致
    pub(super) fn goal_pause(&self, params: Value) -> Result<Control, ResponseError> {
        let params: GoalPauseParams = decode_params(params)?;
        self.require_cap(caps::GOAL_CONTROL, Some(&params.session))?;

        let mut state = self.state.lock().unwrap();
        if !state.sessions.contains_key(&params.session) {
            return Err(unknown_session(&params.session));
        }
        let Some(mut goal) = current_goal(&state, &params.session) else {
            return Err(refused("no goal is set", &params.session));
        };
        if goal.phase != GoalPhase::Active {
            return Err(refused("no active goal to pause", &params.session));
        }
        goal.phase = GoalPhase::Paused;
        goal.reason = Some("paused by the user".to_owned());
        let events = update(&mut state, &params.session, Some(goal));
        Ok(done(events))
    }

    /// 恢复暂停的目标：同一 id，恢复后的续跑算新一轮预算
    pub(super) fn goal_resume(&self, params: Value) -> Result<Control, ResponseError> {
        let params: GoalResumeParams = decode_params(params)?;
        self.require_cap(caps::GOAL_CONTROL, Some(&params.session))?;

        let mut state = self.state.lock().unwrap();
        if !state.sessions.contains_key(&params.session) {
            return Err(unknown_session(&params.session));
        }
        let Some(mut goal) = current_goal(&state, &params.session) else {
            return Err(refused("no goal is set", &params.session));
        };
        if goal.phase != GoalPhase::Paused {
            return Err(refused("no paused goal to resume", &params.session));
        }
        goal.phase = GoalPhase::Active;
        goal.reason = None;
        if let Some(GoalProgress::Rounds { max, .. }) = goal.progress {
            goal.progress = Some(GoalProgress::Rounds { started: 1, max });
        }
        let events = update(&mut state, &params.session, Some(goal));
        Ok(done(events))
    }

    /// 清除目标：发一份空快照，前端据此收起芯片
    pub(super) fn goal_clear(&self, params: Value) -> Result<Control, ResponseError> {
        let params: GoalClearParams = decode_params(params)?;
        self.require_cap(caps::GOAL_CONTROL, Some(&params.session))?;

        let mut state = self.state.lock().unwrap();
        if !state.sessions.contains_key(&params.session) {
            return Err(unknown_session(&params.session));
        }
        if current_goal(&state, &params.session).is_none() {
            return Err(refused("no goal is set", &params.session));
        }
        let events = update(&mut state, &params.session, None);
        Ok(done(events))
    }
}

fn update(state: &mut State, session: &SessionId, goal: Option<GoalState>) -> Vec<After> {
    session_event(
        state,
        session,
        AdapterEvent::Goal {
            session: session.clone(),
            goal,
        },
    )
    .into_iter()
    .map(After::Event)
    .collect()
}

/// 当前目标是回放里最后一条 `goal` 快照；没有快照即没有目标
fn current_goal(state: &State, session: &SessionId) -> Option<GoalState> {
    for entry in state.replay.get(session)?.iter().rev() {
        if let AdapterEvent::Goal { goal, .. } = &entry.event {
            return goal.clone();
        }
    }
    None
}

fn done(events: Vec<After>) -> Control {
    reply(Value::Null, events)
}

fn refused(message: &str, session: &SessionId) -> ResponseError {
    business_error(message, Some(session.clone()))
}
