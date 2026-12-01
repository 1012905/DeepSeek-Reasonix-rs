//! [notifications]: CLI and desktop event announcements, plus the enrolled-phone
//! channel (config.go NotificationsConfig, PhoneNotificationsConfig).
//!
//! A project file may set these: neither `heldScope` nor `userGlobals` restores
//! them (project_scope.go). The reference still omits the table from a project
//! render (render.go:78-89); that renderer choice belongs to the render slice.

use serde::Deserialize;

/// [notifications.phone]: enrolled phones receive a type and a count, never the
/// message text. All four toggles default off.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct PhoneNotificationsSection {
    pub enabled: bool,
    pub approval: bool,
    pub input: bool,
    pub error: bool,
}

/// The built-in defaults mirror config.go Default(): the channel is off, but
/// the turn/approval/ask/feedback/disk events are on; sound and phone are off.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct NotificationsSection {
    /// System notifications for CLI and desktop turns; default off.
    pub enabled: bool,
    /// Notify when a turn finishes.
    pub turn_done: bool,
    /// Notify when a tool approval is waiting.
    pub approval_request: bool,
    /// Notify when a question is waiting.
    pub ask_request: bool,
    /// Notify when a feedback report gets a reply.
    pub feedback_reply: bool,
    /// Notify when the workspace or state volume is nearly full.
    pub disk_low: bool,
    /// Play a short chime for the events above, with or without system
    /// notifications; default off.
    pub sound: bool,
    pub phone: PhoneNotificationsSection,
}

impl Default for NotificationsSection {
    fn default() -> Self {
        Self {
            enabled: false,
            turn_done: true,
            approval_request: true,
            ask_request: true,
            feedback_reply: true,
            disk_low: true,
            sound: false,
            phone: PhoneNotificationsSection::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::NotificationsSection;

    #[test]
    fn built_in_defaults_match_config_default() {
        let section = NotificationsSection::default();
        assert!(!section.enabled);
        assert!(section.turn_done);
        assert!(section.approval_request);
        assert!(section.ask_request);
        assert!(section.feedback_reply);
        assert!(section.disk_low);
        assert!(!section.sound);
        assert!(!section.phone.enabled);
        assert!(!section.phone.approval);
        assert!(!section.phone.input);
        assert!(!section.phone.error);
    }

    #[test]
    fn the_section_decodes_its_table_keys() {
        let raw = r#"
enabled = true
turn_done = false
approval_request = false
ask_request = false
feedback_reply = false
disk_low = false
sound = true

[phone]
enabled = true
approval = true
input = true
error = true
"#;
        let section: NotificationsSection = toml::from_str(raw).expect("notifications decode");
        assert!(section.enabled);
        assert!(!section.turn_done);
        assert!(!section.approval_request);
        assert!(!section.ask_request);
        assert!(!section.feedback_reply);
        assert!(!section.disk_low);
        assert!(section.sound);
        assert!(section.phone.enabled);
        assert!(section.phone.approval);
        assert!(section.phone.input);
        assert!(section.phone.error);
    }
}
