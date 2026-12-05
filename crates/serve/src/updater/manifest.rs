//! The update catalog (`latest.json`) schema and its validation.
//!
//! The catalog is one asset on this repository's latest release, never the
//! upstream project: the address is fixed in `CATALOG_URL`. The wire shape is
//! frozen by the release pipeline, so a missing field or a missing platform
//! entry is a catalog failure the caller reports by code, not a default the
//! client invents.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

/// The only catalog this build reads. A mirror or upstream address must not be
/// substituted here: the updater trusts signatures against the embedded release
/// key, which only matches assets signed for this repository.
pub const CATALOG_URL: &str =
    "https://github.com/1012905/DeepSeek-Reasonix-rs/releases/latest/download/latest.json";

/// One platform's downloadable artifact plus the metadata the verifier needs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PlatformAsset {
    pub url: String,
    pub sha256: String,
    /// Detached minisign signature asset URL (the `<artifact>.minisig` beside
    /// the download).
    pub signature: String,
    pub size: u64,
}

/// The `latest.json` published alongside a desktop release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    pub version: String,
    /// Release notes asset URL; empty when the release carries none.
    pub notes: String,
    pub pub_date: String,
    pub platforms: BTreeMap<String, PlatformAsset>,
}

/// A catalog that cannot be trusted: a field is missing, wrong-typed, or the
/// platform entry omits a verification requirement.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("manifest: {0}")]
    Invalid(String),
}

/// Parses and validates the catalog body. Unknown fields are ignored; the
/// required ones are checked explicitly so the failure names the missing part.
pub fn parse(body: &[u8]) -> Result<Manifest, ManifestError> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|err| ManifestError::Invalid(format!("not JSON: {err}")))?;
    let obj = value
        .as_object()
        .ok_or_else(|| ManifestError::Invalid("top level must be an object".to_owned()))?;

    let version = required_str(obj, "version")?;
    let notes = obj
        .get("notes")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let pub_date = required_str(obj, "pub_date")?;

    let platforms = obj
        .get("platforms")
        .and_then(Value::as_object)
        .ok_or_else(|| ManifestError::Invalid("platforms: missing object".to_owned()))?;
    let mut assets = BTreeMap::new();
    for (platform, entry) in platforms {
        let e = entry.as_object().ok_or_else(|| {
            ManifestError::Invalid(format!("{platform}: entry must be an object"))
        })?;
        let asset = PlatformAsset {
            url: required_str(e, "url")?,
            sha256: required_str(e, "sha256")?,
            signature: required_str(e, "signature")?,
            size: required_u64(e, "size")?,
        };
        assets.insert(platform.clone(), asset);
    }
    Ok(Manifest {
        version,
        notes,
        pub_date,
        platforms: assets,
    })
}

fn required_str(
    obj: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<String, ManifestError> {
    obj.get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ManifestError::Invalid(format!("{field}: missing or not a string")))
}

fn required_u64(obj: &serde_json::Map<String, Value>, field: &str) -> Result<u64, ManifestError> {
    match obj.get(field) {
        Some(Value::Number(n)) => n
            .as_u64()
            .ok_or_else(|| ManifestError::Invalid(format!("{field}: not a non-negative integer"))),
        Some(other) => Err(ManifestError::Invalid(format!(
            "{field}: wrong type ({})",
            other
        ))),
        None => Err(ManifestError::Invalid(format!("{field}: missing"))),
    }
}

/// The platform key this machine can install. Only `windows-x86_64` is part of
/// the frozen schema; other targets report `unknown` and resolve to no package.
pub fn current_platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "windows-x86_64",
        ("linux", "x86_64") => "linux-x86_64",
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-x86_64",
        _ => "unknown",
    }
}

/// Semver-ish comparison: numeric major/minor/patch, then prerelease beats
/// none. A `v` prefix is tolerated on either side. Pre-releases sort below the
/// release they belong to; prerelease suffixes compare lexically.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (a_core, a_pre) = split_prerelease(a);
    let (b_core, b_pre) = split_prerelease(b);
    let an: Vec<u64> = a_core.split('.').map(numeric_part).collect();
    let bn: Vec<u64> = b_core.split('.').map(numeric_part).collect();
    match an.cmp(&bn) {
        Ordering::Equal => match (a_pre, b_pre) {
            (None, None) => Ordering::Equal,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(x), Some(y)) => x.cmp(y),
        },
        other => other,
    }
}

fn split_prerelease(version: &str) -> (&str, Option<&str>) {
    let trimmed = version.strip_prefix('v').unwrap_or(version);
    match trimmed.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (trimmed, None),
    }
}

fn numeric_part(part: &str) -> u64 {
    part.parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_older_and_equal_compare() {
        assert_eq!(compare_versions("0.9.1", "0.9.0"), Ordering::Greater);
        assert_eq!(compare_versions("v0.9.0", "0.9.0"), Ordering::Equal);
        assert_eq!(compare_versions("0.9.0", "1.0.0"), Ordering::Less);
        assert_eq!(compare_versions("1.0.0", "1.0.0-rc1"), Ordering::Greater);
        assert_eq!(compare_versions("1.0.0-rc1", "1.0.0-rc2"), Ordering::Less);
    }

    #[test]
    fn missing_platform_field_is_rejected() {
        let body = r#"{"version":"0.9.0","notes":"","pub_date":"2026-12-06T00:00:00Z","platforms":{"windows-x86_64":{"url":"https://github.com/x/y/releases/download/studio-v0.9.0/a.exe","sha256":"abc","size":1}}}"#;
        let err = parse(body.as_bytes()).unwrap_err();
        assert!(err.to_string().contains("signature"), "{err}");
    }

    #[test]
    fn a_valid_parsed_manifest_keeps_the_asset() {
        let body = r#"{"version":"0.9.0","notes":"https://github.com/x/y/releases/download/studio-v0.9.0/notes.md","pub_date":"2026-12-06T00:00:00Z","platforms":{"windows-x86_64":{"url":"https://github.com/x/y/a.exe","sha256":"abc","signature":"https://github.com/x/y/a.exe.minisig","size":12}}}"#;
        let m = parse(body.as_bytes()).expect("valid manifest");
        assert_eq!(m.version, "0.9.0");
        assert_eq!(m.platforms["windows-x86_64"].size, 12);
    }
}
