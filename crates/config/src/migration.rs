//! The one-time legacy import (migrate.go, §10.27; paths.md §5).
//!
//! An install from the v0.x TypeScript line or the v1-era TOML line has to
//! arrive in the current user config without losing anything, and it arrives
//! once: the destination's existence is the trigger, so a migration never runs
//! twice and never overwrites what the user has since written.

use std::fmt::Write as _;

/// What a one-time import carried across, for the boot-time notice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationResult {
    /// The legacy file the values came from.
    pub from: String,
    /// The user config the values were written to.
    pub to: String,
    /// An API key moved out of the config file into the credentials store.
    pub key_to_env: bool,
    /// MCP servers carried into `[[plugins]]`.
    pub plugins: usize,
    /// Everything the import could not settle on its own.
    pub warnings: Vec<String>,
}

impl MigrationResult {
    /// The startup notice: what moved, where it went, and the standing fact
    /// that the legacy files are still there (`(*MigrationResult).Notice`).
    pub fn notice(&self) -> String {
        let mut out = format!(
            "migrated your previous configuration: {} → {}",
            self.from, self.to
        );
        if self.plugins > 0 {
            let _ = write!(out, " ({} MCP server(s))", self.plugins);
        }
        if self.key_to_env {
            out.push_str("; API key saved to reasonix's credentials store");
        }
        out.push_str(". The old files were left untouched.");
        for warning in &self.warnings {
            let _ = write!(out, "\n  note: {warning}");
        }
        out
    }
}

/// The v1.9.1 MCP backfill: servers lifted into the user-global config.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpGlobalMigrationResult {
    /// The user config they were appended to.
    pub to: String,
    /// Entries this run added.
    pub added: usize,
    /// Sources that held at least one entry.
    pub sources: usize,
}

#[cfg(test)]
mod tests {
    use super::MigrationResult;

    #[test]
    fn a_bare_result_says_only_that_the_files_are_still_there() {
        let got = MigrationResult {
            from: "/home/u/.reasonix/config.json".to_owned(),
            to: "/home/u/config.toml".to_owned(),
            ..Default::default()
        }
        .notice();
        assert_eq!(
            got,
            "migrated your previous configuration: \
             /home/u/.reasonix/config.json → /home/u/config.toml. \
             The old files were left untouched."
        );
    }

    #[test]
    fn zero_servers_add_no_count_at_all() {
        // The clause is conditional: "(0 MCP server(s))" would read as a
        // migration that found nothing yet announced a number.
        let with = MigrationResult {
            plugins: 0,
            ..Default::default()
        }
        .notice();
        assert!(!with.contains("MCP server"), "{with}");
    }

    #[test]
    fn a_server_count_and_a_moved_key_ride_the_first_line() {
        let got = MigrationResult {
            from: "a".to_owned(),
            to: "b".to_owned(),
            key_to_env: true,
            plugins: 3,
            warnings: Vec::new(),
        }
        .notice();
        assert_eq!(
            got,
            "migrated your previous configuration: a → b (3 MCP server(s)); \
             API key saved to reasonix's credentials store. \
             The old files were left untouched."
        );
    }

    #[test]
    fn one_server_keeps_the_plural_spelling_of_the_reference() {
        // Measured: Go writes "(1 MCP server(s))" — the form is not
        // pluralised, so a port that pluralises diverges on the common case.
        let got = MigrationResult {
            plugins: 1,
            ..Default::default()
        }
        .notice();
        assert!(got.contains(" (1 MCP server(s))."), "{got}");
    }

    #[test]
    fn one_key_still_says_it_even_with_no_servers() {
        let got = MigrationResult {
            from: "a".to_owned(),
            to: "b".to_owned(),
            key_to_env: true,
            ..Default::default()
        }
        .notice();
        assert!(
            got.starts_with("migrated your previous configuration: a → b; API key"),
            "{got}"
        );
    }

    #[test]
    fn every_warning_gets_its_own_indented_note_line() {
        let got = MigrationResult {
            from: "a".to_owned(),
            to: "b".to_owned(),
            warnings: vec!["first note".to_owned(), "second note".to_owned()],
            ..Default::default()
        }
        .notice();
        assert!(
            got.ends_with(
                ". The old files were left untouched.\n  note: first note\n  note: second note"
            ),
            "{got}"
        );
    }

    #[test]
    fn the_notice_ends_before_the_notes_and_never_at_a_newline() {
        let got = MigrationResult {
            warnings: vec!["x".to_owned()],
            ..Default::default()
        }
        .notice();
        assert!(!got.ends_with('\n'));
        assert_eq!(got.lines().count(), 2, "one sentence plus one note line");
    }
}
