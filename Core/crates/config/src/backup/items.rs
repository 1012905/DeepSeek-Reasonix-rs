//! The payload of each item kind, and the identity rules that read it: Go's
//! `internal/ext/configbackup/items.go`.
//!
//! Config-owned kinds carry TOML under the config file's own keys, so the
//! snapshot schema moves with the config schema instead of restating it.

use std::collections::BTreeMap;

use reasonix_contract::agentcomposition::Definition;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest as _, Sha256};

use crate::backup::snapshot::{BackupError, Item};
use crate::plugin::PluginEntry;
use crate::provider::ProviderEntry;

/// The Go credential placeholder syntax a stripped backup leaves behind
/// (`isPlaceholder`, items.go:174).
pub fn is_placeholder(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.starts_with("${") && trimmed.ends_with('}')
}

/// Go `keepLocalSecrets` (items.go:163): a placeholder standing for a value this
/// machine already holds must not overwrite it.
pub fn keep_local_secrets(
    restored: &mut BTreeMap<String, String>,
    local: &BTreeMap<String, String>,
) {
    for (key, value) in restored.iter_mut() {
        if is_placeholder(value)
            && let Some(held) = local.get(key)
        {
            *value = held.clone();
        }
    }
}

/// Go `stripURLSecrets` (items.go:182). A value that is not a URL — an scp-style
/// git source, a bare path — has no endpoint to project and passes through.
pub fn strip_url_secrets(raw: &str) -> String {
    if !raw.contains("://") {
        return raw.to_owned();
    }
    reasonix_core::secrets::redact_endpoint(raw)
}

/// Go `secretsRedacted` (items.go:229): the endpoints of one provider, masked.
pub fn secrets_redacted(mut entry: ProviderEntry) -> ProviderEntry {
    for url in [
        &mut entry.base_url,
        &mut entry.chat_url,
        &mut entry.request_url,
        &mut entry.models_url,
        &mut entry.balance_url,
    ] {
        *url = strip_url_secrets(url);
    }
    entry
}

/// Go `holdsLocal` (items.go:191): whether a restored, redacted MCP entry is the
/// local one with its credentials masked, so the local URL and args can be kept.
pub fn holds_local(restored: &PluginEntry, have: &PluginEntry) -> bool {
    let args_match = have.args == restored.args
        || reasonix_core::secrets::redact_args(&have.args) == restored.args;
    have.name == restored.name
        && have.command == restored.command
        && (have.url == restored.url
            || reasonix_core::secrets::redact_endpoint(&have.url) == restored.url)
        && args_match
}

/// Go `tomlData` (items.go:23): a config-owned payload under the config's own keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TomlData {
    pub toml: String,
}

/// Go `generalData` (items.go:26).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GeneralData {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub default_model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language: String,
}

/// Go `fileData` (items.go:30). `data` is base64 in JSON, as Go's `[]byte` is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileData {
    pub path: String,
    #[serde(with = "b64")]
    pub data: Vec<u8>,
}

/// Go `skillData` (items.go:34).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SkillData {
    pub files: Vec<FileData>,
}

/// Go `memoryData` (items.go:38): a file item plus the named root it is under.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryData {
    pub root: String,
    #[serde(flatten)]
    pub file: FileData,
}

/// Go `pluginData` (items.go:41): the reference the ordinary install flow acts on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginData {
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub commit: String,
}

/// Go `hookData` (items.go:46).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HookData {
    pub event: String,
    pub hook: HookConfig,
}

/// Go `statuslineData` (items.go:50).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatuslineData {
    pub command: String,
}

/// Go `secretData` (items.go:53).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecretData {
    pub key: String,
    pub value: String,
}

/// Go `hook.HookConfig` as a backup carries it (hook.go:127-156): the field set
/// and order are the identity's input, so a new field without `omitempty` changes
/// every existing hook id even when its value is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HookConfig {
    #[serde(rename = "match", skip_serializing_if = "String::is_empty")]
    pub matcher: String,
    pub command: String,
    #[serde(rename = "contextFile", skip_serializing_if = "String::is_empty")]
    pub context_file: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub timeout: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cwd: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

/// Go `hookName` (items.go:199): the event plus six hex bytes of the digest over
/// the event's NUL-separated JSON, so two settings files that differ only in an
/// unserialised field keep one identity.
pub fn hook_name(event: &str, hook: &HookConfig) -> String {
    let raw = go_json(hook);
    let mut digest = Sha256::new();
    digest.update(event.as_bytes());
    digest.update([0u8]);
    digest.update(&raw);
    let sum = digest.finalize();
    let mut suffix = String::with_capacity(12);
    for byte in &sum[..6] {
        suffix.push_str(&format!("{byte:02x}"));
    }
    format!("{event}#{suffix}")
}

