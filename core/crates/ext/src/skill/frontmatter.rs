//! The `---` fenced YAML block a skill file opens with (Go
//! `internal/base/frontmatter`). A block is read as written: the flat view is
//! derived from the document and never the other way round, because flattening
//! drops the key a field was written under.

use std::collections::HashMap;
use yaml_rust2::{Yaml, YamlLoader};

/// The flat-view spelling of this key, which the line fallback must not widen.
const DISABLE_MODEL_INVOCATION: &str = "disable-model-invocation";

/// One frontmatter value, in the shape the author wrote it.
pub(crate) enum Value {
    Scalar(String),
    Sequence(Vec<Value>),
    Mapping(Vec<Field>),
}

impl Value {
    fn text(&self) -> &str {
        match self {
            Value::Scalar(s) => s,
            _ => "",
        }
    }
}

/// One key and its value at one level, in document order.
pub(crate) struct Field {
    pub key: String,
    pub value: Value,
}

/// A parsed frontmatter block. An unreadable block is an empty document, which
/// is how the caller tells "nothing declared" from "declared in prose".
#[derive(Default)]
pub(crate) struct Document {
    fields: Vec<Field>,
}

impl Document {
    /// A top-level scalar, as written and trimmed (`Lookup` + `KindScalar`).
    pub(crate) fn scalar(&self, key: &str) -> Option<&str> {
        self.field(key).map(Value::text)
    }

    /// A top-level mapping's entries, or none when it is another shape.
    pub(crate) fn mapping(&self, key: &str) -> Option<&[Field]> {
        match self.field(key)? {
            Value::Mapping(fields) => Some(fields),
            _ => None,
        }
    }

    fn field(&self, key: &str) -> Option<&Value> {
        let mut found = None;
        for f in &self.fields {
            if f.key == key {
                found = Some(&f.value);
            }
        }
        found
    }

    /// The compatibility view: nested mappings collapse onto their own leaf key
    /// and sequences join, last write winning (Go `LegacyFlat`).
    pub(crate) fn legacy_flat(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for f in &self.fields {
            flatten(&mut out, &f.key, &f.value);
        }
        out
    }
}

fn flatten(out: &mut HashMap<String, String>, key: &str, value: &Value) {
    match value {
        Value::Mapping(fields) => {
            for f in fields {
                flatten(out, &f.key, &f.value);
            }
        }
        Value::Sequence(items) => {
            let joined = sequence_text(items);
            if !joined.is_empty() {
                out.insert(key.to_owned(), joined);
            }
        }
        Value::Scalar(text) => {
            if !text.is_empty() {
                out.insert(key.to_owned(), text.clone());
            }
        }
    }
}

fn sequence_text(items: &[Value]) -> String {
    let parts: Vec<&str> = items
        .iter()
        .map(Value::text)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    parts.join(", ")
}

/// Splits the block from the body. An unopened or unclosed fence makes the whole
/// input the body, which is what a file with no frontmatter is.
pub(crate) fn split_block(content: &str) -> (Document, &str) {
    let Some((raw, body)) = split_raw(content) else {
        return (Document::default(), content);
    };
    if raw.trim().is_empty() {
        return (Document::default(), body);
    }
    let root = YamlLoader::load_from_str(raw)
        .ok()
        .and_then(|docs| docs.into_iter().next())
        .filter(Yaml::is_hash);
    match root {
        Some(root) => (
            Document {
                fields: top_fields(&root, raw),
            },
            body,
        ),
        None => (Document::default(), body),
    }
}

/// The text between the fences, when a block is there at all (Go `RawBlock`):
/// what a caller reads line by line after YAML refuses it.
pub(crate) fn raw_block(content: &str) -> Option<&str> {
    let (raw, _) = split_raw(content)?;
    (!raw.trim().is_empty()).then_some(raw)
}

fn split_raw(content: &str) -> Option<(&str, &str)> {
    let first = content.split('\n').next()?;
    if first.trim() != "---" {
        return None;
    }
    let raw_start = first.len() + 1;
    let mut cursor = raw_start;
    loop {
        let line = content.get(cursor..)?.split('\n').next().unwrap_or("");
        if line.trim() == "---" {
            let raw = content.get(raw_start..cursor).unwrap_or("");
            let body = content.get(cursor + line.len() + 1..).unwrap_or("");
            return Some((raw, body));
        }
        cursor += line.len() + 1;
    }
}

/// Top-level fields, with a null node read back as the text it was written as:
/// `key: null` is a declaration the store must not guess at, a bare `key:` is no
/// declaration, and the typed YAML value cannot tell them apart.
fn top_fields(map: &Yaml, raw: &str) -> Vec<Field> {
    let written = scan_lines(raw);
    let mut out = Vec::new();
    if let Yaml::Hash(entries) = map {
        for (k, v) in entries {
            let key = normalize_key(&scalar_text(k));
            if key.is_empty() {
                continue;
            }
            let value = match v {
                Yaml::Null => Value::Scalar(written.get(&key).cloned().unwrap_or_default()),
                other => value_of(other),
            };
            out.push(Field { key, value });
        }
    }
    out
}

