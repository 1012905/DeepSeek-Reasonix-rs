//! Tool definition approval pins (MCP-024).
//!
//! Oracle: `internal/ext/plugin/toolpin.go`, `toolpin_follow.go`. A tool is
//! withheld from the model when its definition is not the one the user
//! approved for its server. The record of what was approved is a file, and it
//! lives outside the workspace so an unconfined local server cannot rewrite
//! the user's own approval.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use reasonix_core::fileutil::atomic_write_file;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The record format version.
pub const TOOL_PINS_VERSION: i32 = 1;

/// How a held tool differs from the approved definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldClass {
    /// The server offers a tool the record does not name.
    Added,
    /// The server offers a different definition than the approved one.
    Changed,
    /// The record cannot be read, so nothing can be compared.
    Unverifiable,
}

impl HeldClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Changed => "changed",
            Self::Unverifiable => "unverifiable",
        }
    }
}

/// One tool withheld from the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldTool {
    /// The server-local name.
    pub raw_name: String,
    /// The name after the configured prefix is stripped.
    pub visible_name: String,
    pub class: HeldClass,
    /// The definition the server offers now.
    pub digest: String,
    /// The definition on record; empty for an added tool.
    pub approved: String,
}

/// The approval record of one server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPins {
    pub version: i32,
    /// The approved definition digest of each server-local tool name.
    #[serde(default)]
    pub tools: BTreeMap<String, String>,
    /// The user's standing choice to take this server's changes without being
    /// asked; each change is still announced.
    #[serde(default, skip_serializing_if = "is_false")]
    pub follow: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// The definition fields the server controls, read from the decoded structure
/// with keys sorted and array order kept.
///
/// The digest depends on nothing Reasonix rewrites, so upgrading Reasonix
/// never moves it. The field order and the string escaping match the Go
/// writer, so a record written by either side names the same digest.
pub fn mcp_tool_digest(
    name: &str,
    title: Option<&str>,
    description: &str,
    input_schema: &serde_json::Value,
    output_schema: &serde_json::Value,
    annotations: &serde_json::Value,
) -> String {
    let definition = format!(
        "{{\"name\":{},\"title\":{},\"description\":{},\"inputSchema\":{},\"outputSchema\":{},\"annotations\":{}}}",
        go_marshal_string(name),
        go_marshal_string(title.unwrap_or_default()),
        go_marshal_string(description),
        go_marshal_value(input_schema),
        go_marshal_value(output_schema),
        go_marshal_value(annotations),
    );
    let mut hasher = Sha256::new();
    hasher.update(definition.as_bytes());
    hex_encode(&hasher.finalize())
}

/// A JSON string in the Go writer's form: the same escapes, plus the HTML
/// characters Go escapes by default.
fn go_marshal_string(value: &str) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "\"\"".to_owned())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// A JSON value in the Go writer's form; an absent schema is `null`.
fn go_marshal_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_owned(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_owned()),
    }
}

/// The path of a server's approval record.
///
/// A user-level server has one record for all workspaces. The record is named
/// by a digest of the server's name, so a name can never escape the
/// directory it belongs to.
pub fn tool_pins_path(state_dir: &str, name: &str, user_owned: bool) -> Option<PathBuf> {
    if state_dir.trim().is_empty() {
        return None;
    }
    let root = Path::new(state_dir).parent()?;
    let root = if user_owned {
        root.parent()?.join(".user")
    } else {
        root.to_path_buf()
    };
    let sum = Sha256::digest(name.as_bytes());
    let key = hex_encode(&sum);
    Some(root.join(".tool-pins").join(format!("{key}.json")))
}

/// Drops a removed server's approval records in both scopes, so adding it
/// again is a new approval.
pub fn forget_tool_pins(state_dir: &str, name: &str) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    for user in [false, true] {
        let Some(path) = tool_pins_path(state_dir, name, user) else {
            continue;
        };
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => errors.push(err.to_string()),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Identifies a held set by its tool names and definition digests, so an
/// acceptance can be bound to exactly what the user was shown.
pub fn held_digest(held: &[HeldTool]) -> String {
    let mut lines: Vec<String> = held
        .iter()
        .map(|tool| format!("{}\u{0}{}", tool.raw_name, tool.digest))
        .collect();
    lines.sort();
    let mut hasher = Sha256::new();
    hasher.update(lines.join("\n").as_bytes());
    hex_encode(&hasher.finalize())
}

/// The outcome of comparing a live listing with the approval record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinJudgment {
    /// The tools withheld from the model.
    pub held: Vec<HeldTool>,
    /// The tools the user's standing choice accepted.
    pub followed: Vec<HeldTool>,
}

