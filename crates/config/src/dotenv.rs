//! The dotenv format the credential store and a project `.env` speak.
//!
//! Parity target: `github.com/joho/godotenv` v1.5.1, the parser the
//! reference reads `.env` files with (docs/contracts/config.md §10.30).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::credential_source::{CredentialSource, CredentialSourceKind};
use crate::roots::same_path;

/// A parsed dotenv file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DotEnvFile {
    /// Where the file was read from.
    pub path: PathBuf,
    /// The parsed values; the last occurrence of a key wins.
    pub values: BTreeMap<String, String>,
    /// The keys the file declares more than once, sorted.
    pub duplicates: Vec<String>,
}

impl DotEnvFile {
    /// The value of one key, if the file declares it.
    pub fn value(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// The warnings the reference emits for a duplicated key.
    pub fn warnings(&self) -> Vec<String> {
        self.duplicates
            .iter()
            .map(|key| {
                format!(
                    "duplicate .env key {key} in {}; last parsed value wins",
                    self.path.display()
                )
            })
            .collect()
    }
}

/// The dotenv text did not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DotEnvError {
    /// A character outside the key alphabet appeared in a name.
    #[error("unexpected character {character:?} in variable name near {near:?}")]
    UnexpectedCharacter {
        /// The offending character.
        character: char,
        /// The text around the offending character.
        near: String,
    },
    /// A quoted value never closed.
    #[error("unterminated quoted value {0}")]
    UnterminatedValue(String),
    /// The text held no assignment at all.
    #[error("zero length string")]
    ZeroLength,
}

/// Reads a dotenv file; an absent or malformed file reads as nothing.
pub fn read_dot_env_file(path: &Path) -> Option<DotEnvFile> {
    let raw = reasonix_core::fileencoding::read_file_utf8(path).ok()?;
    let text = String::from_utf8(raw).ok()?;
    let values = parse_dot_env(&text).ok()?;
    Some(DotEnvFile {
        path: path.to_path_buf(),
        values,
        duplicates: detect_duplicate_keys(&text),
    })
}

/// Parses dotenv text into its values.
pub fn parse_dot_env(text: &str) -> Result<BTreeMap<String, String>, DotEnvError> {
    let normalized = text.replace("\r\n", "\n");
    let mut values = BTreeMap::new();
    let mut rest = normalized.as_str();
    while let Some(statement) = statement_start(rest) {
        let (key, after_key) = locate_key_name(statement)?;
        let (value, after_value) = extract_var_value(after_key, &values)?;
        values.insert(key, value);
        rest = after_value;
    }
    Ok(values)
}

/// The keys a file declares more than once, sorted.
pub fn detect_duplicate_keys(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n");
    let mut seen: Vec<String> = Vec::new();
    let mut dups: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        let Ok(values) = parse_dot_env(line) else {
            continue;
        };
        for key in values.keys() {
            if seen.iter().any(|held| held == key) {
                if !dups.iter().any(|held| held == key) {
                    dups.push(key.clone());
                }
            } else {
                seen.push(key.clone());
            }
        }
    }
    dups.sort();
    dups
}

/// The keys a project `.env` may not set: the host's own control keys.
pub fn is_project_dot_env_control_key(key: &str) -> bool {
    let key = key.trim();
    if key.is_empty() {
        return true;
    }
    let upper = key.to_ascii_uppercase();
    if upper.starts_with("REASONIX_") {
        return true;
    }
    matches!(
        upper.as_str(),
        "HOME"
            | "USERPROFILE"
            | "APPDATA"
            | "XDG_CONFIG_HOME"
            | "XDG_CACHE_HOME"
            | "XDG_STATE_HOME"
    )
}

/// The values of a project `.env` a scoped expansion may read.
///
/// The control keys are dropped unconditionally: a project file cannot
/// redirect the host's own paths, whatever the caller's filter allows. The
/// caller's filter narrows the rest (Go: `loadProjectDotEnvForExpansion`).
pub fn project_dot_env_values(
    file: &DotEnvFile,
    allow: impl Fn(&str) -> bool,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (key, value) in &file.values {
        let key = key.trim();
        if key.is_empty() || is_project_dot_env_control_key(key) || !allow(key) {
            continue;
        }
        out.insert(key.to_owned(), value.clone());
    }
    out
}

/// A pre-existing key the loaded file must not overwrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingDotEnvKey {
    /// The held-over key.
    pub key: String,
    /// The value already present in the environment snapshot.
    pub value: String,
}

