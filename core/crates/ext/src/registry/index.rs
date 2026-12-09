//! Signed catalogue parsing and entry filtering (parity target:
//! `internal/ext/registry` index grammar, semver compare, and platform
//! filter). Parsing rejects anything that does not match the frozen wire
//! shape before the bytes are trusted.

use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::OnceLock;

use crate::registry::RegistryError;

/// One content file covered by a signed entry (Go `registry.File`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct File {
    pub path: String,
    pub sha256: String,
    pub size: i64,
}

/// The platforms and frontends an entry supports (Go `registry.Compat`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Compat {
    pub platforms: Vec<String>,
    pub frontends: Vec<String>,
}

/// One signed catalogue row. Fields are claims verified before use (Go
/// `registry.Entry`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Entry {
    pub id: String,
    pub kind: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub files: Vec<File>,
    #[serde(rename = "minVersion")]
    pub min_version: String,
    pub compat: Compat,
    pub license: String,
    pub revoked: bool,
}

struct Patterns {
    id: Regex,
    version: Regex,
    url: Regex,
    sha: Regex,
    file: Regex,
    license: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        id: Regex::new(r"^[a-z0-9][a-z0-9._-]{1,63}$").expect("id pattern"),
        version: Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$")
            .expect("version pattern"),
        url: Regex::new(r"^(mcp/[a-z0-9._-]+\.json|(skills|themes|plugins)/[a-z0-9._-]+/)$")
            .expect("url pattern"),
        sha: Regex::new(r"^[a-f0-9]{64}$").expect("sha pattern"),
        file: Regex::new(r"^(mcp/[a-z0-9._-]+\.json|(skills|themes|plugins)/[a-z0-9._-]+/.+)$")
            .expect("file pattern"),
        license: Regex::new(r"^[A-Za-z0-9.+-]{2,64}$").expect("license pattern"),
    })
}

/// Parses the verified index bytes into entries. A malformed document is a
/// [`RegistryError::BadResponse`], never a partial list.
pub fn parse_index(data: &[u8]) -> Result<Vec<Entry>, RegistryError> {
    let top: Map<String, Value> = serde_json::from_slice(data)
        .map_err(|e| RegistryError::BadResponse(format!("index is not an object: {e}")))?;
    exact_keys(&top, &["schemaVersion", "entries"])?;

    let schema = match top.get("schemaVersion") {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(-1),
        _ => -1,
    };
    if schema != 1 {
        return Err(RegistryError::BadResponse(
            "unsupported schemaVersion".into(),
        ));
    }

    let rows = match top.get("entries") {
        Some(Value::Array(rows)) => rows,
        _ => return Err(RegistryError::BadResponse("entries is not an array".into())),
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(parse_entry(row)?);
    }
    Ok(out)
}

fn parse_entry(row: &Value) -> Result<Entry, RegistryError> {
    let m = match row.as_object() {
        Some(m) => m,
        None => return Err(RegistryError::BadResponse("entry is not an object".into())),
    };
    exact_keys(
        m,
        &[
            "id",
            "kind",
            "version",
            "url",
            "sha256",
            "files",
            "minVersion",
            "compat",
            "license",
            "revoked",
        ],
    )?;

    let p = patterns();
    let id = text(m, "id")?;
    if !p.id.is_match(&id) {
        return Err(RegistryError::BadResponse("invalid entry id".into()));
    }
    let kind = text(m, "kind")?;
    if !kind_allowed(&kind) {
        return Err(RegistryError::BadResponse(format!("invalid kind for {id}")));
    }
    let version = text(m, "version")?;
    if !p.version.is_match(&version) {
        return Err(RegistryError::BadResponse(format!(
            "invalid version for {id}"
        )));
    }
    let url = text(m, "url")?;
    if !p.url.is_match(&url) {
        return Err(RegistryError::BadResponse(format!("invalid url for {id}")));
    }
    let sha256 = text(m, "sha256")?;
    if !p.sha.is_match(&sha256) {
        return Err(RegistryError::BadResponse(format!(
            "invalid sha256 for {id}"
        )));
    }
    let min_version = text(m, "minVersion")?;
    if !p.version.is_match(&min_version) {
        return Err(RegistryError::BadResponse(format!(
            "invalid minVersion for {id}"
        )));
    }
    let license = text(m, "license")?;
    if !p.license.is_match(&license) {
        return Err(RegistryError::BadResponse(format!(
            "invalid license for {id}"
        )));
    }
    let revoked = boolean(m, "revoked")?;
    let files = parse_files(m.get("files"), &id)?;

    let compat = match m.get("compat").and_then(Value::as_object) {
        Some(compat) => compat,
        None => {
            return Err(RegistryError::BadResponse(format!(
                "invalid compat for {id}"
            )));
        }
    };
    exact_keys(compat, &["platforms", "frontends"])?;
    let platforms = choices(
        compat.get("platforms"),
        "platforms",
        &["windows", "macos", "linux", "any"],
    )?;
    let frontends = choices(compat.get("frontends"), "frontends", &["studio", "cli"])?;

    Ok(Entry {
        id,
        kind,
        version,
        url,
        sha256,
        files,
        min_version,
        compat: Compat {
            platforms,
            frontends,
        },
        license,
        revoked,
    })
}

