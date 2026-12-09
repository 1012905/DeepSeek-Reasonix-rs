//! The `[cli]` section: user-global native CLI behavior (cli.go:7-19).
//!
//! The whole table is user/global: a repository-local `reasonix.toml` cannot
//! run an external diff formatter or switch the diff renderer. The retired
//! `update_channel` key is decoded for pre-single-channel compatibility; the
//! canonical renderer intentionally drops it.

use serde::Deserialize;

/// `[cli]`: the CLI's own switches, separate from project runtime settings so
/// a repository cannot change the installed binary's update channel, run an
/// external diff formatter, or switch the diff renderer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct CliSection {
    /// Decoded for compatibility with pre-single-channel configurations; the
    /// runtime always resolves the official release channel.
    pub update_channel: String,
    /// Optional external command argv (no shell) that formats a fenced diff
    /// block, a writer diff card, and a whole-diff shell result; empty keeps
    /// the built-in renderer.
    pub diff_formatter: String,
    /// Renders a fenced diff/patch block through the colourised diff renderer
    /// instead of the plain code rail; default off.
    pub diff_fences: bool,
}

#[cfg(test)]
mod tests {
    use super::CliSection;

    #[test]
    fn built_in_defaults_are_zero_values() {
        // cli.go: Default() leaves CLI at its zero value; TestDiffFencesDefaultsOff
        // proves diff_fences is off by default.
        let cli = CliSection::default();
        assert_eq!(cli.update_channel, "");
        assert_eq!(cli.diff_formatter, "");
        assert!(!cli.diff_fences);
    }

    #[test]
    fn the_section_decodes_its_toml_keys() {
        let cli: CliSection = toml::from_str(
            r#"
update_channel = "preview"
diff_formatter = "delta --color-only"
diff_fences = true
"#,
        )
        .expect("cli document decodes");
        assert_eq!(cli.update_channel, "preview");
        assert_eq!(cli.diff_formatter, "delta --color-only");
        assert!(cli.diff_fences);
    }
}
