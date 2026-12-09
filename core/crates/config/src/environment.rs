//! The `[environment]` section: startup environment reporting and network
//! facts (environment_config.go:4-8).

use std::collections::BTreeMap;

use serde::Deserialize;

/// `[environment]`: whether startup reports the probed environment, the offline
/// switch, and the tool environment map.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct EnvironmentSection {
    /// Nil keeps the built-in default reporting behaviour.
    pub enabled: Option<bool>,
    /// True marks the session offline: no environment probe is offered.
    pub offline: bool,
    /// Extra tool environment variables keyed by tool name.
    pub tools: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::EnvironmentSection;

    #[test]
    fn defaults_are_unset_not_offline_with_no_tools() {
        let section = EnvironmentSection::default();
        assert!(section.enabled.is_none());
        assert!(!section.offline);
        assert!(section.tools.is_empty());
    }

    #[test]
    fn the_section_decodes_its_keys() {
        let section: EnvironmentSection = toml::from_str(
            r#"
enabled = false
offline = true
[tools]
bash = "PATH=/usr/bin"
"#,
        )
        .expect("environment document decodes");
        assert_eq!(section.enabled, Some(false));
        assert!(section.offline);
        assert_eq!(
            section.tools.get("bash").map(String::as_str),
            Some("PATH=/usr/bin")
        );
    }
}