fn parse_files(raw: Option<&Value>, id: &str) -> Result<Vec<File>, RegistryError> {
    let rows = match raw.and_then(Value::as_array) {
        Some(rows) => rows,
        None => {
            return Err(RegistryError::BadResponse(format!(
                "invalid files for {id}"
            )));
        }
    };
    if rows.is_empty() || rows.len() > super::MAX_FILES {
        return Err(RegistryError::BadResponse(format!(
            "invalid files for {id}"
        )));
    }
    let p = patterns();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let m = match row.as_object() {
            Some(m) => m,
            None => {
                return Err(RegistryError::BadResponse(format!(
                    "file of {id} is not an object"
                )));
            }
        };
        exact_keys(m, &["path", "sha256", "size"])?;
        let path = text(m, "path")?;
        if path.len() > 1024 || !p.file.is_match(&path) {
            return Err(RegistryError::BadResponse(format!(
                "invalid file path for {id}"
            )));
        }
        let sha256 = text(m, "sha256")?;
        if !p.sha.is_match(&sha256) {
            return Err(RegistryError::BadResponse(format!(
                "invalid file digest for {id}"
            )));
        }
        let size = integer(m, "size")?;
        if size < 0 {
            return Err(RegistryError::BadResponse(format!(
                "invalid file size for {id}"
            )));
        }
        out.push(File { path, sha256, size });
    }
    Ok(out)
}

fn exact_keys(m: &Map<String, Value>, want: &[&str]) -> Result<(), RegistryError> {
    if m.len() != want.len() {
        return Err(RegistryError::BadResponse("unexpected fields".into()));
    }
    for key in want {
        if !m.contains_key(*key) {
            return Err(RegistryError::BadResponse(format!("missing field {key:?}")));
        }
    }
    Ok(())
}

fn text(m: &Map<String, Value>, key: &str) -> Result<String, RegistryError> {
    match m.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(RegistryError::BadResponse(format!("invalid {key}"))),
    }
}

fn boolean(m: &Map<String, Value>, key: &str) -> Result<bool, RegistryError> {
    match m.get(key) {
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(RegistryError::BadResponse(format!("invalid {key}"))),
    }
}

fn integer(m: &Map<String, Value>, key: &str) -> Result<i64, RegistryError> {
    match m.get(key).and_then(Value::as_i64) {
        Some(n) => Ok(n),
        None => Err(RegistryError::BadResponse(format!("invalid {key}"))),
    }
}

fn choices(raw: Option<&Value>, key: &str, allowed: &[&str]) -> Result<Vec<String>, RegistryError> {
    let list = match raw.and_then(Value::as_array) {
        Some(list) => list,
        None => return Err(RegistryError::BadResponse(format!("invalid {key}"))),
    };
    if list.is_empty() {
        return Err(RegistryError::BadResponse(format!("invalid {key}")));
    }
    let mut out = Vec::with_capacity(list.len());
    for value in list {
        let Some(value) = value.as_str() else {
            return Err(RegistryError::BadResponse(format!("unknown {key}")));
        };
        if !allowed.contains(&value) {
            return Err(RegistryError::BadResponse(format!(
                "unknown {key} {value:?}"
            )));
        }
        out.push(value.to_string());
    }
    Ok(out)
}

fn kind_allowed(kind: &str) -> bool {
    matches!(
        kind,
        "mcp" | "skill" | "skills" | "plugin" | "plugins" | "theme" | "themes"
    )
}

/// The runtime platform spelling the compat tokens are compared against. Go
/// compares against `runtime.GOOS`; Rust normalizes the macOS target to the
/// `macos` compat token (Go's `darwin` spelling never matched that token).
pub fn current_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

/// Whether the running platform is among the entry's declared platforms.
pub fn platform_allowed(platforms: &[String]) -> bool {
    let current = current_platform();
    platforms.iter().any(|p| p == "any" || p == current)
}

