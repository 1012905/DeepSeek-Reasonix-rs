//! 会话表、序号、回放、待应答请求与流控状态

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Instant;

use agent_client_protocol_schema::v1::{
    ImageContent, NewSessionResponse, RequestId as AcpRequestId, SessionConfigOption,
    SessionModeState,
};

use crate::bridge::catalog::Catalog;
use crate::bridge::tool::ToolBook;
use crate::protocol::{
    BlobRef, CapabilitySet, CommandSpec, EventNotification, PromptDelivery, RequestId, SessionId,
    SessionMeta, TurnId, UiRequest,
};

use super::blobs::{BlobStore, UploadStore};
use super::replay::Replay;

pub(crate) struct State {
    pub(crate) capabilities: CapabilitySet,
    pub(crate) sessions: BTreeMap<SessionId, Session>,
    pub(crate) acp_sessions: BTreeMap<String, SessionId>,
    pub(crate) replay: BTreeMap<SessionId, Replay>,
    /// 正在回放历史的会话；有值说明入站 update 归合成器处理
    pub(crate) restores: BTreeMap<SessionId, Restore>,
    pub(crate) replay_max_events: usize,
    pub(crate) replay_max_bytes: usize,
    pub(crate) seqs: BTreeMap<SessionId, u64>,
    /// 报告了选项的会话提供的全局目录；后续会话只更新自己的当前值
    pub(crate) catalog: Option<Catalog>,
    pub(crate) catalog_session: Option<SessionId>,
    /// 启动探测建的临时会话：给落地页提前提供目录；无 delete 能力时由首个建会话接手
    pub(crate) probe: Option<Probe>,
    /// 每会话图片缓存；按内容哈希去重
    pub(crate) blobs: BTreeMap<SessionId, BlobStore>,
    /// 每会话上行附件；prompt 之后仍保留，供回放缩略图取字节
    pub(crate) uploads: BTreeMap<SessionId, UploadStore>,
    pub(crate) blob_cache_bytes: usize,
    pub(crate) next_session: u64,
    pub(crate) next_turn: u64,
    pub(crate) next_request: u64,
    pub(crate) pending_requests: BTreeMap<RequestId, PendingRequest>,
    pub(crate) paused: BTreeSet<SessionId>,
    pub(crate) outbox: BTreeMap<SessionId, Vec<EventNotification>>,
}

/// 启动探测会话：目录来源，同时也是可被首个 `session.create` 接手的现成会话
pub(crate) struct Probe {
    /// ACP 会话 id
    pub(crate) acp: String,
    /// 探测时用的 cwd；只有同目录的建会话才能接手
    pub(crate) cwd: PathBuf,
    /// `session/new` 的应答；`config_option_update` 会整组替换其中的配置项
    pub(crate) response: NewSessionResponse,
    /// 初始应答没报模型时，等 `config_option_update` 补报的截止时间
    pub(crate) deadline: Option<Instant>,
}

pub(crate) struct Session {
    pub(crate) meta: SessionMeta,
    /// ACP 侧的会话 id，用于 `session/prompt` 与 `session/cancel`
    pub(crate) acp: String,
    /// 历史是否已在本进程内
    pub(crate) load: LoadState,
    /// 载入在途时等着的 attach
    pub(crate) load_waiters: Vec<AttachWait>,
    pub(crate) active_turn: Option<TurnId>,
    /// 已发出 `session/prompt`、但 ACP 侧还没返回；取消兜底后仍为 true
    pub(crate) prompt_inflight: bool,
    /// 取消兜底后旧调用仍挂着：同会话继续挡住新提示，但不再占用全局并发额度
    pub(crate) prompt_stale: bool,
    pub(crate) queued: Vec<QueuedTurn>,
    /// 标题还是自动生成的：首条提示到达时替换
    pub(crate) title_auto: bool,
    /// 用户改过标题：agent 的会话信息不能把它改回去
    pub(crate) title_pinned: bool,
    pub(crate) thought_seq: u64,
    pub(crate) cancel: Option<CancelMode>,
    pub(crate) cancel_deadline: Option<Instant>,
    /// `session/new` 带来的模式状态；agent 不支持时为 `None`
    pub(crate) modes: Option<SessionModeState>,
    /// 该会话自己的配置项快照；切换时按这里的 option id 下发
    pub(crate) options: Vec<SessionConfigOption>,
    pub(crate) tools: ToolBook,
    pub(crate) commands: Vec<CommandSpec>,
}

