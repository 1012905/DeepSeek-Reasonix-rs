//! [skills]: custom skill roots, hidden roots, and disabled skills
//! (config.go SkillsConfig). A project file may declare every key here; the
//! project-delta render tracks explicit keys per edit_skills_project.go.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct SkillsSection {
    /// Extra custom skill roots.
    pub paths: Vec<String>,
    /// Skill roots hidden from discovery.
    pub excluded_paths: Vec<String>,
    /// Hidden from the prompt, slash invocation, and skill tools.
    pub disabled_skills: Vec<String>,
    /// Keep `/skill` explicit; hide skill discovery and tools from the model.
    pub disable_implicit_invocation: bool,
    /// Quiet non-fatal skill loading warnings; doctor diagnostics remain.
    pub suppress_warnings: bool,
    /// Nested scan depth. Zero keeps the read-time default of 3; the resolver
    /// clamps to 1..=5 (config.go SkillMaxDepth). That clamp and the disabled
    /// identifier normalization live in the resolver/validation slice.
    pub max_depth: i64,
}

#[cfg(test)]
mod tests {
    use super::SkillsSection;

    #[test]
    fn built_in_defaults_are_zero_values() {
        let section = SkillsSection::default();
        assert!(section.paths.is_empty());
        assert!(section.excluded_paths.is_empty());
        assert!(section.disabled_skills.is_empty());
        assert!(!section.disable_implicit_invocation);
        assert!(!section.suppress_warnings);
        assert_eq!(section.max_depth, 0);
    }

    #[test]
    fn the_section_decodes_its_keys() {
        let raw = r#"
paths = ["~/my-skills"]
excluded_paths = ["~/.agents/skills"]
disabled_skills = ["review"]
disable_implicit_invocation = true
suppress_warnings = true
max_depth = 2
"#;
        let section: SkillsSection = toml::from_str(raw).expect("skills decode");
        assert_eq!(section.paths, vec!["~/my-skills".to_owned()]);
        assert_eq!(section.excluded_paths, vec!["~/.agents/skills".to_owned()]);
        assert_eq!(section.disabled_skills, vec!["review".to_owned()]);
        assert!(section.disable_implicit_invocation);
        assert!(section.suppress_warnings);
        assert_eq!(section.max_depth, 2);
    }
}