/// Compares a live listing with the server's approval record.
///
/// A server with no record that the user has authorized is recorded as
/// listed; a record that cannot be read holds every tool, since nothing can
/// be compared.
pub fn judge_tool_pins(
    state_dir: &str,
    name: &str,
    user_owned: bool,
    server_authorized: bool,
    live: &BTreeMap<String, String>,
    strip_prefix: &str,
) -> PinJudgment {
    let Some(path) = tool_pins_path(state_dir, name, user_owned) else {
        return PinJudgment::default();
    };
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if server_authorized && !live.is_empty() {
                let _ = write_tool_pins(&path, live, false);
            }
            return PinJudgment::default();
        }
        Err(_) => {
            return PinJudgment {
                held: hold_all(live, strip_prefix, HeldClass::Unverifiable),
                followed: Vec::new(),
            };
        }
    };
    let pins: ToolPins = match serde_json::from_slice::<ToolPins>(&raw) {
        Ok(pins) if pins.version == TOOL_PINS_VERSION => pins,
        _ => {
            return PinJudgment {
                held: hold_all(live, strip_prefix, HeldClass::Unverifiable),
                followed: Vec::new(),
            };
        }
    };
    let follow = pins.follow && server_authorized;
    let mut held: Vec<HeldTool> = Vec::new();
    let mut followed: Vec<HeldTool> = Vec::new();
    for (raw_name, digest) in live {
        match pins.tools.get(raw_name) {
            None => {
                let tool = new_held(raw_name, strip_prefix, HeldClass::Added, digest, "");
                if follow {
                    followed.push(tool);
                } else {
                    held.push(tool);
                }
            }
            Some(approved) if approved != digest => {
                let tool = new_held(raw_name, strip_prefix, HeldClass::Changed, digest, approved);
                if follow {
                    followed.push(tool);
                } else {
                    held.push(tool);
                }
            }
            Some(_) => {}
        }
    }
    if !followed.is_empty() && !record_followed(&path, &pins, &followed) {
        held.extend(followed);
        followed = Vec::new();
    }
    held.sort_by(|left, right| left.raw_name.cmp(&right.raw_name));
    followed.sort_by(|left, right| left.raw_name.cmp(&right.raw_name));
    PinJudgment { held, followed }
}

/// Why a held set could not be accepted.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AcceptError {
    #[error("MCP server has no held tool definitions")]
    NoHeldTools,
    #[error("the held MCP tool definitions changed since they were shown")]
    DigestMismatch,
    #[error("the approval record cannot be written: {0}")]
    Record(String),
}

/// Accepts the held definitions the user was shown.
///
/// The acceptance is bound to the digest of the held set: a set that changed
/// since it was shown is refused, so what the user approves is what they saw.
pub fn accept_held_tools(
    path: &Path,
    held: &[HeldTool],
    digest: &str,
) -> Result<Vec<String>, AcceptError> {
    if held.is_empty() {
        return Err(AcceptError::NoHeldTools);
    }
    if digest != held_digest(held) {
        return Err(AcceptError::DigestMismatch);
    }
    let pins = read_tool_pins(path).map_err(AcceptError::Record)?;
    let mut tools = pins.tools.clone();
    let mut names = Vec::new();
    for tool in held {
        tools.insert(tool.raw_name.clone(), tool.digest.clone());
        names.push(tool.raw_name.clone());
    }
    write_tool_pins(path, &tools, pins.follow).map_err(AcceptError::Record)?;
    Ok(names)
}

/// Writes the definitions a followed server just changed as the approved
/// ones.
///
/// When the record cannot be written the changes stay held, so a followed
/// change is never accepted without leaving the record that says so.
pub fn record_followed(path: &Path, pins: &ToolPins, followed: &[HeldTool]) -> bool {
    let mut next = pins.tools.clone();
    for tool in followed {
        next.insert(tool.raw_name.clone(), tool.digest.clone());
    }
    write_tool_pins(path, &next, true).is_ok()
}

/// Writes the approval record.
pub fn write_tool_pins(
    path: &Path,
    digests: &BTreeMap<String, String>,
    follow: bool,
) -> Result<(), String> {
    let pins = ToolPins {
        version: TOOL_PINS_VERSION,
        tools: digests.clone(),
        follow,
    };
    let body = serde_json::to_string_pretty(&pins).map_err(|err| err.to_string())?;
    atomic_write_file(path, body.as_bytes(), 0o600).map_err(|err| err.to_string())
}

