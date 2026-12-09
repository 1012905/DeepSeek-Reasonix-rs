//! Capability identity (contract §18.4): what a component provides, what it
//! requires, and the version rules that decide whether a requirement is met.
//!
//! Parity target: `internal/ext/extensioncontract`, the leaf package the
//! manifest parser and the kernel both read.

use serde::{Deserialize, Serialize};
use std::fmt;

/// A namespaced capability address: namespace/kind/id.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CapabilityKey {
    pub namespace: String,
    pub kind: String,
    pub id: String,
}

impl CapabilityKey {
    /// A key from its three parts.
    pub fn new(
        namespace: impl Into<String>,
        kind: impl Into<String>,
        id: impl Into<String>,
    ) -> Self {
        Self {
            namespace: namespace.into(),
            kind: kind.into(),
            id: id.into(),
        }
    }

    /// The canonical wire form.
    pub fn as_str(&self) -> String {
        format!("{}/{}/{}", self.namespace, self.kind, self.id)
    }

    /// Rejects empty or whitespace-bearing key parts.
    pub fn validate(&self) -> Result<(), CapabilityError> {
        if self.namespace.trim().is_empty() {
            return Err(CapabilityError::NamespaceRequired);
        }
        if self.kind.trim().is_empty() {
            return Err(CapabilityError::KindRequired);
        }
        if self.id.trim().is_empty() {
            return Err(CapabilityError::IdRequired);
        }
        if [
            self.namespace.as_str(),
            self.kind.as_str(),
            self.id.as_str(),
        ]
        .iter()
        .any(|part| part.chars().any(|c| matches!(c, ' ' | '\t' | '\n')))
        {
            return Err(CapabilityError::Whitespace);
        }
        Ok(())
    }
}

/// Why a capability or requirement is not usable as a dependency identity.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CapabilityError {
    #[error("capability namespace is required")]
    NamespaceRequired,
    #[error("capability kind is required")]
    KindRequired,
    #[error("capability id is required")]
    IdRequired,
    #[error("capability key parts must not contain whitespace")]
    Whitespace,
    #[error("capability {0}: invalid version {1:?}")]
    BadCapabilityVersion(String, String),
    #[error("capability {0}: schemaHash is required for kind {1:?}")]
    SchemaHashRequired(String, String),
    #[error("requirement {0}: invalid version {1:?}")]
    BadRequirementVersion(String, String),
    #[error("requirement {0}: empty version range clause")]
    EmptyRangeClause(String),
    #[error("requirement {0}: invalid version range clause {1:?}")]
    BadRangeClause(String, String),
}

/// One concrete provided capability.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capability {
    pub key: CapabilityKey,
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schema_hash: String,
}

impl Capability {
    /// A provided capability with its identity fields.
    pub fn new(key: CapabilityKey, version: impl Into<String>) -> Self {
        Self {
            key,
            version: version.into(),
            schema_hash: String::new(),
        }
    }

    /// Checks key shape and the version and schema rules for the kind.
    pub fn validate(&self) -> Result<(), CapabilityError> {
        self.key.validate()?;
        if !semver_valid(&normalize_version(&self.version)) {
            return Err(CapabilityError::BadCapabilityVersion(
                self.key.as_str(),
                self.version.clone(),
            ));
        }
        if kind_requires_schema_hash(&self.key.kind) && self.schema_hash.trim().is_empty() {
            return Err(CapabilityError::SchemaHashRequired(
                self.key.as_str(),
                self.key.kind.clone(),
            ));
        }
        Ok(())
    }

    /// The fingerprint epochs and snapshot cache metadata key on.
    pub fn canonical_hash(&self) -> String {
        #[derive(Serialize)]
        struct Wire {
            namespace: String,
            kind: String,
            id: String,
            version: String,
            #[serde(rename = "schemaHash")]
            schema_hash: String,
        }
        let doc = Wire {
            namespace: self.key.namespace.clone(),
            kind: self.key.kind.clone(),
            id: self.key.id.clone(),
            version: normalize_version(&self.version),
            schema_hash: self.schema_hash.trim().to_owned(),
        };
        let raw = serde_json::to_vec(&doc).unwrap_or_default();
        format!("sha256:{}", sha256_hex(&raw))
    }
}

/// A dependency on a capability, with an optional exact version or range.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Requirement {
    pub key: CapabilityKey,
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schema_hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version_range: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

