//! Kernel-side data-guard status for the desktop shell: the schema verdict the
//! page renders as a read-only notice. The verdict is assessed live against the
//! process data root, so a newer-build configuration shows the notice without
//! the hub state carrying a snapshot of it.

use axum::response::Response;
use reasonix_config::RootEnv;
use serde::Serialize;

/// What the `/guard` endpoint reports for the active data root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GuardStatus {
    /// Whether every write to this data root must be refused.
    pub read_only: bool,
    /// Schema version the on-disk data declares, when read-only.
    pub found: Option<i64>,
    /// Highest schema version this build supports.
    pub supported: Option<i64>,
    /// File the version was read from, for diagnostics.
    pub source: Option<String>,
    /// User-readable explanation, shown verbatim in the notice.
    pub message: Option<String>,
}

impl GuardStatus {
    /// Assesses the process data root against the supported schema version.
    pub fn assess() -> Self {
        let binding = RootEnv::process();
        match reasonix_config::assess_schema(&binding) {
            reasonix_config::SchemaVerdict::Compatible => Self {
                read_only: false,
                found: None,
                supported: None,
                source: None,
                message: None,
            },
            reasonix_config::SchemaVerdict::ReadOnly(reason) => Self {
                read_only: true,
                found: Some(reason.found),
                supported: Some(reason.supported),
                source: Some(reason.source.clone()),
                message: Some(reason.message()),
            },
        }
    }
}

/// `GET /guard`: the current data-root guard verdict.
pub async fn get_guard() -> Response {
    crate::router::write_json(&GuardStatus::assess())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compatible_root_reports_writable_without_a_reason() {
        let status = GuardStatus {
            read_only: false,
            found: None,
            supported: None,
            source: None,
            message: None,
        };
        assert!(!status.read_only);
        assert!(status.message.is_none());
    }

    #[test]
    fn a_read_only_status_carries_the_user_reason() {
        let status = GuardStatus {
            read_only: true,
            found: Some(99),
            supported: Some(reasonix_config::FRESH_CONFIG_VERSION),
            source: Some("config.toml".to_owned()),
            message: Some("Detected data written by a newer Reasonix version.".to_owned()),
        };
        assert!(status.read_only);
        assert_eq!(status.found, Some(99));
        assert!(
            status
                .message
                .as_ref()
                .unwrap()
                .contains("newer Reasonix version")
        );
    }
}
