//! [statusline]: a custom status line (config.go StatuslineConfig).
//!
//! User/global only: `./reasonix.toml` cannot set it (load_project.go:19,30,41);
//! the project layer applies no value from a workspace file.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct StatuslineSection {
    /// A command whose first stdout line replaces the built-in data row. It
    /// receives `{"model","contextUsed","contextWindow","cwd"}` as JSON on stdin.
    pub command: String,
}

#[cfg(test)]
mod tests {
    use super::StatuslineSection;

    #[test]
    fn built_in_default_is_empty_command() {
        assert_eq!(StatuslineSection::default().command, "");
    }

    #[test]
    fn the_section_decodes_command() {
        let section: StatuslineSection =
            toml::from_str("command = \"my-statusline.sh\"\n").expect("statusline decode");
        assert_eq!(section.command, "my-statusline.sh");
    }
}
