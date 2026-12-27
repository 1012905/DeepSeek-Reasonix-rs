//! `/migrate` rescue argument parsing and result summary
//! (`internal/state/migration/migration.go`: `parseLegacyRescueArgs`,
//! `Result.Summary`).
//!
//! The slash command itself dispatches from the control kernel; this slice
//! owns the pure decision table behind it: the argument form, the two
//! refusal strings, and the four-branch user-visible summary. A refusal
//! refuses — it never falls through to a default rescue.

/// What the `/migrate` invocation asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RescueTarget {
    /// No arguments: run the default non-destructive rescue.
    Default,
    /// `--from <dir>`: import sessions from a user-selected legacy root.
    FromDir(String),
}

/// Why the `/migrate` arguments could not be accepted.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum RescueArgError {
    /// `--from` was given without a directory.
    #[error("--from requires a legacy directory path")]
    MissingSource,
    /// The first token is neither the default form nor `--from`.
    #[error("unknown /migrate option {0:?}; use /migrate --from <legacy-dir>")]
    UnknownOption(String),
}

/// Parses the `/migrate` argument string (`parseLegacyRescueArgs`).
///
/// ```ignore
/// ""              → Default
/// "--from D"      → FromDir("D")
/// "--from=D"      → FromDir("D")
/// "--from"        → MissingSource
/// "--from ''"     → MissingSource
/// "something"     → UnknownOption("something")
/// ```
pub fn parse_legacy_rescue_args(args: &str) -> Result<RescueTarget, RescueArgError> {
    let args = args.trim();
    if args.is_empty() {
        return Ok(RescueTarget::Default);
    }

    const FLAG: &str = "--from";
    let raw: &str = if args == FLAG {
        return Err(RescueArgError::MissingSource);
    } else if let Some(rest) = args.strip_prefix("--from=") {
        rest.trim()
    } else if let Some(rest) = args.strip_prefix(FLAG)
        && rest.chars().next().is_some_and(|c| c == ' ' || c == '\t')
    {
        rest[1..].trim()
    } else {
        let first = args.split([' ', '\t']).next().unwrap_or(args);
        return Err(RescueArgError::UnknownOption(first.to_owned()));
    };

    let source = trim_matching_quotes(raw);
    if source.is_empty() {
        return Err(RescueArgError::MissingSource);
    }
    Ok(RescueTarget::FromDir(source.to_owned()))
}

/// Strips a matching pair of surrounding quotes (`trimMatchingQuotes`).
fn trim_matching_quotes(s: &str) -> &str {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// Why a rescue read no legacy root at all, in the shape the summary renders
/// it (`RescueReport::declined`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RescueDecline {
    /// A pinned home: nothing real sits beside it to import.
    PinnedHome,
    /// A redirected state root: it did not ask for the production install.
    PinnedState,
}

impl RescueDecline {
    /// The variable the pin came from — production resolves every root from the
    /// process environment, so a decline always names one.
    fn pin_env(self) -> &'static str {
        match self {
            Self::PinnedHome => "REASONIX_RS_HOME",
            Self::PinnedState => "REASONIX_RS_STATE_HOME",
        }
    }
}

/// Counts behind the rescue summary (`Result.Summary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RescueSummary {
    /// A legacy config/credentials import ran.
    pub config_migrated: bool,
    /// Legacy memory files copied.
    pub memory_imported: usize,
    /// Past sessions imported.
    pub sessions_imported: usize,
    /// Configuration, memory, session and skip failures counted by the run.
    pub warnings: usize,
    /// The run declined to read any legacy root; `None` means it read them.
    pub declined: Option<RescueDecline>,
}

