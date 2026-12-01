//! MCP elicitation: a server asking the person for a value mid-call (§24;
//! Go `elicit.go`, `elicit_url.go`).
//!
//! The form is the server's words and the schema is its claim, so both are
//! read as untrusted input: every cap is a refusal rather than a trim, because
//! a card that silently drops half a message asks the person to consent to
//! something nobody showed them. What comes back is validated against the
//! parsed schema, never against what the server said it should be.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Deserializer;
use serde::de::{self, MapAccess, Visitor};
use serde_json::Value;

/// The server-initiated request this client answers.
pub const ELICIT_METHOD: &str = "elicitation/create";
/// How often one form is put back in front of the person with the reason the
/// last answer was refused.
pub const ELICIT_ATTEMPTS: usize = 3;
/// Past these the request is refused. The text caps keep a server's words from
/// crowding the host's own warning off the card.
pub const ELICIT_MAX_FIELDS: usize = 32;
pub const ELICIT_MAX_MESSAGE: usize = 2_000;
pub const ELICIT_MAX_LABEL: usize = 200;
pub const ELICIT_MAX_CHOICES: usize = 64;
/// The description budget is four label widths, as the Go gate counts it.
pub const ELICIT_MAX_DESCRIPTION: usize = ELICIT_MAX_LABEL * 4;
/// Past this, a float64 no longer names an integer exactly.
pub const MAX_EXACT_INTEGER: i64 = 1 << 53;
/// URL-mode bound, in bytes.
pub const ELICIT_MAX_URL_BYTES: usize = 8_192;
pub const BOOL_YES: &str = "Yes";
pub const BOOL_NO: &str = "No";

/// Which part of the request this client cannot render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BadElicitation {
    /// The params were not the object the method promises.
    Params,
    /// A mode this client never declared.
    Mode {
        mode: String,
    },
    MessageTooLong,
    Properties,
    FieldNoItems {
        field: String,
    },
    FieldNoChoices {
        field: String,
    },
    FieldType {
        field: String,
        kind: String,
    },
    FieldLabels {
        field: String,
    },
}

impl std::fmt::Display for BadElicitation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Params => f.write_str("unsupported elicitation request"),
            Self::Mode { mode } => write!(f, "unsupported elicitation request: mode {mode:?}"),
            Self::MessageTooLong => {
                f.write_str("unsupported elicitation request: message too long")
            }
            Self::Properties => f.write_str("unsupported elicitation request: properties"),
            Self::FieldNoItems { field } => write!(
                f,
                "unsupported elicitation request: field {field:?} has no items"
            ),
            Self::FieldNoChoices { field } => write!(
                f,
                "unsupported elicitation request: field {field:?} offers no choices"
            ),
            Self::FieldType { field, kind } => write!(
                f,
                "unsupported elicitation request: field {field:?} has type {kind:?}"
            ),
            Self::FieldLabels { field } => write!(
                f,
                "unsupported elicitation request: field {field:?} has choices or labels this form cannot show"
            ),
        }
    }
}

/// Why an elicitation produced no answer at all, as opposed to a decline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ElicitFailure {
    /// The request was not renderable; the wire answers -32602.
    Bad(BadElicitation),
    /// Any other stop; the wire answers -32603.
    Other(String),
}

impl std::fmt::Display for ElicitFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bad(bad) => write!(f, "{bad}"),
            Self::Other(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for ElicitFailure {}

/// One field the person is asked to fill.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElicitProp {
    pub name: String,
    pub title: String,
    pub description: String,
    /// `string`, `number`, `integer`, `boolean`; an array becomes a multi string.
    pub kind: String,
    pub format: String,
    pub values: Vec<String>,
    pub labels: Vec<String>,
    pub multi: bool,
    pub required: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub min_length: Option<i64>,
    pub max_length: Option<i64>,
    /// The schema's default, rendered the way the person would give it.
    pub defaults: Vec<String>,
}

/// The card the person is shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElicitRequest {
    pub source: String,
    pub message: String,
    pub note: String,
    pub url: String,
    pub fields: Vec<ElicitField>,
}

/// One row of that card.
#[derive(Clone, Debug, PartialEq)]
pub struct ElicitField {
    pub name: String,
    pub title: String,
    pub description: String,
    pub choices: Vec<String>,
    pub multi: bool,
    pub default: Vec<String>,
}

/// What the person answered.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElicitReply {
    pub declined: bool,
    /// `accept` or `cancel`; URL mode passes it through.
    pub action: String,
    pub values: BTreeMap<String, Vec<String>>,
}

/// Why nobody answered. The caller turns this into `action: cancel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElicitStop;

/// The host side of one elicitation: the card, and the answer or its absence.
pub trait Elicit: Send + Sync {
    fn elicit(&self, request: &ElicitRequest) -> Result<ElicitReply, ElicitStop>;
}

