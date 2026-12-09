//! The `[observability]` section: what leaves the machine for the user's own
//! observability stack (observability_config.go:13-26). User file only.

use serde::Deserialize;

/// `[observability.otlp]`: the opt-in trace export. Nothing is sent unless
/// enabled and endpoint name a collector. The credential is never in the file:
/// `header_env` names the environment variable holding the header's value.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct OtlpSection {
    pub enabled: bool,
    pub endpoint: String,
    pub header_name: String,
    pub header_env: String,
    pub service_name: String,
}

/// `[observability]`: currently the OTLP trace export.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct ObservabilitySection {
    pub otlp: OtlpSection,
}

#[cfg(test)]
mod tests {
    use super::{ObservabilitySection, OtlpSection};

    #[test]
    fn defaults_send_nothing() {
        let observability = ObservabilitySection::default();
        let otlp = OtlpSection::default();
        assert!(!otlp.enabled);
        assert_eq!(otlp.endpoint, "");
        assert_eq!(otlp.header_env, "");
        assert_eq!(observability.otlp, otlp);
    }

    #[test]
    fn otlp_decodes_its_table_keys() {
        let observability: ObservabilitySection = toml::from_str(
            r#"
[otlp]
enabled = true
endpoint = "http://localhost:4318"
header_name = "Authorization"
header_env = "OTEL_EXPORTER_OTLP_HEADERS"
service_name = "reasonix"
"#,
        )
        .expect("observability document decodes");
        let otlp = &observability.otlp;
        assert!(otlp.enabled);
        assert_eq!(otlp.endpoint, "http://localhost:4318");
        assert_eq!(otlp.header_name, "Authorization");
        assert_eq!(otlp.header_env, "OTEL_EXPORTER_OTLP_HEADERS");
        assert_eq!(otlp.service_name, "reasonix");
    }
}
