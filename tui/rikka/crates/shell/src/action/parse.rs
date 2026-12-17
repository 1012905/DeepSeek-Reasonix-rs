//! 配置动作名解析：带参数的动态动作不参与静态键位。

use tui_input::{EditCommand, KillTarget, Motion};

use super::Action;

/// 配置里的动作名；带参数的动态动作不参与静态键位
pub fn parse_action(name: &str) -> Option<Action> {
    Some(match name {
        "send_prompt" => Action::SendPrompt,
        "paste_image" => Action::PasteImage,
        "queue_follow_up" => Action::QueueFollowUp,
        "interrupt_and_send" => Action::InterruptAndSend,
        "escape" => Action::Escape,
        "new_session" => Action::NewSession,
        "open_model" => Action::OpenModel,
        "open_agents" => Action::OpenAgents,
        "open_permission" => Action::OpenPermission,
        "open_effort" => Action::OpenEffort,
        "cycle_agent" => Action::CycleAgent,
        "open_settings" => Action::OpenSettings,
        "quit" => Action::Quit,
        "scroll_up" => Action::ScrollUp,
        "scroll_down" => Action::ScrollDown,
        "page_up" => Action::PageUp,
        "page_down" => Action::PageDown,
        "scroll_top" => Action::ScrollTop,
        "scroll_bottom" => Action::ScrollBottom,
        "insert_newline" | "newline" => Action::Edit(EditCommand::Newline),
        "undo" => Action::Edit(EditCommand::Undo),
        "redo" => Action::Edit(EditCommand::Redo),
        "backspace" => Action::Edit(EditCommand::Backspace),
        "delete" => Action::Edit(EditCommand::Delete),
        "move_left" => Action::Edit(EditCommand::Move {
            motion: Motion::GraphemeBack,
            extend: false,
        }),
        "move_right" => Action::Edit(EditCommand::Move {
            motion: Motion::GraphemeForward,
            extend: false,
        }),
        "move_up" => Action::Edit(EditCommand::Move {
            motion: Motion::VisualUp,
            extend: false,
        }),
        "move_down" => Action::Edit(EditCommand::Move {
            motion: Motion::VisualDown,
            extend: false,
        }),
        "move_word_left" => Action::Edit(EditCommand::Move {
            motion: Motion::WordBack,
            extend: false,
        }),
        "move_word_right" => Action::Edit(EditCommand::Move {
            motion: Motion::WordForward,
            extend: false,
        }),
        "line_start" => Action::Edit(EditCommand::Move {
            motion: Motion::LineStart,
            extend: false,
        }),
        "line_end" => Action::Edit(EditCommand::Move {
            motion: Motion::LineEnd,
            extend: false,
        }),
        "select_left" => Action::Edit(EditCommand::Move {
            motion: Motion::GraphemeBack,
            extend: true,
        }),
        "select_right" => Action::Edit(EditCommand::Move {
            motion: Motion::GraphemeForward,
            extend: true,
        }),
        "select_up" => Action::Edit(EditCommand::Move {
            motion: Motion::VisualUp,
            extend: true,
        }),
        "select_down" => Action::Edit(EditCommand::Move {
            motion: Motion::VisualDown,
            extend: true,
        }),
        "select_word_left" => Action::Edit(EditCommand::Move {
            motion: Motion::WordBack,
            extend: true,
        }),
        "select_word_right" => Action::Edit(EditCommand::Move {
            motion: Motion::WordForward,
            extend: true,
        }),
        "select_line_start" => Action::Edit(EditCommand::Move {
            motion: Motion::LineStart,
            extend: true,
        }),
        "select_line_end" => Action::Edit(EditCommand::Move {
            motion: Motion::LineEnd,
            extend: true,
        }),
        "select_all" => Action::Edit(EditCommand::SelectAll),
        "clear_selection" => Action::Edit(EditCommand::ClearSelection),
        "kill_line_end" => Action::Edit(EditCommand::Kill(KillTarget::ToLineEnd)),
        "kill_line_start" => Action::Edit(EditCommand::Kill(KillTarget::ToLineStart)),
        "kill_word_back" => Action::Edit(EditCommand::Kill(KillTarget::WordBefore)),
        "kill_selection" => Action::Edit(EditCommand::Kill(KillTarget::Selection)),
        "yank" => Action::Edit(EditCommand::Yank),
        "toggle_replace" => Action::Edit(EditCommand::ToggleReplace),
        "toggle_vim" => Action::ToggleVim,
        "open_history" => Action::OpenHistory,
        "open_external_editor" => Action::OpenExternalEditor,
        "expand_draft" => Action::ExpandDraft,
        "toggle_transcript" => Action::ToggleTranscript,
        "open_trajectory" => Action::OpenTrajectory,
        "open_shortcuts" => Action::OpenShortcuts,
        "open_dashboard" => Action::OpenDashboard,
        "open_context_panel" => Action::OpenContextPanel,
        "toggle_side_panel" => Action::ToggleSidePanel,
        "files_refresh" => Action::FilesRefresh,
        "files_toggle_hidden" => Action::FilesToggleHidden,
        "files_toggle_changed" => Action::FilesToggleChanged,
        "files_open" => Action::FilesOpen,
        "files_reveal" => Action::FilesReveal,
        #[cfg(feature = "media")]
        "cycle_media_mode" => Action::CycleMediaMode,
        "confirm" => Action::Confirm,
        "dismiss" => Action::Dismiss,
        "focus_next" => Action::FocusNext,
        "focus_prev" => Action::FocusPrev,
        _ => return None,
    })
}
