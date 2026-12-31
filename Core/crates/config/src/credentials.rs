//! The credential store: the dotenv file the keys live in.
//!
//! Parity target: `internal/contract/config/credentials.go`
//! (docs/contracts/config.md §10.31, docs/contracts/paths.md §4).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::dotenv::{parse_dot_env, read_dot_env_file};

/// The tombstone line that marks a key the person removed.
pub const CREDENTIAL_CLEARED_PREFIX: &str = "# reasonix-cleared ";

/// The credential store selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialStoreMode {
    /// The store picks: the file, or the keyring where one is available.
    Auto,
    /// The keyring only.
    Keyring,
    /// The dotenv file only.
    File,
}

impl CredentialStoreMode {
    /// The spelling the config file uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Keyring => "keyring",
            Self::File => "file",
        }
    }
}

/// The credential store could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    /// The store has no path, so there is nowhere to write.
    #[error("credentials store unavailable")]
    Unavailable,
    /// The slot name is not one an environment variable may carry.
    #[error("credential slot name is not a usable environment variable: {0:?}")]
    InvalidKey(String),
    /// The value carries a newline, so no dotenv line can hold it.
    #[error("credential value for {0} contains a newline")]
    NewlineValue(String),
    /// No dotenv encoding holds the value byte-for-byte.
    #[error("credential value cannot be stored in the dotenv credential file")]
    Unstorable,
    /// The file could not be read or written.
    #[error("credential store io: {0}")]
    Io(#[from] std::io::Error),
}

/// Normalizes the declared store mode; anything unknown reads as `auto`.
pub fn normalize_credential_store_mode(raw: &str) -> CredentialStoreMode {
    match raw.trim().to_ascii_lowercase().as_str() {
        "keyring" => CredentialStoreMode::Keyring,
        "file" => CredentialStoreMode::File,
        _ => CredentialStoreMode::Auto,
    }
}

/// Whether a slot name is one the store accepts.
///
/// Non-empty; letters and the underscore anywhere, digits only after the
/// first character (Go: `isCredentialKey`).
pub fn is_credential_key(key: &str) -> bool {
    let key = key.trim();
    if key.is_empty() {
        return false;
    }
    key.chars().enumerate().all(|(index, ch)| {
        ch == '_' || ch.is_ascii_alphabetic() || (index > 0 && ch.is_ascii_digit())
    })
}

/// The key a store line declares, if it declares one.
pub fn credential_line_key(line: &str) -> Option<String> {
    let trimmed = line.trim().strip_prefix("export ").unwrap_or(line.trim());
    let trimmed = trimmed.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (key, _) = trimmed.split_once('=')?;
    let key = key.trim();
    if is_credential_key(key) {
        Some(key.to_owned())
    } else {
        None
    }
}

/// The key a tombstone line marks, if it marks one.
pub fn credential_cleared_line_key(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let key = trimmed.strip_prefix(CREDENTIAL_CLEARED_PREFIX)?.trim();
    if is_credential_key(key) {
        Some(key.to_owned())
    } else {
        None
    }
}

/// The lines of a credential file, without its trailing newline.
pub fn read_credential_file_lines(path: &Path) -> Result<Vec<String>, CredentialError> {
    let raw = match reasonix_core::fileencoding::read_file_utf8(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(CredentialError::Io(err)),
    };
    let text =
        String::from_utf8(raw).map_err(|err| CredentialError::Io(std::io::Error::other(err)))?;
    let text = text.trim_end_matches('\n');
    if text.is_empty() {
        return Ok(Vec::new());
    }
    Ok(text.split('\n').map(str::to_owned).collect())
}

/// Writes the lines of a credential file with the store's own permissions.
pub fn write_credential_file_lines(path: &Path, lines: &[String]) -> Result<(), CredentialError> {
    if path.as_os_str().is_empty() {
        return Err(CredentialError::Unavailable);
    }
    let mut body = String::new();
    if !lines.is_empty() {
        body.push_str(&lines.join("\n"));
        body.push('\n');
    }
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    if let Some(dir) = dir {
        reasonix_core::fileutil::mkdir_all_mode(dir, 0o700)?;
    }
    reasonix_core::fileutil::atomic_write_file(path, body.as_bytes(), 0o600)?;
    Ok(())
}

