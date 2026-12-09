//! The `[tools.system_one]` section: the system_one tool's decision API
//! connection (systemone.go:6-19), plus the retirement migration that turns
//! its special hosted/gateway settings into ordinary provider sources
//! (systemone_migrate.go:15).

use serde::Deserialize;

use crate::model::Config;
use crate::provider::ProviderEntry;

/// Where the hosted decision backend answered when this migration was
/// written; a migration records that, not wherever it moves next
/// (systemone_migrate.go:8).
const SYSTEM_ONE_HOSTED_URL: &str = "https://api.typesafe.ai";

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

/// The first non-empty trimmed value among `values`
/// (`systemone_migrate.go` `firstSet`).
fn first_set(values: &[&str]) -> String {
    values
        .iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// `systemone_migrate.go:15` — turns the retired system_one decision settings
/// into what every other model already is: a source with an address and a
/// key, and a role naming one. The hosted endpoint and the self-hosted
/// gateway both become ordinary entries. It runs once: a second pass finds
/// the fields cleared and the sources already there. Returns whether
/// anything moved.
pub fn migrate_system_one_to_decision_role(cfg: &mut Config) -> bool {
    let one = &cfg.tools.system_one;
    let hosted = [
        one.base_url.as_str(),
        one.model.as_str(),
        one.api_key_env.as_str(),
    ]
    .iter()
    .any(|value| !value.trim().is_empty());
    let gateway = !one.laya.http_base_url.trim().is_empty();
    if !hosted && !gateway {
        return false;
    }

    let hosted_base_url = one.base_url.trim().to_owned();
    let hosted_model = one.model.trim().to_owned();
    let hosted_key_env = one.api_key_env.trim().to_owned();
    let gateway_base_url = one.laya.http_base_url.trim().to_owned();
    let gateway_key_env = one.laya.http_api_key_env.trim().to_owned();

    if hosted {
        adopt_decision_source(
            cfg,
            "typesafe",
            &hosted_base_url,
            SYSTEM_ONE_HOSTED_URL,
            &hosted_model,
            "system-one",
            &hosted_key_env,
            "TYPESAFE_API_KEY",
        );
    }
    if gateway {
        // The gateway never carried a model of its own: the old client sent
        // "auto" whatever the Laya section said, and that field belongs to
        // the local runtime, which is staying where it is.
        adopt_decision_source(
            cfg,
            "laya",
            &gateway_base_url,
            "",
            "",
            "auto",
            &gateway_key_env,
            "",
        );
    }

    cfg.tools.system_one.base_url.clear();
    cfg.tools.system_one.model.clear();
    cfg.tools.system_one.api_key_env.clear();
    cfg.tools.system_one.laya.http_base_url.clear();
    cfg.tools.system_one.laya.http_api_key_env.clear();
    true
}

/// `systemone_migrate.go:45` — adds one decision endpoint and points the
/// role at it when the role is still unset. A name already taken is left
/// alone: the person's own source outranks anything a migration would write
/// over it.
#[allow(clippy::too_many_arguments)]
fn adopt_decision_source(
    cfg: &mut Config,
    name: &str,
    base_url: &str,
    default_url: &str,
    model: &str,
    default_model: &str,
    key_env: &str,
    default_key_env: &str,
) {
    if cfg.providers.iter().any(|entry| entry.name == name) {
        return;
    }
    let base_url = first_set(&[base_url, default_url]);
    if base_url.is_empty() {
        return;
    }
    let model = first_set(&[model, default_model]);
    let key_env = first_set(&[key_env, default_key_env]);
    let entry = ProviderEntry {
        name: name.to_owned(),
        kind: "typesafe".to_owned(),
        base_url,
        models: vec![model.clone()],
        api_key_env: key_env,
        ..ProviderEntry::default()
    };
    cfg.providers.push(entry);
    if cfg.agent.decision_model.trim().is_empty() {
        cfg.agent.decision_model = format!("{name}/{model}");
    }
}

#[cfg(test)]
mod tests {
    use super::{LayaSection, SystemOneSection, migrate_system_one_to_decision_role};
    use crate::model::Config;
    use crate::provider::ProviderEntry;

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

    // TestSystemOneSettingsBecomeASourceAndARole
    #[test]
    fn the_hosted_decision_backend_becomes_a_source_and_a_role() {
        let mut cfg = Config::builtin_defaults();
        cfg.tools.system_one.base_url = "https://decide.example".to_owned();
        cfg.tools.system_one.model = "system-one".to_owned();
        cfg.tools.system_one.api_key_env = "MY_DECISION_KEY".to_owned();

        assert!(migrate_system_one_to_decision_role(&mut cfg));
        let entry = cfg
            .providers
            .iter()
            .find(|entry| entry.name == "typesafe")
            .expect("no source was written for the configured backend");
        assert_eq!(entry.kind, "typesafe");
        assert_eq!(entry.base_url, "https://decide.example");
        assert_eq!(entry.api_key_env, "MY_DECISION_KEY");
        assert_eq!(entry.models, vec!["system-one".to_owned()]);
        assert_eq!(cfg.agent.decision_model, "typesafe/system-one");
        assert!(cfg.tools.system_one.base_url.is_empty());
        assert!(cfg.tools.system_one.api_key_env.is_empty());
        // The migration runs once: a second pass finds the fields cleared.
        assert!(!migrate_system_one_to_decision_role(&mut cfg));
    }

    // TestASelfHostedGatewayBecomesAnOrdinarySource
    #[test]
    fn the_self_hosted_gateway_becomes_an_ordinary_source() {
        let mut cfg = Config::builtin_defaults();
        cfg.tools.system_one.laya.http_base_url = "http://127.0.0.1:8000".to_owned();
        cfg.tools.system_one.laya.http_api_key_env = "GATEWAY_KEY".to_owned();
        cfg.tools.system_one.laya.local = true;
        cfg.tools.system_one.laya.python = "python3".to_owned();

        assert!(migrate_system_one_to_decision_role(&mut cfg));
        let entry = cfg
            .providers
            .iter()
            .find(|entry| entry.name == "laya")
            .expect("gateway source");
        assert_eq!(entry.base_url, "http://127.0.0.1:8000");
        assert_eq!(entry.api_key_env, "GATEWAY_KEY");
        assert_eq!(entry.models, vec!["auto".to_owned()]);
        assert_eq!(cfg.agent.decision_model, "laya/auto");
        // The local runtime is not an endpoint, so it stays where it is.
        assert!(cfg.tools.system_one.laya.local);
        assert_eq!(cfg.tools.system_one.laya.python, "python3");
    }

    // TestMigrationLeavesANameThePersonAlreadyUsed
    #[test]
    fn the_migration_leaves_a_name_the_person_already_used() {
        let mut cfg = Config::builtin_defaults();
        cfg.providers.push(ProviderEntry {
            name: "typesafe".to_owned(),
            kind: "openai".to_owned(),
            base_url: "https://mine.example".to_owned(),
            ..ProviderEntry::default()
        });
        cfg.tools.system_one.base_url = "https://decide.example".to_owned();

        migrate_system_one_to_decision_role(&mut cfg);
        let entry = cfg
            .providers
            .iter()
            .find(|entry| entry.name == "typesafe")
            .expect("the person's own source survived");
        assert_eq!(entry.base_url, "https://mine.example");
        assert_eq!(entry.kind, "openai");
        assert!(cfg.agent.decision_model.is_empty());
    }

    // TestMigrationDoesNothingWithoutAConfiguredBackend
    #[test]
    fn an_unconfigured_install_grows_no_decision_source() {
        let mut cfg = Config::builtin_defaults();
        assert!(!migrate_system_one_to_decision_role(&mut cfg));
        assert!(cfg.providers.is_empty());
    }
}