/// Go `hookSecretScope` (items.go:224): the scope a restored key keeps, which is
/// hashed from the raw fields rather than the normalized ones.
pub fn hook_secret_scope(event: &str, hook: &HookConfig) -> String {
    let mut digest = Sha256::new();
    digest.update(event.as_bytes());
    digest.update([0u8]);
    digest.update(hook.matcher.as_bytes());
    digest.update([0u8]);
    digest.update(hook.command.as_bytes());
    let sum = digest.finalize();
    let mut suffix = String::with_capacity(12);
    for byte in &sum[..6] {
        suffix.push_str(&format!("{byte:02x}"));
    }
    format!("{event}#{suffix}")
}

/// Go `json.Marshal` of a value: compact, declaration field order, and with the
/// escapes Go applies to HTML-significant and line-separator code points, which
/// is what a hook identity hashes over. `contract::gojson` owns that escaping
/// because the wire types need it too. A marshal failure writes nothing, as Go's
/// ignored `json.Marshal` error does in `hookName` (items.go:200).
pub(crate) fn go_json<T: Serialize + ?Sized>(value: &T) -> Vec<u8> {
    reasonix_contract::gojson::marshal(value)
        .map(String::into_bytes)
        .unwrap_or_default()
}

/// Go `canonical` (plan.go:220): a payload re-rendered through the generic value
/// model, so two items that differ only in key order or spacing are the same
/// content. Bytes that do not parse are returned as they came.
pub(crate) fn canonical(raw: Option<&RawValue>) -> Vec<u8> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw.get()) else {
        return raw.get().as_bytes().to_vec();
    };
    go_json(&value)
}

/// Go `decodeTOML` (items.go:123): a config-owned payload read back through the
/// config's own keys. Keys the entry does not model are not an error, as in Go's
/// `toml.Decode`.
pub(crate) fn decode_toml<T: serde::de::DeserializeOwned>(item: &Item) -> Option<T> {
    let envelope = item.decode_data::<TomlData>()?;
    toml::from_str(&envelope.toml).ok()
}

/// Go `compositionData` (composition.go:15): an agent preset's definition plus
/// whether it was this machine's default at export.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CompositionData {
    pub definition: Definition,
    #[serde(skip_serializing_if = "is_false")]
    pub default: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Go `decodeCompositionItem` (composition.go:36): the item's name is the
/// definition's own id, that id is a user preset, and the definition validates.
pub fn decode_composition_item(item: &Item) -> Result<CompositionData, BackupError> {
    let malformed = || BackupError::Malformed(format!("agent preset {:?}", item.name));
    let data: CompositionData = item.decode_data().ok_or_else(malformed)?;
    if !item.name.starts_with("user:") || item.name != data.definition.id {
        return Err(malformed());
    }
    if data.definition.validate().is_err() {
        return Err(malformed());
    }
    Ok(data)
}

/// Go `nativeHookName` (items.go:217) minus the normalization step: that is
/// `hook.NormalizeConfig`, owned by `reasonix-ext`, which this crate may not
/// reach, so the caller passes the normalized config. `env` and the context file
/// are stripped because restoration does not carry them, and an unstripped field
/// would make a second native copy of one hook.
pub fn native_hook_name(event: &str, normalized: &HookConfig) -> String {
    let mut hook = normalized.clone();
    hook.env.clear();
    hook.context_file.clear();
    hook_name(event, &hook)
}

/// Go's `[]byte` in JSON: base64 std with padding, which is what
/// `encoding/json` writes and reads (items.go:31, envelope.go:50).
pub(crate) mod b64 {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub fn serialize<S: Serializer>(value: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(value))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let raw = String::deserialize(deserializer)?;
        STANDARD.decode(&raw).map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::snapshot::item;
    use serde_json::value::RawValue;

    fn populated_hook() -> HookConfig {
        HookConfig {
            matcher: "read.*".to_owned(),
            command: "cargo fmt && echo <a>&b".to_owned(),
            context_file: "C:/ctx.json".to_owned(),
            description: " formats ".to_owned(),
            timeout: 5000,
            cwd: "C:/w".to_owned(),
            env: BTreeMap::from([
                ("RUST_LOG".to_owned(), "debug".to_owned()),
                ("LC_ALL".to_owned(), "C".to_owned()),
            ]),
        }
    }

    /// Go's wire shape for a fully populated hook: declaration order, `omitempty`
    /// dropping the zero fields, and the HTML-significant escapes `json.Marshal`
    /// applies. The hook identity hashes these bytes, so a drift here renames every
    /// restored hook.
    const GO_HOOK_JSON: &str = concat!(
        r#"{"match":"read.*","command":"cargo fmt "#,
        r#"\u0026\u0026 echo \u003ca\u003e\u0026b","#,
        r#""contextFile":"C:/ctx.json","#,
        r#""description":" formats ","timeout":5000,"cwd":"C:/w","#,
        r#""env":{"LC_ALL":"C","RUST_LOG":"debug"}}"#,
    );

