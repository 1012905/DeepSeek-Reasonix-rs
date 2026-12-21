//! The `[progress_watch]` section: when a run reads as no longer moving
//! (progress_watch.go:12-19). User-global: a repository cannot pause the
//! user's runs or quiet the notice.

use serde::Deserialize;

/// Built-in idle-rounds limit when the setting is zero.
pub const DEFAULT_PROGRESS_WATCH_ROUNDS: i64 = 20;
/// Built-in input-backstop multiple in context windows when zero.
pub const DEFAULT_PROGRESS_WATCH_TOKEN_MULTIPLE: i64 = 8;

/// `[progress_watch]`: the stalled-run watch switches.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct ProgressWatchSection {
    /// End a stalled run resumably; off only says so.
    pub pause: bool,
    /// Idle tool rounds; zero selects the built-in default.
    pub rounds: i64,
    /// Input backstop in context windows; zero selects the built-in default.
    pub token_multiple: i64,
    /// Loop-guard budget: unset or 0 reports a detected loop, >0 also cuts and
    /// nudges, <0 disables the guard.
    pub perseveration_retries: Option<i64>,
}

impl ProgressWatchSection {
    /// The idle-rounds limit the loop honours; zero or less selects the
    /// built-in default (`progress_watch.go:32-37`).
    pub fn rounds(&self) -> i64 {
        if self.rounds <= 0 {
            DEFAULT_PROGRESS_WATCH_ROUNDS
        } else {
            self.rounds
        }
    }

    /// The input-backstop multiple the loop honours; zero or less selects the
    /// built-in default (`progress_watch.go:40-45`).
    pub fn token_multiple(&self) -> i64 {
        if self.token_multiple <= 0 {
            DEFAULT_PROGRESS_WATCH_TOKEN_MULTIPLE
        } else {
            self.token_multiple
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_PROGRESS_WATCH_ROUNDS, DEFAULT_PROGRESS_WATCH_TOKEN_MULTIPLE, ProgressWatchSection,
    };

    #[test]
    fn defaults_pause_off_and_zero_limits() {
        let watch = ProgressWatchSection::default();
        assert!(!watch.pause);
        assert_eq!(watch.rounds, 0);
        assert_eq!(watch.token_multiple, 0);
        assert!(watch.perseveration_retries.is_none());
        assert_eq!(DEFAULT_PROGRESS_WATCH_ROUNDS, 20);
        assert_eq!(DEFAULT_PROGRESS_WATCH_TOKEN_MULTIPLE, 8);
    }

    #[test]
    fn the_section_decodes_its_keys() {
        let watch: ProgressWatchSection = toml::from_str(
            r#"
pause = true
rounds = 30
token_multiple = 12
perseveration_retries = 2
"#,
        )
        .expect("progress_watch document decodes");
        assert!(watch.pause);
        assert_eq!(watch.rounds, 30);
        assert_eq!(watch.token_multiple, 12);
        assert_eq!(watch.perseveration_retries, Some(2));
    }
}