/// The keys one loaded credential file would set, and the keys it leaves
/// alone (Go: `loadDotEnvFileAs`). The reference writes straight into the
/// process environment under a load lock; this port returns the plan against
/// an env snapshot, so the scoped reader mutates no process environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedDotEnv {
    /// Keys to set, with their file values.
    pub set: BTreeMap<String, String>,
    /// Pre-existing keys the file must not overwrite, recorded as the
    /// environment source.
    pub existing: Vec<ExistingDotEnvKey>,
}

/// Reads one dotenv credential file against the present environment snapshot.
///
/// A key already present in `present` is left alone unless `source` is the
/// credentials store; only the credentials store may overwrite an inherited
/// value. A blank key is skipped.
pub fn load_dot_env_file_as(
    path: &Path,
    source: &CredentialSource,
    present: &BTreeMap<String, String>,
) -> LoadedDotEnv {
    let mut set = BTreeMap::new();
    let mut existing = Vec::new();
    let Some(file) = read_dot_env_file(path) else {
        return LoadedDotEnv { set, existing };
    };
    for (key, value) in &file.values {
        let key = key.trim().to_owned();
        if key.is_empty() {
            continue;
        }
        if present.contains_key(&key) && source.kind != CredentialSourceKind::Credentials {
            if let Some(held) = present.get(&key) {
                existing.push(ExistingDotEnvKey {
                    key,
                    value: held.clone(),
                });
            }
            continue;
        }
        set.insert(key, value.clone());
    }
    LoadedDotEnv { set, existing }
}

/// The workspace `.env` values for scoped expansion only (Go:
/// `loadProjectDotEnvForExpansion`). They are never provider keys and never
/// written to the environment, so workspaces cannot leak tokens into each
/// other or redirect Reasonix's own paths.
///
/// The project `.env` is skipped outright when it IS the user credentials
/// path; a file cannot be read as both expansion env and credential store.
/// Control keys are dropped by [`project_dot_env_values`].
pub fn project_dot_env_for_expansion(
    root: &Path,
    credentials_path: &Path,
) -> BTreeMap<String, String> {
    let project = root.join(".env");
    if !project.as_os_str().is_empty()
        && !credentials_path.as_os_str().is_empty()
        && same_path(&project, credentials_path)
    {
        return BTreeMap::new();
    }
    let Some(file) = read_dot_env_file(&project) else {
        return BTreeMap::new();
    };
    project_dot_env_values(&file, |key| !is_project_dot_env_control_key(key))
}

/// The two phases of `loadDotEnvForRoot`: phase 1 the workspace `.env` for
/// scoped expansion, phase 2 the credential store for provider keys. The two
/// are returned separately; the expansion map never enters the credential set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootDotEnv {
    /// Workspace `.env` values, expansion-only.
    pub expansion: BTreeMap<String, String>,
    /// The credential store's planned set and existing keys.
    pub loaded: LoadedDotEnv,
}

/// Runs both phases in order: expansion project env first, credential store
/// second (Go: `loadDotEnvForRoot`).
pub fn load_dot_env_for_root(
    root: &Path,
    credentials_path: &Path,
    credentials_source: &CredentialSource,
    present: &BTreeMap<String, String>,
) -> RootDotEnv {
    let expansion = project_dot_env_for_expansion(root, credentials_path);
    let loaded = load_dot_env_file_as(credentials_path, credentials_source, present);
    RootDotEnv { expansion, loaded }
}

/// Serializes values the way the reference's `Marshal` does: a numeric value
/// bare, everything else double-quoted with the escaped characters.
pub fn marshal_dot_env(values: &BTreeMap<String, String>) -> String {
    let mut lines: Vec<String> = Vec::new();
    for (key, value) in values {
        if let Ok(number) = value.parse::<i64>() {
            lines.push(format!("{key}={number}"));
        } else {
            lines.push(format!("{key}=\"{}\"", double_quote_escape(value)));
        }
    }
    lines.sort();
    lines.join("\n")
}

/// The characters a double-quoted value escapes.
const DOUBLE_QUOTE_SPECIAL: [char; 7] = ['\\', '\n', '\r', '"', '!', '$', '`'];

/// The double-quoted escaping the reference's `Marshal` applies.
fn double_quote_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other if DOUBLE_QUOTE_SPECIAL.contains(&other) => {
                out.push('\\');
                out.push(other);
            }
            other => out.push(other),
        }
    }
    out
}

