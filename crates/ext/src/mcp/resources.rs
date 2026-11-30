//! Resources: what a server exposes for reading, and the gate that keeps the
//! model to addresses the server declared (§25; Go `resources.go`,
//! `resource_read.go`, `resource_template.go`).
//!
//! The gate is the point. A resource address can arrive from a page the server
//! fetched, so a tool that read whatever it was handed would turn a poisoned
//! link into arbitrary access; only an address the server listed, or one that
//! fits a template it declared, is readable.

use serde_json::Value;

/// The model-facing tool that reads a declared resource.
pub const RESOURCE_READ_TOOL_NAME: &str = "read_mcp_resource";
/// Text past this is cut at a rune boundary and said so.
pub const DEFAULT_RESOURCE_READ_BYTES: usize = 64 << 10;

/// Why the read was refused, as the code the caller branches on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceRefusal {
    /// `mcp_resource.no_server`
    NoServer { server: String },
    /// `mcp_resource.not_supported`
    NotSupported { server: String },
    /// `mcp_resource.list_failed`
    ListFailed { server: String, cause: String },
    /// `mcp_resource.not_declared`
    NotDeclared { server: String, uri: String },
    /// `mcp_resource.read_failed`
    ReadFailed { server: String, uri: String, cause: String },
}

impl ResourceRefusal {
    /// The dotted code a caller cites.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoServer { .. } => "mcp_resource.no_server",
            Self::NotSupported { .. } => "mcp_resource.not_supported",
            Self::ListFailed { .. } => "mcp_resource.list_failed",
            Self::NotDeclared { .. } => "mcp_resource.not_declared",
            Self::ReadFailed { .. } => "mcp_resource.read_failed",
        }
    }
}

impl std::fmt::Display for ResourceRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoServer { server } => {
                write!(f, "no connected MCP server is named {server:?}")
            }
            Self::NotSupported { server } => {
                write!(f, "MCP server {server:?} does not offer resources")
            }
            Self::ListFailed { server, cause } => {
                write!(f, "MCP server {server:?} did not list its resources: {cause}")
            }
            Self::NotDeclared { server, uri } => write!(
                f,
                "MCP server {server:?} does not list {uri:?} among its resources or resource templates"
            ),
            Self::ReadFailed { server, uri, cause } => {
                write!(f, "MCP server {server:?} could not read {uri:?}: {cause}")
            }
        }
    }
}

impl std::error::Error for ResourceRefusal {}

/// One resource a server lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resource {
    pub server: String,
    pub uri: String,
    pub name: String,
    pub description: String,
    pub mime_type: String,
}

/// What the model is given of one resource: the text, and whether the server
/// sent more than the host passes on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResourceRead {
    pub text: String,
    pub truncated: bool,
    pub bytes: usize,
}

