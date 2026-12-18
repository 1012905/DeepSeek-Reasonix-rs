//! The wire shapes the crash-report worker accepts on `/v1/ping` and
//! `/v1/metrics` (`workers/crash-report/src/index.ts`, the `Ping` and `Metrics`
//! Zod schemas). The worker is the only frozen description of this surface:
//! `docs/contracts/host.md` §6.3 names the consent rules, not the JSON.

use serde::{Deserialize, Serialize};

const SURFACE: &str = "desktop";

/// One anonymous launch ping. Field names are the worker's camelCase keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ping {
    pub install_id: String,
    pub version: String,
    pub os: String,
    pub arch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    pub surface: String,
}

impl Ping {
    pub fn now(install_id: &str, version: &str) -> Ping {
        Ping {
            install_id: install_id.to_owned(),
            version: version.to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            os_version: None,
            surface: SURFACE.to_owned(),
        }
    }
}

/// One aggregate metric batch. The install report rides this shape because the
/// worker already counts it as the `desktop_install` signal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub surface: String,
    pub counters: Vec<MetricCounter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricCounter {
    pub signal: String,
    pub bucket: String,
    pub count: u64,
}

pub const MARKET_INSTALL_SIGNAL: &str = "desktop_install";

impl Metrics {
    pub fn market_install(version: &str, kind: &str) -> Metrics {
        Metrics {
            version: version.to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            surface: SURFACE.to_owned(),
            counters: vec![MetricCounter {
                signal: MARKET_INSTALL_SIGNAL.to_owned(),
                bucket: bucket(kind),
                count: 1,
            }],
        }
    }
}

/// The worker accepts `[a-z0-9_]`, at most 96 characters. An install kind the
/// installer does not recognise becomes `unknown` rather than a rejected batch.
fn bucket(kind: &str) -> String {
    let mut out = String::with_capacity(kind.len());
    for c in kind.trim().chars() {
        let lower = c.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
        } else if !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= 96 {
            break;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "unknown".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// What the durable queue stores, and what the sink sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "event", rename_all = "snake_case")]
pub enum TelemetryEvent {
    Ping(Ping),
    Metrics(Metrics),
}

impl TelemetryEvent {
    /// The queue wraps the event in a tag; the worker receives the payload
    /// alone, exactly the `Ping`/`Metrics` shape its routes validate.
    pub fn wire_json(&self) -> Result<String, serde_json::Error> {
        match self {
            TelemetryEvent::Ping(ping) => serde_json::to_string(ping),
            TelemetryEvent::Metrics(metrics) => serde_json::to_string(metrics),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ping_carries_exactly_the_workers_fields() {
        let ping = Ping::now("0123456789abcdef0123456789abcdef", "1.4.0");
        let value = serde_json::to_value(&ping).unwrap();
        let object = value.as_object().unwrap();
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["arch", "installId", "os", "surface", "version"],
            "the worker's required fields, under its own spellings"
        );
        assert_eq!(value["surface"], "desktop");
        assert_eq!(value["installId"].as_str().unwrap().len(), 32);
        assert!(
            value["installId"]
                .as_str()
                .unwrap()
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
    }

    #[test]
    fn the_extra_platform_fields_are_omitted_when_unknown() {
        let value =
            serde_json::to_value(Ping::now("0123456789abcdef0123456789abcdef", "1.4.0")).unwrap();
        assert!(value.get("osVersion").is_none());
    }

    #[test]
    fn a_market_install_is_one_desktop_install_counter() {
        let metrics = Metrics::market_install("1.4.0", "plugin");
        let value = serde_json::to_value(&metrics).unwrap();
        assert_eq!(value["surface"], "desktop");
        assert_eq!(value["counters"][0]["signal"], MARKET_INSTALL_SIGNAL);
        assert_eq!(value["counters"][0]["bucket"], "plugin");
        assert_eq!(value["counters"][0]["count"], 1);
    }

    #[test]
    fn an_unrecognised_install_kind_becomes_a_bucket_the_worker_accepts() {
        for (kind, want) in [
            ("Plugin", "plugin"),
            ("mcp server", "mcp_server"),
            ("__", "unknown"),
            ("", "unknown"),
            ("a/b:c", "a_b_c"),
        ] {
            assert_eq!(bucket(kind), want, "{kind}");
        }
        let long = "x".repeat(200);
        let bucket = bucket(&long);
        assert_eq!(bucket.len(), 96);
        assert!(
            bucket
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        );
    }

    #[test]
    fn the_queue_tag_round_trips_each_event_kind() {
        let ping = TelemetryEvent::Ping(Ping::now("0123456789abcdef0123456789abcdef", "1.0.0"));
        let metrics = TelemetryEvent::Metrics(Metrics::market_install("1.0.0", "skill"));
        for event in [ping, metrics] {
            let json = serde_json::to_string(&event).unwrap();
            assert!(json.starts_with("{\"kind\":"));
            let back: TelemetryEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(back, event);
        }
    }

    #[test]
    fn the_wire_payload_is_the_worker_shape_without_the_queue_tag() {
        let event = TelemetryEvent::Ping(Ping::now("0123456789abcdef0123456789abcdef", "1.0.0"));
        let value: serde_json::Value = serde_json::from_str(&event.wire_json().unwrap()).unwrap();
        assert_eq!(value["surface"], "desktop");
        assert_eq!(value["installId"].as_str().unwrap().len(), 32);
        assert!(
            value.get("kind").is_none(),
            "the queue tag leaked onto the wire"
        );
        assert!(
            value.get("event").is_none(),
            "the queue envelope leaked onto the wire"
        );
    }
}