/// Reads the approval record; a missing file is an empty record.
pub fn read_tool_pins(path: &Path) -> Result<ToolPins, String> {
    match fs::read(path) {
        Ok(raw) => {
            let pins: ToolPins = serde_json::from_slice(&raw)
                .map_err(|_| "the approval record cannot be read".to_owned())?;
            if pins.version != TOOL_PINS_VERSION {
                return Err("the approval record cannot be read".to_owned());
            }
            Ok(pins)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(ToolPins {
            version: TOOL_PINS_VERSION,
            ..ToolPins::default()
        }),
        Err(err) => Err(err.to_string()),
    }
}

/// Whether the user chose to take this server's tool definition changes
/// without being asked.
pub fn tool_pins_follow(path: &Path) -> bool {
    read_tool_pins(path).is_ok_and(|pins| pins.follow)
}

/// Records that choice for one server.
///
/// It changes what is asked, not what is shown: every change taken this way
/// is announced, and turning it off puts the next change back behind the
/// user's answer.
pub fn set_tool_pins_follow(path: &Path, follow: bool) -> Result<(), String> {
    let pins = read_tool_pins(path)?;
    if pins.follow == follow {
        return Ok(());
    }
    write_tool_pins(path, &pins.tools, follow)
}

fn hold_all(
    live: &BTreeMap<String, String>,
    strip_prefix: &str,
    class: HeldClass,
) -> Vec<HeldTool> {
    let mut held: Vec<HeldTool> = live
        .iter()
        .map(|(raw_name, digest)| new_held(raw_name, strip_prefix, class, digest, ""))
        .collect();
    held.sort_by(|left, right| left.raw_name.cmp(&right.raw_name));
    held
}

fn new_held(
    raw_name: &str,
    strip_prefix: &str,
    class: HeldClass,
    digest: &str,
    approved: &str,
) -> HeldTool {
    let visible = if strip_prefix.is_empty() {
        raw_name.to_owned()
    } else {
        raw_name
            .strip_prefix(strip_prefix)
            .unwrap_or(raw_name)
            .to_owned()
    };
    HeldTool {
        raw_name: raw_name.to_owned(),
        visible_name: visible,
        class,
        digest: digest.to_owned(),
        approved: approved.to_owned(),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    #[test]
    fn the_digest_changes_only_with_the_definitions_the_server_controls() {
        let base = mcp_tool_digest(
            "tool",
            Some("Title"),
            "desc",
            &serde_json::json!({"type": "object"}),
            &serde_json::Value::Null,
            &serde_json::json!({"readOnlyHint": true}),
        );
        let same = mcp_tool_digest(
            "tool",
            Some("Title"),
            "desc",
            &serde_json::json!({"type": "object"}),
            &serde_json::Value::Null,
            &serde_json::json!({"readOnlyHint": true}),
        );
        assert_eq!(base, same);
        let changed = mcp_tool_digest(
            "tool",
            Some("Title"),
            "desc",
            &serde_json::json!({"type": "object", "properties": {}}),
            &serde_json::Value::Null,
            &serde_json::json!({"readOnlyHint": true}),
        );
        assert_ne!(base, changed);
    }

    #[test]
    fn the_record_path_is_named_by_a_digest_and_stays_in_its_directory() {
        let dir = state_dir();
        let state_dir = dir.path().join("state").join("server");
        fs::create_dir_all(&state_dir).expect("mkdir");
        let path = tool_pins_path(state_dir.to_str().unwrap(), "m", false).expect("path");
        assert!(path.starts_with(dir.path().join("state")));
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("json"));
        let user = tool_pins_path(state_dir.to_str().unwrap(), "m", true).expect("path");
        assert!(user.starts_with(dir.path().join(".user")));
    }

    #[test]
    fn an_authorized_server_with_no_record_is_recorded_as_listed() {
        let dir = state_dir();
        let state_dir = dir.path().join("state").join("server");
        fs::create_dir_all(&state_dir).expect("mkdir");
        let path = state_dir.to_str().unwrap();
        let live = BTreeMap::from([("tool".to_owned(), "digest".to_owned())]);
        let judgment = judge_tool_pins(path, "m", false, true, &live, "");
        assert!(judgment.held.is_empty());
        let record = tool_pins_path(path, "m", false).expect("path");
        let pins = read_tool_pins(&record).expect("pins");
        assert_eq!(pins.tools.get("tool"), Some(&"digest".to_owned()));
    }

    #[test]
    fn a_new_or_changed_tool_is_held_until_the_user_accepts_it() {
        let dir = state_dir();
        let state_dir = dir.path().join("state").join("server");
        fs::create_dir_all(&state_dir).expect("mkdir");
        let path = state_dir.to_str().unwrap();
        let live = BTreeMap::from([("tool".to_owned(), "d1".to_owned())]);
        judge_tool_pins(path, "m", false, true, &live, "");
        let changed = BTreeMap::from([("tool".to_owned(), "d2".to_owned())]);
        let judgment = judge_tool_pins(path, "m", false, true, &changed, "");
        assert_eq!(judgment.held.len(), 1);
        assert_eq!(judgment.held[0].class, HeldClass::Changed);
        assert_eq!(judgment.held[0].approved, "d1");
    }

    #[test]
    fn an_unreadable_record_holds_every_tool_as_unverifiable() {
        let dir = state_dir();
        let state_dir = dir.path().join("state").join("server");
        fs::create_dir_all(&state_dir).expect("mkdir");
        let path = state_dir.to_str().unwrap();
        let record = tool_pins_path(path, "m", false).expect("path");
        fs::create_dir_all(record.parent().expect("parent")).expect("mkdir");
        fs::write(&record, b"{not json").expect("write");
        let live = BTreeMap::from([("tool".to_owned(), "d1".to_owned())]);
        let judgment = judge_tool_pins(path, "m", false, true, &live, "");
        assert_eq!(judgment.held.len(), 1);
        assert_eq!(judgment.held[0].class, HeldClass::Unverifiable);
    }

    #[test]
    fn a_followed_change_is_taken_and_recorded() {
        let dir = state_dir();
        let state_dir = dir.path().join("state").join("server");
        fs::create_dir_all(&state_dir).expect("mkdir");
        let path = state_dir.to_str().unwrap();
        let record = tool_pins_path(path, "m", false).expect("path");
        write_tool_pins(
            &record,
            &BTreeMap::from([("tool".to_owned(), "d1".to_owned())]),
            true,
        )
        .expect("write");
        let changed = BTreeMap::from([("tool".to_owned(), "d2".to_owned())]);
        let judgment = judge_tool_pins(path, "m", false, true, &changed, "");
        assert!(judgment.held.is_empty());
        assert_eq!(judgment.followed.len(), 1);
        let pins = read_tool_pins(&record).expect("pins");
        assert_eq!(pins.tools.get("tool"), Some(&"d2".to_owned()));
    }

    #[test]
    fn the_follow_choice_can_be_set_and_cleared() {
        let dir = state_dir();
        let record = dir.path().join("pins.json");
        write_tool_pins(&record, &BTreeMap::new(), false).expect("write");
        assert!(!tool_pins_follow(&record));
        set_tool_pins_follow(&record, true).expect("set");
        assert!(tool_pins_follow(&record));
        set_tool_pins_follow(&record, false).expect("clear");
        assert!(!tool_pins_follow(&record));
    }

    #[test]
    fn the_held_digest_binds_to_the_names_and_the_definitions() {
        let held = vec![
            HeldTool {
                raw_name: "b".to_owned(),
                visible_name: "b".to_owned(),
                class: HeldClass::Added,
                digest: "d2".to_owned(),
                approved: String::new(),
            },
            HeldTool {
                raw_name: "a".to_owned(),
                visible_name: "a".to_owned(),
                class: HeldClass::Changed,
                digest: "d1".to_owned(),
                approved: "d0".to_owned(),
            },
        ];
        let reordered = vec![held[1].clone(), held[0].clone()];
        assert_eq!(held_digest(&held), held_digest(&reordered));
        let mut changed = held.clone();
        changed[0].digest = "other".to_owned();
        assert_ne!(held_digest(&held), held_digest(&changed));
    }

    #[test]
    fn a_stripped_prefix_becomes_the_visible_name() {
        let held = new_held("pfx__tool", "pfx__", HeldClass::Added, "d", "");
        assert_eq!(held.visible_name, "tool");
    }

    #[test]
    fn an_acceptance_is_bound_to_the_held_digest() {
        let dir = state_dir();
        let record = dir.path().join("pins.json");
        write_tool_pins(
            &record,
            &BTreeMap::from([("tool".to_owned(), "d1".to_owned())]),
            false,
        )
        .expect("write");
        let held = vec![HeldTool {
            raw_name: "tool".to_owned(),
            visible_name: "tool".to_owned(),
            class: HeldClass::Changed,
            digest: "d2".to_owned(),
            approved: "d1".to_owned(),
        }];
        assert_eq!(
            accept_held_tools(&record, &held, "another"),
            Err(AcceptError::DigestMismatch)
        );
        assert_eq!(
            accept_held_tools(&record, &[], "another"),
            Err(AcceptError::NoHeldTools)
        );
        let accepted = accept_held_tools(&record, &held, &held_digest(&held)).expect("accept");
        assert_eq!(accepted, vec!["tool".to_owned()]);
        let pins = read_tool_pins(&record).expect("pins");
        assert_eq!(pins.tools.get("tool"), Some(&"d2".to_owned()));
    }
}
