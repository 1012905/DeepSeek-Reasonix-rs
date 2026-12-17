//! The shell reducer: adapter events and command replies in, state and follow-up
//! commands out. It never touches a terminal, a protocol frame or a process.

mod commands;
mod events;
mod replies;

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;
use tui_model::{
    AdapterCommand, AdapterError, AdapterInfo, AdapterReply, AdapterRequest, BlobChunk, BlobPutAck,
    CapabilitySet, CommandId, ErrorCode, EventNotification, PromptDelivery, RequestId, Seq,
    SessionId, TimestampMs, TurnId, UiValueError,
};

use crate::projection::{HostCallRequest, HostCallResult};
use crate::state::{AppState, QueuedPrompt};

const KEEP_FULL_SESSIONS: usize = 5;
const ATTACH_PAGE_LIMIT: u32 = 200;
/// 连续自动回灌的轮次上限：再多就是模型自己在转圈，结果留在卡片上即可
const MAX_RCIP_ROUNDS: u8 = 10;

#[derive(Debug, Error)]
pub enum ShellError {
    #[error("capability `{0}` is unavailable")]
    CapabilityUnavailable(&'static str),
    #[error("cannot switch sessions while a turn is running")]
    SwitchWhileRunning,
    #[error("a fork of this session is still in flight")]
    ForkInFlight,
    #[error("a rewind of this session is still in flight")]
    RewindInFlight,
    #[error("cannot rewind while the session is running")]
    RewindWhileRunning,
    #[error("unknown turn")]
    UnknownTurn,
    #[error("the session history is not fully loaded, so it cannot be rewound")]
    RewindUnavailable,
    #[error("command `{0}` is reserved by the shell")]
    ReservedCommand(String),
    #[error("unknown session")]
    UnknownSession,
    #[error("unknown request")]
    UnknownRequest,
    #[error("request is already being answered")]
    RequestBusy,
    #[error("request answer rejected: {0}")]
    InvalidRequestValue(UiValueError),
    #[error("adapter reply did not match the pending command")]
    ReplyMismatch,
    #[error("automatic host-call feedback reached its round limit; send a message to reset")]
    RcipRoundLimit,
    #[error("adapter error: {0:?}")]
    Adapter(AdapterError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind {
    Completion,
    Request,
    /// 目标停下来（暂停、受阻或达成）：active 期间的每个回合收尾都不提醒
    Goal,
}

/// 前端只产生候选；是否发送由 app 结合焦点、设置与终端能力决定
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationCandidate {
    pub session: SessionId,
    pub kind: NotificationKind,
    pub turn: Option<TurnId>,
    pub request: Option<RequestId>,
    pub title: String,
}

#[derive(Debug, Default)]
pub struct ShellChange {
    pub commands: Vec<AdapterRequest>,
    pub last_error: Option<ShellError>,
    pub quit: bool,
    /// Set when a `session.create` reply lands; the landing page uses it to
    /// send the pending first prompt.
    pub created: Option<SessionId>,
    /// One blob chunk for the media layer; the shell never retains the bytes.
    pub blob: Option<BlobChunk>,
    /// One accepted upload chunk for the app's upload layer.
    pub blob_put: Option<BlobPutAck>,
    pub notifications: Vec<NotificationCandidate>,
    /// 本批事件里待执行的宿主调用；只有实时路径才填，回放不执行
    pub host_calls: Vec<HostCallRequest>,
    /// 技能命令被适配器拒绝：这一条没送达，前端把提交时收走的草稿放回去
    pub skill_rejected: Option<SessionId>,
    /// 管理面应答原样交给 UI；失败与超时也走这里，由编辑器就地显示
    pub manage: Option<AdapterReply>,
}

impl ShellChange {
    fn merge(&mut self, other: Self) {
        self.commands.extend(other.commands);
        if other.last_error.is_some() {
            self.last_error = other.last_error;
        }
        self.quit |= other.quit;
        if other.created.is_some() {
            self.created = other.created;
        }
        if other.blob.is_some() {
            self.blob = other.blob;
        }
        if other.blob_put.is_some() {
            self.blob_put = other.blob_put;
        }
        self.notifications.extend(other.notifications);
        self.host_calls.extend(other.host_calls);
        if other.skill_rejected.is_some() {
            self.skill_rejected = other.skill_rejected;
        }
        if other.manage.is_some() {
            self.manage = other.manage;
        }
    }
}

#[derive(Debug)]
struct PendingCommand {
    kind: CommandKind,
}

/// 自动回灌提示词的发送记录：没送出去时要撤销落款等待、退还预占的轮次
#[derive(Debug, Clone)]
struct FeedbackSend {
    /// 这条提示词送出后进入等待的回合；调用没在投影里落下时为空
    awaiting: Vec<TurnId>,
}

#[derive(Debug, Clone)]
enum CommandKind {
    List {
        /// Sessions known when the command was sent; the reply is compared
        /// against this set, not against whatever exists when it lands.
        known: BTreeSet<SessionId>,
    },
    Models,
    Agents,
    Create,
    Attach {
        session: SessionId,
    },
    Fork {
        session: SessionId,
    },
    Rewind {
        session: SessionId,
    },
    Prompt {
        session: SessionId,
        /// 实际下发的档位：空闲时已折算成 `Steer`
        delivery: PromptDelivery,
        /// 正文；排队镜像与 `get` 的排队内容都用它
        text: String,
        /// 自动回灌的发送记录；用户自己发话时为 `None`
        feedback: Option<FeedbackSend>,
    },
    Interrupt {
        session: SessionId,
        keep_queue: bool,
    },
    Compact,
    /// 目标控制：应答只表示接手，阶段与进度走 `goal` 事件
    Goal,
    Respond {
        session: SessionId,
        request: RequestId,
    },
    Dismiss {
        session: SessionId,
        request: RequestId,
    },
    Invoke,
    /// 技能触发：回合语义与 `prompt` 相同，应答只用来认领回合
    Skill {
        session: SessionId,
    },
    Commands {
        session: SessionId,
    },
    /// 技能目录：`session` 有值时存到会话；没有时是目录级目录，回包按命令 id
    /// 认领，内容进 `dir_skills`
    Skills {
        session: Option<SessionId>,
    },
    SetModel,
    SetAgent,
    SetPermission,
    SetEffort,
    Complete {
        session: SessionId,
        query: String,
    },
    Blob {
        session: SessionId,
        blob: String,
        offset: u64,
        max_bytes: u32,
    },
    /// 上传一块附件字节：应答把下一块的起点带回 app 的上传层
    BlobPut {
        session: SessionId,
        blob: String,
        offset: u64,
        bytes_len: u64,
    },
    Rename,
    Delete,
    /// 供应商/模型管理：应答原样交给 UI，不在 shell 里落地
    Manage,
    /// 注入面：列 MCP、对齐 MCP、写/删/开关/挂载技能。应答按形状分别落地，
    /// 失败与超时不弹 toast，只落在 `state.inject.error`
    Inject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AttachEnd {
    /// 历史页全部取回
    Done,
    /// 某一页失败或超时
    Failed,
    /// 收页时已经没人看这段历史：不再续页，投影留待下次从头补
    Abandoned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EventOrigin {
    /// 适配器刚推来的实时事件，以及 attach 期间缓冲、收尾后补投的实时事件
    Live,
    /// `session.attach` 历史页里的旧事件
    Replay,
}

impl EventOrigin {
    pub(super) fn is_live(self) -> bool {
        matches!(self, Self::Live)
    }
}

#[derive(Debug)]
struct AttachState {
    /// 最近一页对应的命令；新一轮 attach 接管后，上一轮的页按它判旧
    page: CommandId,
    cursor: Option<String>,
    buffered: BTreeMap<Seq, EventNotification>,
    /// 附着期间收到了 `stream_rebuilt`：手上这一页已是重排前的历史，收尾后按新回放重来
    rebuild_pending: bool,
}

#[derive(Debug)]
pub struct Shell {
    pub state: AppState,
    pending_commands: BTreeMap<CommandId, PendingCommand>,
    attaching: BTreeMap<SessionId, AttachState>,
    /// 分叉在途的源会话；同一会话同时只允许一条分叉请求
    forks: BTreeSet<SessionId>,
    /// 回退在途的会话；同会话同时只允许一条
    rewinds: BTreeSet<SessionId>,
    /// 只读视图（轨迹列）正在看的会话：不参与附着，只让投影不被淘汰
    viewers: BTreeSet<SessionId>,
    /// 编排补历史在途的会话；与 viewers 同属「有人在看」，但由 `release_load` 成对释放
    loaders: BTreeSet<SessionId>,
    next_command: u64,
}

impl Shell {
    pub fn new(adapter: AdapterInfo, capabilities: CapabilitySet) -> Self {
        Self {
            state: AppState::new(adapter, capabilities),
            pending_commands: BTreeMap::new(),
            attaching: BTreeMap::new(),
            forks: BTreeSet::new(),
            rewinds: BTreeSet::new(),
            viewers: BTreeSet::new(),
            loaders: BTreeSet::new(),
            next_command: 0,
        }
    }

    pub fn state(&self) -> &AppState {
        &self.state
    }

    fn start_command(&mut self, kind: CommandKind, command: AdapterCommand) -> AdapterRequest {
        let id = CommandId(self.next_command);
        self.next_command = self.next_command.saturating_add(1);
        self.pending_commands.insert(id, PendingCommand { kind });
        AdapterRequest { id, command }
    }

    fn require(&self, capability: &'static str) -> Result<(), ShellError> {
        if self.state.has(capability) {
            Ok(())
        } else {
            Err(ShellError::CapabilityUnavailable(capability))
        }
    }

    fn require_session(&self, session: &SessionId) -> Result<(), ShellError> {
        if self.state.sessions.get(session).is_some() {
            Ok(())
        } else {
            Err(ShellError::UnknownSession)
        }
    }

    fn adapter_failure(&mut self, error: AdapterError) -> ShellChange {
        self.state.last_error = Some(error.clone());
        ShellChange {
            last_error: Some(ShellError::Adapter(error)),
            ..ShellChange::default()
        }
    }

    fn shell_failure(&mut self, error: ShellError) -> ShellChange {
        ShellChange {
            last_error: Some(error),
            ..ShellChange::default()
        }
    }

    /// 人在看这个会话：对话列附着，或只读视图（轨迹）正开着它
    fn is_watched(&self, session: &SessionId) -> bool {
        self.state.sessions.is_attached(session)
            || self.viewers.contains(session)
            || self.loaders.contains(session)
    }

    /// 这一页是否仍属于当前在途 attach；被新一轮接管后旧页整页丢弃
    fn attach_page_is_current(&self, session: &SessionId, page: CommandId) -> bool {
        self.attaching
            .get(session)
            .is_some_and(|state| state.page == page)
    }

    /// 回填宿主调用的执行结果：卡片从此有结局
    pub fn settle_host_calls(
        &mut self,
        session: &SessionId,
        reports: &[HostCallResult],
        at_ms: Option<TimestampMs>,
    ) -> bool {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return false;
        };
        let Some(projection) = entry.projection.as_mut() else {
            return false;
        };
        projection.settle_host_calls(reports, at_ms)
    }

    /// 用户发消息打断阻塞等待：还在等结果的调用标为未送达
    pub fn cancel_pending_host_calls(&mut self, session: &SessionId) -> bool {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return false;
        };
        let Some(projection) = entry.projection.as_mut() else {
            return false;
        };
        projection.abandon_all_pending_host_calls()
    }

    /// 回合里最后一条助手正文；编排事件带摘要用
    pub fn last_text(&self, session: &SessionId, turn: &TurnId) -> Option<&str> {
        self.state
            .sessions
            .get(session)?
            .projection
            .as_ref()?
            .last_text(turn)
    }

    /// 适配器接受了一条 `follow_up`：回合真正开始前都留在排队镜像里
    fn enqueue_prompt(
        &mut self,
        session: &SessionId,
        turn: TurnId,
        text: String,
        delivery: PromptDelivery,
    ) {
        let Some(entry) = self.state.sessions.get_mut(session) else {
            return;
        };
        // 应答可能晚于该回合的实时事件：回合已经在投影里就不再算排队
        if entry
            .projection
            .as_ref()
            .is_some_and(|projection| projection.turns.iter().any(|known| known.turn == turn))
        {
            return;
        }
        if entry.queued.iter().any(|queued| queued.turn == turn) {
            return;
        }
        entry.queued.push(QueuedPrompt {
            turn,
            text,
            delivery,
        });
    }

    /// 这一轮已经开起来或被拒：不再算排队
    fn dequeue_turn(&mut self, session: &SessionId, turn: &TurnId) {
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.queued.retain(|queued| &queued.turn != turn);
        }
    }

    /// 打断且不保留队列：适配器已丢弃排队项，镜像同步清空
    fn clear_queue(&mut self, session: &SessionId) {
        if let Some(entry) = self.state.sessions.get_mut(session) {
            entry.queued.clear();
        }
    }
}

/// 前端保留的斜杠命令。名字恒由前端占用：适配器命令不得同名，UI 也按这张表路由
/// 能力缺失时命令仍然保留，只由调用点报能力错误
pub const RESERVED_COMMANDS: &[&str] = &[
    "/new",
    "/help",
    "/settings",
    "/sessions",
    "/files",
    "/doctor",
    "/provide",
    "/trace",
    "/model",
    "/agents",
    "/permission",
    "/effort",
    "/compact",
    "/rewind",
    "/goal",
    "/rikkatui",
    "/editor",
    "/quit",
    "/vim",
];

/// 前端命名空间：本身没有动作，是子命令的入口（`/skill` 之于 `/skill:<name>`）。
/// 与保留命令一样由前端占名：适配器命令与技能别名都不得使用，`:` 之后的名字
/// 也整段归前端
pub const NAMESPACES: &[&str] = &["/skill"];

/// 保留命令的别名：左边是别名，右边是主名。别名与主名一样占名，适配器
/// 命令不得同名；补全把别名当匹配键，但不单独占一行
pub const COMMAND_ALIASES: &[(&str, &str)] = &[
    ("/clear", "/new"),
    ("/resume", "/sessions"),
    ("/tree", "/files"),
    ("/track", "/trace"),
    ("/exit", "/quit"),
    ("/compress", "/compact"),
];

/// 别名换成主名；不是别名时原样返回
pub fn canonical_command(command: &str) -> &str {
    COMMAND_ALIASES
        .iter()
        .find(|(alias, _)| *alias == command)
        .map_or(command, |(_, canonical)| *canonical)
}

/// 主名对应的别名；没有别名时为空
pub fn aliases_of(command: &str) -> impl Iterator<Item = &'static str> + '_ {
    COMMAND_ALIASES
        .iter()
        .filter(move |(_, canonical)| *canonical == command)
        .map(|(alias, _)| *alias)
}

/// 名字是否由前端占用：保留命令、它们的别名，或落在某个命名空间下
pub fn is_reserved_command(command: &str) -> bool {
    let canonical = canonical_command(command);
    RESERVED_COMMANDS.contains(&canonical)
        || NAMESPACES.iter().any(|namespace| {
            canonical == *namespace
                || canonical
                    .strip_prefix(namespace)
                    .is_some_and(|rest| rest.starts_with(':'))
        })
}

fn protocol_error(message: impl Into<String>) -> AdapterError {
    AdapterError {
        code: ErrorCode::Protocol,
        message: message.into(),
        retryable: false,
        session: None,
        turn: None,
    }
}

fn timeout_error(method: &str) -> AdapterError {
    protocol_error(format!("adapter request `{method}` timed out"))
}