#[derive(Clone)]
pub(crate) struct QueuedTurn {
    pub(crate) turn: TurnId,
    pub(crate) text: String,
    pub(crate) delivery: PromptDelivery,
    /// 已解码的 ACP 图片块，随队列一起保留
    pub(crate) images: Vec<ImageContent>,
    /// 回显用的原始引用
    pub(crate) attachments: Vec<BlobRef>,
}

/// 会话历史是否已在本进程内
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadState {
    /// 回放日志就是它的全部历史
    Ready,
    /// 从 agent 列表登记来的空壳，历史还在 agent 那边
    NotLoaded,
    /// 正在向 agent 要会话（resume 在途）
    Loading,
}

/// 历史回放的合成为回合时的暂存：chunk 先攒，到边界再发一条
#[derive(Default)]
pub(crate) struct Restore {
    /// 当前历史回合；第一条内容或用户消息时开回合
    pub(crate) turn: Option<TurnId>,
    /// 还没发出的用户消息；开回合时随 `turn_started` 一起发
    pub(crate) user: String,
    pub(crate) text: String,
    /// 思考块按 segment 归并；(segment, text)
    pub(crate) thought: Option<(String, String)>,
    pub(crate) thought_seq: u64,
}

/// 等载入完成的 attach：载入结束后按各自的游标回页
pub(crate) struct AttachWait {
    pub(crate) shell: RequestId,
    pub(crate) cursor: u64,
    pub(crate) limit: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancelMode {
    User,
    /// 用户打断但保留排队回合
    UserKeepQueue,
    Interrupt,
}

pub(crate) struct PendingRequest {
    pub(crate) session: SessionId,
    pub(crate) acp: AcpRequestId,
    pub(crate) request: UiRequest,
    pub(crate) reply: PendingReply,
    pub(crate) expires: Instant,
}

/// 反向请求的应答形状：权限选 option id，表单填对象
pub(crate) enum PendingReply {
    Permission,
    Elicitation(crate::bridge::request::Form),
}

impl State {
    pub(crate) fn new(
        capabilities: CapabilitySet,
        replay_max_events: usize,
        replay_max_bytes: usize,
        blob_cache_bytes: usize,
    ) -> Self {
        Self {
            capabilities,
            sessions: BTreeMap::new(),
            acp_sessions: BTreeMap::new(),
            replay: BTreeMap::new(),
            restores: BTreeMap::new(),
            replay_max_events,
            replay_max_bytes,
            seqs: BTreeMap::new(),
            catalog: None,
            catalog_session: None,
            probe: None,
            blobs: BTreeMap::new(),
            uploads: BTreeMap::new(),
            blob_cache_bytes,
            next_session: 0,
            next_turn: 0,
            next_request: 0,
            pending_requests: BTreeMap::new(),
            paused: BTreeSet::new(),
            outbox: BTreeMap::new(),
        }
    }

    /// 新会话的回放容器；条数与字节上限来自配置
    pub(crate) fn new_replay(&self) -> Replay {
        Replay::new(self.replay_max_events, self.replay_max_bytes)
    }

    /// 正在进行、仍占全局额度的 ACP 提示数
    pub(crate) fn inflight_turns(&self) -> usize {
        self.sessions
            .values()
            .filter(|session| session.prompt_inflight && !session.prompt_stale)
            .count()
    }

    pub(crate) fn allocate_turn(&mut self) -> TurnId {
        self.next_turn += 1;
        TurnId::new(format!("t-{}", self.next_turn))
    }

    pub(crate) fn allocate_request(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId::new(format!("r-{}", self.next_request))
    }

    pub(crate) fn local_for_acp(&self, acp: &str) -> Option<&SessionId> {
        self.acp_sessions.get(acp)
    }

    /// 删会话时把它的待应答请求一起摘掉；调用方负责先回 ACP
    pub(crate) fn drain_pending_for_session(&mut self, session: &SessionId) -> Vec<PendingRequest> {
        let keys: Vec<RequestId> = self
            .pending_requests
            .iter()
            .filter(|(_, pending)| &pending.session == session)
            .map(|(request, _)| request.clone())
            .collect();
        keys.into_iter()
            .filter_map(|request| self.pending_requests.remove(&request))
            .collect()
    }
}