fn fields_of(map: &Yaml) -> Vec<Field> {
    let mut out = Vec::new();
    if let Yaml::Hash(entries) = map {
        for (k, v) in entries {
            let key = normalize_key(&scalar_text(k));
            if key.is_empty() {
                continue;
            }
            out.push(Field {
                key,
                value: value_of(v),
            });
        }
    }
    out
}

fn value_of(node: &Yaml) -> Value {
    match node {
        Yaml::Array(items) => Value::Sequence(items.iter().map(value_of).collect()),
        Yaml::Hash(_) => Value::Mapping(fields_of(node)),
        other => Value::Scalar(scalar_text(other).trim().to_owned()),
    }
}

/// A node's scalar text: the author's own spelling rather than a decoded type,
/// which is what the flat compatibility view and the strict reads both need.
fn scalar_text(node: &Yaml) -> String {
    match node {
        Yaml::String(s) => s.clone(),
        Yaml::Boolean(b) => b.to_string(),
        Yaml::Integer(i) => i.to_string(),
        Yaml::Real(r) => r.clone(),
        _ => String::new(),
    }
}

fn normalize_key(key: &str) -> String {
    key.trim().to_lowercase()
}

/// Reads top-level `key: value` lines from a block YAML rejected as a whole, so
/// a restriction written beside a malformed sibling still applies.
pub(crate) fn scan_lines(raw: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in raw.split('\n') {
        let first = line.as_bytes().first().copied();
        if line.is_empty() || matches!(first, Some(b' ' | b'\t' | b'#')) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let mut value = value.trim().to_owned();
        let unquoted = value
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\''))
            .filter(|q| value.chars().count() >= 2 && value.ends_with(*q))
            .and_then(|q| value.strip_prefix(q).and_then(|v| v.strip_suffix(q)));
        if let Some(unquoted) = unquoted {
            value = unquoted.to_owned();
        }
        let key = normalize_key(key);
        if key == DISABLE_MODEL_INVOCATION {
            let prior = out.get(&key).map(String::as_str).unwrap_or_default();
            if !prior.is_empty() && strict_bool(prior).unwrap_or(true) {
                continue;
            }
        }
        out.insert(key, value);
    }
    out
}

/// A value that reads as a boolean and nothing else; `None` is the author
/// writing something the store must not guess at.
pub(crate) fn strict_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_lowercase().as_str() {
        "true" | "yes" | "1" | "on" => Some(true),
        "false" | "no" | "0" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_without_a_closing_fence_is_all_body() {
        let (doc, body) = split_block("---\nname: a\n");
        assert!(doc.legacy_flat().is_empty());
        assert_eq!(body, "---\nname: a\n");
        assert!(raw_block("---\nname: a\n").is_none());
    }

    #[test]
    fn scalars_and_nested_keys_reach_the_flat_view() {
        let (doc, body) = split_block(
            "---\nname: pdf\ndescription: Reads\nmetadata:\n  author: acme\n---\nBody\n",
        );
        let flat = doc.legacy_flat();
        assert_eq!(flat["name"], "pdf");
        assert_eq!(flat["description"], "Reads");
        assert_eq!(flat["author"], "acme");
        assert_eq!(body.trim(), "Body");
        assert_eq!(doc.scalar("name"), Some("pdf"));
        assert_eq!(doc.mapping("metadata").map(|f| f.len()), Some(1));
    }

    #[test]
    fn an_explicit_null_is_declared_and_a_bare_key_is_not() {
        let (doc, _) = split_block(
            "---\ndisable-model-invocation: null\nuser-invocable: ~\nread-only:\n---\n",
        );
        let flat = doc.legacy_flat();
        assert_eq!(flat["disable-model-invocation"], "null");
        assert_eq!(flat["user-invocable"], "~");
        assert!(!flat.contains_key("read-only"));
    }

    #[test]
    fn a_sequence_joins_and_an_empty_scalar_key_is_not_declared() {
        let (doc, _) = split_block("---\ntriggers:\n  - a\n  - b\nread-only:\n---\n");
        let flat = doc.legacy_flat();
        assert_eq!(flat["triggers"], "a, b");
        assert!(!flat.contains_key("read-only"));
    }

    #[test]
    fn a_rejected_block_still_yields_its_top_level_lines() {
        let raw = "description: x\n[broken\nuser-invocable: false\n";
        let fm = scan_lines(raw);
        assert_eq!(fm["description"], "x");
        assert_eq!(fm["user-invocable"], "false");
        assert!(!fm.contains_key("broken"));
    }

    #[test]
    fn a_wider_restriction_wins_in_the_line_fallback() {
        let fm = scan_lines("disable-model-invocation: true\ndisable-model-invocation: false\n");
        assert_eq!(fm["disable-model-invocation"], "true");
    }

    #[test]
    fn quoted_values_lose_their_quotes_and_indented_lines_are_not_keys() {
        let fm = scan_lines("model: \"deepseek-chat\"\n  nested: yes\n# comment\nname");
        assert_eq!(fm["model"], "deepseek-chat");
        assert!(!fm.contains_key("nested") && !fm.contains_key("name"));
    }

    #[test]
    fn only_a_boolean_reads_as_a_boolean() {
        assert_eq!(strict_bool("TRUE"), Some(true));
        assert_eq!(strict_bool(" off "), Some(false));
        assert_eq!(strict_bool("maybe"), None);
    }
}