impl Requirement {
    /// A requirement on one capability key.
    pub fn new(key: CapabilityKey) -> Self {
        Self {
            key,
            ..Default::default()
        }
    }

    /// Checks the requirement identity and, when set, the version range.
    pub fn validate(&self) -> Result<(), CapabilityError> {
        self.key.validate()?;
        if !self.version.trim().is_empty() && !semver_valid(&normalize_version(self.version.trim()))
        {
            return Err(CapabilityError::BadRequirementVersion(
                self.key.as_str(),
                self.version.clone(),
            ));
        }
        let range = self.version_range.trim();
        if !range.is_empty() {
            for part in range.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    return Err(CapabilityError::EmptyRangeClause(self.key.as_str()));
                }
                let (op, ver, ok) = split_range_clause(part);
                if !ok || op.is_empty() || !semver_valid(&normalize_version(ver)) {
                    return Err(CapabilityError::BadRangeClause(
                        self.key.as_str(),
                        part.into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Whether a provided capability meets the key, schema pin, and version rule.
    pub fn satisfied_by(&self, provided: &Capability) -> bool {
        if self.key != provided.key {
            return false;
        }
        let pin = self.schema_hash.trim();
        if !pin.is_empty() && pin != provided.schema_hash.trim() {
            return false;
        }
        let provided_version = normalize_version(&provided.version);
        if !semver_valid(&provided_version) {
            return false;
        }
        let exact = self.version.trim();
        if !exact.is_empty() {
            return semver_compare(&provided_version, &normalize_version(exact))
                == std::cmp::Ordering::Equal;
        }
        let range = self.version_range.trim();
        if range.is_empty() {
            return true;
        }
        match_version_range(range, &provided_version)
    }
}

/// Whether a kind's schema is provider-visible, so its hash is mandatory.
pub fn kind_requires_schema_hash(kind: &str) -> bool {
    matches!(
        kind.trim().to_lowercase().as_str(),
        "provider" | "tool" | "ui" | "uiaction"
    )
}

/// Ensures the leading `v` the version rules parse against.
pub fn normalize_version(version: &str) -> String {
    let trimmed = version.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let rest = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'));
    format!("v{}", rest.unwrap_or(trimmed))
}

/// Whether `v` is a supported `vMAJOR[.MINOR[.PATCH]][-pre][+build]` version.
pub fn semver_valid(v: &str) -> bool {
    let Some(rest) = v.strip_prefix('v') else {
        return false;
    };
    let (core, tail) = split_core_tail(rest);
    let mut pre = None;
    let mut build = None;
    if let Some(t) = tail {
        if let Some(t) = t.strip_prefix('-') {
            match t.find('+') {
                Some(at) => {
                    pre = Some(&t[..at]);
                    build = Some(&t[at + 1..]);
                }
                None => pre = Some(t),
            }
        } else if let Some(t) = t.strip_prefix('+') {
            build = Some(t);
        }
    }
    !core.is_empty()
        && numeric_parts_valid(core)
        && pre.map(|p| identifiers_valid(p, false)).unwrap_or(true)
        && build.map(|b| identifiers_valid(b, true)).unwrap_or(true)
}

fn numeric_parts_valid(core: &str) -> bool {
    let mut seen = 0;
    for part in core.split('.') {
        seen += 1;
        if seen > 3 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if part.len() > 1 && part.starts_with('0') {
            return false;
        }
    }
    true
}

fn identifiers_valid(list: &str, numeric_leading_zero_ok: bool) -> bool {
    if list.is_empty() {
        return false;
    }
    list.split('.').all(|id| {
        if id.is_empty() {
            return false;
        }
        if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return false;
        }
        if numeric_leading_zero_ok || !id.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
        id.len() == 1 || !id.starts_with('0')
    })
}

/// Compares two normalized versions the way Go's semver does: core numbers,
/// then prerelease ordering; build metadata is ignored.
pub fn semver_compare(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (a_core, a_pre) = split_core(a);
    let (b_core, b_pre) = split_core(b);
    for part in 0..3 {
        let an = core_number(a_core, part);
        let bn = core_number(b_core, part);
        if an != bn {
            return an.cmp(&bn);
        }
    }
    match (a_pre, b_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => compare_prerelease(a, b),
    }
}

fn split_core(v: &str) -> (&str, Option<&str>) {
    let rest = v.strip_prefix('v').unwrap_or(v);
    let (core, tail) = split_core_tail(rest);
    let pre = tail
        .and_then(|t| t.strip_prefix('-'))
        .map(|t| t.split_once('+').map_or(t, |(pre, _)| pre));
    (core, pre)
}

fn split_core_tail(v: &str) -> (&str, Option<&str>) {
    match v.find(['-', '+']) {
        Some(at) => (&v[..at], Some(&v[at..])),
        None => (v, None),
    }
}

fn core_number(core: &str, index: usize) -> u64 {
    core.split('.')
        .nth(index)
        .and_then(|p| p.parse::<u64>().ok())
        .unwrap_or(0)
}

fn compare_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    for (left, right) in a.split('.').zip(b.split('.')) {
        let l_num = left.bytes().all(|c| c.is_ascii_digit());
        let r_num = right.bytes().all(|c| c.is_ascii_digit());
        let ord = match (l_num, r_num) {
            (true, true) => left
                .parse::<u64>()
                .unwrap_or(0)
                .cmp(&right.parse::<u64>().unwrap_or(0)),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => left.cmp(right),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.split('.').count().cmp(&b.split('.').count())
}

/// Splits a range clause into its operator and version.
fn split_range_clause(part: &str) -> (&str, &str, bool) {
    for op in [">=", "<=", "==", ">", "<", "="] {
        if let Some(rest) = part.strip_prefix(op) {
            return (op, rest.trim(), true);
        }
    }
    if semver_valid(&normalize_version(part)) {
        return ("=", part, true);
    }
    ("", "", false)
}

fn match_version_range(expr: &str, version: &str) -> bool {
    use std::cmp::Ordering;
    for part in expr.split(',') {
        let (op, ver, ok) = split_range_clause(part.trim());
        if !ok {
            return false;
        }
        let cmp = semver_compare(version, &normalize_version(ver));
        let holds = match op {
            ">=" | "" => cmp != Ordering::Less,
            ">" => cmp == Ordering::Greater,
            "<=" => cmp != Ordering::Greater,
            "<" => cmp == Ordering::Less,
            "=" | "==" => cmp == Ordering::Equal,
            _ => false,
        };
        if !holds {
            return false;
        }
    }
    true
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let sum = Sha256::digest(bytes);
    let mut out = String::with_capacity(sum.len() * 2);
    for byte in sum {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Marks an identifier as owned by an extension package: `plugin/<name>` for a
/// component, `plugin/<name>/<model>` for a hosted provider ref.
pub const PLUGIN_REF_PREFIX: &str = "plugin/";

/// Splits the ordinary `<name>/<model>` provider ref; exactly one slash.
pub fn split_provider_ref(ref_: &str) -> Option<(String, String)> {
    let (name, model) = ref_.split_once('/')?;
    if name.is_empty() || model.is_empty() || model.contains('/') {
        return None;
    }
    Some((name.to_owned(), model.to_owned()))
}

impl fmt::Display for CapabilityKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_rejects_blank_and_spaced_parts() {
        assert!(CapabilityKey::new("a", "tool", "b").validate().is_ok());
        assert_eq!(
            CapabilityKey::new("", "tool", "b").validate().unwrap_err(),
            CapabilityError::NamespaceRequired
        );
        assert_eq!(
            CapabilityKey::new("a", " ", "b").validate().unwrap_err(),
            CapabilityError::KindRequired
        );
        assert_eq!(
            CapabilityKey::new("a", "tool", "").validate().unwrap_err(),
            CapabilityError::IdRequired
        );
        assert_eq!(
            CapabilityKey::new("a b", "tool", "c")
                .validate()
                .unwrap_err(),
            CapabilityError::Whitespace
        );
    }

    #[test]
    fn a_visible_kind_needs_its_schema_hash_and_a_version() {
        let provider = Capability::new(CapabilityKey::new("acme", "provider", "gpt"), "1.0.0");
        assert_eq!(
            provider.validate().unwrap_err(),
            CapabilityError::SchemaHashRequired("acme/provider/gpt".into(), "provider".into())
        );
        let with_hash = Capability {
            schema_hash: "sha256:1".into(),
            ..provider
        };
        assert!(with_hash.validate().is_ok());
        let bad = Capability::new(CapabilityKey::new("acme", "hook", "h"), "1.2.x");
        assert_eq!(
            bad.validate().unwrap_err(),
            CapabilityError::BadCapabilityVersion("acme/hook/h".into(), "1.2.x".into())
        );
        assert!(
            Capability::new(CapabilityKey::new("acme", "hook", "h"), "v1")
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn the_canonical_hash_follows_the_version_not_its_spelling() {
        let a = Capability::new(CapabilityKey::new("acme", "tool", "t"), "1.2.3");
        let b = Capability::new(CapabilityKey::new("acme", "tool", "t"), "v1.2.3");
        assert_eq!(a.canonical_hash(), b.canonical_hash());
        assert!(a.canonical_hash().starts_with("sha256:"));
        let renamed = Capability {
            key: CapabilityKey::new("acme", "tool", "u"),
            ..a.clone()
        };
        assert_ne!(renamed.canonical_hash(), a.canonical_hash());
    }

    #[test]
    fn a_requirement_pins_key_schema_and_version() {
        let key = CapabilityKey::new("acme", "tool", "t");
        let provided = Capability {
            key: key.clone(),
            version: "1.4.0".into(),
            schema_hash: "sha256:abc".into(),
        };
        assert!(Requirement::new(key.clone()).satisfied_by(&provided));
        let mut exact = Requirement::new(key.clone());
        exact.version = "1.4.0".into();
        assert!(exact.satisfied_by(&provided));
        exact.version = "1.4.1".into();
        assert!(!exact.satisfied_by(&provided));
        let mut pinned = Requirement::new(key.clone());
        pinned.schema_hash = "sha256:other".into();
        assert!(!pinned.satisfied_by(&provided));
        let mut ranged = Requirement::new(key.clone());
        ranged.version_range = ">=1.0.0,<2.0.0".into();
        assert!(ranged.satisfied_by(&provided));
        ranged.version_range = ">=2.0.0".into();
        assert!(!ranged.satisfied_by(&provided));
        assert!(!Requirement::new(CapabilityKey::new("acme", "tool", "u")).satisfied_by(&provided));
    }

    #[test]
    fn a_broken_range_clause_is_refused_by_name() {
        let key = CapabilityKey::new("acme", "tool", "t");
        let mut bad = Requirement::new(key.clone());
        bad.version_range = ">=1.0.0,,".into();
        assert_eq!(
            bad.validate().unwrap_err(),
            CapabilityError::EmptyRangeClause("acme/tool/t".into())
        );
        bad.version_range = "~1.0.0".into();
        assert_eq!(
            bad.validate().unwrap_err(),
            CapabilityError::BadRangeClause("acme/tool/t".into(), "~1.0.0".into())
        );
        bad.version_range = "".into();
        bad.version = "nope".into();
        assert_eq!(
            bad.validate().unwrap_err(),
            CapabilityError::BadRequirementVersion("acme/tool/t".into(), "nope".into())
        );
    }

    #[test]
    fn version_rules_reject_malformed_and_accept_truncated_forms() {
        for good in ["1.0.0", "v1", "1.2", "1.0.0-alpha.1", "1.0.0+build.7"] {
            assert!(semver_valid(&normalize_version(good)), "{good}");
        }
        for bad in ["", "1.0.0.4", "01.0.0", "v1.0.0-", "x1.0.0", "1.0.alpha"] {
            assert!(!semver_valid(&normalize_version(bad)), "{bad}");
        }
        use std::cmp::Ordering;
        assert_eq!(semver_compare("v1.2.3", "v1.2.3"), Ordering::Equal);
        assert_eq!(
            semver_compare("v1.2", "v1.2.0"),
            Ordering::Equal,
            "an omitted patch is zero, not unknown"
        );
        assert_eq!(semver_compare("v1.0.0", "v1.0.1"), Ordering::Less);
        assert_eq!(semver_compare("v1.0.0-alpha", "v1.0.0"), Ordering::Less);
        assert_eq!(
            semver_compare("v1.0.0+build", "v1.0.0+other"),
            Ordering::Equal
        );
    }

    #[test]
    fn a_provider_ref_needs_exactly_one_slash() {
        assert_eq!(
            split_provider_ref("deepseek/deepseek-chat"),
            Some(("deepseek".into(), "deepseek-chat".into()))
        );
        assert_eq!(split_provider_ref("deepseek"), None);
        assert_eq!(split_provider_ref("/chat"), None);
        assert_eq!(split_provider_ref("deepseek/chat/extra"), None);
        assert!(PLUGIN_REF_PREFIX.starts_with("plugin/"));
    }
}