/// Reads a request's params into the form it describes.
///
/// Field order is the order the server wrote the properties in, which is the
/// order the person should meet the fields in.
pub fn parse_elicitation(params: &Value) -> Result<(String, Vec<ElicitProp>), BadElicitation> {
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    check_mode_and_message(params, &message)?;
    let schema = params.get("requestedSchema");
    let names = match schema.and_then(|s| s.get("properties")) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        Some(_) => return Err(BadElicitation::Properties),
    };
    finish_properties(message, schema, names)
}

/// Reads the `properties` bytes directly, so a key the server wrote twice is
/// refused rather than silently collapsing into the last write.
pub fn parse_elicitation_properties(
    params: &Value,
    properties: &str,
) -> Result<(String, Vec<ElicitProp>), BadElicitation> {
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    check_mode_and_message(params, &message)?;
    let names = serde_json::Deserializer::from_str(properties)
        .deserialize_any(OrderedProperties)
        .map_err(|_| BadElicitation::Properties)?;
    finish_properties(message, params.get("requestedSchema"), names)
}

fn check_mode_and_message(params: &Value, message: &str) -> Result<(), BadElicitation> {
    let mode = params.get("mode").and_then(Value::as_str).unwrap_or("");
    if !mode.is_empty() && mode != "form" {
        return Err(BadElicitation::Mode {
            mode: mode.to_string(),
        });
    }
    if message.chars().count() > ELICIT_MAX_MESSAGE {
        return Err(BadElicitation::MessageTooLong);
    }
    Ok(())
}

fn finish_properties(
    message: String,
    schema: Option<&Value>,
    names: Vec<(String, Value)>,
) -> Result<(String, Vec<ElicitProp>), BadElicitation> {
    if names.len() > ELICIT_MAX_FIELDS {
        return Err(BadElicitation::Properties);
    }
    let required: Vec<&str> = schema
        .and_then(|s| s.get("required"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<&str>>()
        })
        .unwrap_or_default();
    let mut props = Vec::with_capacity(names.len());
    for (name, raw) in names {
        let mut prop = parse_elicit_prop(&name, &raw)?;
        prop.required = required.iter().any(|want| *want == name);
        props.push(prop);
    }
    Ok((message, props))
}

struct OrderedProperties;

impl<'de> Visitor<'de> for OrderedProperties {
    type Value = Vec<(String, Value)>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out: Vec<(String, Value)> = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            if out.iter().any(|(known, _)| *known == key) {
                return Err(de::Error::custom("duplicate property key"));
            }
            out.push((key, map.next_value::<Value>()?));
        }
        Ok(out)
    }
}

fn parse_elicit_prop(name: &str, raw: &Value) -> Result<ElicitProp, BadElicitation> {
    let kind = raw.get("type").and_then(Value::as_str).unwrap_or("");
    let mut prop = ElicitProp {
        name: name.to_string(),
        title: raw
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        description: raw
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        kind: kind.to_string(),
        format: raw
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        values: Vec::new(),
        labels: Vec::new(),
        multi: false,
        required: false,
        min: raw.get("minimum").and_then(Value::as_f64),
        max: raw.get("maximum").and_then(Value::as_f64),
        min_length: raw.get("minLength").and_then(Value::as_i64),
        max_length: raw.get("maxLength").and_then(Value::as_i64),
        defaults: Vec::new(),
    };
    match kind {
        "string" => {
            let (values, labels) = choices(
                raw.get("enum").and_then(string_list).as_deref(),
                raw.get("enumNames").and_then(string_list).as_deref(),
                raw.get("oneOf").and_then(titled_list).as_deref(),
            );
            prop.values = values;
            prop.labels = labels;
        }
        "number" | "integer" => {}
        "boolean" => {
            prop.values = vec!["true".to_string(), "false".to_string()];
            prop.labels = vec![BOOL_YES.to_string(), BOOL_NO.to_string()];
        }
        "array" => {
            let Some(items) = raw.get("items") else {
                return Err(BadElicitation::FieldNoItems {
                    field: name.to_string(),
                });
            };
            prop.kind = "string".to_string();
            prop.multi = true;
            let (values, labels) = choices(
                items.get("enum").and_then(string_list).as_deref(),
                None,
                items.get("anyOf").and_then(titled_list).as_deref(),
            );
            if values.is_empty() {
                return Err(BadElicitation::FieldNoChoices {
                    field: name.to_string(),
                });
            }
            prop.values = values;
            prop.labels = labels;
        }
        other => {
            return Err(BadElicitation::FieldType {
                field: name.to_string(),
                kind: other.to_string(),
            });
        }
    }
    let mut shown: Vec<&str> = vec![name, &prop.title];
    shown.extend(prop.labels.iter().map(String::as_str));
    if !labels_fit(&shown)
        || prop.description.chars().count() > ELICIT_MAX_DESCRIPTION
        || prop.labels.len() > ELICIT_MAX_CHOICES
        || !labels_are_unique(&prop.labels)
    {
        return Err(BadElicitation::FieldLabels {
            field: name.to_string(),
        });
    }
    prop.defaults = given(&prop.values, &prop.labels, raw.get("default"));
    Ok(prop)
}