/// The first dotenv encoding of the value the reader returns unchanged.
///
/// The candidates are tried in the reference's order: the bare form, the
/// single-quoted literal, the marshalled double-quoted form, and the bare
/// form again. Each is verified by reading it back (Go: `formatCredentialLine`).
pub fn format_credential_line(key: &str, value: &str) -> Result<String, CredentialError> {
    let mut candidates: Vec<String> = Vec::new();
    if is_bare_dotenv_value(value) {
        candidates.push(format!("{key}={value}"));
    }
    let single = format!("{key}='{}'", value.replace('\'', ""));
    let literal = !value.contains(['\'', '\r', '\n']);
    if literal && value.contains(['"', '$', '\\']) {
        candidates.push(single.clone());
    }
    candidates.push(marshal_credential_line(key, value));
    if literal {
        candidates.push(single);
    }
    candidates.push(format!("{key}={value}"));
    for line in candidates {
        if let Ok(values) = parse_dot_env(&line)
            && values.len() == 1
            && values.get(key).map(String::as_str) == Some(value)
        {
            return Ok(line);
        }
    }
    Err(CredentialError::Unstorable)
}

/// Whether the value can be written bare, without a quoting character.
fn is_bare_dotenv_value(value: &str) -> bool {
    if value.is_empty() {
        return true;
    }
    !value.contains([' ', '\t', '\r', '\n', '#', '\'', '"', '\\', '$'])
}

/// The double-quoted form the reference's `Marshal` writes.
fn marshal_credential_line(key: &str, value: &str) -> String {
    if let Ok(number) = value.parse::<i64>() {
        return format!("{key}={number}");
    }
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\\' | '"' | '!' | '$' | '`' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            other => escaped.push(other),
        }
    }
    format!("{key}=\"{escaped}\"")
}

/// The assignments of `KEY=value` lines, ignoring any line carrying a newline.
pub fn parse_credential_lines(lines: &[String]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for raw in lines {
        if raw.contains(['\r', '\n']) {
            continue;
        }
        let Ok(values) = parse_dot_env(raw) else {
            continue;
        };
        for (key, value) in values {
            out.insert(key, value);
        }
    }
    out
}

/// Writes the assignments into the store, replacing a key's line in place and
/// appending the new keys in sorted order (Go: `storeCredentialsInFile`).
pub fn store_credentials_in_file(
    path: &Path,
    assignments: &BTreeMap<String, String>,
) -> Result<(), CredentialError> {
    if path.as_os_str().is_empty() {
        return Err(CredentialError::Unavailable);
    }
    let existing = read_credential_file_lines(path)?;
    let mut lines: Vec<String> = Vec::new();
    for line in existing {
        if let Some(key) = credential_cleared_line_key(&line)
            && assignments.contains_key(&key)
        {
            continue;
        }
        lines.push(line);
    }
    let mut replaced: Vec<String> = Vec::new();
    for line in lines.iter_mut() {
        let Some(key) = credential_line_key(line) else {
            continue;
        };
        let Some(value) = assignments.get(&key) else {
            continue;
        };
        *line = format_credential_line(&key, value)?;
        replaced.push(key.clone());
    }
    for (key, value) in assignments {
        if replaced.contains(key) {
            continue;
        }
        lines.push(format_credential_line(key, value)?);
    }
    write_credential_file_lines(path, &lines)?;
    // Go `pinCredentialAssignments`: a session built after the save resolves the
    // name without a restart, and a write that failed above pins nothing, so the
    // env never runs ahead of the disk. Loading never reaches here.
    for (key, value) in assignments {
        reasonix_platform::envpin::pin(key, value);
    }
    Ok(())
}

/// Removes a key's line and its tombstone, then records the tombstone.
pub fn remove_credential_from_file(path: &Path, key: &str) -> Result<(), CredentialError> {
    let existing = read_credential_file_lines(path)?;
    let mut lines: Vec<String> = Vec::new();
    for line in existing {
        if credential_line_key(&line).as_deref() == Some(key) {
            continue;
        }
        if credential_cleared_line_key(&line).as_deref() == Some(key) {
            continue;
        }
        lines.push(line);
    }
    lines.push(format!("{CREDENTIAL_CLEARED_PREFIX}{key}"));
    write_credential_file_lines(path, &lines)?;
    // Go `RemoveCredential` returns `os.Unsetenv(key)` after the file step and
    // clears whether or not a line existed: a name this store once pinned must
    // stop resolving in this process, not until the next restart.
    reasonix_platform::envpin::unpin(key);
    Ok(())
}

/// Whether the store holds a non-empty value for the key.
pub fn env_file_has_value(path: &Path, key: &str) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let Some(file) = read_dot_env_file(path) else {
        return false;
    };
    file.value(key)
        .is_some_and(|value| !value.trim().is_empty())
}