    #[test]
    fn the_hook_payload_is_gos_wire_shape() {
        let raw = String::from_utf8(go_json(&populated_hook())).expect("utf8");
        assert_eq!(raw, GO_HOOK_JSON);
        let mut empty = HookConfig {
            command: "echo hi".to_owned(),
            ..Default::default()
        };
        assert_eq!(
            String::from_utf8(go_json(&empty)).expect("utf8"),
            r#"{"command":"echo hi"}"#
        );
        empty.timeout = -1;
        assert!(
            String::from_utf8(go_json(&empty))
                .expect("utf8")
                .contains(r#""timeout":-1"#),
            "a non-zero timeout is kept"
        );
        let round: HookConfig = serde_json::from_str(GO_HOOK_JSON).expect("read back");
        assert_eq!(round, populated_hook(), "the tag renames are reversible");
    }

    #[test]
    fn hook_identity_is_the_digest_of_those_bytes() {
        // sha256(event + NUL + GO_HOOK_JSON) truncated to six bytes, and the raw-field
        // recipe of hookSecretScope; both computed independently of this code.
        assert_eq!(
            hook_name("pre_tool_use", &populated_hook()),
            "pre_tool_use#e5dcb3b1a5cf"
        );
        assert_eq!(
            hook_secret_scope("pre_tool_use", &populated_hook()),
            "pre_tool_use#3fc05704c8ad"
        );
        assert_ne!(
            hook_name("post_tool_use", &populated_hook()),
            hook_name("pre_tool_use", &populated_hook()),
            "the event is inside the digest, not just the prefix"
        );
    }

    #[test]
    fn a_field_restore_does_not_split_a_hook() {
        let with_env = populated_hook();
        let mut without = populated_hook();
        without.env = BTreeMap::from([("RUST_LOG".to_owned(), "trace".to_owned())]);
        without.context_file = "C:/other.json".to_owned();
        assert_ne!(
            hook_name("pre_tool_use", &with_env),
            hook_name("pre_tool_use", &without)
        );
        assert_eq!(
            native_hook_name("pre_tool_use", &with_env),
            native_hook_name("pre_tool_use", &without),
            "native ids are computed after env and the context file are dropped"
        );
    }

    #[test]
    fn credentials_never_ride_a_backup() {
        assert_eq!(
            strip_url_secrets("git@github.com:1012905/reasonix.git"),
            "git@github.com:1012905/reasonix.git",
            "a value that is not a URL has no endpoint to project"
        );
        assert_eq!(strip_url_secrets("C:/bin/x"), "C:/bin/x");
        let masked = strip_url_secrets("https://user:pw@api.example.com/v1");
        assert!(
            !masked.contains("pw") && !masked.contains("user:"),
            "{masked}"
        );
        assert!(masked.contains("api.example.com"), "{masked}");
        let keyed = strip_url_secrets("https://api.example.com/v1?key=sk-secret");
        assert!(!keyed.contains("sk-secret"), "{keyed}");

        let entry = ProviderEntry {
            base_url: "https://u:p@a.example.com/v1".to_owned(),
            models_url: "https://a.example.com/models?token=t".to_owned(),
            ..Default::default()
        };
        let redacted = secrets_redacted(entry);
        assert!(!redacted.base_url.contains("u:p@"), "{}", redacted.base_url);
        assert!(
            !redacted.models_url.contains("token=t"),
            "{}",
            redacted.models_url
        );
        assert_eq!(redacted.chat_url, "");

        let local = PluginEntry {
            name: "srv".to_owned(),
            command: "npx".to_owned(),
            url: "https://u:p@mcp.example.com/sse".to_owned(),
            args: vec!["-y".to_owned(), "pkg".to_owned()],
            ..Default::default()
        };
        let restored = PluginEntry {
            url: strip_url_secrets(&local.url),
            ..local.clone()
        };
        assert!(holds_local(&restored, &local));
        let other = PluginEntry {
            command: "other".to_owned(),
            ..restored.clone()
        };
        assert!(!holds_local(&other, &local));
        let renamed = PluginEntry {
            name: "srv2".to_owned(),
            ..restored.clone()
        };
        assert!(!holds_local(&renamed, &local));
    }

    #[test]
    fn a_placeholder_keeps_the_value_this_machine_holds() {
        for value in ["${DEEPSEEK_API_KEY}", "  ${A}  "] {
            assert!(is_placeholder(value), "{value}");
        }
        for value in ["", "$A", "{A}", "${A", "A}", "sk-live"] {
            assert!(!is_placeholder(value), "{value}");
        }
        let mut restored = BTreeMap::from([
            ("KEPT".to_owned(), "${KEPT}".to_owned()),
            ("NEW".to_owned(), "${NEW}".to_owned()),
            ("PLAIN".to_owned(), "literal".to_owned()),
        ]);
        let local = BTreeMap::from([("KEPT".to_owned(), "local value".to_owned())]);
        keep_local_secrets(&mut restored, &local);
        assert_eq!(restored["KEPT"], "local value");
        assert_eq!(
            restored["NEW"], "${NEW}",
            "nothing is invented for a fresh key"
        );
        assert_eq!(restored["PLAIN"], "literal");
    }

    #[test]
    fn bytes_travel_as_gos_base64() {
        let file = FileData {
            path: "a.md".to_owned(),
            data: b"hello".to_vec(),
        };
        assert_eq!(
            serde_json::to_string(&file).expect("marshal"),
            r#"{"path":"a.md","data":"aGVsbG8="}"#
        );
        let back: FileData =
            serde_json::from_str(r#"{"path":"a.md","data":"aGVsbG8="}"#).expect("unmarshal");
        assert_eq!(back, file);
        assert!(serde_json::from_str::<FileData>(r#"{"data":"not base64!"}"#).is_err());
        let memory: MemoryData =
            serde_json::from_str(r#"{"root":"docs","path":"n.md","data":"aGk="}"#).expect("read");
        assert_eq!(
            (memory.root.as_str(), memory.file.path.as_str()),
            ("docs", "n.md")
        );
        assert_eq!(memory.file.data, b"hi");
    }

    #[test]
    fn canonical_bytes_ignore_key_order_and_spacing() {
        let left = RawValue::from_string(r#"{"b":1,"a":[1, 2]}"#.to_owned()).expect("raw");
        let right = RawValue::from_string(r#"{ "a" : [1,2], "b" : 1 }"#.to_owned()).expect("raw");
        assert_eq!(canonical(Some(&left)), canonical(Some(&right)));
        assert_eq!(canonical(None), Vec::<u8>::new());
        // Go's `json.RawMessage` can carry bytes that do not parse, which is what
        // `canonical`'s fallback answers; a `RawValue` cannot, so that arm is
        // unreachable through this type and only the re-render is pinned.
        let scalar = RawValue::from_string(r#"[1,  2]"#.to_owned()).expect("raw");
        assert_eq!(canonical(Some(&scalar)), br#"[1,2]"#.to_vec());
        let null = RawValue::from_string("null".to_owned()).expect("raw");
        assert_eq!(canonical(Some(&null)), b"null");
        let html = RawValue::from_string(r#"{"a":"<b>&"}"#.to_owned()).expect("raw");
        assert_eq!(
            String::from_utf8(canonical(Some(&html))).expect("utf8"),
            r#"{"a":"\u003cb\u003e\u0026"}"#
        );
    }

    #[test]
    fn a_config_owned_item_reads_through_the_configs_keys() {
        let provider = item(
            "provider",
            "deepseek",
            r#"{"toml":"name = \"deepseek\"\nkind = \"openai\"\nbase_url = \"https://api.deepseek.com\"\napi_key_env = \"DEEPSEEK_RS_KEY\"\nmystery = 7\n"}"#,
        );
        let entry: ProviderEntry = decode_toml(&provider).expect("toml");
        assert_eq!(entry.name, "deepseek");
        assert_eq!(entry.api_key_env, "DEEPSEEK_RS_KEY");
        let broken = item("provider", "x", r#"{"toml":"name = " }"#);
        assert!(decode_toml::<ProviderEntry>(&broken).is_none());
        let no_toml = item("provider", "y", r#"[1,2]"#);
        assert!(decode_toml::<ProviderEntry>(&no_toml).is_none());
        assert_eq!(
            provider.decode_data::<TomlData>().expect("envelope").toml,
            "name = \"deepseek\"\nkind = \"openai\"\nbase_url = \"https://api.deepseek.com\"\napi_key_env = \"DEEPSEEK_RS_KEY\"\nmystery = 7\n"
        );
    }

    #[test]
    fn an_agent_preset_is_read_by_its_own_id() {
        let wrong_prefix = item(
            "agent_preset",
            "builtin:plan",
            r#"{"definition":{"id":"builtin:plan"}}"#,
        );
        assert!(matches!(
            decode_composition_item(&wrong_prefix),
            Err(BackupError::Malformed(_))
        ));
        let mismatched = item(
            "agent_preset",
            "user:one",
            r#"{"definition":{"id":"user:two"}}"#,
        );
        assert!(matches!(
            decode_composition_item(&mismatched),
            Err(BackupError::Malformed(_))
        ));
        let unreadable = item("agent_preset", "user:one", r#"{"toml":"x"}"#);
        assert!(matches!(
            decode_composition_item(&unreadable),
            Err(BackupError::Malformed(_))
        ));
    }
}