/// The next statement in the text, past comments and blank lines.
fn statement_start(src: &str) -> Option<&str> {
    let trimmed = src.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.starts_with('#') {
        return Some(trimmed);
    }
    match trimmed.find('\n') {
        Some(end) => statement_start(&trimmed[end + 1..]),
        None => None,
    }
}

/// The key of the statement and the text after its separator.
fn locate_key_name(src: &str) -> Result<(String, &str), DotEnvError> {
    let mut src = src.trim_start();
    if let Some(rest) = src.strip_prefix("export")
        && (rest.starts_with(' ') || rest.starts_with('\t'))
    {
        src = rest.trim_start();
    }
    let mut key_end: Option<usize> = None;
    for (index, ch) in src.char_indices() {
        if ch == ' ' || ch == '\t' || ch == '\u{0b}' || ch == '\u{0c}' || ch == '\r' {
            continue;
        }
        match ch {
            '=' | ':' => {
                key_end = Some(index);
                break;
            }
            '_' | '.' => {}
            other if other.is_alphanumeric() => {}
            other => {
                return Err(DotEnvError::UnexpectedCharacter {
                    character: other,
                    near: src.chars().take(32).collect(),
                });
            }
        }
    }
    let Some(end) = key_end else {
        return Err(DotEnvError::ZeroLength);
    };
    let key = src[..end].trim_end().to_owned();
    let after = src[end + 1..].trim_start_matches([' ', '\t']);
    Ok((key, after))
}

/// The value of the statement and the text after it.
fn extract_var_value<'a>(
    src: &'a str,
    vars: &BTreeMap<String, String>,
) -> Result<(String, &'a str), DotEnvError> {
    let Some(first) = src.chars().next() else {
        return Ok((String::new(), src));
    };
    if !matches!(first, '\'' | '"') {
        let end_of_line = src.find('\n').unwrap_or(src.len());
        let line = &src[..end_of_line];
        let bytes = line.as_bytes();
        let mut value_end = line.len();
        for index in (1..bytes.len()).rev() {
            if bytes[index] == b'#' && (bytes[index - 1] == b' ' || bytes[index - 1] == b'\t') {
                value_end = index;
                break;
            }
        }
        let trimmed = line[..value_end].trim_matches([' ', '\t']);
        return Ok((expand_variables(trimmed, vars), &src[end_of_line..]));
    }
    let quote = first;
    let chars: Vec<char> = src.chars().collect();
    let mut index = 1;
    while index < chars.len() {
        if chars[index] != quote {
            index += 1;
            continue;
        }
        if chars[index - 1] == '\\' {
            index += 1;
            continue;
        }
        let raw: String = chars[..index].iter().collect();
        let mut value = raw.trim_matches(quote).to_owned();
        if quote == '"' {
            value = expand_variables(&expand_escapes(&value), vars);
        }
        let consumed: usize = chars[..=index].iter().map(|ch| ch.len_utf8()).sum();
        return Ok((value, &src[consumed..]));
    }
    let end = src.find('\n').unwrap_or(src.len());
    Err(DotEnvError::UnterminatedValue(src[..end].to_owned()))
}

/// The double-quoted escape sequences the reference expands.
fn expand_escapes(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut first = String::with_capacity(value.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\\' && index + 1 < chars.len() {
            match chars[index + 1] {
                'n' => first.push('\n'),
                'r' => first.push('\r'),
                other => {
                    first.push('\\');
                    first.push(other);
                }
            }
            index += 2;
            continue;
        }
        first.push(chars[index]);
        index += 1;
    }
    let chars: Vec<char> = first.chars().collect();
    let mut second = String::with_capacity(first.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\\' && index + 1 < chars.len() && chars[index + 1] != '$' {
            second.push(chars[index + 1]);
            index += 2;
            continue;
        }
        second.push(chars[index]);
        index += 1;
    }
    second
}