/// Whether the store records a tombstone for the key.
pub fn env_file_has_cleared_key(path: &Path, key: &str) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let Ok(lines) = read_credential_file_lines(path) else {
        return false;
    };
    lines
        .iter()
        .any(|line| credential_cleared_line_key(line).as_deref() == Some(key))
}

/// The content-derived revision of the store file.
///
/// `sha256:<hex>` of the file's bytes, or one of the sentinels `missing`,
/// `unreadable` and `unavailable` (Go: `CredentialStoreRevision`).
pub fn credential_store_revision(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        return "unavailable".to_owned();
    }
    let raw = match reasonix_core::fileencoding::read_file_utf8(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return "missing".to_owned(),
        Err(_) => return "unreadable".to_owned(),
    };
    let digest = Sha256::digest(&raw);
    format!("sha256:{digest:x}")
}

/// The store's own path, as the settings surface names it.
pub fn credential_store_path(user_credentials_path: &Path) -> PathBuf {
    user_credentials_path.to_path_buf()
}

/// Writes one credential into the store, optionally only when the store still
/// holds the revision the caller read.
///
/// The comparison and the write are one transaction, so a settings page that
/// read a stale revision cannot overwrite a credential another process saved
/// in between (Go: `SetCredential` / `SetCredentialIfRevision`).
///
/// Returns the store path and whether the value was written.
pub fn set_credential(
    path: &Path,
    key: &str,
    value: &str,
    expected_revision: Option<&str>,
) -> Result<(PathBuf, bool), CredentialError> {
    let key = key.trim();
    if !is_credential_key(key) {
        return Err(CredentialError::InvalidKey(key.to_owned()));
    }
    if value.contains(['\r', '\n']) {
        return Err(CredentialError::NewlineValue(key.to_owned()));
    }
    if let Some(expected) = expected_revision
        && (expected.is_empty() || credential_store_revision(path) != expected)
    {
        return Ok((path.to_path_buf(), false));
    }
    let mut assignments = BTreeMap::new();
    assignments.insert(key.to_owned(), value.to_owned());
    store_credentials_in_file(path, &assignments)?;
    Ok((path.to_path_buf(), true))
}

#[cfg(test)]
mod tests {
    use super::{
        CredentialError, credential_cleared_line_key, credential_line_key,
        credential_store_revision, env_file_has_cleared_key, env_file_has_value,
        format_credential_line, is_credential_key, normalize_credential_store_mode,
        parse_credential_lines, read_credential_file_lines, remove_credential_from_file,
        set_credential, store_credentials_in_file, write_credential_file_lines,
    };
    use std::collections::BTreeMap;
    use std::path::Path;

    fn store(dir: &Path) -> std::path::PathBuf {
        dir.join(".env")
    }

    #[test]
    fn the_key_rule_is_the_reference_rule() {
        assert!(is_credential_key("DEEPSEEK_API_KEY"));
        assert!(is_credential_key("A"));
        assert!(is_credential_key("A_1"));
        assert!(!is_credential_key(""));
        assert!(!is_credential_key("1A"));
        assert!(!is_credential_key("A-B"));
    }

    #[test]
    fn the_store_mode_normalizes_to_the_three_spellings() {
        assert_eq!(
            normalize_credential_store_mode("KEYRING").as_str(),
            "keyring"
        );
        assert_eq!(normalize_credential_store_mode("file").as_str(), "file");
        assert_eq!(normalize_credential_store_mode("nonsense").as_str(), "auto");
    }

    #[test]
    fn a_line_key_drops_the_export_prefix() {
        assert_eq!(
            credential_line_key("export DEEPSEEK_API_KEY=sk").as_deref(),
            Some("DEEPSEEK_API_KEY")
        );
        assert_eq!(credential_line_key("# comment"), None);
        assert_eq!(credential_line_key("no equals"), None);
    }

    #[test]
    fn a_tombstone_key_is_read_back() {
        assert_eq!(
            credential_cleared_line_key("# reasonix-cleared A_KEY").as_deref(),
            Some("A_KEY")
        );
        assert_eq!(credential_cleared_line_key("# a comment"), None);
    }

    #[test]
    fn the_encodings_are_the_reference_ones() {
        assert_eq!(format_credential_line("KEY", "plain").unwrap(), "KEY=plain");
        assert_eq!(
            format_credential_line("KEY", "has space").unwrap(),
            "KEY=\"has space\""
        );
        assert_eq!(
            format_credential_line("KEY", "has$dollar").unwrap(),
            "KEY='has$dollar'"
        );
        assert_eq!(
            format_credential_line("KEY", "has\"dquote").unwrap(),
            "KEY='has\"dquote'"
        );
        assert_eq!(format_credential_line("KEY", "").unwrap(), "KEY=");
        assert_eq!(
            format_credential_line("KEY", "has!bang").unwrap(),
            "KEY=has!bang"
        );
    }

