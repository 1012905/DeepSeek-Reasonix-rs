//! The persisted probe snapshot: one file per fingerprint under the cache root
//! (paths.md §10.5, §10.6).
//!
//! Parity target: `internal/platform/environment/snapshot.go`.

use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset, SecondsFormat, Utc};
use reasonix_core::{fileencoding, fileutil};
use serde::de::{Deserialize, Deserializer, Error as _};
use serde::ser::Serializer;
use sha2::{Digest, Sha256};

use crate::probe::result::{ProbeResult, sort_results};
use crate::probe::{PROBE_SNAPSHOT_DIR, PROBE_SNAPSHOT_VERSION};

/// The on-disk shape, field-for-field as the reference writes it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Snapshot {
    #[serde(rename = "version", default)]
    pub version: i64,
    #[serde(rename = "fingerprint", default)]
    pub fingerprint: String,
    #[serde(rename = "stored_at", with = "rfc3339")]
    pub stored_at: DateTime<Utc>,
    #[serde(rename = "results", default)]
    pub results: Vec<ProbeResult>,
}

/// The timestamp spelling the reference writes.
mod rfc3339 {
    use super::*;

    pub fn serialize<S: Serializer>(at: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
        // The reference writes a UTC offset of `Z`, not `+00:00`.
        serializer.serialize_str(&at.to_rfc3339_opts(SecondsFormat::AutoSi, true))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<DateTime<Utc>, D::Error> {
        let text = String::deserialize(deserializer)?;
        let parsed: Result<DateTime<FixedOffset>, _> = DateTime::parse_from_rfc3339(&text);
        parsed
            .map(|at| at.with_timezone(&Utc))
            .map_err(D::Error::custom)
    }
}

/// `<dir>/environment/probes-<sha256(fingerprint)[:8]>.json` (Go
/// `probeSnapshotPath`).
pub(crate) fn snapshot_path(dir: &Path, fingerprint: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(fingerprint.as_bytes());
    let digest = hasher.finalize();
    let mut name = String::from("probes-");
    for byte in &digest[..8] {
        name.push_str(&format!("{byte:02x}"));
    }
    name.push_str(".json");
    dir.join(PROBE_SNAPSHOT_DIR).join(name)
}

/// The persisted snapshot for this fingerprint, however stale: callers decide
/// whether it is fresh enough to serve or only the flap-merge reference.
pub(crate) fn load(dir: Option<&Path>, fingerprint: &str) -> Option<Snapshot> {
    let path = snapshot_path(dir?, fingerprint);
    let bytes = fileencoding::read_file_utf8(&path).ok()?;
    let snapshot: Snapshot = serde_json::from_slice(&bytes).ok()?;
    (snapshot.version == PROBE_SNAPSHOT_VERSION && snapshot.fingerprint == fingerprint)
        .then_some(snapshot)
}

/// Publishes the snapshot atomically; a cache root that will not take it is not
/// a probe failure.
pub(crate) fn save(
    dir: Option<&Path>,
    fingerprint: &str,
    results: &[ProbeResult],
    now: DateTime<Utc>,
) {
    let Some(path) = dir.map(|dir| snapshot_path(dir, fingerprint)) else {
        return;
    };
    let Ok(body) = serde_json::to_vec(&Snapshot {
        version: PROBE_SNAPSHOT_VERSION,
        fingerprint: fingerprint.to_owned(),
        stored_at: now,
        results: results.to_vec(),
    }) else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if fileutil::mkdir_all_mode(parent, 0o755).is_err() {
        return;
    }
    let Ok((mut temp, temp_path)) = fileutil::create_temp_file(parent, ".probes.", ".tmp") else {
        return;
    };
    if std::io::Write::write_all(&mut temp, &body).is_err() {
        let _ = std::fs::remove_file(&temp_path);
        return;
    }
    drop(temp);
    if fileutil::replace_file(&temp_path, &path).is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
}

/// Overlays fresh results onto the previous snapshot: a transient failure keeps
/// the earlier successful observation for the same command, so a slow tool
/// cannot rewrite the prompt prefix. Definitive results always win.
pub(crate) fn merge(previous: &[ProbeResult], fresh: &[ProbeResult]) -> Vec<ProbeResult> {
    if previous.is_empty() {
        return fresh.to_vec();
    }
    let mut by_command: std::collections::BTreeMap<&str, ProbeResult> = Default::default();
    for result in previous.iter().filter(|r| r.found) {
        by_command.insert(&result.command, result.clone());
    }
    let mut merged = fresh.to_vec();
    for result in merged.iter_mut() {
        if !result.is_transient_failure() {
            continue;
        }
        if let Some(prev) = by_command.get(result.command.as_str()) {
            *result = prev.clone();
        }
    }
    sort_results(&mut merged);
    merged
}