/// The `$NAME`, `${NAME}` and `$(NAME)` substitutions the reference expands.
///
/// The name alphabet is the reference's: upper-case letters, digits and the
/// underscore, so a lower-case name is left as written. A backslash before
/// the `$` makes the whole reference literal, the backslash dropped.
fn expand_variables(value: &str, vars: &BTreeMap<String, String>) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    while index < chars.len() {
        let escaped = chars[index] == '\\' && index + 1 < chars.len() && chars[index + 1] == '$';
        let start = index;
        let dollar = if escaped { index + 1 } else { index };
        if chars[dollar] != '$' {
            out.push(chars[index]);
            index += 1;
            continue;
        }
        let mut cursor = dollar + 1;
        if cursor < chars.len() && chars[cursor] == '(' {
            cursor += 1;
        }
        if cursor < chars.len() && chars[cursor] == '{' {
            cursor += 1;
        }
        let name_start = cursor;
        while cursor < chars.len() && is_name_char(chars[cursor]) {
            cursor += 1;
        }
        let name: String = chars[name_start..cursor].iter().collect();
        if cursor < chars.len() && chars[cursor] == '}' {
            cursor += 1;
        }
        if escaped {
            let literal: String = chars[start + 1..cursor].iter().collect();
            out.push_str(&literal);
        } else if name.is_empty() {
            let literal: String = chars[start..cursor].iter().collect();
            out.push_str(&literal);
        } else {
            out.push_str(vars.get(&name).map(String::as_str).unwrap_or(""));
        }
        index = cursor;
    }
    out
}

/// The characters a substitutable name may hold.
fn is_name_char(ch: char) -> bool {
    ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_'
}

#[cfg(test)]
mod tests {
    use super::{
        DotEnvError, detect_duplicate_keys, is_project_dot_env_control_key, load_dot_env_file_as,
        load_dot_env_for_root, marshal_dot_env, parse_dot_env, project_dot_env_for_expansion,
        project_dot_env_values, read_dot_env_file,
    };
    use crate::credential_source::{CredentialSource, CredentialSourceKind};
    use std::collections::BTreeMap;
    use std::path::Path;

    #[test]
    fn a_plain_assignment_parses() {
        let values = parse_dot_env("DEEPSEEK_API_KEY=sk-abc\n").unwrap();
        assert_eq!(values.get("DEEPSEEK_API_KEY").unwrap(), "sk-abc");
    }

    #[test]
    fn an_export_prefix_and_a_colon_separator_parse() {
        let values = parse_dot_env("export A=1\nB:2\n").unwrap();
        assert_eq!(values.get("A").unwrap(), "1");
        assert_eq!(values.get("B").unwrap(), "2");
    }

    #[test]
    fn a_quoted_value_keeps_its_spaces_and_hash() {
        let values = parse_dot_env("A=\"hello world # not a comment\"\n").unwrap();
        assert_eq!(values.get("A").unwrap(), "hello world # not a comment");
    }

    #[test]
    fn a_single_quoted_value_is_literal() {
        let values = parse_dot_env("A='raw $VALUE'\n").unwrap();
        assert_eq!(values.get("A").unwrap(), "raw $VALUE");
    }

    #[test]
    fn a_double_quoted_value_expands_a_known_name() {
        let values = parse_dot_env("FIRST=one\nSECOND=\"$FIRST/two\"\n").unwrap();
        assert_eq!(values.get("SECOND").unwrap(), "one/two");
    }

    #[test]
    fn an_unquoted_trailing_comment_is_dropped() {
        let values = parse_dot_env("A=value # a comment\n").unwrap();
        assert_eq!(values.get("A").unwrap(), "value");
    }

    #[test]
    fn a_comment_line_is_skipped() {
        let values = parse_dot_env("# a comment\nA=1\n").unwrap();
        assert_eq!(values.get("A").unwrap(), "1");
    }

    #[test]
    fn an_unterminated_quote_is_refused() {
        assert!(matches!(
            parse_dot_env("A=\"open\n"),
            Err(DotEnvError::UnterminatedValue(_))
        ));
    }

    #[test]
    fn a_duplicate_key_is_reported_once() {
        let dups = detect_duplicate_keys("A=1\nA=2\nB=3\n");
        assert_eq!(dups, vec!["A".to_owned()]);
    }

    #[test]
    fn the_control_keys_are_the_hosts_own() {
        assert!(is_project_dot_env_control_key("REASONIX_RS_HOME"));
        assert!(is_project_dot_env_control_key("HOME"));
        assert!(is_project_dot_env_control_key("XDG_STATE_HOME"));
        assert!(!is_project_dot_env_control_key("MY_TOKEN"));
    }

