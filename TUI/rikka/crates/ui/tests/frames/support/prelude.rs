//! 共享类型导出

pub(crate) use std::collections::BTreeMap;
#[cfg(feature = "media")]
pub(crate) use std::sync::Arc;
pub(crate) use std::time::Instant;

pub(crate) use tui_input::{
    Chord, CleanPaste, DragEdge, EditCommand, InputEvent, InputRouter, KeyCode, KeyEvent,
    Modifiers, Point, RouteContext,
};
#[cfg(feature = "media")]
pub(crate) use tui_media::{Artwork, ImagePurpose, MediaKind, MediaStyle, StyledLine};
pub(crate) use tui_model::{
    AdapterEvent, AdapterInfo, AdapterReply, AdapterReplyEnvelope, AgentSpec, BlobRef,
    CapabilitySet, CommandSpec, ContentBlock, DiffStatus, EventNotification, GoalPhase,
    GoalProgress, GoalState, ModelSpec, PermissionMode, PermissionState, PromptDelivery,
    ReplayEvent, RequestId, RequestKind, Seq, SessionId, SessionMeta, SessionStatus, StatusField,
    StatusTone, TodoItem, TodoStatus, TurnId, UiField, UiFieldKind, UiOption, UiRequest, Usage,
    UsageMode, caps,
};
pub(crate) use tui_render::{CursorShape, Frame, ImageProtocol};
#[cfg(feature = "media")]
pub(crate) use tui_render::{ImageClass, ImageEncodeError, ImageQuality, ImageSurface};
pub(crate) use tui_shell::{Action, HostCallResult, SOURCE_GOAL, Shell};
#[cfg(feature = "media")]
pub(crate) use tui_ui::ImageGeometry;
pub(crate) use tui_ui::{
    Effect, FilePickMode, HostTool, Lang, LanguageChoice, NotificationChoice, Screen, SettingsView,
    SystemInfo, Theme, ThemeChoice, Ui, UiAction, set_language,
};
pub(crate) use unicode_width::UnicodeWidthStr;
