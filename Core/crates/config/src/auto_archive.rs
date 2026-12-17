//! The `[auto_archive]` section: conversations nobody has touched for a while
//! (auto_archive.go:13-16). User-global and off by default: a repository
//! cannot hide the user's conversations.

use std::time::Duration;

use serde::Deserialize;

use crate::model::Config;
use crate::mutator::{MutatorError, bounds};

/// Built-in idle period in days when the setting is zero.
pub const DEFAULT_AUTO_ARCHIVE_DAYS: i64 = 30;

/// Seconds in a day, for the idle period the sweep compares mtimes against.
const SECONDS_PER_DAY: u64 = 86_400;

/// `[auto_archive]`: the idle-archive switch and period.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct AutoArchiveSection {
    pub enabled: bool,
    /// Idle days before archiving; zero selects the built-in default.
    pub days: i64,
}

impl Config {
    /// The effective idle period in days (`auto_archive.go:28-33`). A value at
    /// or below zero is the built-in default, and a hand-edited one past the
    /// limit is held there: `days * 24h` wraps a duration past it.
    pub fn auto_archive_days(&self) -> i64 {
        if self.auto_archive.days <= 0 {
            return DEFAULT_AUTO_ARCHIVE_DAYS;
        }
        self.auto_archive.days.min(bounds::AUTO_ARCHIVE_MAX_DAYS)
    }

    /// The idle period after which a conversation is archived, or zero while
    /// the setting is off (`auto_archive.go:37-42`). A caller treats zero as
    /// "archive nothing" rather than "archive at once".
    pub fn auto_archive_after(&self) -> Duration {
        if !self.auto_archive.enabled {
            return Duration::ZERO;
        }
        Duration::from_secs(self.auto_archive_days() as u64 * SECONDS_PER_DAY)
    }

    /// Validates and stores the section (`auto_archive.go:46-52`). Zero days
    /// keeps the default, so a blank field cannot archive everything.
    pub fn set_auto_archive(&mut self, enabled: bool, days: i64) -> Result<(), MutatorError> {
        crate::mutator::validate_auto_archive_days(days)?;
        self.auto_archive = AutoArchiveSection { enabled, days };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{AutoArchiveSection, DEFAULT_AUTO_ARCHIVE_DAYS};
    use crate::model::Config;
    use crate::mutator::{MutatorError, bounds};
    use std::time::Duration;

    const DAY: Duration = Duration::from_secs(86_400);

    fn holding(enabled: bool, days: i64) -> Config {
        let mut config = Config::builtin_defaults();
        config.auto_archive = AutoArchiveSection { enabled, days };
        config
    }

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

    /// Go `TestAutoArchiveDaysIsHeldAtTheLimit`: the resolved period and the
    /// derived duration, one row per posture the file can hold.
    #[test]
    fn the_resolved_period_holds_a_hand_edited_value_at_the_limit() {
        for (days, want) in [
            (i64::MIN, DEFAULT_AUTO_ARCHIVE_DAYS),
            (-1, DEFAULT_AUTO_ARCHIVE_DAYS),
            (0, DEFAULT_AUTO_ARCHIVE_DAYS),
            (1, 1),
            (bounds::AUTO_ARCHIVE_MAX_DAYS, bounds::AUTO_ARCHIVE_MAX_DAYS),
            (
                bounds::AUTO_ARCHIVE_MAX_DAYS + 1,
                bounds::AUTO_ARCHIVE_MAX_DAYS,
            ),
            (213_504, bounds::AUTO_ARCHIVE_MAX_DAYS),
            (i64::MAX, bounds::AUTO_ARCHIVE_MAX_DAYS),
        ] {
            let config = holding(true, days);
            assert_eq!(config.auto_archive_days(), want, "resolved days for {days}");
            assert_eq!(
                config.auto_archive_after(),
                Duration::from_secs(want as u64 * 86_400),
                "idle period for {days}"
            );
        }
    }

    #[test]
    fn a_disabled_section_has_no_idle_period() {
        let config = holding(false, 3);
        assert_eq!(config.auto_archive_after(), Duration::ZERO);
        assert_eq!(config.auto_archive_days(), 3);
    }

    #[test]
    fn the_setter_accepts_the_default_and_refuses_only_outside_the_range() {
        let mut config = Config::builtin_defaults();
        for bad in [-1, bounds::AUTO_ARCHIVE_MAX_DAYS + 1, i64::MAX] {
            let error = config
                .set_auto_archive(true, bad)
                .expect_err("{bad} must be refused");
            assert!(
                matches!(error, MutatorError::AutoArchiveOutOfRange { .. }),
                "{bad}: {error}"
            );
            assert_eq!(error.ident(), "ErrAutoArchiveOutOfRange");
        }
        for good in [0, 1, 3, bounds::AUTO_ARCHIVE_MAX_DAYS] {
            config
                .set_auto_archive(true, good)
                .expect("{good} is accepted");
            assert_eq!(config.auto_archive.days, good);
        }
        // Zero is the default, not "archive everything": a blank field must
        // never select a one-second window.
        config.set_auto_archive(true, 0).expect("zero accepted");
        assert_eq!(config.auto_archive_after(), DAY * 30);
    }

    #[test]
    fn the_setter_stores_the_switch_it_is_given() {
        let mut config = holding(true, 9);
        config.set_auto_archive(false, 9).expect("accepted");
        assert!(!config.auto_archive.enabled);
        assert_eq!(config.auto_archive_after(), Duration::ZERO);
    }
}