/// Whether an entry requiring `minimum` is too new for the `running` build
/// (Go `tooNew`). An unparseable minimum refuses the entry; an unparseable
/// running version admits it.
pub fn too_new(minimum: &str, running: &str) -> bool {
    let Some(want) = parse_version(minimum) else {
        return true;
    };
    let Some(have) = parse_version(running) else {
        return false;
    };
    compare_parts(&want, &have) == std::cmp::Ordering::Greater
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Semver {
    core: [i64; 3],
    pre: String,
}

fn parse_version(s: &str) -> Option<Semver> {
    let s = s.trim().strip_prefix('v').unwrap_or(s);
    let (core, pre) = s.split_once('-').unwrap_or((s, ""));
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || (!pre.is_empty() && !patterns().version.is_match(s)) {
        return None;
    }
    let mut out = Semver {
        core: [0; 3],
        pre: pre.to_string(),
    };
    for (i, part) in parts.iter().enumerate() {
        out.core[i] = part.parse().ok()?;
    }
    Some(out)
}

/// Orders two version strings; falls back to lexical compare when either is
/// unparseable (Go `compareVersion`).
pub fn compare_version(a: &str, b: &str) -> std::cmp::Ordering {
    match (parse_version(a), parse_version(b)) {
        (Some(av), Some(bv)) => compare_parts(&av, &bv),
        _ => a.cmp(b),
    }
}

fn compare_parts(a: &Semver, b: &Semver) -> std::cmp::Ordering {
    for i in 0..3 {
        match a.core[i].cmp(&b.core[i]) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    match (a.pre.is_empty(), b.pre.is_empty()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => a.pre.cmp(&b.pre),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_index() -> String {
        r#"{
          "schemaVersion": 1,
          "entries": [
            {
              "id": "demo-plugin",
              "kind": "plugin",
              "version": "1.2.3",
              "url": "plugins/demo-plugin/",
              "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
              "files": [
                {
                  "path": "plugins/demo-plugin/manifest.json",
                  "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                  "size": 12
                }
              ],
              "minVersion": "0.1.0",
              "compat": { "platforms": ["any"], "frontends": ["studio"] },
              "license": "MIT",
              "revoked": false
            }
          ]
        }"#
        .to_string()
    }

    #[test]
    fn parses_the_fixture_index() {
        let entries = parse_index(fixture_index().as_bytes()).expect("fixture parses");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "demo-plugin");
    }

    #[test]
    fn rejects_unknown_fields_and_wrong_schema() {
        let mut bad = fixture_index();
        bad = bad.replace("\"schemaVersion\": 1", "\"schemaVersion\": 2");
        assert!(parse_index(bad.as_bytes()).is_err());

        let bad = fixture_index().replacen("{", "{\"extra\":1,", 1);
        assert!(parse_index(bad.as_bytes()).is_err());
    }

    #[test]
    fn rejects_unknown_platform_and_frontend() {
        let bad = fixture_index().replace("[\"any\"]", "[\"amiga\"]");
        assert!(parse_index(bad.as_bytes()).is_err());
        let bad = fixture_index().replace("[\"studio\"]", "[\"web\"]");
        assert!(parse_index(bad.as_bytes()).is_err());
    }

    #[test]
    fn semver_compare_follows_the_go_rules() {
        assert!(compare_version("1.2.3", "1.2.2") > std::cmp::Ordering::Equal);
        assert!(compare_version("1.2.3", "1.10.0") < std::cmp::Ordering::Equal);
        assert!(compare_version("1.2.3", "1.2.3-alpha") > std::cmp::Ordering::Equal);
        assert_eq!(compare_version("1.2.3", "1.2.3"), std::cmp::Ordering::Equal);
        // Unparseable sides fall back to lexical compare.
        assert!(compare_version("dev", "1.0.0") > std::cmp::Ordering::Equal);
    }

    #[test]
    fn rejects_negative_or_non_integer_file_size() {
        let bad = fixture_index().replace("\"size\": 12", "\"size\": -1");
        assert!(parse_index(bad.as_bytes()).is_err());
        let bad = fixture_index().replace("\"size\": 12", "\"size\": \"12\"");
        assert!(parse_index(bad.as_bytes()).is_err());
    }

    #[test]
    fn too_new_follows_the_go_admission_rules() {
        assert!(too_new("1.0.0", "0.9.0"));
        assert!(!too_new("1.0.0", "1.0.0"));
        assert!(!too_new("1.0.0", "1.1.0"));
        // Unparseable minimum refuses; unparseable running admits.
        assert!(too_new("not-a-version", "1.0.0"));
        assert!(!too_new("1.0.0", "dev"));
    }
}
