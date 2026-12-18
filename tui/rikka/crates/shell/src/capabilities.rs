//! Shell actions and the capability pieces each action needs on top of the tree.
//!
//! The feature tree and its dependency resolution live in `tui-model`; the shell
//! only maps semantic actions and requests onto effective capability ids.

use tui_model::{RequestKind, ResolvedCapabilities, caps};

use crate::Action;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    SendPrompt,
    PasteImage,
    QueueFollowUp,
    InterruptAndSend,
    Escape,
    NewSession,
    SwitchSession,
    OpenRequest,
    OpenModel,
    OpenAgents,
    OpenPermission,
    OpenEffort,
    CycleAgent,
    OpenSettings,
    Quit,
    ScrollUp,
    ScrollDown,
    PageUp,
    PageDown,
    ScrollTop,
    ScrollBottom,
    /// 编辑命令族；具体命令与移动语义由 `EditCommand` 携带
    Edit,
    ToggleVim,
    OpenHistory,
    OpenExternalEditor,
    ExpandDraft,
    ToggleTranscript,
    OpenTrajectory,
    OpenShortcuts,
    OpenDashboard,
    OpenContextPanel,
    ToggleSidePanel,
    FilesRefresh,
    FilesToggleHidden,
    FilesToggleChanged,
    FilesOpen,
    FilesReveal,
    #[cfg(feature = "media")]
    CycleMediaMode,
    Confirm,
    Dismiss,
    FocusNext,
    FocusPrev,
}

impl ActionKind {
    pub fn of(action: &Action) -> Self {
        match action {
            Action::SendPrompt => Self::SendPrompt,
            Action::PasteImage => Self::PasteImage,
            Action::QueueFollowUp => Self::QueueFollowUp,
            Action::InterruptAndSend => Self::InterruptAndSend,
            Action::Escape => Self::Escape,
            Action::NewSession => Self::NewSession,
            Action::SwitchSession(_) => Self::SwitchSession,
            Action::OpenRequest(_) => Self::OpenRequest,
            Action::OpenModel => Self::OpenModel,
            Action::OpenAgents => Self::OpenAgents,
            Action::OpenPermission => Self::OpenPermission,
            Action::OpenEffort => Self::OpenEffort,
            Action::CycleAgent => Self::CycleAgent,
            Action::OpenSettings => Self::OpenSettings,
            Action::Quit => Self::Quit,
            Action::ScrollUp => Self::ScrollUp,
            Action::ScrollDown => Self::ScrollDown,
            Action::PageUp => Self::PageUp,
            Action::PageDown => Self::PageDown,
            Action::ScrollTop => Self::ScrollTop,
            Action::ScrollBottom => Self::ScrollBottom,
            Action::Edit(_) => Self::Edit,
            Action::ToggleVim => Self::ToggleVim,
            Action::OpenHistory => Self::OpenHistory,
            Action::OpenExternalEditor => Self::OpenExternalEditor,
            Action::ExpandDraft => Self::ExpandDraft,
            Action::ToggleTranscript => Self::ToggleTranscript,
            Action::OpenTrajectory => Self::OpenTrajectory,
            Action::OpenShortcuts => Self::OpenShortcuts,
            Action::OpenDashboard => Self::OpenDashboard,
            Action::OpenContextPanel => Self::OpenContextPanel,
            Action::ToggleSidePanel => Self::ToggleSidePanel,
            Action::FilesRefresh => Self::FilesRefresh,
            Action::FilesToggleHidden => Self::FilesToggleHidden,
            Action::FilesToggleChanged => Self::FilesToggleChanged,
            Action::FilesOpen => Self::FilesOpen,
            Action::FilesReveal => Self::FilesReveal,
            #[cfg(feature = "media")]
            Action::CycleMediaMode => Self::CycleMediaMode,
            Action::Confirm => Self::Confirm,
            Action::Dismiss => Self::Dismiss,
            Action::FocusNext => Self::FocusNext,
            Action::FocusPrev => Self::FocusPrev,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ActionSpec {
    pub kind: ActionKind,
    pub label: &'static str,
    pub requires: &'static [&'static str],
}

macro_rules! action {
    ($kind:expr, $label:expr) => {
        ActionSpec {
            kind: $kind,
            label: $label,
            requires: &[],
        }
    };
    ($kind:expr, $label:expr, [$($capability:expr),*]) => {
        ActionSpec {
            kind: $kind,
            label: $label,
            requires: &[$($capability),*],
        }
    };
}

pub const ACTIONS: &[ActionSpec] = &[
    action!(
        ActionKind::SendPrompt,
        "send",
        [caps::CHAT_STREAM, caps::PROMPT_SEND]
    ),
    action!(
        ActionKind::PasteImage,
        "paste image",
        [caps::PROMPT_ATTACHMENTS]
    ),
    action!(
        ActionKind::QueueFollowUp,
        "queue",
        [caps::CHAT_STREAM, caps::PROMPT_DELIVERY]
    ),
    action!(
        ActionKind::InterruptAndSend,
        "interrupt",
        [caps::CHAT_STREAM, caps::PROMPT_DELIVERY]
    ),
    action!(ActionKind::Escape, "escape"),
    action!(
        ActionKind::NewSession,
        "new session",
        [caps::SESSIONS_CREATE]
    ),
    action!(ActionKind::SwitchSession, "switch", [caps::SESSIONS_PARK]),
    action!(ActionKind::OpenRequest, "open request"),
    action!(ActionKind::OpenModel, "model", [caps::MODELS_LIST]),
    action!(ActionKind::OpenAgents, "agents", [caps::AGENTS_LIST]),
    action!(
        ActionKind::OpenPermission,
        "permission",
        [caps::INTERACTION_PERMISSION]
    ),
    action!(
        ActionKind::OpenEffort,
        "thinking level",
        [caps::MODELS_EFFORT]
    ),
    // 落地页只暂存待选 agent，list 即可；会话内切换由 `set_agent` 校验 switch
    action!(ActionKind::CycleAgent, "next agent", [caps::AGENTS_LIST]),
    action!(ActionKind::OpenSettings, "settings"),
    action!(ActionKind::Quit, "quit"),
    action!(ActionKind::ScrollUp, "scroll up"),
    action!(ActionKind::ScrollDown, "scroll down"),
    action!(ActionKind::PageUp, "page up"),
    action!(ActionKind::PageDown, "page down"),
    action!(ActionKind::ScrollTop, "scroll top"),
    action!(ActionKind::ScrollBottom, "scroll bottom"),
    action!(ActionKind::Edit, "edit"),
    action!(ActionKind::ToggleVim, "vim"),
    action!(ActionKind::OpenHistory, "history"),
    action!(ActionKind::OpenExternalEditor, "external editor"),
    action!(ActionKind::ExpandDraft, "expand draft"),
    action!(ActionKind::ToggleTranscript, "transcript"),
    action!(ActionKind::OpenTrajectory, "trajectory"),
    action!(ActionKind::OpenShortcuts, "shortcuts"),
    action!(ActionKind::OpenDashboard, "dashboard"),
    action!(
        ActionKind::OpenContextPanel,
        "context",
        [caps::STATUS_FIELDS]
    ),
    action!(ActionKind::ToggleSidePanel, "file tree"),
    action!(ActionKind::FilesRefresh, "refresh tree"),
    action!(ActionKind::FilesToggleHidden, "hidden files"),
    action!(ActionKind::FilesToggleChanged, "changed files"),
    action!(ActionKind::FilesOpen, "open file"),
    action!(ActionKind::FilesReveal, "explorer"),
    #[cfg(feature = "media")]
    action!(ActionKind::CycleMediaMode, "cycle media"),
    action!(ActionKind::Confirm, "confirm"),
    action!(ActionKind::Dismiss, "dismiss"),
    action!(ActionKind::FocusNext, "focus next"),
    action!(ActionKind::FocusPrev, "focus previous"),
];

pub fn action_available(capabilities: &ResolvedCapabilities, action: &Action) -> bool {
    let kind = ActionKind::of(action);
    ACTIONS
        .iter()
        .find(|spec| spec.kind == kind)
        .is_some_and(|spec| {
            spec.requires
                .iter()
                .all(|capability| capabilities.has(capability))
        })
}

pub fn available_actions(capabilities: &ResolvedCapabilities) -> Vec<&'static ActionSpec> {
    ACTIONS
        .iter()
        .filter(|spec| {
            spec.requires
                .iter()
                .all(|capability| capabilities.has(capability))
        })
        .collect()
}

pub fn request_surfaces_available(capabilities: &ResolvedCapabilities, kind: RequestKind) -> bool {
    let capability = match kind {
        RequestKind::Approval => caps::INTERACTION_APPROVALS,
        RequestKind::PlanReview => caps::INTERACTION_PLAN_REVIEW,
        RequestKind::Question | RequestKind::Select | RequestKind::Confirm | RequestKind::Form => {
            caps::INTERACTION_QUESTIONS
        }
    };
    capabilities.has(capability)
}

#[cfg(test)]
mod tests {
    use tui_model::CapabilitySet;