impl RescueSummary {
    /// The final user-visible status for a rescue run (`Result.Summary`).
    ///
    /// A decline names the pin that stopped the run before it says anything
    /// about data. Then warnings win over a clean run; otherwise any import
    /// lists what moved; with nothing imported the line says no legacy data
    /// needed migration.
    pub fn summary(&self) -> String {
        if let Some(cause) = self.declined {
            return format!(
                "migration rescue: {} is set; implicit legacy migration is skipped",
                cause.pin_env()
            );
        }
        if self.warnings > 0 {
            return format!(
                "migration rescue completed with {} warning(s): imported {} memory file(s) and {} past session(s)",
                self.warnings, self.memory_imported, self.sessions_imported
            );
        }
        if self.config_migrated || self.memory_imported > 0 || self.sessions_imported > 0 {
            let mut parts: Vec<String> = Vec::new();
            if self.config_migrated {
                parts.push("config/credentials".to_owned());
            }
            if self.memory_imported > 0 {
                parts.push(format!("{} memory file(s)", self.memory_imported));
            }
            if self.sessions_imported > 0 {
                parts.push(format!("{} past session(s)", self.sessions_imported));
            }
            return format!(
                "migration rescue complete: imported {}",
                parts.join(" and ")
            );
        }
        "migration rescue complete: no legacy data needed migration".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_args_run_the_default_rescue() {
        assert_eq!(parse_legacy_rescue_args(""), Ok(RescueTarget::Default));
        assert_eq!(parse_legacy_rescue_args("   "), Ok(RescueTarget::Default));
    }

    #[test]
    fn from_forms_import_the_named_directory() {
        assert_eq!(
            parse_legacy_rescue_args("--from D:\\OldReasonix"),
            Ok(RescueTarget::FromDir("D:\\OldReasonix".to_owned()))
        );
        assert_eq!(
            parse_legacy_rescue_args("--from=/home/u/legacy"),
            Ok(RescueTarget::FromDir("/home/u/legacy".to_owned()))
        );
        assert_eq!(
            parse_legacy_rescue_args("--from  /home/u/legacy  "),
            Ok(RescueTarget::FromDir("/home/u/legacy".to_owned()))
        );
    }

    #[test]
    fn matching_quotes_are_stripped() {
        assert_eq!(
            parse_legacy_rescue_args("--from 'D:\\Old Reasonix'"),
            Ok(RescueTarget::FromDir("D:\\Old Reasonix".to_owned()))
        );
        assert_eq!(
            parse_legacy_rescue_args("--from \"D:/Old Reasonix\""),
            Ok(RescueTarget::FromDir("D:/Old Reasonix".to_owned()))
        );
    }

    #[test]
    fn a_bare_from_refuses_without_a_directory() {
        assert_eq!(
            parse_legacy_rescue_args("--from"),
            Err(RescueArgError::MissingSource)
        );
        assert_eq!(
            parse_legacy_rescue_args("--from="),
            Err(RescueArgError::MissingSource)
        );
        assert_eq!(
            parse_legacy_rescue_args("--from ''"),
            Err(RescueArgError::MissingSource)
        );
    }

    #[test]
    fn an_unknown_option_refuses_with_the_first_token() {
        assert_eq!(
            parse_legacy_rescue_args("--reset all"),
            Err(RescueArgError::UnknownOption("--reset".to_owned()))
        );
        assert_eq!(
            parse_legacy_rescue_args("restore"),
            Err(RescueArgError::UnknownOption("restore".to_owned()))
        );
    }

    #[test]
    fn a_declined_rescue_names_the_pin_instead_of_the_absence_of_data() {
        for (cause, expected) in [
            (
                RescueDecline::PinnedHome,
                "migration rescue: REASONIX_RS_HOME is set; implicit legacy migration is skipped",
            ),
            (
                RescueDecline::PinnedState,
                "migration rescue: REASONIX_RS_STATE_HOME is set; implicit legacy migration is skipped",
            ),
        ] {
            let declined = RescueSummary {
                declined: Some(cause),
                ..Default::default()
            };
            assert_eq!(declined.summary(), expected);
            assert_ne!(
                declined.summary(),
                RescueSummary::default().summary(),
                "a rescue that never read a root cannot answer as one that found nothing"
            );
        }
    }

    #[test]
    fn summary_prioritizes_warnings_then_imports_then_nothing() {
        let warned = RescueSummary {
            config_migrated: true,
            memory_imported: 2,
            sessions_imported: 3,
            warnings: 1,
            declined: None,
        };
        assert_eq!(
            warned.summary(),
            "migration rescue completed with 1 warning(s): imported 2 memory file(s) and 3 past session(s)"
        );

        let imported = RescueSummary {
            config_migrated: true,
            memory_imported: 1,
            sessions_imported: 2,
            warnings: 0,
            declined: None,
        };
        assert_eq!(
            imported.summary(),
            "migration rescue complete: imported config/credentials and 1 memory file(s) and 2 past session(s)"
        );

        let bare = RescueSummary::default();
        assert_eq!(
            bare.summary(),
            "migration rescue complete: no legacy data needed migration"
        );
    }
}