fn string_list(value: &Value) -> Option<Vec<String>> {
    value.as_array().map(|items| {
        items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    })
}

fn titled_list(value: &Value) -> Option<Vec<(String, String)>> {
    value.as_array().map(|items| {
        items
            .iter()
            .map(|item| {
                (
                    item.get("const")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    item.get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                )
            })
            .collect()
    })
}

/// A titled option wins over the bare enum; an enum name fills in only when the
/// server wrote one for that index.
fn choices(
    enum_values: Option<&[String]>,
    enum_names: Option<&[String]>,
    titled: Option<&[(String, String)]>,
) -> (Vec<String>, Vec<String>) {
    if let Some(options) = titled {
        let values: Vec<String> = options.iter().map(|(value, _)| value.clone()).collect();
        let labels: Vec<String> = options
            .iter()
            .map(|(value, title)| named(title, value))
            .collect();
        return (values, labels);
    }
    let values = enum_values.unwrap_or_default();
    let names = enum_names.unwrap_or_default();
    let labels: Vec<String> = values
        .iter()
        .enumerate()
        .map(|(index, value)| match names.get(index) {
            Some(title) if !title.is_empty() => title.clone(),
            _ => value.clone(),
        })
        .collect();
    (values.to_vec(), labels)
}

fn named(title: &str, fallback: &str) -> String {
    if title.is_empty() {
        fallback.to_string()
    } else {
        title.to_string()
    }
}

fn labels_fit(labels: &[&str]) -> bool {
    labels
        .iter()
        .all(|label| label.chars().count() <= ELICIT_MAX_LABEL)
}

fn labels_are_unique(labels: &[String]) -> bool {
    let mut sorted: Vec<&String> = labels.iter().collect();
    sorted.sort();
    let before = sorted.len();
    sorted.dedup();
    sorted.len() == before
}

