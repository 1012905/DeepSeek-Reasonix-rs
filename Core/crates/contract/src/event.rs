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
    /// The kind this payload variant renders as. The host-state frames answer
    /// through [`Payload::published_kind`]; both matches list the whole enum,
    /// so a new variant is a compile error until it is placed in one half.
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
            Self::Retrying(_) => Kind::Retrying,
            Self::Steer(_) => Kind::Steer,
            Self::TurnPhase(_) => Kind::TurnPhase,
            Self::CompletionSummary(_) => Kind::CompletionSummary,
            Self::CompactionProgress(_) => Kind::CompactionProgress,
            Self::McpSurfaceReady(_)
            | Self::GuardianAssessment(_)
            | Self::ExtensionSurface(_)
            | Self::ExtensionStatus(_)
            | Self::StreamAttempt(_)
            | Self::ContextMaintenance(_)
            | Self::TodoProgress(_)
            | Self::WorkspaceLeaseEvent(_)
            | Self::WorkspaceChanged(_)
            | Self::InboxChanged
            | Self::GraphDelta(_)
            | Self::AdjudicationsChanged
            | Self::BrowserTabsChanged
            | Self::ProgressWatch(_)
            | Self::RewindChanged
            | Self::AskEngaged(_) => self.published_kind(),
        }
    }

    /// The half of the kind table that reports host state — a surface, a
    /// registry, a read model, or a taken-over ask — rather than what a run
    /// streams. Its arms mirror the delegation list of [`Payload::kind`].
    fn published_kind(&self) -> Kind {
        match self {
            Self::McpSurfaceReady(_) => Kind::McpSurfaceReady,
            Self::GuardianAssessment(_) => Kind::GuardianAssessment,
            Self::ExtensionSurface(_) => Kind::ExtensionSurface,
            Self::ExtensionStatus(_) => Kind::ExtensionStatus,
            Self::StreamAttempt(_) => Kind::StreamAttempt,
            Self::ContextMaintenance(_) => Kind::ContextMaintenanceEvent,
            Self::TodoProgress(_) => Kind::TodoProgressEvent,
            Self::WorkspaceLeaseEvent(_) => Kind::WorkspaceLeaseEvent,
            Self::WorkspaceChanged(_) => Kind::WorkspaceChanged,
            Self::InboxChanged => Kind::InboxChanged,
            Self::GraphDelta(_) => Kind::GraphDelta,
            Self::AdjudicationsChanged => Kind::AdjudicationsChanged,
            Self::BrowserTabsChanged => Kind::BrowserTabsChanged,
            Self::ProgressWatch(_) => Kind::ProgressWatchEvent,
            Self::RewindChanged => Kind::RewindChanged,
            Self::AskEngaged(_) => Kind::AskEngaged,
            Self::TurnStarted(_)
            | Self::Reasoning(_)
            | Self::Text(_)
            | Self::Message(_)
            | Self::ToolDispatch(_)
            | Self::ToolResult(_)
            | Self::Usage(_)
            | Self::Notice(_)
            | Self::Phase(_)
            | Self::ApprovalRequest(_)
            | Self::AskRequest(_)
            | Self::TurnDone(_)
            | Self::CompactionStarted(_)
            | Self::CompactionDone(_)
            | Self::ToolProgress(_)
            | Self::Retrying(_)
            | Self::Steer(_)
            | Self::TurnPhase(_)
            | Self::CompletionSummary(_)
            | Self::CompactionProgress(_) => unreachable!(),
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

    /// The half of the envelope conversion whose payloads own exactly one
    /// structured slot, plus the change kinds that own none. Both matches list
    /// the whole enum, so a new variant is a compile error until it is placed.
    fn write_slot(self, wire: &mut Event) {
        match self {
            Self::ToolDispatch(tool) | Self::ToolResult(tool) => wire.tool = Some(*tool),
            Self::ApprovalRequest(approval) => wire.approval = Some(*approval),
            Self::CompactionStarted(compaction) | Self::CompactionDone(compaction) => {
                wire.compaction = Some(*compaction);
            }
            Self::GuardianAssessment(guardian) => wire.guardian = Some(*guardian),
            Self::ExtensionSurface(surface) | Self::ExtensionStatus(surface) => {
                wire.extension = Some(*surface);
            }
            Self::StreamAttempt(attempt) => wire.stream_attempt = Some(attempt),
            Self::ContextMaintenance(maintenance) => wire.maintenance = Some(maintenance),
            Self::TodoProgress(progress) => wire.todo_progress = Some(progress),
            Self::WorkspaceLeaseEvent(lease) => wire.workspace_lease = Some(lease),
            Self::WorkspaceChanged(changed) => wire.workspace = Some(changed),
            Self::CompletionSummary(summary) => wire.completion = Some(summary),
            Self::GraphDelta(delta) => wire.graph = Some(delta),
            Self::ProgressWatch(watch) => wire.progress_watch = Some(watch),
            Self::InboxChanged
            | Self::AdjudicationsChanged
            | Self::BrowserTabsChanged
            | Self::RewindChanged => {}
            Self::TurnStarted(_)
            | Self::Reasoning(_)
            | Self::Text(_)
            | Self::Message(_)
            | Self::Usage(_)
            | Self::Notice(_)
            | Self::Phase(_)
            | Self::AskRequest(_)
            | Self::TurnDone(_)
            | Self::ToolProgress(_)
            | Self::Retrying(_)
            | Self::Steer(_)
            | Self::McpSurfaceReady(_)
            | Self::TurnPhase(_)
            | Self::CompactionProgress(_)
            | Self::AskEngaged(_) => unreachable!(),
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
            Payload::TurnPhase(p) => {
                wire.phase = p.phase;
                wire.text = p.text;
            }
            Payload::AskEngaged(p) => {
                wire.ask = Some(Ask {
                    id: p.id,
                    ..Ask::default()
                });
            }
            Payload::ToolDispatch(_)
            | Payload::ToolResult(_)
            | Payload::ApprovalRequest(_)
            | Payload::CompactionStarted(_)
            | Payload::CompactionDone(_)
            | Payload::GuardianAssessment(_)
            | Payload::ExtensionSurface(_)
            | Payload::ExtensionStatus(_)
            | Payload::StreamAttempt(_)
            | Payload::ContextMaintenance(_)
            | Payload::TodoProgress(_)
            | Payload::WorkspaceLeaseEvent(_)
            | Payload::WorkspaceChanged(_)
            | Payload::CompletionSummary(_)
            | Payload::GraphDelta(_)
            | Payload::ProgressWatch(_)
            | Payload::InboxChanged
            | Payload::AdjudicationsChanged
            | Payload::BrowserTabsChanged
            | Payload::RewindChanged => payload.write_slot(&mut wire),
        }
        wire
    }
}

/// The frames a run streams into the transcript: `kind` answers these with its
/// own arms.
#[cfg(test)]
const RUN_STREAMED: [Kind; 20] = [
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
    Kind::Retrying,
    Kind::Steer,
    Kind::TurnPhase,
    Kind::CompletionSummary,
    Kind::CompactionProgress,
];

/// The frames the host publishes about its own state: `published_kind` answers
/// these, and no other payload may reach it.
#[cfg(test)]
const HOST_PUBLISHED: [Kind; 16] = [
    Kind::McpSurfaceReady,
    Kind::GuardianAssessment,
    Kind::ExtensionSurface,
    Kind::ExtensionStatus,
    Kind::StreamAttempt,
    Kind::ContextMaintenanceEvent,
    Kind::TodoProgressEvent,
    Kind::WorkspaceLeaseEvent,
    Kind::WorkspaceChanged,
    Kind::InboxChanged,
    Kind::GraphDelta,
    Kind::AdjudicationsChanged,
    Kind::BrowserTabsChanged,
    Kind::ProgressWatchEvent,
    Kind::RewindChanged,
    Kind::AskEngaged,
];

/// The envelope slot each single-slot payload owns, in `Kind` iota order.
#[cfg(test)]
const ENVELOPE_SLOTS: [(Kind, &str); 16] = [
    (Kind::ToolDispatch, "tool"),
    (Kind::ToolResult, "tool"),
    (Kind::ApprovalRequest, "approval"),
    (Kind::CompactionStarted, "compaction"),
    (Kind::CompactionDone, "compaction"),
    (Kind::GuardianAssessment, "guardian"),
    (Kind::ExtensionSurface, "extension"),
    (Kind::ExtensionStatus, "extension"),
    (Kind::StreamAttempt, "streamAttempt"),
    (Kind::ContextMaintenanceEvent, "maintenance"),
    (Kind::TodoProgressEvent, "todoProgress"),
    (Kind::WorkspaceLeaseEvent, "workspaceLease"),
    (Kind::WorkspaceChanged, "workspace"),
    (Kind::CompletionSummary, "completion"),
    (Kind::GraphDelta, "graph"),
    (Kind::ProgressWatchEvent, "progressWatch"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentgraph::Node;

    /// One fully-shaped payload per kind, exhaustive so a new kind is a compile
    /// error until it is sampled here.
    fn sample(kind: Kind) -> Payload {
        match kind {
            Kind::TurnStarted => Payload::TurnStarted(TurnStarted::default()),
            Kind::Reasoning => Payload::Reasoning(TextDelta::default()),
            Kind::Text => Payload::Text(TextDelta::default()),
            Kind::Message => Payload::Message(Message::default()),
            Kind::ToolDispatch => Payload::ToolDispatch(Box::default()),
            Kind::ToolResult => Payload::ToolResult(Box::default()),
            Kind::Usage => Payload::Usage(UsageFrame::default()),
            Kind::Notice => Payload::Notice(NoticeFrame::default()),
            Kind::Phase => Payload::Phase(TextOnly::default()),
            Kind::ApprovalRequest => Payload::ApprovalRequest(Box::default()),
            Kind::AskRequest => Payload::AskRequest(AskRequest::default()),
            Kind::TurnDone => Payload::TurnDone(TurnDone::default()),
            Kind::CompactionStarted => Payload::CompactionStarted(Box::default()),
            Kind::CompactionDone => Payload::CompactionDone(Box::default()),
            Kind::ToolProgress => Payload::ToolProgress(ToolProgress::default()),
            Kind::McpSurfaceReady => Payload::McpSurfaceReady(TextOnly::default()),
            Kind::Retrying => Payload::Retrying(Retrying::default()),
            Kind::Steer => Payload::Steer(Steer::default()),
            Kind::GuardianAssessment => Payload::GuardianAssessment(Box::default()),
            Kind::ExtensionSurface => Payload::ExtensionSurface(Box::default()),
            Kind::ExtensionStatus => Payload::ExtensionStatus(Box::default()),
            Kind::StreamAttempt => Payload::StreamAttempt(StreamAttempt::default()),
            Kind::ContextMaintenanceEvent => {
                Payload::ContextMaintenance(ContextMaintenance::default())
            }
            Kind::TodoProgressEvent => Payload::TodoProgress(TodoProgress::default()),
            Kind::WorkspaceLeaseEvent => Payload::WorkspaceLeaseEvent(WorkspaceLease::default()),
            Kind::WorkspaceChanged => Payload::WorkspaceChanged(WorkspaceChanged::default()),
            Kind::TurnPhase => Payload::TurnPhase(TurnPhase::default()),
            Kind::CompletionSummary => Payload::CompletionSummary(CompletionSummary::default()),
            Kind::CompactionProgress => Payload::CompactionProgress(TextDelta::default()),
            Kind::InboxChanged => Payload::InboxChanged,
            Kind::GraphDelta => Payload::GraphDelta(Delta::default()),
            Kind::AdjudicationsChanged => Payload::AdjudicationsChanged,
            Kind::BrowserTabsChanged => Payload::BrowserTabsChanged,
            Kind::ProgressWatchEvent => Payload::ProgressWatch(ProgressWatch::default()),
            Kind::RewindChanged => Payload::RewindChanged,
            Kind::AskEngaged => Payload::AskEngaged(AskEngaged::default()),
        }
    }

    fn sorted(expected: &[&str]) -> Vec<String> {
        let mut keys: Vec<String> = expected.iter().map(|key| (*key).to_owned()).collect();
        keys.sort_unstable();
        keys
    }

    fn keys(wire: &Event) -> Vec<String> {
        let value = serde_json::to_value(wire).expect("a wire event serializes");
        let object = value.as_object().expect("a wire event is an object");
        let mut keys: Vec<String> = object.keys().cloned().collect();
        keys.sort_unstable();
        keys
    }

    #[test]
    fn every_payload_variant_names_its_own_kind() {
        assert_eq!(RUN_STREAMED.len() + HOST_PUBLISHED.len(), COUNT);
        for kind in ALL {
            assert_eq!(sample(kind).kind(), kind, "{}", kind.wire_name());
        }
    }

    #[test]
    fn the_two_kind_halves_partition_the_wire_table() {
        for kind in ALL {
            let placed = RUN_STREAMED.contains(&kind) ^ HOST_PUBLISHED.contains(&kind);
            assert!(placed, "{} is in neither kind half", kind.wire_name());
        }
    }

    #[test]
    fn the_published_half_answers_the_host_state_frames() {
        for kind in HOST_PUBLISHED {
            assert_eq!(sample(kind).published_kind(), kind, "{}", kind.wire_name());
        }
    }

    #[test]
    fn each_slot_payload_fills_only_its_own_envelope_slot() {
        for (kind, slot) in ENVELOPE_SLOTS {
            let mut wire = Event::default();
            sample(kind).write_slot(&mut wire);
            assert_eq!(keys(&wire), sorted(&["kind", slot]), "{slot}");
        }
    }

    #[test]
    fn the_change_kinds_write_no_envelope_field() {
        for kind in [
            Kind::InboxChanged,
            Kind::AdjudicationsChanged,
            Kind::BrowserTabsChanged,
            Kind::RewindChanged,
        ] {
            let mut wire = Event::default();
            sample(kind).write_slot(&mut wire);
            assert_eq!(keys(&wire), sorted(&["kind"]), "{}", kind.wire_name());
        }
    }

    #[test]
    fn slot_payload_values_reach_the_envelope_unchanged() {
        let attempt = StreamAttempt {
            id: "a1".to_owned(),
            action: "commit".to_owned(),
            attempt: 2,
            ..StreamAttempt::default()
        };
        let mut wire = Event::default();
        Payload::StreamAttempt(attempt.clone()).write_slot(&mut wire);
        assert_eq!(wire.stream_attempt, Some(attempt));

        let watch = ProgressWatch {
            stalled: true,
            cause: "idle_rounds".to_owned(),
            ..ProgressWatch::default()
        };
        let mut wire = Event::default();
        Payload::ProgressWatch(watch.clone()).write_slot(&mut wire);
        assert_eq!(wire.progress_watch, Some(watch));

        let tool = Tool {
            id: "t1".to_owned(),
            name: "bash".to_owned(),
            ..Tool::default()
        };
        let mut wire = Event::default();
        Payload::ToolDispatch(Box::new(tool.clone())).write_slot(&mut wire);
        assert_eq!(wire.tool, Some(tool));

        let graph = Delta {
            nodes: vec![Node {
                id: "n1".to_owned(),
                ..Node::default()
            }],
            ..Delta::default()
        };
        let mut wire = Event::default();
        Payload::GraphDelta(graph.clone()).write_slot(&mut wire);
        assert_eq!(wire.graph, Some(graph));
    }
}
