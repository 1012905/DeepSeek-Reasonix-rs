//! The kernel's internal event model, mirroring `internal/contract/event`: a
//! typed [`Kind`] per Go `event.Kind`, the payload one kind carries, and
//! [`DomainEvent::into_wire`] as the one conversion into the shared frontend
//! JSON envelope.
//!
//! A producer chooses a [`Payload`] variant, never a kind string; the
//! conversion owns the wire name, the envelope field that variant fills,
//! `seq` (transport-assigned only) and the droppable delta classes. The wire
//! shape itself stays frozen in [`crate::eventwire::event::Event`].

use crate::agentgraph::Delta;
use crate::eventwire::approval::Approval;
use crate::eventwire::ask::Ask;
use crate::eventwire::event::{
    Compaction, CompletionSummary, ContextMaintenance, DecisionReceipt, Event, MemoryCitation,
    ProgressWatch, StreamAttempt, TodoProgress, Via, WorkspaceChanged,
};
use crate::eventwire::extension::ExtensionSurface;
use crate::eventwire::guardian::Guardian;
use crate::eventwire::lease::{Attachment, WorkspaceLease};
use crate::eventwire::receipt::CompletionReceipt;
use crate::eventwire::tool::Tool;
use crate::eventwire::usage::Usage;
use crate::pricing::RateCard;

/// The closed event vocabulary in `event.Kind` iota order
/// (`event.go:27-168`). New kinds append above `AskEngaged`, never insert;
/// [`WIRE_NAMES`] is the one name table and [`ALL`] the one index table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Kind {
    TurnStarted = 1,
    Reasoning = 2,
    Text = 3,
    Message = 4,
    ToolDispatch = 5,
    ToolResult = 6,
    Usage = 7,
    Notice = 8,
    Phase = 9,
    ApprovalRequest = 10,
    AskRequest = 11,
    TurnDone = 12,
    CompactionStarted = 13,
    CompactionDone = 14,
    ToolProgress = 15,
    McpSurfaceReady = 16,
    Retrying = 17,
    Steer = 18,
    GuardianAssessment = 19,
    ExtensionSurface = 20,
    ExtensionStatus = 21,
    StreamAttempt = 22,
    ContextMaintenanceEvent = 23,
    TodoProgressEvent = 24,
    WorkspaceLeaseEvent = 25,
    WorkspaceChanged = 26,
    TurnPhase = 27,
    CompletionSummary = 28,
    CompactionProgress = 29,
    InboxChanged = 30,
    GraphDelta = 31,
    AdjudicationsChanged = 32,
    BrowserTabsChanged = 33,
    ProgressWatchEvent = 34,
    RewindChanged = 35,
    AskEngaged = 36,
}

/// The number of wire-stable kinds.
pub const COUNT: usize = 36;

/// Wire names in iota order (`eventwire/kinds.go:25-62`). `crate::eventwire`
/// re-exports this as `KIND_NAMES`; the field-set manifest is its oracle.
pub const WIRE_NAMES: [&str; COUNT] = [
    "turn_started",
    "reasoning",
    "text",
    "message",
    "tool_dispatch",
    "tool_result",
    "usage",
    "notice",
    "phase",
    "approval_request",
    "ask_request",
    "turn_done",
    "compaction_started",
    "compaction_done",
    "tool_progress",
    "mcp_surface_ready",
    "retrying",
    "steer",
    "guardian_assessment",
    "extension_surface",
    "extension_status",
    "stream_attempt",
    "context_maintenance",
    "todo_progress",
    "workspace_lease",
    "workspace_changed",
    "turn_phase",
    "completion_summary",
    "compaction_progress",
    "inbox_changed",
    "graph_delta",
    "adjudications_changed",
    "browser_tabs_changed",
    "progress_watch",
    "rewind_changed",
    "ask_engaged",
];

/// Every variant in iota order, so `ALL.len() == COUNT` and
/// `ALL[i].ordinal() == i + 1` are testable.
pub const ALL: [Kind; COUNT] = [
    Kind::TurnStarted,
    Kind::Reasoning,
    Kind::Text,
    Kind::Message,
    Kind::ToolDispatch,
    Kind::ToolResult,
    Kind::Usage,
    Kind::Notice,
    Kind::Phase,
    Kind::ApprovalRequest,
    Kind::AskRequest,
    Kind::TurnDone,
    Kind::CompactionStarted,
    Kind::CompactionDone,
    Kind::ToolProgress,
    Kind::McpSurfaceReady,
    Kind::Retrying,
    Kind::Steer,
    Kind::GuardianAssessment,
    Kind::ExtensionSurface,
    Kind::ExtensionStatus,
    Kind::StreamAttempt,
    Kind::ContextMaintenanceEvent,
    Kind::TodoProgressEvent,
    Kind::WorkspaceLeaseEvent,
    Kind::WorkspaceChanged,
    Kind::TurnPhase,
    Kind::CompletionSummary,
    Kind::CompactionProgress,
    Kind::InboxChanged,
    Kind::GraphDelta,
    Kind::AdjudicationsChanged,
    Kind::BrowserTabsChanged,
    Kind::ProgressWatchEvent,
    Kind::RewindChanged,
    Kind::AskEngaged,
];