/// The schema's default, rendered the way the person would give it: a choice by
/// its label, a number or text as typed. A default the field cannot hold is none.
fn given(values: &[String], labels: &[String], raw: Option<&Value>) -> Vec<String> {
    let Some(raw) = raw.filter(|value| !value.is_null()) else {
        return Vec::new();
    };
    let typed: Vec<String> = match raw {
        Value::String(text) => vec![text.clone()],
        Value::Bool(flag) => vec![flag.to_string()],
        Value::Number(number) => vec![format_number(number)],
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    if values.is_empty() {
        return typed;
    }
    typed
        .iter()
        .filter_map(|value| {
            values
                .iter()
                .position(|candidate| candidate == value)
                .map(|index| labels[index].clone())
        })
        .collect()
}

fn format_number(number: &serde_json::Number) -> String {
    if let Some(integer) = number.as_i64() {
        return integer.to_string();
    }
    match number.as_f64() {
        Some(float) => float.to_string(),
        None => number.to_string(),
    }
}

/// Every field that does not satisfy the schema, named.
pub fn elicit_content(
    props: &[ElicitProp],
    given: &BTreeMap<String, Vec<String>>,
) -> (Value, Vec<String>) {
    let mut content = serde_json::Map::new();
    let mut problems: Vec<String> = Vec::new();
    for prop in props {
        let raw = given.get(&prop.name).cloned().unwrap_or_default();
        if raw.is_empty() || (raw.len() == 1 && raw[0].trim().is_empty()) {
            if prop.required {
                problems.push(format!("{:?} is required", named(&prop.title, &prop.name)));
            }
            continue;
        }
        match prop_value(prop, &raw) {
            Ok(value) => {
                content.insert(prop.name.clone(), value);
            }
            Err(problem) => {
                problems.push(format!("{:?}: {problem}", named(&prop.title, &prop.name)))
            }
        }
    }
    (Value::Object(content), problems)
}

fn prop_value(prop: &ElicitProp, raw: &[String]) -> Result<Value, String> {
    if !prop.values.is_empty() {
        let mut picked: Vec<&String> = Vec::with_capacity(raw.len());
        for want in raw {
            let Some(index) = prop.labels.iter().position(|label| label == want) else {
                return Err(format!("{want:?} is not one of the choices"));
            };
            picked.push(&prop.values[index]);
        }
        if prop.multi {
            return Ok(Value::Array(
                picked
                    .into_iter()
                    .map(|value| Value::String(value.clone()))
                    .collect(),
            ));
        }
        let first = picked[0].clone();
        if prop.kind == "boolean" {
            return Ok(Value::Bool(first == "true"));
        }
        return Ok(Value::String(first));
    }
    let text = raw[0].trim();
    match prop.kind.as_str() {
        "integer" => {
            // Parsed exactly: through a float, 2^53+1 arrives as a different number.
            let Ok(parsed) = text.parse::<i64>() else {
                return Err("not a whole number this form can carry".to_string());
            };
            if !(-MAX_EXACT_INTEGER..=MAX_EXACT_INTEGER).contains(&parsed) {
                return Err("not a whole number this form can carry".to_string());
            }
            if (prop.min.is_some_and(|min| (parsed as f64) < min))
                || (prop.max.is_some_and(|max| parsed as f64 > max))
            {
                return Err("out of range".to_string());
            }
            Ok(Value::from(parsed))
        }
        "number" => {
            let Ok(parsed) = text.parse::<f64>() else {
                return Err("not a number".to_string());
            };
            if !parsed.is_finite() {
                return Err("not a number".to_string());
            }
            if (prop.min.is_some_and(|min| parsed < min))
                || prop.max.is_some_and(|max| parsed > max)
            {
                return Err("out of range".to_string());
            }
            Ok(Value::from(parsed))
        }
        _ => {
            let length = text.chars().count();
            if (prop.min_length.is_some_and(|min| length < min as usize))
                || (prop.max_length.is_some_and(|max| length > max as usize))
            {
                return Err("wrong length".to_string());
            }
            if !format_holds(&prop.format, text) {
                return Err(format!("not a valid {}", prop.format));
            }
            Ok(Value::String(text.to_string()))
        }
    }
}

/// Whether a value carries the format the field declared.
pub fn format_holds(format: &str, value: &str) -> bool {
    match format {
        "email" => holds_email(value),
        "uri" => has_scheme(value),
        "date" => chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok(),
        "date-time" => chrono::DateTime::parse_from_rfc3339(value).is_ok(),
        _ => true,
    }
}

fn holds_email(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || value.matches('@').count() != 1 {
        return false;
    }
    let clean = |ch: char| !ch.is_whitespace() && !ch.is_control();
    local.chars().all(|ch| clean(ch) && ch != '@')
        && domain.chars().all(clean)
        && !domain.starts_with('-')
        && !domain.ends_with('-')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

fn has_scheme(value: &str) -> bool {
    let Some(colon) = value.find(':') else {
        return false;
    };
    let scheme = &value[..colon];
    let mut chars = scheme.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-'))
}

/// The card, then the answer, up to `ELICIT_ATTEMPTS` times.
///
/// Nobody to ask, or a decline, is `decline`; a stopped turn or a prompt that
/// timed out is `cancel`. Problems do not end the exchange: they become the
/// note, and the person's entries become the new defaults.
pub fn elicit(
    elicitor: Option<&dyn Elicit>,
    server: &str,
    params: &Value,
) -> Result<Value, ElicitFailure> {
    let mode = params.get("mode").and_then(Value::as_str).unwrap_or("");
    if mode == "url" {
        return elicit_url(elicitor, server, params);
    }
    let (message, props) = parse_elicitation(params).map_err(ElicitFailure::Bad)?;
    let Some(elicitor) = elicitor else {
        return Ok(serde_json::json!({"action": "decline"}));
    };
    let mut request = build_request(server, &message, &props);
    let mut last: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for _ in 0..ELICIT_ATTEMPTS {
        let Ok(reply) = elicitor.elicit(&request) else {
            return Ok(serde_json::json!({"action": "cancel"}));
        };
        if reply.declined {
            return Ok(serde_json::json!({"action": "decline"}));
        }
        let (content, problems) = elicit_content(&props, &reply.values);
        if problems.is_empty() {
            return Ok(serde_json::json!({"action": "accept", "content": content}));
        }
        request.note = problems.join("; ");
        for field in &mut request.fields {
            if let Some(entries) = reply.values.get(&field.name) {
                field.default = entries.clone();
            }
        }
        last = reply.values;
    }
    let _ = last;
    Ok(serde_json::json!({"action": "cancel"}))
}

fn build_request(server: &str, message: &str, props: &[ElicitProp]) -> ElicitRequest {
    ElicitRequest {
        source: server.to_string(),
        message: message.to_string(),
        note: String::new(),
        url: String::new(),
        fields: props
            .iter()
            .map(|prop| {
                let title = named(&prop.title, &prop.name);
                let description = if prop.description.is_empty() {
                    title.clone()
                } else {
                    prop.description.clone()
                };
                ElicitField {
                    name: prop.name.clone(),
                    title,
                    description,
                    choices: prop.labels.clone(),
                    multi: prop.multi,
                    default: prop.defaults.clone(),
                }
            })
            .collect(),
    }
}

/// URL mode: the server points at a page and the person goes there. Only
/// `accept` and `cancel` pass through; anything else is a decline.
pub fn elicit_url(
    elicitor: Option<&dyn Elicit>,
    server: &str,
    params: &Value,
) -> Result<Value, ElicitFailure> {
    let message = match params.get("message") {
        Some(Value::String(message)) => message.clone(),
        _ => {
            return Err(ElicitFailure::Bad(BadElicitation::Params));
        }
    };
    if message.chars().count() > ELICIT_MAX_MESSAGE
        || params
            .get("requestedSchema")
            .is_some_and(|schema| !schema.is_null())
    {
        return Err(ElicitFailure::Bad(BadElicitation::MessageTooLong));
    }
    let url = params.get("url").and_then(Value::as_str).unwrap_or("");
    if !valid_elicit_url(url) {
        return Err(ElicitFailure::Bad(BadElicitation::Params));
    }
    let Some(elicitor) = elicitor else {
        return Ok(serde_json::json!({"action": "decline"}));
    };
    let request = ElicitRequest {
        source: server.to_string(),
        message,
        url: url.to_string(),
        ..Default::default()
    };
    let Ok(reply) = elicitor.elicit(&request) else {
        return Ok(serde_json::json!({"action": "cancel"}));
    };
    let action = if !reply.declined && (reply.action == "accept" || reply.action == "cancel") {
        reply.action.clone()
    } else {
        "decline".to_string()
    };
    Ok(serde_json::json!({"action": action}))
}

/// Whether a server may point the person at this address.
///
/// The length and character gates run before the parse: an address carrying a
/// control or format character is refused even when a parser would accept it,
/// because it is what a card would render, not what a parser would read.
pub fn valid_elicit_url(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > ELICIT_MAX_URL_BYTES {
        return false;
    }
    if raw
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || is_format_char(ch))
    {
        return false;
    }
    let Some(rest) = has_http_scheme(raw) else {
        return false;
    };
    !rest.starts_with('@') && authority_of(rest).is_some_and(|host| !host.is_empty())
}

fn is_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{00ad}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}'
    )
}

