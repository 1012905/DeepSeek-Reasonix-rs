use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::error::{AdapterError, ErrorCode};
use crate::protocol::{
    AdapterEvent, BlobRef, CompactionReason, CompactionState, CompactionStatus, ContentBlock,
    EventNotification, GoalState, PermissionState, PromptDelivery, ReplayEvent,
    RequestCancelReason, RequestId, RequestKind, Seq, SessionId, SessionMeta, SessionStatus,
    StatusField, SubagentState, SubagentStatus, TodoItem, TodoStatus, TurnId, UiField, UiFieldKind,
    UiOption, UiRequest, Usage, UsageMode,
};

use super::wire::{
    Approval, Ask, CompactionWire, GraphDelta, GraphNode, HistoryMessage, SubagentRun, TodoWire,
};

/// 会话重放日志的条数上限；超出后丢最早的事件，`session.attach` 从剩余前缀继续
const MAX_REPLAY_EVENTS: usize = 50_000;

/// 工具名 → 参数里的展示字段：只在参数 JSON 里确实存在该键时返回。
/// 未知工具或参数不是对象都返回 `None`，壳按原文展示
fn key_field_for(name: &str, arguments: &str) -> Option<String> {
    const CANDIDATES: &[(&str, &[&str])] = &[
        ("bash", &["command", "cmd"]),
        ("shell", &["command", "cmd"]),
        ("run_command", &["command", "cmd"]),
        ("read", &["path", "filePath", "file_path"]),
        ("read_file", &["path", "filePath", "file_path"]),
        ("write", &["path", "filePath", "file_path"]),
        ("write_file", &["path", "filePath", "file_path"]),
        ("edit", &["path", "filePath", "file_path"]),
        ("edit_file", &["path", "filePath", "file_path"]),
        ("apply_patch", &["path", "filePath", "file_path"]),
        ("patch", &["path", "filePath", "file_path"]),
        ("list", &["path", "filePath", "file_path"]),
        ("grep", &["pattern", "query"]),
        ("search", &["pattern", "query"]),
        ("glob", &["pattern"]),
        ("webfetch", &["url"]),
        ("web_fetch", &["url"]),
        ("task", &["description"]),
    ];
    let (_, candidates) = CANDIDATES.iter().find(|(tool, _)| *tool == name)?;
    let object: serde_json::Map<String, Value> = serde_json::from_str(arguments).ok()?;
    for key in *candidates {
        if object.contains_key(*key) {
            return Some((*key).to_owned());
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingRequest {
    Approval,
    Question { question_id: String },
    Form,
}

#[derive(Debug, Clone)]
struct Pending {
    kind: PendingRequest,
    request: UiRequest,
}

#[derive(Default)]
pub struct ProjectionState {
    next_seq: u64,
    current_turn: Option<TurnId>,
    last_turn: Option<TurnId>,
    turn_started_at: Option<u64>,
    work_duration_ms: Option<i64>,
    seen_turns: HashSet<String>,
    closed_turns: HashSet<String>,
    text_prefix: String,
    reasoning_prefix: String,
    text_delta_seen: bool,
    reasoning_delta_seen: bool,
    usage: Option<Usage>,
    tool_prefixes: HashMap<String, String>,
    replay: VecDeque<ReplayEvent>,
    folded: bool,
    pending_requests: HashMap<RequestId, Pending>,
    history_seq: u64,
    history_offset: u64,
    rebuilding: bool,
    compaction_id: Option<String>,
    compaction_summary: String,
    compaction_reason: Option<CompactionReason>,
    compaction_source_tokens: Option<u64>,
    todos: Vec<TodoItem>,
    subagents: HashMap<String, SubagentState>,
    status_fields: Vec<StatusField>,
    /// 会话目标整份快照；`None` 表示没有。只在变化时重发
    goal: Option<GoalState>,
    /// 最近一次会话快照：状态行与 SessionUpdated 的标题、cwd、模型都取它
    meta: Option<SessionMeta>,
    /// 已知的上行附件引用（`@路径` → BlobRef）：宿主把引用拼在正文尾部回显
    attachment_refs: Vec<(String, BlobRef)>,
}

impl ProjectionState {
    pub fn current_turn(&self) -> Option<TurnId> {
        self.current_turn.clone()
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// 当前目标快照：状态刷新拿它补完成态
    pub fn goal(&self) -> Option<&GoalState> {
        self.goal.as_ref()
    }

    pub fn history_seq(&self) -> u64 {
        self.history_seq
    }

    pub fn pending_request(&self, id: &RequestId) -> Option<PendingRequest> {
        self.pending_requests
            .get(id)
            .map(|pending| pending.kind.clone())
    }

    pub fn take_pending(&mut self, id: &RequestId) -> Option<PendingRequest> {
        self.pending_requests.remove(id).map(|pending| pending.kind)
    }

    pub fn take_all_pending(&mut self) -> Vec<RequestId> {
        std::mem::take(&mut self.pending_requests)
            .into_keys()
            .collect()
    }

    pub fn pending_ui(&self) -> Vec<UiRequest> {
        let mut pending = self
            .pending_requests
            .values()
            .map(|pending| pending.request.clone())
            .collect::<Vec<_>>();
        pending.sort_by(|left, right| left.id.cmp(&right.id));
        pending
    }

    pub fn has_pending(&self) -> bool {
        !self.pending_requests.is_empty()
    }

    /// 采用一次会话快照；未应答请求优先于宿主的运行状态
    pub fn adopt_meta(&mut self, mut meta: SessionMeta) -> SessionMeta {
        if self.has_pending() {
            meta.status = SessionStatus::Waiting;
        }
        self.meta = Some(meta.clone());
        meta
    }

    /// 把 `/status` 里的权限档位回填会话快照：只改这一项，变了补一帧
    /// `SessionUpdated`，宿主自己改档时不用等下一次会话列表或重进会话
    pub(crate) fn adopt_permission(
        &mut self,
        permission: Option<PermissionState>,
    ) -> Option<EventNotification> {
        let meta = self.meta.as_mut()?;
        if meta.permission == permission {
            return None;
        }
        meta.permission = permission;
        meta.updated_at_ms = now_ms();
        let meta = self.meta.clone()?;
        Some(self.notification(AdapterEvent::SessionUpdated { meta }))
    }

    fn desired_status(&self) -> SessionStatus {
        if self.has_pending() {
            SessionStatus::Waiting
        } else if self.current_turn.is_some() {
            SessionStatus::Working
        } else {
            SessionStatus::Idle
        }
    }

    /// 只有状态真的变化才发一帧 SessionUpdated
    fn status_event(&mut self, status: SessionStatus) -> Option<EventNotification> {
        let changed = match self.meta.as_mut() {
            Some(meta) if meta.status != status => {
                meta.status = status;
                meta.updated_at_ms = now_ms();
                true
            }
            _ => false,
        };
        if !changed {
            return None;
        }
        let meta = self.meta.clone()?;
        Some(self.notification(AdapterEvent::SessionUpdated { meta }))
    }

    /// 请求结束或回合收尾后回到「该是什么就是什么」的状态
    pub fn restore_status(&mut self) -> Option<EventNotification> {
        self.status_event(self.desired_status())
    }

    fn mark_waiting(&mut self) -> Option<EventNotification> {
        self.status_event(SessionStatus::Waiting)
    }

    /// 重建前清空投影与日志，但保留 live 序号和未应答请求；`history_offset`
    /// 让重建出的事件接在旧 live 序号之前，后续 live 帧继续用旧序号推进
    pub fn begin_rebuild(&mut self, history_offset: u64) {
        self.current_turn = None;
        self.last_turn = None;
        self.turn_started_at = None;
        self.work_duration_ms = None;
        self.seen_turns.clear();
        self.closed_turns.clear();
        self.text_prefix.clear();
        self.reasoning_prefix.clear();
        self.text_delta_seen = false;
        self.reasoning_delta_seen = false;
        self.usage = None;
        self.tool_prefixes.clear();
        self.replay.clear();
        self.folded = false;
        self.compaction_id = None;
        self.compaction_summary.clear();
        self.compaction_reason = None;
        self.compaction_source_tokens = None;
        self.todos.clear();
        self.subagents.clear();
        self.status_fields.clear();
        self.history_seq = 0;
        self.history_offset = history_offset;
        self.rebuilding = true;
    }

    pub fn finish_rebuild(&mut self) {
        self.next_seq = self
            .next_seq
            .max(self.history_offset.saturating_add(self.history_seq));
        self.rebuilding = false;
    }

    pub fn replay_snapshot(
        &mut self,
        session: &SessionId,
        todos: Vec<TodoItem>,
        subagents: Vec<SubagentState>,
        fields: Vec<StatusField>,
        goal: Option<GoalState>,
    ) -> Vec<ReplayEvent> {
        self.todos = todos;
        self.subagents = subagents
            .into_iter()
            .map(|subagent| (subagent.id.clone(), subagent))
            .collect();
        self.status_fields = fields;
        self.goal = goal;
        let mut events = vec![
            self.replay_event(
                AdapterEvent::Todos {
                    session: session.clone(),
                    todos: self.todos.clone(),
                },
                None,
            ),
            self.replay_event(
                AdapterEvent::Subagents {
                    session: session.clone(),
                    subagents: self.subagent_snapshot(),
                },
                None,
            ),
            self.replay_event(
                AdapterEvent::StatusFields {
                    session: session.clone(),
                    fields: self.status_fields.clone(),
                },
                None,
            ),
            // 宿主只给每回合 usage；会话累计由前端按 turn_completed.usage 加
            self.replay_event(
                AdapterEvent::StatusUsage {
                    session: session.clone(),
                    mode: UsageMode::Accumulate,
                    usage: None,
                },
                None,
            ),
            self.replay_event(
                AdapterEvent::Goal {
                    session: session.clone(),
                    goal: self.goal.clone(),
                },
                None,
            ),
        ];
        events.shrink_to_fit();
        events
    }

    fn subagent_snapshot(&self) -> Vec<SubagentState> {
        let mut subagents = self.subagents.values().cloned().collect::<Vec<_>>();
        subagents.sort_by(|left, right| left.id.cmp(&right.id));
        subagents
    }

    pub fn is_folded(&self) -> bool {
        self.folded
    }

    pub fn has_meta(&self) -> bool {
        self.meta.is_some()
    }

    pub fn meta(&self) -> Option<&SessionMeta> {
        self.meta.as_ref()
    }

    /// 记下 `@ref` 对应的附件；同一引用只留最新一份
    pub fn remember_attachment_ref(&mut self, reference: &str, attachment: &BlobRef) {
        if reference.is_empty() {
            return;
        }
        self.attachment_refs.retain(|(known, _)| known != reference);
        self.attachment_refs
            .push((reference.to_owned(), attachment.clone()));
    }

    /// 分叉/重新折叠前把已知引用带进新会话
    pub fn seed_attachment_refs(&mut self, refs: Vec<(String, BlobRef)>) {
        for (reference, attachment) in refs {
            self.remember_attachment_ref(&reference, &attachment);
        }
    }

    pub fn attachment_refs(&self) -> Vec<(String, BlobRef)> {
        self.attachment_refs.clone()
    }

    /// 宿主回的正文如果以已知 `@ref` 结尾，摘掉引用并换回对应附件。
    /// 只认整串就是引用、或引用前面是空白的情况，正文里顺带出现的路径不动
    pub fn user_echo(&self, text: &str) -> (String, Vec<BlobRef>) {
        let mut rest = text.trim_end();
        let mut attachments = Vec::new();
        loop {
            let matched = self
                .attachment_refs
                .iter()
                .filter(|(reference, _)| {
                    rest.ends_with(reference.as_str())
                        && (rest.len() == reference.len()
                            || rest.as_bytes()[rest.len() - reference.len() - 1]
                                .is_ascii_whitespace())
                })
                .max_by_key(|(reference, _)| reference.len());
            let Some((reference, attachment)) = matched else {
                break;
            };
            attachments.push(attachment.clone());
            rest = rest[..rest.len() - reference.len()].trim_end();
        }
        if attachments.is_empty() {
            return (text.to_owned(), Vec::new());
        }
        // 从尾部往前摘，按原提交顺序还回去
        attachments.reverse();
        (rest.to_owned(), attachments)
    }

    /// 对话回退：删掉 `at` 回合（`boundary` 是它的用户消息下标）及之后的
    /// 全部事件与回合状态，再把当前快照重放一遍。`msgIndex` 在回退后会被
    /// 新回合复用，`seen_turns` 不清会让下一次 `turn_started` 静默丢失
    pub(crate) fn rewind(
        &mut self,
        session: &SessionId,
        at: &TurnId,
        boundary: i64,
        fields: Vec<StatusField>,
    ) -> Vec<EventNotification> {
        self.truncate_for_rewind(boundary);
        let todos = self.todos.clone();
        let subagents = self.subagent_snapshot();
        let mut events = vec![
            self.notification(AdapterEvent::Todos {
                session: session.clone(),
                todos,
            }),
            self.notification(AdapterEvent::Subagents {
                session: session.clone(),
                subagents,
            }),
        ];
        // 回退不动目标：阶段与轮次是会话级的，原样再报一次
        let goal = self.goal.clone();
        events.extend(self.apply_status_snapshot(session, fields, goal));
        if let Some(meta) = self.meta.as_mut() {
            meta.status = SessionStatus::Idle;
            meta.updated_at_ms = now_ms();
        }
        if let Some(meta) = self.meta.clone() {
            events.push(self.notification(AdapterEvent::SessionUpdated { meta }));
        }
        events.push(self.notification(AdapterEvent::SessionRewound {
            session: session.clone(),
            at: at.clone(),
        }));
        events
    }

    fn truncate_for_rewind(&mut self, boundary: i64) {
        // 按 seq 切，不按回合过滤：notice、compaction 没有回合，`turn:authored`/
        // `turn:live` 回合也没有可比的下标，它们只要排在边界回合之后就是尾巴
        let cutoff = self.replay.iter().position(|replay| {
            event_turn(&replay.event)
                .and_then(turn_index)
                .is_some_and(|index| index >= boundary)
        });
        if let Some(cutoff) = cutoff {
            self.replay.truncate(cutoff);
        }
        self.current_turn = None;
        self.last_turn = self
            .replay
            .iter()
            .rev()
            .find_map(|replay| match &replay.event {
                AdapterEvent::TurnStarted { turn, .. } => Some(turn.clone()),
                _ => None,
            });
        self.turn_started_at = None;
        self.work_duration_ms = None;
        self.text_prefix.clear();
        self.reasoning_prefix.clear();
        self.text_delta_seen = false;
        self.reasoning_delta_seen = false;
        self.usage = None;
        self.tool_prefixes.clear();
        self.seen_turns.retain(|turn| turn_kept(turn, boundary));
        self.closed_turns.retain(|turn| turn_kept(turn, boundary));
    }

    fn reset_turn(&mut self, turn: TurnId, started_at: Option<u64>) {
        self.current_turn = Some(turn.clone());
        self.last_turn = Some(turn);
        self.turn_started_at = started_at;
        self.work_duration_ms = None;
        self.text_prefix.clear();
        self.reasoning_prefix.clear();
        self.text_delta_seen = false;
        self.reasoning_delta_seen = false;
        self.usage = None;
    }

    pub(crate) fn notification(&mut self, event: AdapterEvent) -> EventNotification {
        let at_ms = Some(now_ms());
        let replay = self.replay_event(event, at_ms);
        EventNotification {
            seq: Some(replay.seq),
            at_ms,
            event: replay.event,
        }
    }

    /// 用一次 `/status` 快照替换易变字段，保留实时 `phase` 事件写的档位
    pub(crate) fn apply_status_snapshot(
        &mut self,
        session: &SessionId,
        fields: Vec<StatusField>,
        goal: Option<GoalState>,
    ) -> Vec<EventNotification> {
        let phase = self
            .status_fields
            .iter()
            .find(|field| field.id == "phase")
            .cloned();
        self.status_fields = fields;
        if let Some(phase) = phase {
            self.status_fields.push(phase);
        }
        let mut events = vec![self.notification(AdapterEvent::StatusFields {
            session: session.clone(),
            fields: self.status_fields.clone(),
        })];
        // 目标只在真变了时才发：状态刷新比目标变化频繁得多
        if goal != self.goal {
            self.goal = goal.clone();
            events.push(self.notification(AdapterEvent::Goal {
                session: session.clone(),
                goal,
            }));
        }
        events
    }

    pub(crate) fn replay_event(&mut self, event: AdapterEvent, at_ms: Option<u64>) -> ReplayEvent {
        let seq = if self.rebuilding {
            self.history_seq += 1;
            Seq(self.history_offset.saturating_add(self.history_seq))
        } else {
            self.next_seq += 1;
            Seq(self.next_seq)
        };
        let event = with_content_seq(event, seq);
        let replay = ReplayEvent { seq, at_ms, event };
        self.replay.push_back(replay.clone());
        if self.replay.len() > MAX_REPLAY_EVENTS {
            self.replay.pop_front();
        }
        replay
    }

    /// 按 adapter seq 取一页重放事件：`after` 之后的事件，`limit` 条
    pub fn page(&self, after: Option<u64>, limit: usize) -> (Vec<ReplayEvent>, Option<String>) {
        let after = after.unwrap_or_default();
        let available = self
            .replay
            .iter()
            .filter(|event| event.seq.0 > after)
            .collect::<Vec<_>>();
        let events = available
            .iter()
            .take(limit)
            .map(|event| (*event).clone())
            .collect::<Vec<_>>();
        let next_cursor = if available.len() > events.len() {
            events.last().map(|event| event.seq.0.to_string())
        } else {
            None
        };
        (events, next_cursor)
    }

    fn close_turn(
        &mut self,
        session: &SessionId,
        error: Option<AdapterError>,
    ) -> Option<AdapterEvent> {
        let turn = self.current_turn.take()?;
        self.closed_turns.insert(turn.as_str().to_owned());
        let ended_at_ms = self
            .turn_started_at
            .zip(self.work_duration_ms)
            .map(|(started, duration)| started.saturating_add(duration.max(0) as u64));
        let usage = self.usage.take();
        Some(match error {
            Some(error) => AdapterEvent::TurnFailed {
                session: session.clone(),
                error: error.in_turn(session, &turn),
                turn,
                ended_at_ms,
            },
            None => AdapterEvent::TurnCompleted {
                session: session.clone(),
                turn,
                usage,
                ended_at_ms,
            },
        })
    }
}

/// 把整段历史折成重放事件写进会话日志；`close_tail` 只在宿主已经停下的回合上收尾，
/// 正在跑的回合留给后续实时帧关闭
pub fn fold_history(
    session: &SessionId,
    messages: &[HistoryMessage],
    turn_started_at: Option<i64>,
    close_tail: bool,
    state: &mut ProjectionState,
) {
    for message in messages {
        let at_ms = message.created_at.map(|value| value as u64);
        match message.role.as_str() {
            // 宿主写进对话的 user 消息不是人说的话：目标续跑、readiness 重试、
            // 宿主 steer 都没有自己的回合，也没有可回退的检查点
            "user" if message.host_authored => {}
            "user" => {
                if !message.steer {
                    if let Some(event) = state.close_turn(session, None) {
                        state.replay_event(event, at_ms);
                    }
                    let turn = TurnId::new(format!("turn:{}", message.msg_index));
                    if state.seen_turns.insert(turn.as_str().to_owned()) {
                        state
                            .reset_turn(turn.clone(), message.created_at.map(|value| value as u64));
                        state.replay_event(
                            AdapterEvent::TurnStarted {
                                session: session.clone(),
                                turn: turn.clone(),
                            },
                            at_ms,
                        );
                        let (text, attachments) = state.user_echo(&message.content);
                        state.replay_event(
                            AdapterEvent::UserMessage {
                                session: session.clone(),
                                turn,
                                text,
                                delivery: PromptDelivery::Steer,
                                attachments,
                            },
                            at_ms,
                        );
                    } else {
                        state.current_turn = Some(turn);
                    }
                } else {
                    let turn = ensure_history_turn(session, turn_started_at, message, state);
                    let (text, attachments) = state.user_echo(&message.content);
                    state.replay_event(
                        AdapterEvent::UserMessage {
                            session: session.clone(),
                            turn,
                            text,
                            delivery: PromptDelivery::Steer,
                            attachments,
                        },
                        at_ms,
                    );
                }
            }
            "assistant" => {
                let turn = ensure_history_turn(session, turn_started_at, message, state);
                if let Some(reasoning) =
                    message.reasoning.as_deref().filter(|text| !text.is_empty())
                {
                    state.reasoning_prefix = reasoning.to_owned();
                    state.replay_event(
                        AdapterEvent::ContentDelta {
                            session: session.clone(),
                            turn: turn.clone(),
                            seq: Seq(0),
                            block: ContentBlock::Thinking {
                                segment: "reasoning".into(),
                                text: reasoning.to_owned(),
                                elapsed_ms: message.thought_ms.map(|value| value as u64),
                            },
                        },
                        at_ms,
                    );
                }
                if !message.content.is_empty() {
                    state.text_prefix = message.content.clone();
                    state.replay_event(
                        AdapterEvent::ContentDelta {
                            session: session.clone(),
                            turn: turn.clone(),
                            seq: Seq(0),
                            block: ContentBlock::Text {
                                text: message.content.clone(),
                            },
                        },
                        at_ms,
                    );
                }
                for call in &message.tool_calls {
                    state.replay_event(
                        AdapterEvent::ContentDelta {
                            session: session.clone(),
                            turn: turn.clone(),
                            seq: Seq(0),
                            block: ContentBlock::ToolCall {
                                call_id: call.id.clone(),
                                name: call.name.clone(),
                                arguments: call.arguments.clone(),
                                key_field: key_field_for(&call.name, &call.arguments),
                            },
                        },
                        at_ms,
                    );
                }
                if let Some(duration) = message.work_duration_ms {
                    state.work_duration_ms = Some(duration);
                }
            }
            "tool" => {
                let turn = ensure_history_turn(session, turn_started_at, message, state);
                let call_id = message
                    .tool_call_id
                    .clone()
                    .unwrap_or_else(|| format!("call:{}", message.msg_index));
                state
                    .tool_prefixes
                    .insert(call_id.clone(), message.content.clone());
                state.replay_event(
                    AdapterEvent::ContentDelta {
                        session: session.clone(),
                        turn,
                        seq: Seq(0),
                        block: ContentBlock::ToolResult {
                            call_id,
                            output: message.content.clone(),
                            is_error: message.tool_failed,
                        },
                    },
                    at_ms,
                );
            }
            "system" => {}
            _ => {}
        }
    }
    if close_tail && let Some(event) = state.close_turn(session, None) {
        state.replay_event(event, None);
    }
    state.folded = true;
}

/// `turn:<msgIndex>` 里的数字；`turn:authored:*` 与 `turn:live:*` 没有可比的
/// 会话下标，返回 `None`
pub(crate) fn turn_index(turn: &TurnId) -> Option<i64> {
    turn.as_str().strip_prefix("turn:")?.parse().ok()
}

fn turn_kept(turn: &str, boundary: i64) -> bool {
    turn.strip_prefix("turn:")
        .and_then(|index| index.parse::<i64>().ok())
        .is_none_or(|index| index < boundary)
}

fn event_turn(event: &AdapterEvent) -> Option<&TurnId> {
    match event {
        AdapterEvent::TurnStarted { turn, .. }
        | AdapterEvent::UserMessage { turn, .. }
        | AdapterEvent::ContentDelta { turn, .. }
        | AdapterEvent::TurnCompleted { turn, .. }
        | AdapterEvent::TurnFailed { turn, .. } => Some(turn),
        _ => None,
    }
}

fn ensure_history_turn(
    session: &SessionId,
    page_turn_started_at: Option<i64>,
    message: &HistoryMessage,
    state: &mut ProjectionState,
) -> TurnId {
    if let Some(turn) = state.current_turn.clone() {
        return turn;
    }
    let turn = TurnId::new(format!(
        "turn:{}",
        page_turn_started_at.unwrap_or(message.msg_index)
    ));
    state.reset_turn(turn.clone(), page_turn_started_at.map(|value| value as u64));
    if state.seen_turns.insert(turn.as_str().to_owned()) {
        state.replay_event(
            AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: turn.clone(),
            },
            page_turn_started_at.map(|value| value as u64),
        );
    }
    turn
}

pub fn map_live(
    session: &SessionId,
    wire: &Value,
    state: &mut ProjectionState,
) -> Vec<EventNotification> {
    let mut events = Vec::new();
    let kind = wire.get("kind").and_then(Value::as_str).unwrap_or_default();
    match kind {
        "turn_started" => {
            let turn = live_turn_id(wire, state.next_seq + 1);
            if let Some(previous) = state.current_turn.clone()
                && previous != turn
                && let Some(event) = state.close_turn(session, None)
            {
                events.push(state.notification(event));
            }
            if state.seen_turns.insert(turn.as_str().to_owned()) {
                state.reset_turn(
                    turn.clone(),
                    wire.get("workStartedAt").and_then(Value::as_u64),
                );
                if let Some(event) = state.restore_status() {
                    events.push(event);
                }
                events.push(state.notification(AdapterEvent::TurnStarted {
                    session: session.clone(),
                    turn: turn.clone(),
                }));
                let text = wire.get("text").and_then(Value::as_str).unwrap_or_default();
                if !text.is_empty() {
                    let (text, attachments) = state.user_echo(text);
                    events.push(state.notification(AdapterEvent::UserMessage {
                        session: session.clone(),
                        turn,
                        text,
                        delivery: PromptDelivery::Steer,
                        attachments,
                    }));
                }
            } else if !state.closed_turns.contains(turn.as_str()) {
                state.current_turn = Some(turn);
            }
        }
        "steer" => {
            let turn = ensure_live_turn(session, wire, state, &mut events);
            let text = wire.get("text").and_then(Value::as_str).unwrap_or_default();
            if !text.is_empty() {
                let (text, attachments) = state.user_echo(text);
                events.push(state.notification(AdapterEvent::UserMessage {
                    session: session.clone(),
                    turn,
                    text,
                    delivery: PromptDelivery::Steer,
                    attachments,
                }));
            }
        }
        "reasoning" => {
            let turn = ensure_live_turn(session, wire, state, &mut events);
            let delta = wire
                .get("reasoning")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let text = consume_prefix(&mut state.reasoning_prefix, delta);
            if !text.is_empty() {
                state.reasoning_delta_seen = true;
                events.push(state.notification(AdapterEvent::ContentDelta {
                    session: session.clone(),
                    turn,
                    seq: Seq(0),
                    block: ContentBlock::Thinking {
                        segment: "reasoning".into(),
                        text,
                        elapsed_ms: None,
                    },
                }));
            }
        }
        "text" => {
            let turn = ensure_live_turn(session, wire, state, &mut events);
            let delta = wire.get("text").and_then(Value::as_str).unwrap_or_default();
            let text = consume_prefix(&mut state.text_prefix, delta);
            if !text.is_empty() {
                state.text_delta_seen = true;
                events.push(state.notification(AdapterEvent::ContentDelta {
                    session: session.clone(),
                    turn,
                    seq: Seq(0),
                    block: ContentBlock::Text { text },
                }));
            }
        }
        "message" => {
            let turn = ensure_live_turn(session, wire, state, &mut events);
            let thought_ms = wire.get("thoughtMs").and_then(Value::as_u64);
            if state.reasoning_delta_seen {
                // 增量已经把推理文本发完，这里只补收尾帧，让思考段拿到耗时
                if let Some(elapsed_ms) = thought_ms {
                    events.push(state.notification(AdapterEvent::ContentDelta {
                        session: session.clone(),
                        turn: turn.clone(),
                        seq: Seq(0),
                        block: ContentBlock::Thinking {
                            segment: "reasoning".into(),
                            text: String::new(),
                            elapsed_ms: Some(elapsed_ms),
                        },
                    }));
                }
            } else if let Some(reasoning) = wire
                .get("reasoning")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            {
                let text = consume_prefix(&mut state.reasoning_prefix, reasoning);
                if !text.is_empty() {
                    events.push(state.notification(AdapterEvent::ContentDelta {
                        session: session.clone(),
                        turn: turn.clone(),
                        seq: Seq(0),
                        block: ContentBlock::Thinking {
                            segment: "reasoning".into(),
                            text,
                            elapsed_ms: thought_ms,
                        },
                    }));
                }
            }
            if !state.text_delta_seen
                && let Some(text) = wire
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
            {
                let text = consume_prefix(&mut state.text_prefix, text);
                if !text.is_empty() {
                    events.push(state.notification(AdapterEvent::ContentDelta {
                        session: session.clone(),
                        turn,
                        seq: Seq(0),
                        block: ContentBlock::Text { text },
                    }));
                }
            }
        }
        "tool_dispatch" => {
            let turn = ensure_live_turn(session, wire, state, &mut events);
            if let Some(tool) = wire.get("tool").and_then(Value::as_object) {
                let call_id = tool
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("call:{}", state.next_seq + 1));
                let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
                let arguments = tool.get("args").and_then(Value::as_str).unwrap_or_default();
                events.push(state.notification(AdapterEvent::ContentDelta {
                    session: session.clone(),
                    turn,
                    seq: Seq(0),
                    block: ContentBlock::ToolCall {
                        call_id,
                        name: name.to_owned(),
                        arguments: arguments.to_owned(),
                        key_field: key_field_for(name, arguments),
                    },
                }));
            }
        }
        "tool_result" => {
            let turn = ensure_live_turn(session, wire, state, &mut events);
            if let Some(tool) = wire.get("tool").and_then(Value::as_object)
                && let Some(call_id) = tool.get("id").and_then(Value::as_str)
            {
                let output = tool
                    .get("output")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                // 历史已经给过同样的输出就不再重复；其余情况发完整结果，
                // 壳按 call id 覆盖工具卡上已有的内容
                let replayed = state
                    .tool_prefixes
                    .remove(call_id)
                    .is_some_and(|known| known == output);
                if !replayed {
                    events.push(
                        state.notification(AdapterEvent::ContentDelta {
                            session: session.clone(),
                            turn,
                            seq: Seq(0),
                            block: ContentBlock::ToolResult {
                                call_id: call_id.to_owned(),
                                output: output.to_owned(),
                                is_error: tool
                                    .get("err")
                                    .and_then(Value::as_str)
                                    .is_some_and(|text| !text.is_empty()),
                            },
                        }),
                    );
                }
            }
        }
        "usage" => {
            if let Some(usage) = wire.get("usage").and_then(parse_usage) {
                state.usage = Some(usage);
            }
        }
        "turn_done" => {
            if state.current_turn.is_none()
                && state
                    .last_turn
                    .as_ref()
                    .is_some_and(|turn| state.closed_turns.contains(turn.as_str()))
            {
                return events;
            }
            state.turn_started_at = wire.get("workStartedAt").and_then(Value::as_u64);
            state.work_duration_ms = wire.get("workDurationMs").and_then(Value::as_i64);
            let error = if wire
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                Some(AdapterError::new(
                    ErrorCode::Cancelled,
                    "turn cancelled",
                    false,
                ))
            } else {
                wire.get("err")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(|text| AdapterError::new(ErrorCode::Internal, text.to_owned(), false))
            };
            if let Some(event) = state.close_turn(session, error) {
                events.push(state.notification(event));
            }
            if let Some(event) = state.restore_status() {
                events.push(event);
            }
        }
        "approval_request" => {
            match serde_json::from_value::<Approval>(
                wire.get("approval").cloned().unwrap_or(Value::Null),
            ) {
                Ok(approval) => map_approval(session, approval, state, &mut events),
                Err(error) => {
                    let payload = wire.get("approval").cloned().unwrap_or(Value::Null);
                    tracing::warn!(
                        %error,
                        %payload,
                        "dropping unparsable approval request"
                    );
                }
            }
        }
        "ask_request" => {
            match serde_json::from_value::<Ask>(wire.get("ask").cloned().unwrap_or(Value::Null)) {
                Ok(ask) => map_ask(session, ask, state, &mut events),
                Err(error) => {
                    let payload = wire.get("ask").cloned().unwrap_or(Value::Null);
                    tracing::warn!(%error, %payload, "dropping unparsable ask request");
                }
            }
        }
        "ask_engaged" => {
            if let Some(id) = wire
                .get("ask")
                .and_then(|ask| ask.get("id"))
                .and_then(Value::as_str)
            {
                let mut params = BTreeMap::new();
                params.insert("id".into(), id.to_owned());
                events.push(state.notification(AdapterEvent::Notice {
                    session: Some(session.clone()),
                    code: "ask_engaged".into(),
                    params,
                }));
            }
        }
        "compaction_started" => {
            if let Ok(compaction) = serde_json::from_value::<CompactionWire>(
                wire.get("compaction").cloned().unwrap_or(Value::Null),
            ) {
                let id = format!("compact:{}", state.next_seq + 1);
                state.compaction_id = Some(id.clone());
                state.compaction_summary.clear();
                let reason = compaction_reason(&compaction.trigger);
                state.compaction_reason = Some(reason);
                state.compaction_source_tokens = Some(compaction.source_tokens);
                events.push(state.notification(AdapterEvent::Compaction {
                    session: session.clone(),
                    compaction: CompactionState {
                        id,
                        reason,
                        status: CompactionStatus::Running,
                        summary: None,
                        tokens_before: Some(compaction.source_tokens),
                        tokens_after: None,
                        error: None,
                    },
                }));
            }
        }
        "compaction_progress" => {
            if state.compaction_id.is_some() {
                let text = wire.get("text").and_then(Value::as_str).unwrap_or_default();
                if text.is_empty() {
                    state.compaction_summary.clear();
                } else {
                    state.compaction_summary.push_str(text);
                }
                let summary = state.compaction_summary.clone();
                events.push(state.notification(AdapterEvent::Compaction {
                    session: session.clone(),
                    compaction: CompactionState {
                        id: state.compaction_id.clone().unwrap_or_default(),
                        reason: state.compaction_reason.unwrap_or(CompactionReason::Manual),
                        status: CompactionStatus::Running,
                        summary: Some(summary),
                        tokens_before: state.compaction_source_tokens,
                        tokens_after: None,
                        error: None,
                    },
                }));
            }
        }
        "compaction_done" => {
            if let Ok(compaction) = serde_json::from_value::<CompactionWire>(
                wire.get("compaction").cloned().unwrap_or(Value::Null),
            ) {
                let failed = !compaction.code.is_empty();
                let error = failed.then(|| {
                    AdapterError::new(ErrorCode::Internal, compaction.code.clone(), false)
                });
                let id = state
                    .compaction_id
                    .take()
                    .unwrap_or_else(|| format!("compact:{}", state.next_seq + 1));
                let reason = state
                    .compaction_reason
                    .unwrap_or_else(|| compaction_reason(&compaction.trigger));
                events.push(state.notification(AdapterEvent::Compaction {
                    session: session.clone(),
                    compaction: CompactionState {
                        id,
                        reason,
                        status: if failed {
                            CompactionStatus::Failed
                        } else {
                            CompactionStatus::Completed
                        },
                        summary:
                            (!compaction.summary.is_empty()).then(|| compaction.summary.clone()),
                        tokens_before: Some(compaction.source_tokens),
                        tokens_after: Some(compaction.projection_tokens),
                        error,
                    },
                }));
                state.compaction_summary.clear();
                state.compaction_reason = None;
                state.compaction_source_tokens = None;
            }
        }
        "graph_delta" => {
            if let Ok(delta) = serde_json::from_value::<GraphDelta>(
                wire.get("graph").cloned().unwrap_or(Value::Null),
            ) {
                update_subagents(&delta.nodes, state);
                events.push(state.notification(AdapterEvent::Subagents {
                    session: session.clone(),
                    subagents: state.subagent_snapshot(),
                }));
            }
        }
        "phase" | "turn_phase" => {
            let phase = wire
                .get("phase")
                .and_then(Value::as_str)
                .or_else(|| wire.get("text").and_then(Value::as_str))
                .unwrap_or_default();
            update_status_field(state, "phase", "phase", phase, 90);
            events.push(state.notification(AdapterEvent::StatusFields {
                session: session.clone(),
                fields: state.status_fields.clone(),
            }));
        }
        "notice" => {
            if wire.get("audience").and_then(Value::as_str) == Some("operator") {
                return events;
            }
            if wire.get("code").and_then(Value::as_str) == Some("decision_receipt")
                && let Some(receipt) = wire.get("decisionReceipt").and_then(Value::as_object)
                && let Some(id) = receipt.get("id").and_then(Value::as_str)
            {
                let request = RequestId::new(id);
                if state.take_pending(&request).is_none() {
                    return events;
                }
                let outcome = receipt.get("outcome").cloned().unwrap_or(Value::Null);
                let event = if outcome.as_str() == Some("timed_out") {
                    AdapterEvent::RequestCancelled {
                        session: session.clone(),
                        request,
                        reason: RequestCancelReason::Timeout,
                    }
                } else {
                    AdapterEvent::RequestResolved {
                        session: session.clone(),
                        request,
                        value: outcome,
                    }
                };
                events.push(state.notification(event));
                if let Some(event) = state.restore_status() {
                    events.push(event);
                }
                return events;
            }
            let mut params = BTreeMap::new();
            if let Some(text) = wire.get("text").and_then(Value::as_str) {
                params.insert("text".into(), text.to_owned());
            }
            if let Some(detail) = wire.get("detail").and_then(Value::as_str) {
                params.insert("detail".into(), detail.to_owned());
            }
            events.push(
                state.notification(AdapterEvent::Notice {
                    session: Some(session.clone()),
                    code: wire
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("notice")
                        .to_owned(),
                    params,
                }),
            );
        }
        _ => {}
    }
    events
}

fn map_approval(
    session: &SessionId,
    approval: Approval,
    state: &mut ProjectionState,
    events: &mut Vec<EventNotification>,
) {
    let id = RequestId::new(approval.id.clone());
    let kind = if approval.kind.as_deref() == Some("plan") {
        RequestKind::PlanReview
    } else {
        RequestKind::Approval
    };
    let mut options = vec![
        UiOption {
            id: "deny".into(),
            label: "Deny".into(),
            description: None,
            destructive: false,
        },
        UiOption {
            id: "allow".into(),
            label: "Allow once".into(),
            description: None,
            destructive: false,
        },
    ];
    if approval.allows_session {
        options.push(UiOption {
            id: "session".into(),
            label: "Allow for session".into(),
            description: None,
            destructive: false,
        });
    }
    if approval.allows_persist {
        options.push(UiOption {
            id: "persist".into(),
            label: "Always allow".into(),
            description: None,
            destructive: true,
        });
    }
    let request = UiRequest {
        id: id.clone(),
        kind,
        title: approval.tool,
        body: approval
            .reason
            .clone()
            .or_else(|| approval.reason_code.clone())
            .unwrap_or(approval.subject),
        options,
        custom: false,
        fields: Vec::new(),
        expires_at_ms: None,
    };
    state.pending_requests.insert(
        id,
        Pending {
            kind: PendingRequest::Approval,
            request: request.clone(),
        },
    );
    if let Some(event) = state.mark_waiting() {
        events.push(event);
    }
    events.push(state.notification(AdapterEvent::Request {
        session: session.clone(),
        request,
    }));
}

fn map_ask(
    session: &SessionId,
    ask: Ask,
    state: &mut ProjectionState,
    events: &mut Vec<EventNotification>,
) {
    if ask.questions.is_empty() {
        return;
    }
    let id = RequestId::new(ask.id.clone());
    let expires_at_ms = ask.skip_in_ms.map(|skip| now_ms().saturating_add(skip));
    let (kind, pending, options, fields, title, body) =
        if ask.questions.len() == 1 && !ask.questions[0].multi {
            let question = &ask.questions[0];
            (
                RequestKind::Question,
                PendingRequest::Question {
                    question_id: question.id.clone(),
                },
                question
                    .options
                    .iter()
                    .map(|option| UiOption {
                        id: option.label.clone(),
                        label: option.label.clone(),
                        description: option.description.clone(),
                        destructive: false,
                    })
                    .collect(),
                Vec::new(),
                question.header.clone().unwrap_or_else(|| "Question".into()),
                question.prompt.clone(),
            )
        } else {
            let fields = ask
                .questions
                .iter()
                .map(|question| {
                    let mut field = UiField {
                        id: question.id.clone(),
                        label: question
                            .header
                            .clone()
                            .unwrap_or_else(|| question.prompt.clone()),
                        kind: UiFieldKind::Select,
                        required: true,
                        default: None,
                        options: question
                            .options
                            .iter()
                            .map(|option| UiOption {
                                id: option.label.clone(),
                                label: option.label.clone(),
                                description: option.description.clone(),
                                destructive: false,
                            })
                            .collect(),
                        placeholder: None,
                        max_len: None,
                        multiple: false,
                        custom: false,
                        // 没有 header 时 label 就是题面，别再重复一遍
                        description: question.header.as_ref().map(|_| question.prompt.clone()),
                    };
                    // 没有选项就是一题自由输入；多值默认值只有多选才有意义
                    if field.options.is_empty() {
                        field.kind = UiFieldKind::Text;
                        field.default = question.default.first().cloned().map(Value::String);
                    } else if question.multi {
                        field.multiple = true;
                        field.default = Some(Value::Array(
                            question
                                .default
                                .iter()
                                .cloned()
                                .map(Value::String)
                                .collect(),
                        ));
                    } else {
                        field.default = question.default.first().cloned().map(Value::String);
                    }
                    field
                })
                .collect();
            (
                RequestKind::Form,
                PendingRequest::Form,
                Vec::new(),
                fields,
                "Questions".into(),
                ask.questions
                    .iter()
                    .map(|question| question.prompt.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
    let request = UiRequest {
        id: id.clone(),
        kind,
        title,
        body,
        options,
        custom: false,
        fields,
        expires_at_ms,
    };
    state.pending_requests.insert(
        id,
        Pending {
            kind: pending,
            request: request.clone(),
        },
    );
    if let Some(event) = state.mark_waiting() {
        events.push(event);
    }
    events.push(state.notification(AdapterEvent::Request {
        session: session.clone(),
        request,
    }));
}

fn compaction_reason(trigger: &str) -> CompactionReason {
    if trigger == "auto" {
        CompactionReason::Auto
    } else {
        CompactionReason::Manual
    }
}

fn update_subagents(nodes: &[GraphNode], state: &mut ProjectionState) {
    for node in nodes {
        if node
            .kind
            .as_deref()
            .is_some_and(|kind| kind != "worker" && kind != "external")
        {
            continue;
        }
        let status = match node.state.as_deref().unwrap_or_default() {
            "completed" | "adopted" => SubagentStatus::Completed,
            "failed" | "cancelled" | "skipped" => SubagentStatus::Failed,
            _ => SubagentStatus::Running,
        };
        let id = node.reference.clone().unwrap_or_else(|| node.id.clone());
        let title = node.label.clone().unwrap_or_else(|| id.clone());
        state.subagents.insert(
            id.clone(),
            SubagentState {
                id,
                parent_call_id: node.parent_id.clone(),
                title,
                status,
                summary: node.err.clone(),
            },
        );
    }
}

fn update_status_field(
    state: &mut ProjectionState,
    id: &str,
    label: &str,
    value: &str,
    priority: u8,
) {
    if let Some(field) = state.status_fields.iter_mut().find(|field| field.id == id) {
        field.value = value.to_owned();
        field.priority = priority;
    } else {
        state.status_fields.push(StatusField {
            id: id.into(),
            label: label.into(),
            value: value.into(),
            tone: crate::protocol::StatusTone::Accent,
            priority,
        });
    }
}

pub(crate) fn map_todos(todos: Vec<TodoWire>) -> Vec<TodoItem> {
    todos
        .into_iter()
        .enumerate()
        .map(|(index, todo)| TodoItem {
            id: format!("todo:{index}"),
            content: todo.content,
            status: match todo.status.as_str() {
                "completed" | "done" => TodoStatus::Completed,
                "in_progress" | "running" | "active" => TodoStatus::InProgress,
                _ => TodoStatus::Pending,
            },
            active_form: todo.active_form,
        })
        .collect()
}

pub(crate) fn map_subagents(runs: Vec<SubagentRun>) -> Vec<SubagentState> {
    runs.into_iter()
        .map(|run| SubagentState {
            id: run.reference,
            parent_call_id: run.parent_call,
            title: run.name,
            status: match run.state.as_str() {
                "completed" => SubagentStatus::Completed,
                "failed" | "cancelled" => SubagentStatus::Failed,
                _ => SubagentStatus::Running,
            },
            summary: None,
        })
        .collect()
}

fn ensure_live_turn(
    session: &SessionId,
    wire: &Value,
    state: &mut ProjectionState,
    events: &mut Vec<EventNotification>,
) -> TurnId {
    if let Some(turn) = state.current_turn.clone() {
        return turn;
    }
    if let Some(turn) = state.last_turn.clone() {
        return turn;
    }
    let turn = live_turn_id(wire, state.next_seq + 1);
    state.reset_turn(turn.clone(), None);
    if state.seen_turns.insert(turn.as_str().to_owned()) {
        if let Some(event) = state.restore_status() {
            events.push(event);
        }
        events.push(state.notification(AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        }));
    }
    turn
}

fn live_turn_id(wire: &Value, fallback: u64) -> TurnId {
    if let Some(index) = wire.get("msgIndex").and_then(Value::as_i64) {
        TurnId::new(format!("turn:{index}"))
    } else if let Some(turn) = wire.get("authoredTurn").and_then(Value::as_u64) {
        TurnId::new(format!("turn:authored:{turn}"))
    } else {
        TurnId::new(format!("turn:live:{fallback}"))
    }
}

fn parse_usage(value: &Value) -> Option<Usage> {
    Some(Usage {
        input_tokens: value.get("promptTokens")?.as_u64()?,
        cache_hit_tokens: None,
        cache_miss_tokens: None,
        output_tokens: value.get("completionTokens")?.as_u64()?,
        cost_usd: value.get("costUsd").and_then(Value::as_f64),
    })
}

fn consume_prefix(prefix: &mut String, incoming: &str) -> String {
    if prefix.is_empty() {
        return incoming.to_owned();
    }
    if let Some(rest) = incoming.strip_prefix(prefix.as_str()) {
        prefix.clear();
        return rest.to_owned();
    }
    if prefix.starts_with(incoming) {
        *prefix = prefix[incoming.len()..].to_owned();
        return String::new();
    }
    prefix.clear();
    incoming.to_owned()
}

fn with_content_seq(mut event: AdapterEvent, seq: Seq) -> AdapterEvent {
    if let AdapterEvent::ContentDelta {
        seq: content_seq, ..
    } = &mut event
    {
        *content_seq = seq;
    }
    event
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_field_only_uses_a_key_that_exists() {
        assert_eq!(
            key_field_for("edit", r#"{"path":"a.rs"}"#),
            Some("path".to_owned())
        );
        assert_eq!(
            key_field_for("edit", r#"{"filePath":"a.rs"}"#),
            Some("filePath".to_owned())
        );
        assert_eq!(
            key_field_for("bash", r#"{"command":"ls"}"#),
            Some("command".to_owned())
        );
        assert_eq!(key_field_for("edit", r#"{"other":1}"#), None);
        assert_eq!(key_field_for("unknown", r#"{"path":"a.rs"}"#), None);
        assert_eq!(key_field_for("edit", "not json"), None);
        assert_eq!(key_field_for("edit", "[]"), None);
    }

    fn event_kind(event: &AdapterEvent) -> &'static str {
        match event {
            AdapterEvent::Initialized { .. } => "initialized",
            AdapterEvent::CapabilitiesChanged { .. } => "capabilities_changed",
            AdapterEvent::Suspend { .. } => "suspend",
            AdapterEvent::Resume { .. } => "resume",
            AdapterEvent::ExitRequest { .. } => "exit_request",
            AdapterEvent::SessionCreated { .. } => "session_created",
            AdapterEvent::SessionUpdated { .. } => "session_updated",
            AdapterEvent::SessionRemoved { .. } => "session_removed",
            AdapterEvent::SessionRewound { .. } => "session_rewound",
            AdapterEvent::SystemPrompt { .. } => "system_prompt",
            AdapterEvent::TurnStarted { .. } => "turn_started",
            AdapterEvent::UserMessage { .. } => "user_message",
            AdapterEvent::ContentDelta { .. } => "content_delta",
            AdapterEvent::TurnCompleted { .. } => "turn_completed",
            AdapterEvent::TurnFailed { .. } => "turn_failed",
            AdapterEvent::Request { .. } => "request",
            AdapterEvent::RequestCancelled { .. } => "request_cancelled",
            AdapterEvent::RequestResolved { .. } => "request_resolved",
            AdapterEvent::Compaction { .. } => "compaction",
            AdapterEvent::Todos { .. } => "todos",
            AdapterEvent::Subagents { .. } => "subagents",
            AdapterEvent::StatusFields { .. } => "status_fields",
            AdapterEvent::StatusUsage { .. } => "status_usage",
            AdapterEvent::Goal { .. } => "goal",
            AdapterEvent::Notice { .. } => "notice",
            AdapterEvent::Error { .. } => "error",
            AdapterEvent::Exited { .. } => "exited",
        }
    }

    fn session() -> SessionId {
        SessionId::new("r1")
    }

    #[test]
    fn history_folds_user_assistant_and_tool() {
        let messages = [
            serde_json::from_value(json!({
                "role": "user",
                "content": "hello",
                "msgIndex": 1,
                "createdAt": 100
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "assistant",
                "content": "answer",
                "reasoning": "think",
                "msgIndex": 2,
                "toolCalls": [{"id":"c1","name":"read","arguments":"{}"}]
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "tool",
                "content": "file",
                "msgIndex": 3,
                "toolCallId": "c1"
            }))
            .unwrap(),
        ];
        let mut state = ProjectionState::default();
        fold_history(&session(), &messages, None, true, &mut state);
        let kinds = state
            .replay
            .iter()
            .map(|event| event_kind(&event.event))
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            vec![
                "turn_started",
                "user_message",
                "content_delta",
                "content_delta",
                "content_delta",
                "content_delta",
                "turn_completed"
            ]
        );
    }

    #[test]
    fn host_authored_messages_do_not_open_turns() {
        let messages = [
            serde_json::from_value(json!({
                "role": "user", "content": "hello", "msgIndex": 1, "createdAt": 100
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "assistant", "content": "answer", "msgIndex": 2
            }))
            .unwrap(),
            // 目标续跑：宿主写的 user 消息，没有自己的回合
            serde_json::from_value(json!({
                "role": "user",
                "content": "Continue pursuing the active goal.",
                "msgIndex": 3,
                "hostAuthored": true
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "assistant", "content": "more", "msgIndex": 4
            }))
            .unwrap(),
            // 宿主 steer 同样不是人说的话
            serde_json::from_value(json!({
                "role": "user",
                "content": "host reminder",
                "msgIndex": 5,
                "hostAuthored": true,
                "steer": true
            }))
            .unwrap(),
        ];
        let mut state = ProjectionState::default();
        fold_history(&session(), &messages, None, true, &mut state);
        let turns = state
            .replay
            .iter()
            .filter_map(|replay| match &replay.event {
                AdapterEvent::TurnStarted { turn, .. } => Some(turn.as_str().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(turns, vec!["turn:1"]);
        let user_messages = state
            .replay
            .iter()
            .filter(|replay| matches!(&replay.event, AdapterEvent::UserMessage { .. }))
            .count();
        assert_eq!(user_messages, 1);
    }

    #[test]
    fn rewind_drops_the_turn_and_lets_its_message_index_be_reused() {
        let messages = [
            serde_json::from_value(json!({
                "role": "user", "content": "first", "msgIndex": 1, "createdAt": 100
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "assistant", "content": "one", "msgIndex": 2
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "user", "content": "second", "msgIndex": 3, "createdAt": 200
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "role": "assistant", "content": "two", "msgIndex": 4
            }))
            .unwrap(),
        ];
        let mut state = ProjectionState::default();
        fold_history(&session(), &messages, None, true, &mut state);
        state.adopt_meta(SessionMeta {
            id: session(),
            title: "demo".into(),
            cwd: None,
            status: SessionStatus::Working,
            updated_at_ms: 1,
            model: None,
            agent: None,
            effort: None,
            permission: None,
        });
        let seq_before = state.next_seq;
        // 边界之后的无回合事件也在尾巴上
        state.notification(AdapterEvent::Notice {
            session: Some(session()),
            code: "host".into(),
            params: BTreeMap::new(),
        });

        let at = TurnId::new("turn:3");
        let events = state.rewind(&session(), &at, 3, Vec::new());
        assert_eq!(
            events.last().map(|event| event_kind(&event.event)),
            Some("session_rewound")
        );
        match &events.last().unwrap().event {
            AdapterEvent::SessionRewound { at: rewound, .. } => assert_eq!(rewound, &at),
            other => panic!("expected session_rewound, got {other:?}"),
        }
        assert_eq!(
            state.meta.as_ref().map(|meta| meta.status),
            Some(SessionStatus::Idle)
        );
        assert!(state.next_seq > seq_before);
        assert!(!state.replay.iter().any(|replay| {
            event_turn(&replay.event).is_some_and(|turn| turn.as_str() == "turn:3")
        }));
        assert!(
            !state
                .replay
                .iter()
                .any(|replay| { matches!(replay.event, AdapterEvent::Notice { .. }) })
        );
        assert_eq!(
            state.last_turn.as_ref().map(|turn| turn.as_str()),
            Some("turn:1")
        );
        assert!(!state.seen_turns.contains("turn:3"));

        // 回退后同一 msgIndex 会被下一轮复用，不能被 seen_turns 吞掉
        let events = map_live(
            &session(),
            &json!({"kind":"turn_started","msgIndex":3,"text":"again"}),
            &mut state,
        );
        assert!(
            events
                .iter()
                .any(|event| event_kind(&event.event) == "turn_started")
        );
        assert!(
            events
                .iter()
                .any(|event| event_kind(&event.event) == "user_message")
        );
    }

    #[test]
    fn live_text_consumes_history_prefix() {
        let messages = [serde_json::from_value(json!({
            "role": "user",
            "content": "hello",
            "msgIndex": 1
        }))
        .unwrap()];
        let mut state = ProjectionState::default();
        fold_history(&session(), &messages, None, true, &mut state);
        state.text_prefix = "hello world".into();
        let events = map_live(
            &session(),
            &json!({"kind":"text","text":"hello "}),
            &mut state,
        );
        assert!(events.is_empty());
        let events = map_live(
            &session(),
            &json!({"kind":"text","text":"world!"}),
            &mut state,
        );
        assert_eq!(events.len(), 1);
        match &events[0].event {
            AdapterEvent::ContentDelta {
                block: ContentBlock::Text { text },
                ..
            } => {
                assert_eq!(text, "!")
            }
            _ => panic!("expected text delta"),
        }
    }

    #[test]
    fn approval_request_becomes_ui_request() {
        let mut state = ProjectionState::default();
        let events = map_live(
            &session(),
            &json!({
                "kind":"approval_request",
                "approval":{
                    "id":"approval-1",
                    "tool":"write_file",
                    "subject":"C:\\work\\a.rs",
                    "reason":"apply patch",
                    "allowsSession":true,
                    "allowsPersist":false
                }
            }),
            &mut state,
        );
        assert_eq!(events.len(), 1);
        match &events[0].event {
            AdapterEvent::Request { request, .. } => {
                assert_eq!(request.kind, RequestKind::Approval);
                assert_eq!(request.id.as_str(), "approval-1");
                assert_eq!(request.options[0].id, "deny");
                assert!(request.options.iter().any(|option| option.id == "session"));
            }
            _ => panic!("expected request"),
        }
    }

    #[test]
    fn ask_request_becomes_question_or_form() {
        let mut state = ProjectionState::default();
        let events = map_live(
            &session(),
            &json!({
                "kind":"ask_request",
                "ask":{
                    "id":"ask-1",
                    "questions":[{
                        "id":"q1","prompt":"pick one",
                        "options":[{"label":"A"},{"label":"B"}]
                    }]
                }
            }),
            &mut state,
        );
        match &events[0].event {
            AdapterEvent::Request { request, .. } => {
                assert_eq!(request.kind, RequestKind::Question);
                assert_eq!(request.options[0].id, "A");
            }
            _ => panic!("expected question"),
        }

        let events = map_live(
            &session(),
            &json!({
                "kind":"ask_request",
                "ask":{
                    "id":"ask-2",
                    "questions":[
                        {"id":"q1","prompt":"first","options":[{"label":"A"}]},
                        {"id":"q2","prompt":"second","options":[{"label":"B"}]}
                    ]
                }
            }),
            &mut state,
        );
        match &events[0].event {
            AdapterEvent::Request { request, .. } => {
                assert_eq!(request.kind, RequestKind::Form);
                assert_eq!(request.fields.len(), 2);
            }
            _ => panic!("expected form"),
        }

        let events = map_live(
            &session(),
            &json!({
                "kind":"ask_request",
                "ask":{
                    "id":"ask-3",
                    "questions":[
                        {
                            "id":"q1","header":"兴趣","prompt":"选几个","multi":true,
                            "default":["A"],
                            "options":[{"label":"A"},{"label":"B"}]
                        },
                        {"id":"q2","header":"心情","prompt":"随便说一句"}
                    ]
                }
            }),
            &mut state,
        );
        match &events[0].event {
            AdapterEvent::Request { request, .. } => {
                assert!(request.fields[0].multiple, "多选要留成数组");
                assert_eq!(request.fields[0].default, Some(json!(["A"])));
                assert_eq!(request.fields[0].description.as_deref(), Some("选几个"));
                assert_eq!(
                    request.fields[1].kind,
                    UiFieldKind::Text,
                    "没有选项就是自由输入"
                );
                assert_eq!(request.fields[1].description.as_deref(), Some("随便说一句"));
            }
            _ => panic!("expected form"),
        }
    }

    #[test]
    fn compaction_lifecycle_uses_one_stable_id() {
        let mut state = ProjectionState::default();
        let started = map_live(
            &session(),
            &json!({
                "kind":"compaction_started",
                "compaction":{"trigger":"manual","sourceTokens":100,"projectionTokens":0}
            }),
            &mut state,
        );
        let AdapterEvent::Compaction { compaction, .. } = &started[0].event else {
            panic!("expected compaction")
        };
        let id = compaction.id.clone();
        let _ = map_live(
            &session(),
            &json!({"kind":"compaction_progress","text":"summary"}),
            &mut state,
        );
        let done = map_live(
            &session(),
            &json!({
                "kind":"compaction_done",
                "compaction":{"trigger":"manual","sourceTokens":100,"projectionTokens":40,"summary":"summary"}
            }),
            &mut state,
        );
        match &done[0].event {
            AdapterEvent::Compaction { compaction, .. } => {
                assert_eq!(compaction.id, id);
                assert_eq!(compaction.status, CompactionStatus::Completed);
                assert_eq!(compaction.tokens_after, Some(40));
            }
            _ => panic!("expected compaction"),
        }
    }

    #[test]
    fn graph_delta_updates_subagent_snapshot() {
        let mut state = ProjectionState::default();
        let events = map_live(
            &session(),
            &json!({
                "kind":"graph_delta",
                "graph":{"nodes":[{
                    "id":"worker-1","parentId":"call-1","kind":"worker",
                    "state":"running","label":"research"
                }]}
            }),
            &mut state,
        );
        match &events[0].event {
            AdapterEvent::Subagents { subagents, .. } => {
                assert_eq!(subagents.len(), 1);
                assert_eq!(subagents[0].title, "research");
                assert_eq!(subagents[0].status, SubagentStatus::Running);
            }
            _ => panic!("expected subagents"),
        }
    }

    #[test]
    fn rebuild_keeps_live_seq_and_pending_requests() {
        let mut state = ProjectionState::default();
        let _ = map_live(
            &session(),
            &json!({
                "kind":"approval_request",
                "approval":{
                    "id":"approval-1",
                    "tool":"write_file",
                    "subject":"C:\\work\\a.rs",
                    "reason":"apply patch"
                }
            }),
            &mut state,
        );
        let old_seq = state.next_seq();
        assert_eq!(state.pending_ui().len(), 1);

        state.begin_rebuild(0);
        state.replay_event(
            AdapterEvent::TurnStarted {
                session: session(),
                turn: TurnId::new("turn:1"),
            },
            None,
        );
        state.finish_rebuild();

        assert_eq!(state.pending_ui().len(), 1);
        assert!(state.next_seq() >= old_seq);
        let live = state.notification(AdapterEvent::ContentDelta {
            session: session(),
            turn: TurnId::new("turn:1"),
            seq: Seq(0),
            block: ContentBlock::Text {
                text: "after".into(),
            },
        });
        assert!(live.seq.is_some_and(|seq| seq.0 > old_seq));
    }
}