impl Kind {
    /// The Go iota number, one-based.
    pub const fn ordinal(self) -> usize {
        self as usize
    }

    /// The wire name this kind renders as.
    pub const fn wire_name(self) -> &'static str {
        WIRE_NAMES[self as usize - 1]
    }

    /// The kind a wire name denotes; an unknown name is `None`, so callers
    /// fail closed instead of guessing.
    pub fn from_wire_name(name: &str) -> Option<Self> {
        WIRE_NAMES
            .iter()
            .position(|known| *known == name)
            .map(|index| ALL[index])
    }

    /// Whether a slow subscriber may shed a frame of this kind
    /// (`broadcaster.go:44-52`). The sub-agent status channel is the one
    /// `tool_progress` exception, and only its payload can say so.
    pub const fn is_droppable(self) -> bool {
        matches!(
            self,
            Self::Reasoning | Self::Text | Self::ToolProgress | Self::CompactionProgress
        )
    }

    /// Whether the transport numbers this kind and keeps it for replay.
    pub const fn is_numbered(self) -> bool {
        !self.is_droppable()
    }
}

/// The submitted message and the turn it authored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnStarted {
    pub text: String,
    pub authored_turn: Option<i64>,
    pub msg_index: Option<i64>,
    pub via: Option<Via>,
    pub attachments: Vec<Attachment>,
    pub model_ref: String,
}

/// One streaming fragment; the coalescer merges consecutive fragments that
/// share a `(kind, source, tool)` key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextDelta {
    pub text: String,
}

/// The full answer and CoT a turn settled on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Message {
    pub text: String,
    pub reasoning: String,
    pub thought_ms: i64,
    pub memory_citations: Vec<MemoryCitation>,
    pub model_ref: String,
}

/// A notice: text, the structured detail behind it, and the decision it
/// records when one is attached.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NoticeFrame {
    pub text: String,
    pub detail: String,
    pub code: String,
    pub level: String,
    pub audience: String,
    pub workspace_lease: Option<WorkspaceLease>,
    pub decision_receipt: Option<DecisionReceipt>,
}

/// How a turn ended: the error text, the outcome class, and the replay
/// checkpoint.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnDone {
    pub err: String,
    pub cancelled: bool,
    pub outcome: String,
    pub receipt: Option<CompletionReceipt>,
    pub checkpoint_turn: Option<i64>,
    pub work_duration_ms: i64,
    pub work_started_at: i64,
}

/// One output chunk of a running call. `channel` is the reserved sub-agent
/// channel when the chunk is a phase transition, empty for ordinary progress.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolProgress {
    pub id: String,
    pub channel: String,
    pub output: String,
}

/// One provider retry decision.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Retrying {
    pub attempt: i64,
    pub max: i64,
    pub scope: String,
    pub cause: String,
    pub status: i64,
    pub delay_ms: i64,
    pub timeout_secs: i64,
}

/// A steering message a person injected into a running turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Steer {
    pub text: String,
    pub via: Option<Via>,
    pub item_id: String,
    pub host_authored: bool,
    pub attachments: Vec<Attachment>,
}

/// A structured ask and whether it may be persisted. A URL ask is live
/// delivery only (`wire.go:166`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AskRequest {
    pub ask: Ask,
    pub non_persistable: bool,
}

/// The question a person took over; only its identity rides the frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AskEngaged {
    pub id: String,
}

/// The one label a `phase` or `mcp_surface_ready` frame carries.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextOnly {
    pub text: String,
}

/// The structured turn phase plus the label fallback the wire carries
/// (`turn_phase` falls back to `text` when `phase` is empty).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnPhase {
    pub phase: String,
    pub text: String,
}

/// A usage frame: the token facts and which model produced them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageFrame {
    pub usage: Option<Box<Usage>>,
    pub model_ref: String,
}