    #[test]
    fn a_value_with_a_newline_is_escaped_into_one_line() {
        assert_eq!(
            format_credential_line("KEY", "a\nb").unwrap(),
            "KEY=\"a\\nb\""
        );
    }

    #[test]
    fn a_newline_value_is_refused_before_the_store_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        assert!(matches!(
            set_credential(&path, "KEY", "a\nb", None),
            Err(CredentialError::NewlineValue(_))
        ));
        assert!(!path.exists());
    }

    #[test]
    fn a_compare_and_apply_writes_only_on_a_matching_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        let revision = credential_store_revision(&path);
        let (path, applied) = set_credential(&path, "KEY", "v1", Some(&revision)).unwrap();
        assert!(applied);
        assert_eq!(path, store(dir.path()));
        assert!(env_file_has_value(&path, "KEY"));

        let stale = revision;
        let (_, applied) = set_credential(&path, "KEY", "v2", Some(&stale)).unwrap();
        assert!(!applied);
        assert!(env_file_has_value(&path, "KEY"));
    }

    #[test]
    fn an_empty_revision_never_applies() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        let (_, applied) = set_credential(&path, "KEY", "v1", Some("")).unwrap();
        assert!(!applied);
        assert!(!env_file_has_value(&path, "KEY"));
    }

    #[test]
    fn an_invalid_slot_name_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        assert!(matches!(
            set_credential(&path, "1BAD", "v", None),
            Err(CredentialError::InvalidKey(_))
        ));
    }

    #[test]
    fn a_store_replaces_a_key_in_place_and_appends_the_rest_sorted() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        write_credential_file_lines(&path, &["A=1".to_owned(), "B=2".to_owned()]).unwrap();
        let mut assignments = BTreeMap::new();
        assignments.insert("A".to_owned(), "9".to_owned());
        assignments.insert("C".to_owned(), "3".to_owned());
        store_credentials_in_file(&path, &assignments).unwrap();
        let lines = read_credential_file_lines(&path).unwrap();
        assert_eq!(
            lines,
            vec!["A=9".to_owned(), "B=2".to_owned(), "C=3".to_owned()]
        );
    }

    #[test]
    fn setting_a_key_drops_its_tombstone() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        write_credential_file_lines(
            &path,
            &["# reasonix-cleared A".to_owned(), "B=2".to_owned()],
        )
        .unwrap();
        let mut assignments = BTreeMap::new();
        assignments.insert("A".to_owned(), "1".to_owned());
        store_credentials_in_file(&path, &assignments).unwrap();
        let lines = read_credential_file_lines(&path).unwrap();
        assert_eq!(lines, vec!["B=2".to_owned(), "A=1".to_owned()]);
        assert!(!env_file_has_cleared_key(&path, "A"));
    }

    #[test]
    fn removing_a_key_leaves_a_tombstone() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        write_credential_file_lines(&path, &["A=1".to_owned(), "B=2".to_owned()]).unwrap();
        remove_credential_from_file(&path, "A").unwrap();
        assert!(!env_file_has_value(&path, "A"));
        assert!(env_file_has_cleared_key(&path, "A"));
        assert!(env_file_has_value(&path, "B"));
    }

    /// One slot per case: the pin is process-global, the suite runs these in
    /// parallel, and a shared name makes a sibling's value ambient. None of them
    /// is a name any production config declares.
    const PIN_RESOLVE: &str = "CONFIG020_WIRED_RESOLVE";
    const PIN_REMOVE: &str = "CONFIG020_WIRED_REMOVE";
    const PIN_LOAD: &str = "CONFIG020_WIRED_LOAD";
    const PIN_CHILD: &str = "CONFIG020_WIRED_CHILD";
    const PIN_UNREGISTERED: &str = "CONFIG020_WIRED_UNREGISTERED";

    #[test]
    fn a_saved_key_resolves_for_a_session_built_after_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        reasonix_platform::envpin::unpin(PIN_RESOLVE);
        let (written, applied) = set_credential(&path, PIN_RESOLVE, "sk-after", None).unwrap();
        assert!(applied);
        assert_eq!(written, path);
        // The readers are the kernel's process-env credential reads (Go
        // `ResolveCredentialForRoot` os.Getenv): acp_runtime's api_key_env and
        // the account store's TOKEN_ENV, both read at session build.
        assert_eq!(std::env::var(PIN_RESOLVE).ok().as_deref(), Some("sk-after"));
        reasonix_platform::envpin::unpin(PIN_RESOLVE);
        assert!(std::env::var(PIN_RESOLVE).is_err());
    }

    #[test]
    fn a_removed_key_stops_resolving_without_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        set_credential(&path, PIN_REMOVE, "sk-removed", None).unwrap();
        assert_eq!(
            std::env::var(PIN_REMOVE).ok().as_deref(),
            Some("sk-removed"),
            "a saved key is pinned, so the removal has something to undo"
        );
        remove_credential_from_file(&path, PIN_REMOVE).unwrap();
        assert!(std::env::var(PIN_REMOVE).is_err());
        // Go clears unconditionally: a name the store never held still leaves
        // the environment, so an ambient value cannot outrank the tombstone.
        reasonix_platform::envpin::pin(PIN_REMOVE, "ambient");
        remove_credential_from_file(&path, PIN_REMOVE).unwrap();
        assert!(std::env::var(PIN_REMOVE).is_err());
    }

    #[test]
    fn reading_the_store_writes_nothing_to_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        reasonix_platform::envpin::unpin(PIN_LOAD);
        write_credential_file_lines(&path, &[format!("{PIN_LOAD}=from-disk")]).unwrap();
        let resolver = crate::credential_resolve::CredentialResolver::new(
            Some(path.clone()),
            Path::new("."),
            None,
        );
        let lines = read_credential_file_lines(&path).unwrap();
        let resolution = resolver.resolve_global_first(PIN_LOAD);
        assert_eq!(resolution.value, "from-disk", "the load reads the disk");
        assert_eq!(
            crate::credential_source::env_file_value(&path, PIN_LOAD).as_deref(),
            Some("from-disk")
        );
        assert!(credential_store_revision(&path).starts_with("sha256:"));
        assert!(parse_credential_lines(&lines).contains_key(PIN_LOAD));
        assert!(
            std::env::var(PIN_LOAD).is_err(),
            "a load never pins (credentials.go:456 is store-path only)"
        );
    }

    #[test]
    fn the_pin_adds_no_surface_the_child_env_keeps() {
        reasonix_core::secrets::register_credential_env_keys(&[PIN_CHILD.to_owned()]);
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        set_credential(&path, PIN_CHILD, "sk-child", None).unwrap();
        assert!(
            std::env::var(PIN_CHILD).is_ok(),
            "the name is in this process, which is what a child must not get"
        );
        reasonix_platform::envpin::pin(PIN_UNREGISTERED, "control");
        let child = reasonix_core::secrets::process_env();
        let carries = |slot: &str| {
            child
                .iter()
                .any(|item| item.split_once('=').is_some_and(|(key, _)| key == slot))
        };
        // The control gives the second assertion teeth: the vector is the live
        // environment and only the registered name is removed from it.
        assert!(carries(PIN_UNREGISTERED), "an unregistered name is kept");
        assert!(!carries(PIN_CHILD), "a pinned name must stay host-side");
        reasonix_platform::envpin::unpin(PIN_CHILD);
        reasonix_platform::envpin::unpin(PIN_UNREGISTERED);
    }

    #[test]
    fn the_revision_is_the_content_hash_or_a_sentinel() {
        let dir = tempfile::tempdir().unwrap();
        let path = store(dir.path());
        assert_eq!(credential_store_revision(&path), "missing");
        write_credential_file_lines(&path, &["A=1".to_owned()]).unwrap();
        let revision = credential_store_revision(&path);
        assert!(revision.starts_with("sha256:"), "{revision}");
        assert_eq!(credential_store_revision(Path::new("")), "unavailable");
    }

    #[test]
    fn the_assignment_lines_skip_a_line_carrying_a_newline() {
        let lines = vec!["A=1".to_owned(), "B=2\nC=3".to_owned()];
        let parsed = parse_credential_lines(&lines);
        assert_eq!(parsed.get("A").unwrap(), "1");
        assert!(!parsed.contains_key("C"));
    }

    #[cfg(unix)]
    #[test]
    fn the_store_and_the_directory_holding_it_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        // A directory the writer has to create itself, not the one the test
        // handed it: the claim is about what this code makes private.
        let path = dir.path().join("state").join(".env");
        set_credential(&path, "DEEPSEEK_API_KEY", "sk-1", None).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}