    #[test]
    fn the_filtered_values_drop_the_control_keys() {
        let file =
            read_dot_env_file(std::path::Path::new("nonexistent")).unwrap_or(super::DotEnvFile {
                path: "p".into(),
                values: BTreeMap::from([
                    ("REASONIX_RS_HOME".to_owned(), "/tmp".to_owned()),
                    ("TOKEN".to_owned(), "t".to_owned()),
                ]),
                duplicates: Vec::new(),
            });
        let kept = project_dot_env_values(&file, |key| !is_project_dot_env_control_key(key));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept.get("TOKEN").unwrap(), "t");
    }

    #[test]
    fn a_control_key_is_dropped_whatever_the_caller_allows() {
        let file = super::DotEnvFile {
            path: "p".into(),
            values: BTreeMap::from([
                ("HOME".to_owned(), "/tmp".to_owned()),
                ("XDG_CONFIG_HOME".to_owned(), "/tmp".to_owned()),
                ("TOKEN".to_owned(), "t".to_owned()),
            ]),
            duplicates: Vec::new(),
        };
        let kept = project_dot_env_values(&file, |_| true);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept.get("TOKEN").unwrap(), "t");
    }

    #[test]
    fn a_marshaled_value_round_trips() {
        let values = BTreeMap::from([("A".to_owned(), "has \"quotes\" and $dollar".to_owned())]);
        let line = marshal_dot_env(&values);
        let parsed = parse_dot_env(&line).unwrap();
        assert_eq!(parsed.get("A").unwrap(), "has \"quotes\" and $dollar");
    }

    #[test]
    fn a_numeric_value_marshals_bare() {
        let values = BTreeMap::from([("A".to_owned(), "42".to_owned())]);
        assert_eq!(marshal_dot_env(&values), "A=42");
    }

    fn write(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn the_two_phases_keep_project_expansion_and_credentials_apart() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".env", "PLUGIN_TOKEN=proj-token\n");
        let creds = write(root, "credentials.env", "PROVIDER_KEY=store-key\n");
        let source = CredentialSource {
            kind: CredentialSourceKind::Credentials,
            path: Some(creds.clone()),
        };

        let loaded = load_dot_env_for_root(root, &creds, &source, &BTreeMap::new());

        assert_eq!(
            loaded.expansion.get("PLUGIN_TOKEN").map(|s| s.as_str()),
            Some("proj-token")
        );
        assert_eq!(
            loaded.loaded.set.get("PROVIDER_KEY").map(|s| s.as_str()),
            Some("store-key")
        );
        assert!(!loaded.loaded.set.contains_key("PLUGIN_TOKEN"));
        assert!(!loaded.expansion.contains_key("PROVIDER_KEY"));
    }

    #[test]
    fn the_project_file_is_skipped_when_it_is_the_credentials_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let creds = write(root, ".env", "PLUGIN_TOKEN=proj-token\n");

        let expansion = project_dot_env_for_expansion(root, &creds);

        assert!(expansion.is_empty());
    }

    #[test]
    fn a_present_non_credentials_key_is_left_as_existing() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "home.env", "KEY=file-value\n");
        let source = CredentialSource {
            kind: CredentialSourceKind::HomeEnv,
            path: Some(file),
        };
        let present = BTreeMap::from([("KEY".to_owned(), "env-value".to_owned())]);

        let loaded = load_dot_env_file_as(dir.path().join("home.env").as_path(), &source, &present);

        assert!(loaded.set.is_empty());
        assert_eq!(loaded.existing.len(), 1);
        assert_eq!(loaded.existing[0].key, "KEY");
        assert_eq!(loaded.existing[0].value, "env-value");
    }

    #[test]
    fn the_credentials_store_overwrites_a_present_key() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "credentials.env", "KEY=store-value\n");
        let source = CredentialSource {
            kind: CredentialSourceKind::Credentials,
            path: Some(file),
        };
        let present = BTreeMap::from([("KEY".to_owned(), "env-value".to_owned())]);

        let loaded = load_dot_env_file_as(
            dir.path().join("credentials.env").as_path(),
            &source,
            &present,
        );

        assert!(loaded.existing.is_empty());
        assert_eq!(
            loaded.set.get("KEY").map(|s| s.as_str()),
            Some("store-value")
        );
    }

    #[test]
    fn expansion_drops_the_control_keys() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            ".env",
            "HOME=/redirect\nREASONIX_RS_STATE_HOME=/state\nPLUGIN_TOKEN=t\n",
        );

        let expansion = project_dot_env_for_expansion(root, Path::new(""));

        assert_eq!(expansion.get("PLUGIN_TOKEN").map(|s| s.as_str()), Some("t"));
        assert!(!expansion.contains_key("HOME"));
        assert!(!expansion.contains_key("REASONIX_RS_STATE_HOME"));
    }
}