/// One kind's payload. A variant *is* the kind-to-payload switch: it names
/// exactly the envelope field(s) the conversion may fill.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    TurnStarted(TurnStarted),
    Reasoning(TextDelta),
    Text(TextDelta),
    Message(Message),
    ToolDispatch(Box<Tool>),
    ToolResult(Box<Tool>),
    Usage(UsageFrame),
    Notice(NoticeFrame),
    Phase(TextOnly),
    ApprovalRequest(Box<Approval>),
    AskRequest(AskRequest),
    TurnDone(TurnDone),
    CompactionStarted(Box<Compaction>),
    CompactionDone(Box<Compaction>),
    ToolProgress(ToolProgress),
    McpSurfaceReady(TextOnly),
    Retrying(Retrying),
    Steer(Steer),
    GuardianAssessment(Box<Guardian>),
    ExtensionSurface(Box<ExtensionSurface>),
    ExtensionStatus(Box<ExtensionSurface>),
    StreamAttempt(StreamAttempt),
    ContextMaintenance(ContextMaintenance),
    TodoProgress(TodoProgress),
    WorkspaceLeaseEvent(WorkspaceLease),
    WorkspaceChanged(WorkspaceChanged),
    TurnPhase(TurnPhase),
    CompletionSummary(CompletionSummary),
    CompactionProgress(TextDelta),
    InboxChanged,
    GraphDelta(Delta),
    AdjudicationsChanged,
    BrowserTabsChanged,
    ProgressWatch(ProgressWatch),
    RewindChanged,
    AskEngaged(AskEngaged),
}

impl Payload {
    /// The kind this payload variant renders as.
    pub fn kind(&self) -> Kind {
        match self {
            Self::TurnStarted(_) => Kind::TurnStarted,
            Self::Reasoning(_) => Kind::Reasoning,
            Self::Text(_) => Kind::Text,
            Self::Message(_) => Kind::Message,
            Self::ToolDispatch(_) => Kind::ToolDispatch,
            Self::ToolResult(_) => Kind::ToolResult,
            Self::Usage(_) => Kind::Usage,
            Self::Notice(_) => Kind::Notice,
            Self::Phase(_) => Kind::Phase,
            Self::ApprovalRequest(_) => Kind::ApprovalRequest,
            Self::AskRequest(_) => Kind::AskRequest,
            Self::TurnDone(_) => Kind::TurnDone,
            Self::CompactionStarted(_) => Kind::CompactionStarted,
            Self::CompactionDone(_) => Kind::CompactionDone,
            Self::ToolProgress(_) => Kind::ToolProgress,
            Self::McpSurfaceReady(_) => Kind::McpSurfaceReady,
            Self::Retrying(_) => Kind::Retrying,
            Self::Steer(_) => Kind::Steer,
            Self::GuardianAssessment(_) => Kind::GuardianAssessment,
            Self::ExtensionSurface(_) => Kind::ExtensionSurface,
            Self::ExtensionStatus(_) => Kind::ExtensionStatus,
            Self::StreamAttempt(_) => Kind::StreamAttempt,
            Self::ContextMaintenance(_) => Kind::ContextMaintenanceEvent,
            Self::TodoProgress(_) => Kind::TodoProgressEvent,
            Self::WorkspaceLeaseEvent(_) => Kind::WorkspaceLeaseEvent,
            Self::WorkspaceChanged(_) => Kind::WorkspaceChanged,
            Self::TurnPhase(_) => Kind::TurnPhase,
            Self::CompletionSummary(_) => Kind::CompletionSummary,
            Self::CompactionProgress(_) => Kind::CompactionProgress,
            Self::InboxChanged => Kind::InboxChanged,
            Self::GraphDelta(_) => Kind::GraphDelta,
            Self::AdjudicationsChanged => Kind::AdjudicationsChanged,
            Self::BrowserTabsChanged => Kind::BrowserTabsChanged,
            Self::ProgressWatch(_) => Kind::ProgressWatchEvent,
            Self::RewindChanged => Kind::RewindChanged,
            Self::AskEngaged(_) => Kind::AskEngaged,
        }
    }

    /// Whether a slow subscriber may shed a frame of this payload.
    pub fn is_droppable(&self) -> bool {
        match self {
            Self::ToolProgress(progress) => {
                progress.channel != crate::eventwire::vocab::subagent_channel::STATUS
            }
            other => other.kind().is_droppable(),
        }
    }
}

/// One producer-side event: a payload, which producer wrote it, and the
/// internal rate card. `seq` is never producer-owned — the transport assigns
/// it only to numbered frames.
#[derive(Debug, Clone, PartialEq)]
pub struct DomainEvent {
    payload: Payload,
    source: String,
    pricing: Option<RateCard>,
}

impl DomainEvent {
    pub fn new(payload: Payload) -> Self {
        Self {
            payload,
            source: String::new(),
            pricing: None,
        }
    }

    /// Names the producer (executor, planner, sub-agent) the frame came from.
    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    /// Attaches the internal rate card the quoting sink reads. Never serialized.
    pub fn with_pricing(mut self, card: RateCard) -> Self {
        self.pricing = Some(card);
        self
    }

    pub fn kind(&self) -> Kind {
        self.payload.kind()
    }