fn has_http_scheme(raw: &str) -> Option<&str> {
    let colon = raw.find(':')?;
    let scheme = &raw[..colon];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    raw.get(colon + 1..)
        .filter(|rest| !rest.starts_with("//") || rest.len() > 2)
}

fn authority_of(after_scheme: &str) -> Option<&str> {
    let rest = after_scheme.strip_prefix("//").unwrap_or(after_scheme);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = match authority.rfind('@') {
        Some(at) => {
            if authority[..at].is_empty() {
                return None;
            }
            &authority[at + 1..]
        }
        None => authority,
    };
    if host.is_empty() {
        return None;
    }
    // A userinfo the server wrote is refused outright: it would carry a secret
    // into a card that shows the address.
    Some(if authority.contains('@') { "" } else { host })
}

/// The server-initiated request answered as a JSON-RPC reply.
///
/// A form this client cannot render is the server's bad request (-32602); any
/// other stop is this client's own failure (-32603).
pub fn elicitation_reply(id: Value, result: Result<Value, ElicitFailure>) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("jsonrpc".to_string(), Value::String("2.0".to_string()));
    out.insert("id".to_string(), id);
    match result {
        Ok(result) => {
            out.insert("result".to_string(), result);
        }
        Err(ElicitFailure::Bad(bad)) => {
            out.insert(
                "error".to_string(),
                serde_json::json!({"code": -32602, "message": bad.to_string()}),
            );
        }
        Err(ElicitFailure::Other(_)) => {
            out.insert(
                "error".to_string(),
                serde_json::json!({"code": -32603, "message": "elicitation failed"}),
            );
        }
    }
    Value::Object(out)
}

/// Routes a server's forms to the call whose person is watching.
///
/// On a transport whose requests arrive unattached to any call, the most recent
/// in-flight call is the one a person is looking at. ONE form is open at a time:
/// a server asking again meanwhile finds no elicitor, which is a decline, not a
/// queue.
#[derive(Default)]
pub struct ElicitRouter {
    state: Mutex<Vec<(u64, Arc<dyn Elicit>)>>,
    next_id: Mutex<u64>,
    open: AtomicBool,
}

/// Removes one call from the router when the call ends.
pub struct ElicitRegistration {
    router: Arc<ElicitRouter>,
    id: u64,
}

/// Reopens the router once the form is answered.
pub struct ElicitClaim {
    router: Arc<ElicitRouter>,
}

impl Drop for ElicitClaim {
    fn drop(&mut self) {
        self.router.open.store(false, Ordering::SeqCst);
    }
}

impl ElicitRouter {
    pub fn new_arc() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Records one in-flight call. A call with no elicitor behind it is
    /// registered and simply never claimed.
    pub fn register(self: &Arc<Self>, elicitor: Option<Arc<dyn Elicit>>) -> ElicitRegistration {
        let mut next = self.next_id.lock().expect("router id mutex");
        *next += 1;
        let id = *next;
        drop(next);
        if let Some(elicitor) = elicitor {
            self.state
                .lock()
                .expect("router state mutex")
                .push((id, elicitor));
        }
        ElicitRegistration {
            router: self.clone(),
            id,
        }
    }

    /// The most recent call with a person behind it, or nothing when a form is
    /// already open.
    pub fn claim(self: &Arc<Self>) -> Option<(Arc<dyn Elicit>, ElicitClaim)> {
        if self.open.swap(true, Ordering::SeqCst) {
            return None;
        }
        let found = self
            .state
            .lock()
            .expect("router state mutex")
            .iter()
            .rev()
            .map(|(_, elicitor)| elicitor.clone())
            .next();
        found.map(|elicitor| {
            (
                elicitor,
                ElicitClaim {
                    router: self.clone(),
                },
            )
        })
    }

    pub fn in_flight(&self) -> usize {
        self.state.lock().expect("router state mutex").len()
    }
}

