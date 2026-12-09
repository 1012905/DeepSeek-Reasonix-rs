//! The `[auto_archive]` section: conversations nobody has touched for a while
//! (auto_archive.go:13-16). User-global and off by default: a repository
//! cannot hide the user's conversations.

use serde::Deserialize;

/// Built-in idle period in days when the setting is zero.
pub const DEFAULT_AUTO_ARCHIVE_DAYS: i64 = 30;

/// `[auto_archive]`: the idle-archive switch and period.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct AutoArchiveSection {
    pub enabled: bool,
    /// Idle days before archiving; zero selects the built-in default.
    pub days: i64,
}

#[cfg(test)]
mod tests {
    use super::{AutoArchiveSection, DEFAULT_AUTO_ARCHIVE_DAYS};

    #[test]
    fn defaults_off_with_zero_days() {
        let archive = AutoArchiveSection::default();
        assert!(!archive.enabled);
        assert_eq!(archive.days, 0);
        assert_eq!(DEFAULT_AUTO_ARCHIVE_DAYS, 30);
    }

    #[test]
    fn the_section_decodes_its_keys() {
        let archive: AutoArchiveSection =
            toml::from_str("enabled = true\ndays = 14\n").expect("auto_archive document decodes");
        assert!(archive.enabled);
        assert_eq!(archive.days, 14);
    }
}