    pub fn is_droppable(&self) -> bool {
        self.payload.is_droppable()
    }

    /// Builds the wire envelope: sets the kind name and the one envelope field
    /// the payload variant owns, and carries the internal card without
    /// serializing it.
    pub fn into_wire(self) -> Event {
        let Self {
            payload,
            source,
            pricing,
        } = self;
        let mut wire = Event {
            kind: payload.kind().wire_name().to_owned(),
            source,
            pricing,
            ..Event::default()
        };
        match payload {
            Payload::TurnStarted(p) => {
                wire.text = p.text;
                wire.authored_turn = p.authored_turn;
                wire.msg_index = p.msg_index;
                wire.via = p.via;
                wire.attachments = p.attachments;
                wire.model_ref = p.model_ref;
            }
            Payload::Reasoning(p) | Payload::Text(p) | Payload::CompactionProgress(p) => {
                wire.text = p.text;
            }
            Payload::Message(p) => {
                wire.text = p.text;
                wire.reasoning = p.reasoning;
                wire.thought_ms = p.thought_ms;
                wire.memory_citations = p.memory_citations;
                wire.model_ref = p.model_ref;
            }
            Payload::ToolDispatch(tool) | Payload::ToolResult(tool) => {
                wire.tool = Some(*tool);
            }
            Payload::Usage(p) => {
                wire.usage = p.usage.map(|usage| *usage);
                wire.model_ref = p.model_ref;
            }
            Payload::Notice(p) => {
                wire.text = p.text;
                wire.detail = p.detail;
                wire.code = p.code;
                wire.level = p.level;
                wire.audience = p.audience;
                wire.workspace_lease = p.workspace_lease;
                wire.decision_receipt = p.decision_receipt;
            }
            Payload::Phase(p) | Payload::McpSurfaceReady(p) => {
                wire.text = p.text;
            }
            Payload::ApprovalRequest(approval) => {
                wire.approval = Some(*approval);
            }
            Payload::AskRequest(p) => {
                wire.ask = Some(p.ask);
                wire.non_persistable = p.non_persistable;
            }
            Payload::TurnDone(p) => {
                wire.err = p.err;
                wire.cancelled = p.cancelled;
                wire.outcome = p.outcome;
                wire.receipt = p.receipt;
                wire.checkpoint_turn = p.checkpoint_turn;
                wire.work_duration_ms = p.work_duration_ms;
                wire.work_started_at = p.work_started_at;
            }
            Payload::CompactionStarted(c) | Payload::CompactionDone(c) => {
                wire.compaction = Some(*c);
            }
            Payload::ToolProgress(p) => {
                wire.tool = Some(Tool {
                    id: p.id,
                    name: p.channel,
                    output: p.output,
                    ..Tool::default()
                });
            }
            Payload::Retrying(p) => {
                wire.retry_attempt = p.attempt;
                wire.retry_max = p.max;
                wire.retry_scope = p.scope;
                wire.retry_cause = p.cause;
                wire.retry_status = p.status;
                wire.retry_delay_ms = p.delay_ms;
                wire.retry_timeout_secs = p.timeout_secs;
            }
            Payload::Steer(p) => {
                wire.text = p.text;
                wire.via = p.via;
                wire.item_id = p.item_id;
                wire.host_authored = p.host_authored;
                wire.attachments = p.attachments;
            }
            Payload::GuardianAssessment(g) => {
                wire.guardian = Some(*g);
            }
            Payload::ExtensionSurface(s) | Payload::ExtensionStatus(s) => {
                wire.extension = Some(*s);
            }
            Payload::StreamAttempt(a) => {
                wire.stream_attempt = Some(a);
            }
            Payload::ContextMaintenance(m) => {
                wire.maintenance = Some(m);
            }
            Payload::TodoProgress(t) => {
                wire.todo_progress = Some(t);
            }
            Payload::WorkspaceLeaseEvent(lease) => {
                wire.workspace_lease = Some(lease);
            }
            Payload::WorkspaceChanged(w) => {
                wire.workspace = Some(w);
            }
            Payload::TurnPhase(p) => {
                wire.phase = p.phase;
                wire.text = p.text;
            }
            Payload::CompletionSummary(c) => {
                wire.completion = Some(c);
            }
            Payload::GraphDelta(delta) => {
                wire.graph = Some(delta);
            }
            Payload::ProgressWatch(p) => {
                wire.progress_watch = Some(p);
            }
            Payload::AskEngaged(p) => {
                wire.ask = Some(Ask {
                    id: p.id,
                    ..Ask::default()
                });
            }
            Payload::InboxChanged
            | Payload::AdjudicationsChanged
            | Payload::BrowserTabsChanged
            | Payload::RewindChanged => {}
        }
        wire
    }
}
