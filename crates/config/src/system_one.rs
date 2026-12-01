//! The `[tools.system_one]` section: the system_one tool's decision API
//! connection (systemone.go:6-19).

use serde::Deserialize;

/// The Laya subsystem connection under `system_one`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct LayaSection {
    pub local: bool,
    pub python: String,
    pub model: String,
    pub http_base_url: String,
    pub http_api_key_env: String,
}

/// `[tools.system_one]`: the TypeSafe AI decision API connection.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct SystemOneSection {
    pub base_url: String,
    pub model: String,
    /// Environment variable holding the API key; empty falls back to the
    /// built-in `TYPESAFE_API_KEY`.
    pub api_key_env: String,
    pub laya: LayaSection,
}

#[cfg(test)]
mod tests {
    use super::{LayaSection, SystemOneSection};

    #[test]
    fn defaults_are_empty_with_no_laya_connection() {
        let system_one = SystemOneSection::default();
        assert_eq!(system_one.base_url, "");
        assert_eq!(system_one.model, "");
        assert_eq!(system_one.api_key_env, "");
        let laya = LayaSection::default();
        assert!(!laya.local);
        assert_eq!(laya.python, "");
        assert_eq!(system_one.laya, laya);
    }

    #[test]
    fn the_section_decodes_its_table_keys() {
        let system_one: SystemOneSection = toml::from_str(
            r#"
base_url = "https://api.typesafe.example"
model = "decision-mini"
api_key_env = "TYPESAFE_API_KEY"
[laya]
local = true
python = "python3"
model = "laya-model"
http_base_url = "http://127.0.0.1:8000"
http_api_key_env = "LAYA_API_KEY"
"#,
        )
        .expect("system_one document decodes");
        assert_eq!(system_one.base_url, "https://api.typesafe.example");
        assert_eq!(system_one.model, "decision-mini");
        assert_eq!(system_one.api_key_env, "TYPESAFE_API_KEY");
        assert!(system_one.laya.local);
        assert_eq!(system_one.laya.python, "python3");
        assert_eq!(system_one.laya.http_base_url, "http://127.0.0.1:8000");
    }
}
