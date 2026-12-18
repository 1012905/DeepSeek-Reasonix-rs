//! Shell state, projection and command dispatch.
//!
//! The shell owns no transcript persistence and knows no concrete agent. It
//! consumes model events/replies and decides which surfaces exist.

mod action;
mod attention;
mod capabilities;
mod projection;
mod shell;
mod state;

pub use action::{Action, default_keymap, parse_action};
pub use attention::{AttentionItem, AttentionPriority, AttentionQueue, priority_for_kind};
pub use capabilities::{
    ACTIONS, ActionKind, ActionSpec, action_available, available_actions,
    request_surfaces_available,
};
pub use projection::{
    DiffFile, FileContent, HostCallRequest, HostCallResult, HostOutcome, ItemStamp,
    RequestResolution, SOURCE_GOAL, SOURCE_ORCH_EVENT, SOURCE_RCIP_BRIEF, SOURCE_RCIP_RESULT,
    SOURCE_TIME_CONTEXT, SessionProjection, SystemRecord, ToolOutcome, TranscriptItem, TurnEntry,
    TurnStatus, skill_mark, user_message_text,
};
pub use shell::{
    COMMAND_ALIASES, NotificationCandidate, NotificationKind, RESERVED_COMMANDS, Shell,
    ShellChange, ShellError, aliases_of, canonical_command, is_reserved_command,
};
pub use state::{
    AppState, LifecycleNotice, PendingRequest, QueuedPrompt, Retention, SessionEntry, SessionTable,
    SkillCatalog, TurnOutcome, UsageSummary,
};