impl Drop for ElicitRegistration {
    fn drop(&mut self) {
        let mut state = self.router.state.lock().expect("router state mutex");
        state.retain(|(id, _)| *id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Default)]
    struct Answering {
        replies: Mutex<Vec<ElicitReply>>,
    }

    impl Elicit for Answering {
        fn elicit(&self, _request: &ElicitRequest) -> Result<ElicitReply, ElicitStop> {
            self.replies
                .lock()
                .expect("replies mutex")
                .pop()
                .ok_or(ElicitStop)
        }
    }

    #[test]
    fn a_form_is_capped_before_it_is_rendered() {
        let long = "é".repeat(2_001);
        assert_eq!(
            parse_elicitation(&json!({"message": long})),
            Err(BadElicitation::MessageTooLong)
        );
        let ok = "é".repeat(2_000);
        assert!(parse_elicitation(&json!({"message": ok})).is_ok());
    }

    #[test]
    fn an_undeclared_mode_is_refused_as_the_servers_bad_request() {
        assert_eq!(
            parse_elicitation(&json!({"mode": "ask"})),
            Err(BadElicitation::Mode {
                mode: "ask".to_string()
            })
        );
        assert!(parse_elicitation(&json!({"mode": "form"})).is_ok());
        assert!(parse_elicitation(&json!({})).is_ok());
    }

    #[test]
    fn a_nested_or_unknown_field_type_refuses_the_whole_form() {
        assert_eq!(
            parse_elicitation(
                &json!({"requestedSchema": {"properties": {"a": {"type": "object"}}}})
            ),
            Err(BadElicitation::FieldType {
                field: "a".to_string(),
                kind: "object".to_string()
            })
        );
        assert_eq!(
            parse_elicitation(
                &json!({"requestedSchema": {"properties": {"a": {"type": "array"}}}})
            ),
            Err(BadElicitation::FieldNoItems {
                field: "a".to_string()
            })
        );
        assert_eq!(
            parse_elicitation(
                &json!({"requestedSchema": {"properties": {"a": {"type": "array", "items": {}}}}})
            ),
            Err(BadElicitation::FieldNoChoices {
                field: "a".to_string()
            })
        );
    }

    #[test]
    fn the_fields_keep_the_order_the_server_wrote_them_in() {
        let (_message, props) = parse_elicitation_properties(
            &json!({}),
            r#"{"z": {"type":"string"}, "a": {"type":"string"}, "m": {"type":"string"}}"#,
        )
        .expect("ordered");
        assert_eq!(
            props
                .iter()
                .map(|prop| prop.name.clone())
                .collect::<Vec<_>>(),
            vec!["z", "a", "m"]
        );
        assert!(
            parse_elicitation_properties(
                &json!({}),
                r#"{"a": {"type":"string"}, "a": {"type":"string"}}"#
            )
            .is_err(),
            "a repeated key would silently ask one field twice"
        );
    }

    #[test]
    fn a_default_is_rendered_the_way_the_person_would_give_it() {
        let parsed = parse_elicitation(&json!({
            "requestedSchema": {"properties": {"pick": {"type": "string", "enum": ["one","two"], "enumNames": ["First","Second"], "default": "two"}}}
        }))
        .expect("form");
        assert_eq!(parsed.1[0].defaults, vec!["Second".to_string()]);
        let number = parse_elicitation(&json!({
            "requestedSchema": {"properties": {"n": {"type": "number", "default": 3.5}}}
        }))
        .expect("number");
        assert_eq!(number.1[0].defaults, vec!["3.5".to_string()]);
        let unlisted = parse_elicitation(&json!({
            "requestedSchema": {"properties": {"pick": {"type": "string", "enum": ["one"], "default": "nope"}}}
        }))
        .expect("unlisted");
        assert!(
            unlisted.1[0].defaults.is_empty(),
            "a default the field cannot hold is none"
        );
    }

    #[test]
    fn a_duplicate_label_refuses_the_field_because_two_choices_would_read_as_one() {
        assert_eq!(
            parse_elicitation(&json!({
                "requestedSchema": {"properties": {"pick": {"type": "string", "enum": ["a","b"], "enumNames": ["Same","Same"]}}}
            })),
            Err(BadElicitation::FieldLabels {
                field: "pick".to_string()
            })
        );
    }

    #[test]
    fn nobody_to_ask_is_a_decline_and_a_stopped_turn_is_a_cancel() {
        assert_eq!(
            elicit(None, "srv", &json!({"message": "hi"})).expect("decline"),
            json!({"action": "decline"})
        );
        let stopped = Answering {
            replies: Mutex::new(vec![]),
        };
        assert_eq!(
            elicit(Some(&stopped), "srv", &json!({"message": "hi"})).expect("cancel"),
            json!({"action": "cancel"})
        );
    }

