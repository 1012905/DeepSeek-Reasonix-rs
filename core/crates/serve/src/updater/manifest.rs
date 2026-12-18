//! The update catalog (`latest.json`) schema and its validation.
//!
//! The catalog is a document on this repository's Studio update branch, never
//! the upstream project: the address is fixed in `CATALOG_URL`. The wire shape
//! is frozen by the release pipeline, so a missing field or a missing platform
//! entry is a catalog failure the caller reports by code, not a default the
//! client invents.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

/// The only catalog this build reads: the `latest.json` the Studio line
/// republishes on its `studio-update` branch, served raw, so a prerelease stays
/// addressable where GitHub's release listing would hide it. Never substitute a
/// mirror; the embedded key signs only this repo.
pub const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/latest.json";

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

/// The platform key this machine can install. Unrecognized targets report
/// `unknown` and resolve to no package.
pub fn current_platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "windows-x86_64",
        ("linux", "x86_64") => "linux-x86_64",
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-x86_64",
        _ => "unknown",
    }
}

/// The renumbered releases: an install still reporting a retired `1.0.x` is
/// the same build as its `1.0.0-alpha.N` twin. Drop this table when a real
/// `1.0.0` stable ships, or that release would read as `1.0.0-alpha.1`.
const RETIRED_NUMBERS: [(&str, &str); 4] = [
    ("1.0.0", "1.0.0-alpha.1"),
    ("1.0.1", "1.0.0-alpha.2"),
    ("1.0.2", "1.0.0-alpha.3"),
    ("1.0.3", "1.0.0-alpha.4"),
];

/// Semver precedence, with a `v` prefix, build metadata and the retired
/// numbering normalized away. Prerelease identifiers compare numerically and
/// sort below alphanumeric ones; a shorter identifier list sorts below a longer.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let a = canonical(a);
    let b = canonical(b);
    let (a_core, a_pre) = split_prerelease(a);
    let (b_core, b_pre) = split_prerelease(b);
    let an: Vec<u64> = a_core.split('.').map(numeric_part).collect();
    let bn: Vec<u64> = b_core.split('.').map(numeric_part).collect();
    match an.cmp(&bn) {
        Ordering::Equal => match (a_pre, b_pre) {
            (None, None) => Ordering::Equal,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(x), Some(y)) => compare_prerelease(x, y),
        },
        other => other,
    }
}

fn canonical(version: &str) -> &str {
    let trimmed = version.strip_prefix('v').unwrap_or(version);
    RETIRED_NUMBERS
        .iter()
        .find(|(retired, _)| *retired == trimmed)
        .map_or(trimmed, |(_, alpha)| *alpha)
}

/// A release with the space and the leading `v` the tag and the manifest
/// disagree about removed. Not [`canonical`]: the retired numbering is a
/// comparison rule, and a held release is an identity.
pub(crate) fn release_name(version: &str) -> &str {
    let trimmed = version.trim();
    trimmed.strip_prefix('v').unwrap_or(trimmed)
}

/// Whether two strings name the same release.
pub(crate) fn same_version(a: &str, b: &str) -> bool {
    release_name(a).eq_ignore_ascii_case(release_name(b))
}

fn split_prerelease(version: &str) -> (&str, Option<&str>) {
    let without_build = version.split('+').next().unwrap_or(version);
    match without_build.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (without_build, None),
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

fn numeric_part(part: &str) -> u64 {
    part.parse().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::updater::transport::{host_allowed, validate_url};

    /// The channel address is a constant, so moving it onto the branch is a
    /// code change a build cannot override: not a release asset, not a mirror,
    /// and dialable by the transport this build ships with.
    #[test]
    fn the_catalog_is_the_branch_document_at_one_fixed_address() {
        assert_eq!(
            CATALOG_URL,
            "https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/latest.json"
        );
        assert!(
            !CATALOG_URL.contains("releases/download"),
            "the channel is no longer a release asset"
        );
        assert!(host_allowed("raw.githubusercontent.com"));
        validate_url(CATALOG_URL, false).expect("the shipped catalog URL is dialable");
    }

    #[test]
    fn newer_older_and_equal_compare() {
        assert_eq!(compare_versions("0.9.1", "0.9.0"), Ordering::Greater);
        assert_eq!(compare_versions("v0.9.0", "0.9.0"), Ordering::Equal);
        assert_eq!(compare_versions("0.9.0", "1.0.0"), Ordering::Less);
        assert_eq!(compare_versions("2.0.0", "2.0.0-rc1"), Ordering::Greater);
        assert_eq!(compare_versions("2.0.0-rc1", "2.0.0-rc2"), Ordering::Less);
    }

    #[test]
    fn the_same_release_tolerates_the_leading_v_and_surrounding_space() {
        assert!(same_version("v2.0.0", "2.0.0"));
        assert!(same_version(" 2.0.0", "2.0.0 "));
        assert!(same_version("2.0.0-RC1", "2.0.0-rc1"));
        assert!(
            !same_version("2.0", "2.0.0"),
            "an omitted segment is not a match"
        );
        // The retired numbering orders a renumbered install against its alpha
        // twin; it never makes them the same release.
        assert!(!same_version("1.0.1", "1.0.0-alpha.2"));
    }

    #[test]
    fn prerelease_identifiers_compare_by_semver_rules() {
        assert_eq!(
            compare_versions("1.0.0-alpha.10", "1.0.0-alpha.9"),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("1.0.0-alpha.4", "1.0.0-alpha.4.1"),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("1.0.0-alpha.1", "1.0.0-beta.1"),
            Ordering::Less
        );
        assert_eq!(compare_versions("2.0.0-alpha.4", "2.0.0"), Ordering::Less);
        assert_eq!(
            compare_versions("1.0.0-alpha.4+build.7", "1.0.0-alpha.4"),
            Ordering::Equal
        );
    }

    #[test]
    fn a_retired_number_reads_as_the_alpha_it_was_renumbered_to() {
        assert_eq!(compare_versions("1.0.3", "1.0.0-alpha.4"), Ordering::Equal);
        assert_eq!(compare_versions("1.0.3", "1.0.0-alpha.5"), Ordering::Less);
        assert_eq!(compare_versions("1.0.0", "1.0.0-alpha.2"), Ordering::Less);
        assert_eq!(compare_versions("v1.0.2", "1.0.0-alpha.3"), Ordering::Equal);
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
