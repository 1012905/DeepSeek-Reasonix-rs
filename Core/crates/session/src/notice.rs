//! The management slash notices (Go `internal/session/control/slash.go`'s
//! `managementNotice`): a verb typed on the Submit path answers its own kernel
//! state as notice lines instead of starting a turn. Dispatch is by parsed verb
//! identity; a verb whose owner this crate cannot reach is absent here and the
//! caller answers its typed refusal.

use std::path::Path;

use reasonix_contract::agentpreset;
use reasonix_state::sessionstore::branch::rename_session;

use crate::controller::Controller;
use crate::management::{ManagementCommand, ManagementVerb};
use crate::turns::TurnController;

/// The lines one handled verb emits, in the order the reference emits them.
pub type Lines = Vec<String>;

/// Answers one parsed management verb from the state the controller owns.
/// `None` is not "unknown verb" — the caller parsed that — it is "this seam has
/// no owner for it", which the caller refuses rather than answering a notice.
pub fn notice(ctrl: &TurnController, command: &ManagementCommand) -> Option<Lines> {
    match command.verb {
        ManagementVerb::Preset => Some(preset_notice(ctrl, command)),
        ManagementVerb::Rename => Some(rename_notice(ctrl, command.args)),
        _ => None,
    }
}

/// Go `presetNotice` (slash_workmode.go:14): a bare verb reports the session
/// posture, one canonical name sets it, and an alias says it is an alias.
fn preset_notice(ctrl: &TurnController, command: &ManagementCommand) -> Lines {
    let mut lines = Vec::new();
    if command.name != "/preset" {
        lines.push(ALIAS_DEPRECATED.to_owned());
    }
    let mut args = command.args.split_whitespace();
    let Some(argument) = args.next() else {
        lines.push(format!(
            "preset: {} ({})",
            agentpreset::normalize(&ctrl.agent_preset()),
            WORK_MODE_USAGE
        ));
        return lines;
    };
    if args.next().is_some() || !agentpreset::is_valid(argument) {
        lines.push(WORK_MODE_USAGE.to_owned());
        return lines;
    }
    // The same write `POST /preset` makes, and the same ceiling: the posture
    // rides the next turn's tail, so nothing here rebuilds the request prefix.
    ctrl.set_agent_preset(&argument.to_lowercase());
    lines.push(format!(
        "preset: {} — in effect from your next message",
        agentpreset::normalize(argument)
    ));
    lines
}

/// Go `renameNotice` (slash_settings.go:76): the transcript this runtime saves
/// to is the one being renamed, so an unpinned session has nothing to rename.
fn rename_notice(ctrl: &TurnController, title: &str) -> Lines {
    if title.is_empty() {
        return vec![RENAME_USAGE.to_owned()];
    }
    let path = ctrl.session_path();
    if path.is_empty() {
        return vec![RENAME_NO_SESSION.to_owned()];
    }
    match rename_session(Path::new(&path), title) {
        Ok(()) => vec![format!("session renamed to {title:?}")],
        Err(err) => vec![format!("rename: {err}")],
    }
}

/// Go `i18n.M.WorkModeUsage` / `PresetSetFmt` / `WorkModeDeprecatedNotice`.
const WORK_MODE_USAGE: &str = "usage: /preset balanced|delivery";
const ALIAS_DEPRECATED: &str =
    "note: /work-mode and /profile are deprecated; use /preset balanced|delivery";
/// Go `i18n.M.RenameUsage` / `RenameNoSession`.
const RENAME_USAGE: &str = "usage: /rename <new title>  or  /rename <n> <new title>";
const RENAME_NO_SESSION: &str = "no active session to rename";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management::ManagementCommand;
    use crate::turns::TurnControllerParts;
    use reasonix_agent::config::AgentConfig;
    use reasonix_agent::sink::Sink;
    use reasonix_contract::eventwire::event::Event;
    use reasonix_contract::memory_recall::MemoryRecallAudit;
    use reasonix_provider::config::{ClientConfig, build_client};
    use reasonix_tools::Registry;
    use std::sync::Arc;

    struct BlackHole;

    impl Sink for BlackHole {
        fn emit(&self, _event: Event) {}
        fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
    }

    fn controller() -> TurnController {
        TurnController::new(TurnControllerParts {
            config: AgentConfig::default(),
            provider: Arc::new(
                build_client(&ClientConfig::new("t", "http://127.0.0.1:1", "m"))
                    .expect("client builds"),
            ),
            registry: Arc::new(Registry::new()),
            sink: Arc::new(BlackHole),
            workspace_root: ".".to_owned(),
            session_dir: String::new(),
            label: "t".to_owned(),
            approval: None,
            policy: reasonix_agent::approval::Policy::default(),
            memory: None,
        })
    }

    fn lines(ctrl: &TurnController, input: &str) -> Option<Lines> {
        notice(ctrl, &ManagementCommand::parse(input).expect("parsed verb"))
    }

    #[test]
    fn preset_reports_sets_and_names_the_alias() {
        let ctrl = controller();
        assert_eq!(
            lines(&ctrl, "/preset").unwrap(),
            vec![format!("preset: balanced ({WORK_MODE_USAGE})")]
        );
        assert_eq!(
            lines(&ctrl, "/preset delivery").unwrap(),
            vec!["preset: delivery — in effect from your next message"]
        );
        assert_eq!(ctrl.agent_preset(), "delivery");
        assert_eq!(
            lines(&ctrl, "/work-mode balanced").unwrap(),
            vec![
                ALIAS_DEPRECATED.to_owned(),
                "preset: balanced — in effect from your next message".to_owned()
            ]
        );
        assert_eq!(
            lines(&ctrl, "/profile nope").unwrap(),
            vec![ALIAS_DEPRECATED.to_owned(), WORK_MODE_USAGE.to_owned()]
        );
        assert_eq!(
            lines(&ctrl, "/preset balanced extra").unwrap(),
            vec![WORK_MODE_USAGE.to_owned()],
            "one argument only"
        );
        assert_eq!(ctrl.agent_preset(), "balanced");
    }

    #[test]
    fn rename_needs_a_title_and_a_pinned_transcript() {
        let ctrl = controller();
        assert_eq!(lines(&ctrl, "/rename").unwrap(), vec![RENAME_USAGE]);
        assert_eq!(lines(&ctrl, "/rename ").unwrap(), vec![RENAME_USAGE]);
        assert_eq!(lines(&ctrl, "/rename new title").unwrap(), vec![RENAME_NO_SESSION]);
    }

    #[test]
    fn a_verb_this_seam_does_not_own_stays_unbound() {
        let ctrl = controller();
        for input in ["/migrate", "/currency", "/skills", "/language"] {
            assert!(
                lines(&ctrl, input).is_none(),
                "{input} is not this seam's state"
            );
        }
    }
}
