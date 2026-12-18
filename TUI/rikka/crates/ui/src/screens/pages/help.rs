//! 帮助页：分组键位表

use tui_input::EditCommand;
use tui_input::Keymap;
use tui_model::caps;
use tui_shell::Action;
use tui_shell::{AppState, SessionEntry, action_available};

use super::LineKind;
use crate::i18n::t;

pub(super) fn help_lines(
    app: &AppState,
    keymap: &Keymap<Action>,
    session: Option<&SessionEntry>,
    kernels: &[crate::KernelEntry],
) -> Vec<(String, LineKind)> {
    let mut lines = vec![
        (t("help.navigation").to_owned(), LineKind::Section),
        (indented(t("help.key_nav")), LineKind::Body),
        (indented(t("help.key_columns")), LineKind::Body),
        (indented(t("help.key_back")), LineKind::Body),
        (indented(t("help.key_close")), LineKind::Body),
        (String::new(), LineKind::Dim),
        (t("help.editing").to_owned(), LineKind::Section),
    ];
    push_keymap_line(
        &mut lines,
        app,
        keymap,
        &[
            (Action::SendPrompt, "action.send_prompt"),
            (Action::QueueFollowUp, "action.queue_follow_up"),
            (Action::InterruptAndSend, "action.interrupt_and_send"),
        ],
    );
    push_keymap_line(
        &mut lines,
        app,
        keymap,
        &[(Action::Edit(EditCommand::Newline), "edit.newline")],
    );
    push_keymap_line(
        &mut lines,
        app,
        keymap,
        &[
            (Action::Edit(EditCommand::Undo), "edit.undo"),
            (Action::Edit(EditCommand::Redo), "edit.redo"),
        ],
    );
    push_keymap_line(
        &mut lines,
        app,
        keymap,
        &[(Action::Edit(EditCommand::SelectAll), "edit.select_all")],
    );
    push_keymap_line(
        &mut lines,
        app,
        keymap,
        &[
            (Action::OpenExternalEditor, "action.open_external_editor"),
            (Action::OpenHistory, "action.open_history"),
        ],
    );
    push_keymap_line(
        &mut lines,
        app,
        keymap,
        &[
            (Action::ExpandDraft, "action.expand_draft"),
            (Action::ToggleTranscript, "action.toggle_transcript"),
        ],
    );
    push_keymap_line(
        &mut lines,
        app,
        keymap,
        &[
            (Action::OpenTrajectory, "action.open_trajectory"),
            (Action::OpenShortcuts, "action.open_shortcuts"),
        ],
    );
    push_keymap_line(
        &mut lines,
        app,
        keymap,
        &[
            (Action::OpenModel, "action.open_model"),
            (Action::OpenAgents, "action.open_agents"),
            (Action::OpenPermission, "action.open_permission"),
            (Action::CycleAgent, "action.cycle_agent"),
        ],
    );
    lines.push((indented(t("help.key_complete")), LineKind::Body));
    #[cfg(feature = "media")]
    lines.extend([
        (String::new(), LineKind::Dim),
        (t("help.media").to_owned(), LineKind::Section),
        (indented(t("help.key_media_click")), LineKind::Body),
    ]);
    lines.push((String::new(), LineKind::Dim));
    lines.extend([
        (t("help.mouse").to_owned(), LineKind::Section),
        (indented(t("help.key_mouse")), LineKind::Body),
        (indented(t("help.key_select")), LineKind::Body),
        (String::new(), LineKind::Dim),
        (t("help.commands").to_owned(), LineKind::Section),
        (indented(t("help.commands_line")), LineKind::Body),
    ]);
    if app.has(caps::MODELS_LIST) {
        lines.push((indented(t("help.model")), LineKind::Body));
    }
    if app.has(caps::AGENTS_LIST) {
        lines.push((indented(t("help.agents")), LineKind::Body));
    }
    if app.has(caps::INTERACTION_PERMISSION) {
        lines.push((indented(t("help.permission")), LineKind::Body));
    }
    if app.has(caps::MODELS_EFFORT) {
        lines.push((indented(t("help.effort")), LineKind::Body));
    }
    if app.has(caps::SESSIONS_COMPACT) {
        lines.push((indented(t("help.compact")), LineKind::Body));
    }
    if app.has(caps::SESSIONS_REWIND) {
        lines.push((indented(t("help.rewind")), LineKind::Body));
    }
    if app.has(caps::GOAL_STATE) {
        lines.push((indented(t("help.goal")), LineKind::Body));
    }
    if !kernels.is_empty() {
        lines.push((indented(t("help.kernel")), LineKind::Body));
    }
    // 注入走提示词通道：发得出提示词，这条命令才存在
    if action_available(&app.resolved, &Action::SendPrompt) {
        lines.push((indented(t("help.rikkatui")), LineKind::Body));
    }
    if let Some(entry) = session
        && !entry.commands.is_empty()
    {
        lines.push((String::new(), LineKind::Dim));
        lines.push((t("help.adapter_commands").to_owned(), LineKind::Section));
        for command in &entry.commands {
            lines.push((
                format!("  /{}  {}", command.name, command.description),
                LineKind::Body,
            ));
        }
    }
    lines
}

fn push_keymap_line(
    lines: &mut Vec<(String, LineKind)>,
    app: &AppState,
    keymap: &Keymap<Action>,
    actions: &[(Action, &'static str)],
) {
    let mut parts = Vec::new();
    for (action, label) in actions {
        if !action_available(&app.resolved, action) {
            continue;
        }
        let mut keys = Vec::new();
        for chord in keymap.chords_for(action) {
            let key = chord.to_string();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        if keys.is_empty() {
            continue;
        }
        parts.push(format!("{}  {}", keys.join(" / "), t(label)));
    }
    if !parts.is_empty() {
        lines.push((format!("  {}", parts.join(" · ")), LineKind::Body));
    }
}

/// 正文行统一缩进两列；缩进属于版面，不属于文案
fn indented(text: &str) -> String {
    format!("  {text}")
}