    use super::*;

    fn resolved(capabilities: CapabilitySet) -> ResolvedCapabilities {
        ResolvedCapabilities::resolve(&capabilities)
    }

    #[test]
    fn model_action_hides_without_models() {
        let actions = available_actions(&resolved(CapabilitySet::new()));
        assert!(!actions.iter().any(|binding| binding.label == "model"));
        let actions = available_actions(&resolved(CapabilitySet::new().with(caps::MODELS_LIST)));
        assert!(actions.iter().any(|binding| binding.label == "model"));
    }

    #[test]
    fn actions_hide_without_their_capabilities() {
        let actions = available_actions(&resolved(CapabilitySet::new()));
        assert!(!actions.iter().any(|binding| binding.label == "send"));
        assert!(!actions.iter().any(|binding| binding.label == "new session"));
        let actions = available_actions(&resolved(
            CapabilitySet::new()
                .with(caps::CHAT_STREAM)
                .with(caps::PROMPT_SEND)
                .with(caps::PROMPT_DELIVERY)
                .with(caps::SESSIONS_CREATE),
        ));
        assert!(actions.iter().any(|binding| binding.label == "send"));
        assert!(actions.iter().any(|binding| binding.label == "new session"));
    }

    #[test]
    fn blocked_capabilities_disable_their_actions() {
        // 只声明 models.switch：前置缺失，选择器与动作都不可用
        let blocked = resolved(CapabilitySet::new().with(caps::MODELS_SWITCH));
        assert!(!action_available(&blocked, &Action::OpenModel));
        assert!(
            !available_actions(&blocked)
                .iter()
                .any(|spec| spec.label == "model")
        );

        let usable = resolved(
            CapabilitySet::new()
                .with(caps::MODELS_LIST)
                .with(caps::MODELS_SWITCH),
        );
        assert!(action_available(&usable, &Action::OpenModel));
    }

    #[test]
    fn request_surfaces_follow_the_request_kind() {
        let capabilities = resolved(CapabilitySet::new().with(caps::INTERACTION_APPROVALS));
        assert!(request_surfaces_available(
            &capabilities,
            RequestKind::Approval
        ));
        assert!(!request_surfaces_available(
            &capabilities,
            RequestKind::Question
        ));
    }
}