    #[test]
    fn a_refused_answer_is_put_back_three_times_then_gives_up() {
        let reply = ElicitReply {
            declined: false,
            action: "accept".to_string(),
            values: BTreeMap::from([("pick".to_string(), vec!["nope".to_string()])]),
        };
        let answering = Answering {
            replies: Mutex::new(vec![reply.clone(), reply.clone(), reply]),
        };
        let params = json!({"requestedSchema": {"properties": {"pick": {"type": "string", "enum": ["a","b"], "enumNames": ["Alpha","Beta"]}}}});
        assert_eq!(
            elicit(Some(&answering), "srv", &params).expect("cancel"),
            json!({"action": "cancel"}),
            "three attempts is the whole exchange"
        );
    }

    #[test]
    fn a_valid_answer_comes_back_typed_and_a_choice_by_label_becomes_its_value() {
        let params = json!({"requestedSchema": {
            "properties": {
                "pick": {"type": "string", "enum": ["a","b"], "enumNames": ["Alpha","Beta"]},
                "n": {"type": "integer"},
                "flag": {"type": "boolean"},
                "many": {"type": "array", "items": {"enum": ["x","y"]}}
            },
            "required": ["pick"]
        }});
        let (props, _) = {
            let parsed = parse_elicitation(&params).expect("props");
            (parsed.1, parsed.0)
        };
        let given = BTreeMap::from([
            ("pick".to_string(), vec!["Beta".to_string()]),
            ("n".to_string(), vec!["7".to_string()]),
            ("flag".to_string(), vec!["Yes".to_string()]),
            ("many".to_string(), vec!["x".to_string(), "y".to_string()]),
        ]);
        let (content, problems) = elicit_content(&props, &given);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            content,
            json!({"pick": "b", "n": 7, "flag": true, "many": ["x", "y"]})
        );
    }

    #[test]
    fn a_missing_required_field_and_a_bad_value_are_named_separately() {
        let parsed = parse_elicitation(&json!({"requestedSchema": {
            "properties": {"must": {"type": "string"}, "pick": {"type": "string", "enum": ["a"]}}
        }}))
        .expect("props");
        let props = parsed.1;
        let mut props = props;
        props[0].required = true;
        let given = BTreeMap::from([("pick".to_string(), vec!["z".to_string()])]);
        let (_, problems) = elicit_content(&props, &given);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems.iter().any(|p| p.ends_with("is required")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|p| p.contains("is not one of the choices")),
            "{problems:?}"
        );
    }

    #[test]
    fn an_integer_is_parsed_exactly_and_a_float_is_not_accepted() {
        let parsed = parse_elicitation(&json!({
            "requestedSchema": {"properties": {"n": {"type": "integer"}}}
        }))
        .expect("props");
        let prop = &parsed.1[0];
        assert_eq!(
            prop_value(prop, &["9007199254740993".to_string()]).err(),
            Some("not a whole number this form can carry".to_string())
        );
        assert_eq!(
            prop_value(prop, &["9007199254740992".to_string()]),
            Ok(Value::from(9007199254740992i64))
        );
        assert!(prop_value(prop, &["1.5".to_string()]).is_err());
        let number = parse_elicitation(&json!({
            "requestedSchema": {"properties": {"n": {"type": "number", "minimum": 1.0, "maximum": 2.0}}}
        }))
        .expect("number")
        .1
        .remove(0);
        assert_eq!(
            prop_value(&number, &["inf".to_string()]).err(),
            Some("not a number".to_string())
        );
        assert_eq!(
            prop_value(&number, &["3".to_string()]).err(),
            Some("out of range".to_string())
        );
        assert_eq!(
            prop_value(&number, &["1.5".to_string()]),
            Ok(Value::from(1.5))
        );
    }

    #[test]
    fn a_string_is_measured_in_runes_and_checked_against_its_declared_format() {
        let prop = ElicitProp {
            name: "s".to_string(),
            kind: "string".to_string(),
            max_length: Some(3),
            ..Default::default()
        };
        assert_eq!(
            prop_value(&prop, &["abcd".to_string()]).err(),
            Some("wrong length".to_string())
        );
        assert!(
            prop_value(&prop, &["aé日".to_string()]).is_ok(),
            "three runes fits"
        );
        assert!(format_holds("email", "a@b.com"));
        assert!(!format_holds("email", "a@@b.com"));
        assert!(!format_holds("email", "a@"));
        assert!(format_holds("uri", "https://x/y"));
        assert!(!format_holds("uri", "//x/y"));
        assert!(format_holds("date", "2026-12-01"));
        assert!(!format_holds("date", "2026-13-01"));
        assert!(format_holds("date-time", "2026-12-01T10:00:00Z"));
        assert!(!format_holds("date-time", "2026-12-01 10:00:00"));
        assert!(
            format_holds("", "anything"),
            "an undeclared format gates nothing"
        );
    }

    #[test]
    fn url_mode_requires_a_message_and_a_plain_https_address() {
        assert!(valid_elicit_url("https://example.com/a?b=1"));
        assert!(!valid_elicit_url(""));
        assert!(!valid_elicit_url("ftp://example.com"));
        assert!(!valid_elicit_url("https://user@example.com"));
        assert!(!valid_elicit_url("https://"));
        assert!(!valid_elicit_url("https://exa mple.com"));
        assert!(valid_elicit_url(&format!(
            "https://h/{}",
            "x".repeat(8_000)
        )));
        assert!(
            !valid_elicit_url(&format!("https://h/{}", "y".repeat(ELICIT_MAX_URL_BYTES))),
            "the bound is on the whole address, not the path"
        );
        assert!(
            !valid_elicit_url("https://e.com/\u{200b}"),
            "a format character would render invisibly on the card"
        );
        assert!(!valid_elicit_url(&format!(
            "https://h/{}",
            "y".repeat(ELICIT_MAX_URL_BYTES)
        )));
    }

    #[test]
    fn url_mode_passes_only_accept_and_cancel_through() {
        for (action, declined, expected) in [
            ("accept", false, "accept"),
            ("cancel", false, "cancel"),
            ("whatever", false, "decline"),
            ("accept", true, "decline"),
        ] {
            let answering = Answering {
                replies: Mutex::new(vec![ElicitReply {
                    declined,
                    action: action.to_string(),
                    values: BTreeMap::new(),
                }]),
            };
            let reply = elicit_url(
                Some(&answering),
                "srv",
                &json!({"message": "go here", "url": "https://example.com/x"}),
            )
            .expect("action");
            assert_eq!(reply, json!({"action": expected}), "{action}/{declined}");
        }
        assert_eq!(
            elicit_url(None, "srv", &json!({"message": "m", "url": "https://h/x"}))
                .expect("decline"),
            json!({"action": "decline"})
        );
        assert_eq!(
            elicit_url(
                Some(&Answering::default()),
                "srv",
                &json!({"url": "https://h/x"})
            )
            .err(),
            Some(ElicitFailure::Bad(BadElicitation::Params)),
            "a URL-mode request with no message is not renderable"
        );
        assert_eq!(
            elicit_url(
                Some(&Answering::default()),
                "srv",
                &json!({"message": "m", "url": "https://h/x", "requestedSchema": {"type": "object"}})
            )
            .err(),
            Some(ElicitFailure::Bad(BadElicitation::MessageTooLong)),
            "URL mode carries no schema"
        );
    }

    #[test]
    fn one_form_is_open_at_a_time_and_the_newest_call_answers_it() {
        let router = ElicitRouter::new_arc();
        let first = Answering {
            replies: Mutex::new(vec![]),
        };
        let first_arc: Arc<dyn Elicit> = Arc::new(Answering {
            replies: Mutex::new(vec![]),
        });
        let _ = &first;
        let second: Arc<dyn Elicit> = Arc::new(Answering {
            replies: Mutex::new(vec![]),
        });
        let _old = router.register(Some(first_arc.clone()));
        let current = router.register(Some(second.clone()));
        let (claimed, _release) = router.claim().expect("a person is watching");
        assert!(
            Arc::ptr_eq(&claimed, &second),
            "the most recent call's person is the one asked"
        );
        assert!(
            router.claim().is_none(),
            "a second form meanwhile gets nobody"
        );
        drop(_release);
        assert!(router.claim().is_some(), "answering reopens the router");
        drop(current);
        assert_eq!(router.in_flight(), 1);
    }

    #[test]
    fn a_call_with_no_elicitor_behind_it_is_never_claimed() {
        let router = ElicitRouter::new_arc();
        let _registration = router.register(None);
        assert!(router.claim().is_none());
        assert_eq!(router.in_flight(), 0);
    }

    #[test]
    fn the_wire_reply_splits_the_servers_error_from_the_clients_own() {
        let bad = elicitation_reply(
            Value::from(3),
            Err(ElicitFailure::Bad(BadElicitation::Properties)),
        );
        assert_eq!(bad["error"]["code"], -32602);
        assert_eq!(
            bad["error"]["message"],
            "unsupported elicitation request: properties"
        );
        let own = elicitation_reply(
            Value::from(4),
            Err(ElicitFailure::Other("boom".to_string())),
        );
        assert_eq!(own["error"]["code"], -32603);
        assert_eq!(own["error"]["message"], "elicitation failed");
        let ok = elicitation_reply(Value::from(5), Ok(json!({"action": "decline"})));
        assert_eq!(ok["result"], json!({"action": "decline"}));
        assert!(ok.get("error").is_none());
        assert_eq!(ok["jsonrpc"], "2.0");
    }

    #[test]
    fn an_empty_properties_object_asks_for_nothing_rather_than_failing() {
        let (message, props) = parse_elicitation(&json!({
            "message": "go ahead",
            "requestedSchema": {"type": "object", "properties": {}}
        }))
        .expect("empty form");
        assert_eq!(message, "go ahead");
        assert!(props.is_empty());
    }

    #[test]
    fn too_many_fields_is_a_refusal_not_a_truncation() {
        let mut properties = serde_json::Map::new();
        for index in 0..33 {
            properties.insert(format!("f{index}"), json!({"type": "string"}));
        }
        assert_eq!(
            parse_elicitation(&json!({"requestedSchema": {"properties": properties}})),
            Err(BadElicitation::Properties)
        );
    }
}
