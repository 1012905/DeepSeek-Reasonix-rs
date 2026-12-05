//! Producer-side display/export projection of an MCP server spec (MCP-037,
//! contract §32).
//!
//! The structural rule lives in `reasonix-core::secrets`; this slice composes
//! those primitives for the ext `Spec`. Projection never mutates the
//! operational spec, and ext producers use no legacy transcript or extension
//! text scrubber: a key shape one side calls a credential and the other does
//! not is the drift that leaks.
//!
//! Boundary: host/session owns the sink-registry owner scan, the 512-seed
//! corpus, and the consumer display/export wiring. This slice owns only the
//! per-spec projected copy and the literal-secret detection.

use std::collections::BTreeMap;

use reasonix_core::secrets::{
    credential_key, credential_value, redact_args, redact_config_map, redact_config_value,
    redact_endpoint,
};

use super::lifecycle::Spec;

/// A projected copy of a server spec, safe to render or export. The fields
/// that carry no credential carrier (name, transport) round-trip unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectedSpec {
    pub name: String,
    pub url: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
}

/// Projects a spec for display/export. The operational spec is untouched; a
/// value that survives the whole projection unchanged round-trips byte-exactly.
pub fn project_spec(spec: &Spec) -> ProjectedSpec {
    ProjectedSpec {
        name: spec.name.clone(),
        url: redact_endpoint(&spec.url),
        command: redact_config_value("", &spec.command),
        args: redact_args(&spec.args),
        env: redact_config_map(Some(&spec.env)).unwrap_or_default(),
        headers: redact_config_map(Some(&spec.headers)).unwrap_or_default(),
    }
}

/// Which carrier a literal secret was found in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretField {
    Env,
    Headers,
}

/// A carrier entry whose secret is spelled out rather than referenced. The
/// risk prose and the suggested variable name stay with the host layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretRisk {
    pub field: SecretField,
    pub key: String,
}

/// Flags env/header entries that hold a literal credential. `${VAR}` and `$VAR`
/// references carry no literal and are never flagged (Go `literalSecret`,
/// `parse.go:123-129`).
pub fn literal_secret_risks(spec: &Spec) -> Vec<SecretRisk> {
    let mut out = Vec::new();
    collect(&mut out, SecretField::Env, &spec.env);
    collect(&mut out, SecretField::Headers, &spec.headers);
    out
}

fn collect(out: &mut Vec<SecretRisk>, field: SecretField, map: &BTreeMap<String, String>) {
    for (key, value) in map {
        let value = value.trim();
        if value.is_empty() || value.starts_with("${") || value.starts_with('$') {
            continue;
        }
        if credential_key(key) || credential_value(value) {
            out.push(SecretRisk {
                field,
                key: key.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> Spec {
        let mut env = BTreeMap::new();
        env.insert("PASSWORD".to_string(), "fixture-secret".to_string());
        env.insert("API_KEY".to_string(), "fixture-secret".to_string());
        env.insert(
            "REASONIX_RS_HOME".to_string(),
            "/home/user/project".to_string(),
        );
        env.insert("TOKEN_REF".to_string(), "${SECRET_REF}".to_string());
        env.insert("PLAIN_REF".to_string(), "$SECRET_PLAIN".to_string());
        let mut headers = BTreeMap::new();
        headers.insert(
            "Authorization".to_string(),
            "Bearer fixture-secret".to_string(),
        );
        headers.insert("X-Request-Id".to_string(), "req-123".to_string());
        Spec {
            name: "filesystem".to_string(),
            command: "node".to_string(),
            args: vec!["--password".to_string(), "fixture-secret".to_string()],
            env,
            url: "https://user:fixture-secret@host/mcp?author=neutral".to_string(),
            headers,
            ..Spec::default()
        }
    }

    #[test]
    fn projection_masks_every_carrier_but_keeps_neutral_values() {
        let spec = sample_spec();
        let projected = project_spec(&spec);

        assert!(!projected.url.contains("fixture-secret"), "{projected:?}");
        assert!(projected.url.contains("host/mcp"), "{projected:?}");
        assert!(!projected.args.join(" ").contains("fixture-secret"));
        assert!(
            !projected
                .env
                .get("PASSWORD")
                .unwrap()
                .contains("fixture-secret")
        );
        assert!(
            !projected
                .env
                .get("API_KEY")
                .unwrap()
                .contains("fixture-secret")
        );
        assert_eq!(
            projected.env.get("REASONIX_RS_HOME").map(String::as_str),
            Some("/home/user/project")
        );
        assert!(
            !projected
                .headers
                .get("Authorization")
                .unwrap()
                .contains("fixture-secret")
        );
        assert_eq!(
            projected.headers.get("X-Request-Id").map(String::as_str),
            Some("req-123")
        );
    }

    #[test]
    fn projection_leaves_the_operational_spec_intact() {
        let spec = sample_spec();
        let before = spec.clone();
        let _ = project_spec(&spec);
        assert_eq!(spec, before);
    }

    #[test]
    fn literal_secret_detects_spelled_out_credentials_but_not_references() {
        let risks = literal_secret_risks(&sample_spec());
        let env_keys: Vec<&str> = risks
            .iter()
            .filter(|r| r.field == SecretField::Env)
            .map(|r| r.key.as_str())
            .collect();
        let header_keys: Vec<&str> = risks
            .iter()
            .filter(|r| r.field == SecretField::Headers)
            .map(|r| r.key.as_str())
            .collect();

        assert!(env_keys.contains(&"PASSWORD"));
        assert!(env_keys.contains(&"API_KEY"));
        assert!(!env_keys.contains(&"REASONIX_RS_HOME"));
        assert!(!env_keys.contains(&"TOKEN_REF"));
        assert!(!env_keys.contains(&"PLAIN_REF"));
        assert_eq!(header_keys, vec!["Authorization"]);
    }

    #[test]
    fn a_value_that_carries_a_token_under_a_neutral_key_is_still_flagged() {
        let mut env = BTreeMap::new();
        env.insert(
            "author".to_string(),
            "Bearer ghp_abcdefghijklmnopqrstuvwxyz".to_string(),
        );
        let spec = Spec {
            env,
            ..Spec::default()
        };
        let risks = literal_secret_risks(&spec);
        assert_eq!(
            risks,
            vec![SecretRisk {
                field: SecretField::Env,
                key: "author".to_string()
            }]
        );
    }
}