/// Reads a `resources/list` answer.
pub fn list_resources(server: &str, reply: &Value) -> Vec<Resource> {
    reply
        .get("resources")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_object)
                .filter_map(|entry| {
                    Some(Resource {
                        server: server.to_string(),
                        uri: entry.get("uri")?.as_str()?.to_string(),
                        name: entry
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        description: entry
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        mime_type: entry
                            .get("mimeType")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Flattens a `resources/read` answer, noting a binary part instead of decoding
/// it: a coding agent consumes text.
pub fn flatten_resource_contents(reply: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(contents) = reply.get("contents").and_then(Value::as_array) {
        for content in contents.iter().filter_map(Value::as_object) {
            let text = content
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !text.is_empty() {
                parts.push(text);
                continue;
            }
            let blob = content
                .get("blob")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !blob.is_empty() {
                parts.push(format!(
                    "[binary resource {}, {} — {} base64 bytes omitted]",
                    content.get("uri").and_then(Value::as_str).unwrap_or(""),
                    content
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    blob.len()
                ));
            }
        }
    }
    parts.join("\n\n")
}

/// The decision the read tool makes, given what the server answered.
///
/// Every step refuses with a code rather than a message the caller would have
/// to read: an unreachable server, one that offers no resources, one whose list
/// failed, and an address it never declared are four different things to do
/// next.
pub fn read_declared_resource(
    server: &str,
    uri: &str,
    gate: &ResourceGate,
    mut read: impl FnMut(&str) -> Result<String, String>,
    max_bytes: usize,
) -> Result<ResourceRead, ResourceRefusal> {
    if !gate.connected {
        return Err(ResourceRefusal::NoServer {
            server: server.to_string(),
        });
    }
    if !gate.declares_resources {
        return Err(ResourceRefusal::NotSupported {
            server: server.to_string(),
        });
    }
    let listed = gate.listed.as_ref().map_err(|cause| ResourceRefusal::ListFailed {
        server: server.to_string(),
        cause: cause.clone(),
    })?;
    let declared = listed.iter().any(|resource| resource.uri == uri)
        || gate
            .matches_template
            .as_ref()
            .is_some_and(|check| check(uri));
    if !declared {
        return Err(ResourceRefusal::NotDeclared {
            server: server.to_string(),
            uri: uri.to_string(),
        });
    }
    let text = read(uri).map_err(|cause| ResourceRefusal::ReadFailed {
        server: server.to_string(),
        uri: uri.to_string(),
        cause,
    })?;
    Ok(ResourceRead::bounded(text, max_bytes))
}

/// What the host knows about one server before it reads.
pub struct ResourceGate {
    pub connected: bool,
    pub declares_resources: bool,
    /// The server's own list, or why it could not be fetched.
    pub listed: Result<Vec<Resource>, String>,
    /// Asks the server for its templates; consulted only once the plain list
    /// has not named the address. A server that cannot list templates has none.
    pub matches_template: Option<Box<dyn Fn(&str) -> bool>>,
}

impl std::fmt::Debug for ResourceGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceGate")
            .field("connected", &self.connected)
            .field("declares_resources", &self.declares_resources)
            .field("listed", &self.listed)
            .field("has_template_check", &self.matches_template.is_some())
            .finish()
    }
}

/// Whether any declared template admits `uri`.
pub fn template_admits(templates: &[String], uri: &str) -> bool {
    templates
        .iter()
        .any(|template| uri_matches_template(template, uri))
}

impl ResourceRead {
    /// Cuts the text at a rune boundary past `max_bytes` and says so.
    pub fn bounded(text: String, max_bytes: usize) -> Self {
        let limit = if max_bytes == 0 {
            DEFAULT_RESOURCE_READ_BYTES
        } else {
            max_bytes
        };
        let bytes = text.len();
        if bytes <= limit {
            return Self {
                text,
                truncated: false,
                bytes,
            };
        }
        let mut cut = limit;
        let body = text.as_bytes();
        while cut > 0 && (body[cut] & 0xc0) == 0x80 {
            cut -= 1;
        }
        let kept = text[..cut].to_string();
        Self {
            truncated: true,
            bytes,
            text: kept,
        }
    }

    /// The text the model is given, with the truncation note appended.
    pub fn render(&self) -> String {
        if self.truncated {
            format!(
                "{}\n\n[truncated: the server sent {} bytes; the first {} are shown]",
                self.text,
                self.bytes,
                self.text.len()
            )
        } else {
            self.text.clone()
        }
    }
}

/// Whether a uri is something the template can expand to.
///
/// Only literal text, simple expansion `{name}` and reserved expansion
/// `{+name}` are read. Any other operator makes the template match nothing:
/// guessing what an unread operator would have produced is how a host admits an
/// address it never validated.
pub fn uri_matches_template(template: &str, uri: &str) -> bool {
    if uri.is_empty()
        || uri
            .chars()
            .any(|ch| ch <= ' ' || ch == '\u{7f}')
    {
        return false;
    }
    let Some(parts) = compile_template(template) else {
        return false;
    };
    matches_from(&parts, uri, 0, 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Literal(usize, usize),
    Simple { reserved: bool },
}

fn compile_template(template: &str) -> Option<Vec<Part>> {
    let bytes = template.as_bytes();
    let mut parts = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let open = match bytes[index..].iter().position(|b| *b == b'{') {
            Some(offset) => index + offset,
            None => {
                parts.push(Part::Literal(index, bytes.len()));
                break;
            }
        };
        if open > index {
            parts.push(Part::Literal(index, open));
        }
        let close = bytes[open..].iter().position(|b| *b == b'}')? + open;
        let mut expr = &template[open + 1..close];
        let mut reserved = false;
        if let Some(after) = expr.strip_prefix('+') {
            expr = after;
            reserved = true;
        }
        let Some(first) = expr.chars().next() else {
            return None;
        };
        if "#./;?&=,!@|".contains(first) || expr.contains(['{', '}']) {
            return None;
        }
        if !expr
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        {
            return None;
        }
        parts.push(Part::Simple { reserved });
        index = close + 1;
    }
    Some(parts)
}

fn matches_from(parts: &[Part], whole: &str, byte_at: usize, part_at: usize) -> bool {
    let bytes = whole.as_bytes();
    if part_at == parts.len() {
        return byte_at == bytes.len();
    }
    match parts[part_at] {
        Part::Literal(start, end) => {
            let literal = &whole[start..end];
            bytes
                .get(byte_at..byte_at + literal.len())
                .is_some_and(|window| window == literal.as_bytes())
                && matches_from(parts, whole, byte_at + literal.len(), part_at + 1)
        }
        Part::Simple { reserved } => {
            let mut cursor = byte_at;
            loop {
                // An expansion stands for at least one character, so the
                // continuation is tried only after one is consumed.
                let Some(ch) = whole[cursor..].chars().next() else {
                    return false;
                };
                if !value_char(ch, reserved) {
                    return false;
                }
                cursor += ch.len_utf8();
                if matches_from(parts, whole, cursor, part_at + 1) {
                    return true;
                }
            }
        }
    }
}

fn value_char(ch: char, reserved: bool) -> bool {
    if reserved {
        return ch.is_ascii_alphanumeric()
            || matches!(
                ch,
                '.' | '_' | '~' | '%' | ':' | '/' | '?' | '#' | '[' | ']' | '@' | '!' | '$'
                    | '&' | '\'' | '(' | ')' | '*' | '+' | ',' | ';' | '=' | '-'
            );
    }
    ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '~' | '%' | '-')
}

/// Whether a connected server advertised resources: its live connection says so
/// when there is one, otherwise the cached handshake does.
pub fn declares_resources(live: Option<bool>, cached: Option<&Value>) -> bool {
    match live {
        Some(declared) => declared,
        None => cached
            .and_then(|capabilities| capabilities.get("resources"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

/// The tool block the model is shown for `read_mcp_resource`.
pub fn resource_read_schema() -> Value {
    serde_json::json!({"type":"object","properties":{
        "server":{"type":"string","description":"The MCP server's name"},
        "uri":{"type":"string","description":"The resource address as the server lists it"}
    },"required":["server","uri"],"additionalProperties":false})
}

/// The template list field, spelled the way the server spells it.
pub fn list_resource_templates(reply: &Value) -> Vec<String> {
    reply
        .get("resourceTemplates")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    entry
                        .get("uriTemplate")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn gate(
        connected: bool,
        declares: bool,
        listed: Result<Vec<Resource>, String>,
        templates: &[String],
    ) -> ResourceGate {
        let owned = templates.to_vec();
        ResourceGate {
            connected,
            declares_resources: declares,
            listed,
            matches_template: (!owned.is_empty()).then(move || {
                Box::new(move |uri: &str| template_admits(&owned, uri)) as Box<dyn Fn(&str) -> bool>
            }),
        }
    }

    fn listed(uri: &str) -> Vec<Resource> {
        vec![Resource {
            uri: uri.to_string(),
            ..Default::default()
        }]
    }

    #[test]
    fn a_read_refuses_with_a_code_before_it_refuses_with_a_message() {
        let refusal = read_declared_resource(
            "srv",
            "a://1",
            &gate(false, true, Ok(vec![]), &[]),
            |_| Ok(String::new()),
            0,
        )
        .expect_err("not connected");
        assert_eq!(refusal.code(), "mcp_resource.no_server");
        assert!(refusal.to_string().contains("no connected MCP server is named"));
        assert_eq!(
            read_declared_resource(
                "srv",
                "a://1",
                &gate(true, false, Ok(vec![]), &[]),
                |_| Ok(String::new()),
                0
            )
            .err()
            .map(|r| r.code()),
            Some("mcp_resource.not_supported")
        );
        let list_failure = read_declared_resource(
            "srv",
            "a://1",
            &gate(true, true, Err("socket closed".to_string()), &[]),
            |_| Ok(String::new()),
            0,
        )
        .expect_err("list failed");
        assert_eq!(list_failure.code(), "mcp_resource.list_failed");
        assert!(list_failure.to_string().contains("socket closed"));
    }

    #[test]
    fn an_address_the_server_never_listed_or_templated_is_refused_before_the_read() {
        let refusal = read_declared_resource(
            "srv",
            "a://evil",
            &gate(true, true, Ok(listed("a://known")), &[]),
            |_| panic!("a poisoned link must not reach the read"),
            0,
        )
        .expect_err("not declared");
        assert_eq!(refusal.code(), "mcp_resource.not_declared");
        assert!(refusal.to_string().contains("or resource templates"));
    }

    #[test]
    fn a_declared_template_admits_an_address_the_plain_list_does_not_name() {
        let read = read_declared_resource(
            "srv",
            "repo://acme/widget.git",
            &gate(true, true, Ok(vec![]), &["repo://{o}/{n}.git".to_string()]),
            |_| Ok("body".to_string()),
            0,
        )
        .expect("templated");
        assert_eq!(read.text, "body");
        assert!(!read.truncated);
    }

    #[test]
    fn a_failed_read_carries_the_read_code_not_the_lists() {
        let refusal = read_declared_resource(
            "srv",
            "a://1",
            &gate(true, true, Ok(listed("a://1")), &[]),
            |_| Err("server said no".to_string()),
            0,
        )
        .expect_err("read failed");
        assert_eq!(refusal.code(), "mcp_resource.read_failed");
        assert!(refusal.to_string().contains("could not read"));
    }

    #[test]
    fn the_read_bounds_what_it_returns_by_default_and_counts_the_whole_body() {
        let read = read_declared_resource(
            "srv",
            "a://1",
            &gate(true, true, Ok(listed("a://1")), &[]),
            |_| Ok("z".repeat(DEFAULT_RESOURCE_READ_BYTES + 10)),
            0,
        )
        .expect("read");
        assert!(read.truncated);
        assert_eq!(read.text.len(), DEFAULT_RESOURCE_READ_BYTES);
        assert_eq!(read.bytes, DEFAULT_RESOURCE_READ_BYTES + 10);
    }

    #[test]
    fn the_binary_note_counts_the_base64_it_omitted() {
        let reply = json!({"contents": [
            {"uri": "file://a", "text": "body"},
            {"uri": "img://b", "mimeType": "image/png", "blob": "QUJD"},
            {"uri": "empty://c", "text": "", "blob": ""}
        ]});
        assert_eq!(
            flatten_resource_contents(&reply),
            "body\n\n[binary resource img://b, image/png — 4 base64 bytes omitted]"
        );
        assert_eq!(flatten_resource_contents(&json!({})), "");
    }

    #[test]
    fn a_list_answer_without_uris_contributes_no_resources() {
        let resources = list_resources(
            "srv",
            &json!({"resources": [{"uri": "a://1", "name": "One", "mimeType": "text/plain"}, {"name": "no uri"}]}),
        );
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].uri, "a://1");
        assert_eq!(resources[0].mime_type, "text/plain");
    }

    #[test]
    fn truncation_backs_up_to_a_rune_boundary() {
        let read = ResourceRead::bounded("héllo wörld".to_string(), 4);
        assert!(read.truncated);
        assert_eq!(read.text, "hél", "byte 4 is a rune start, so the cut stays");
        let mid = ResourceRead::bounded("héllo".to_string(), 2);
        assert_eq!(mid.text, "h", "a cut inside a rune backs up to its start");
        assert_eq!(read.bytes, "héllo wörld".len());
        assert!(read.render().contains("[truncated: the server sent 13 bytes; the first 4 are shown]"));
        let whole = ResourceRead::bounded("short".to_string(), 64);
        assert!(!whole.truncated);
        assert_eq!(whole.render(), "short");
        let defaulted = ResourceRead::bounded("x".repeat(DEFAULT_RESOURCE_READ_BYTES + 1), 0);
        assert_eq!(defaulted.text.len(), DEFAULT_RESOURCE_READ_BYTES);
        assert_eq!(defaulted.bytes, DEFAULT_RESOURCE_READ_BYTES + 1);
    }

    #[test]
    fn a_template_reads_only_the_operators_this_host_understands() {
        assert!(uri_matches_template("file://{path}", "file://a"));
        assert!(
            !uri_matches_template("file://{path}", "file://a/b.txt"),
            "a simple expansion carries no separator: that is what {{+name}} is for"
        );
        assert!(uri_matches_template("file://{+path}", "file://a/b.txt"));
        assert!(uri_matches_template("file://{+path}", "file://a/b?c=d#e"));
        assert!(!uri_matches_template("file://{path}", "file://"));
        assert!(!uri_matches_template("file://{path}", "file://a b"));
        assert!(!uri_matches_template("{!reserved}", "anything"));
        assert!(!uri_matches_template("file://{a|b}", "file://a"));
        assert!(!uri_matches_template("file://{}", "file://a"));
        assert!(!uri_matches_template("file://{unterminated", "file://a"));
        assert!(!uri_matches_template("exact://x", "exact://xy"), "the match is anchored");
        assert!(uri_matches_template("exact://x", "exact://x"));
        assert!(
            !uri_matches_template("file://{path}", ""),
            "an empty address matches nothing"
        );
        assert!(
            !uri_matches_template("file://{path}", "file://a\nb"),
            "a control character never matches"
        );
    }

    #[test]
    fn a_simple_expansion_stops_where_a_literal_begins() {
        assert!(uri_matches_template(
            "repo://{owner}/{name}.git",
            "repo://acme/widget.git"
        ));
        assert!(
            !uri_matches_template("repo://{owner}/{name}.git", "repo://acme/x/widget.git"),
            "the trailing literal has to land"
        );
        assert!(uri_matches_template("x://{a}{b}", "x://12"));
    }

    #[test]
    fn the_resources_capability_comes_from_the_live_client_when_there_is_one() {
        assert!(declares_resources(Some(true), None));
        assert!(
            !declares_resources(Some(false), Some(&json!({"resources": true}))),
            "a live handshake outranks a cached one, in both directions"
        );
        assert!(declares_resources(None, Some(&json!({"resources": true}))));
        assert!(!declares_resources(None, Some(&json!({"resources": false}))));
        assert!(!declares_resources(None, None));
    }

    #[test]
    fn the_tool_block_names_both_arguments_as_required() {
        let schema = resource_read_schema();
        assert_eq!(schema["required"][0], "server");
        assert_eq!(schema["required"][1], "uri");
        assert_eq!(schema["additionalProperties"], false);
    }

    #[test]
    fn templates_are_read_under_the_name_the_protocol_uses() {
        let templates = list_resource_templates(
            &json!({"resourceTemplates": [{"uriTemplate": "a://{x}"}, {"other": 1}, "junk"]}),
        );
        assert_eq!(templates, vec!["a://{x}".to_string()]);
    }
}
