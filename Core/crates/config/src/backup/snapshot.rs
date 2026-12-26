//! The plaintext inside a sealed backup: Go's
//! `internal/ext/configbackup/snapshot.go`.

use std::borrow::Cow;
use std::io::{Read as _, Write as _};

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::backup::consent;

/// Go `FormatVersion` (snapshot.go:18). A reader refuses a newer snapshot rather
/// than guessing at fields it does not know: version 2 added complete hook
/// identities, version 3 the agent-preset item.
pub const FORMAT_VERSION: i64 = 3;

/// Go `maxSnapshotBytes` (snapshot.go:115) — the bound on the *decompressed*
/// plaintext, because gzip expands by up to three orders of magnitude.
const MAX_SNAPSHOT_BYTES: usize = 32 << 20;

/// Go `maxItems` (snapshot.go:116).
const MAX_ITEMS: usize = 5000;

/// Item kinds (snapshot.go:55-66, plus `KindAgentPreset` at composition.go:13).
/// The kind decides how `data` reads and where it is written back.
pub mod kind {
    pub const GENERAL: &str = "general";
    pub const PROVIDER: &str = "provider";
    pub const INTERFACE: &str = "interface";
    pub const SKILL: &str = "skill";
    pub const PLUGIN: &str = "plugin";
    pub const MCP: &str = "mcp";
    pub const MEMORY: &str = "memory";
    pub const HOOK: &str = "hook";
    pub const STATUSLINE: &str = "statusline";
    pub const SECRET: &str = "secret";
    pub const AGENT_PRESET: &str = "agent_preset";
}

/// One box the person ticks at export (Go `type Category string`). An unknown
/// spelling round-trips rather than failing the whole decode, as in Go.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Category(Cow<'static, str>);

impl Category {
    pub const SETTINGS: Self = Self(Cow::Borrowed("settings"));
    pub const EXTENSIONS: Self = Self(Cow::Borrowed("extensions"));
    pub const MEMORY: Self = Self(Cow::Borrowed("memory"));
    pub const AUTOMATION: Self = Self(Cow::Borrowed("automation"));
    pub const SECRETS: Self = Self(Cow::Borrowed("secrets"));

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Go `knownCategory` (snapshot.go:50).
    pub fn is_known(&self) -> bool {
        categories().iter().any(|info| info.id == *self)
    }
}

impl std::fmt::Display for Category {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Go `CategoryInfo` (snapshot.go:32): what an export form needs to draw a box.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CategoryInfo {
    pub id: Category,
    pub default_on: bool,
    /// Restoring this category's items asks per item, whatever the box said.
    pub consent: bool,
}

/// Go `Categories()` (snapshot.go:40) — every category in display order.
pub fn categories() -> Vec<CategoryInfo> {
    [
        (Category::SETTINGS, true, false),
        (Category::EXTENSIONS, true, false),
        (Category::MEMORY, true, false),
        (Category::AUTOMATION, true, true),
        (Category::SECRETS, false, false),
    ]
    .into_iter()
    .map(|(id, default_on, consent)| CategoryInfo {
        id,
        default_on,
        consent,
    })
    .collect()
}

/// Go `Snapshot` (snapshot.go:69): the snapshot inside one envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Snapshot {
    pub format: i64,
    #[serde(with = "ts")]
    pub created_at: DateTime<FixedOffset>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app_version: String,
    pub platform: String,
    pub categories: Vec<Category>,
    pub items: Vec<Item>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<Omission>,
}

/// Go `Item` (snapshot.go:80): one restorable unit. `id` is `"<kind>:<name>"` and
/// unique in a snapshot. `data` stays raw so its bytes survive a round trip the
/// way Go's `json.RawMessage` does.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Item {
    pub id: String,
    pub category: Category,
    pub kind: String,
    pub name: String,
    pub data: Option<Box<RawValue>>,
}

// `RawValue` is a byte buffer with no equality of its own; two items are the same
// when their payload bytes are.
impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.category == other.category
            && self.kind == other.kind
            && self.name == other.name
            && self.data.as_deref().map(RawValue::get) == other.data.as_deref().map(RawValue::get)
    }
}

/// Go `Omission` (snapshot.go:90): what export left out, so the restoring side
/// can say what will not be found rather than let it look lost.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Omission {
    pub kind: String,
    pub name: String,
    pub reason: String,
}

/// The omission reasons (snapshot.go:97-102).
pub mod omission {
    pub const TOO_LARGE: &str = "too_large";
    pub const UNREADABLE: &str = "unreadable";
    pub const NOT_REGULAR_FILE: &str = "not_regular_file";
    pub const HIDDEN: &str = "hidden";
}

/// What a caller tells apart. Go carries these as sentinel errors
/// (snapshot.go:106-112, paths.go:25, plan.go:71, apply.go:17-20); the enum
/// variant is the identity and the payload is only what to show a person.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackupError {
    /// Go `ErrWeakPassphrase` (envelope.go:39).
    #[error("configbackup: passphrase is too short")]
    WeakPassphrase,
    /// Go `ErrCannotDecrypt` (envelope.go:42): a wrong passphrase and a tampered
    /// envelope alike, because an AEAD cannot tell them apart and guessing misleads.
    #[error("configbackup: wrong passphrase or damaged backup")]
    CannotDecrypt,
    /// Go `ErrUnsupportedFormat` (snapshot.go:107).
    #[error("configbackup: snapshot format is newer than this build")]
    UnsupportedFormat,
    /// Go `ErrTooLarge` (snapshot.go:109).
    #[error("configbackup: snapshot exceeds the size limit")]
    TooLarge,
    /// Go `ErrNoCategories` (snapshot.go:110).
    #[error("configbackup: no category selected")]
    NoCategories,
    /// Go `ErrUnknownCategory` (snapshot.go:111).
    #[error("configbackup: unknown category {0:?}")]
    UnknownCategory(String),
    /// Go `ErrUnsafePath` (paths.go:25).
    #[error("configbackup: file path escapes its root: {0}")]
    UnsafePath(String),
    /// Go `ErrPlanExpired` (plan.go:71).
    #[error("configbackup: restore preview expired; open the backup again")]
    PlanExpired,
    /// Go `ErrUnknownItem` (apply.go:19).
    #[error("configbackup: the backup has no such item {0:?}")]
    UnknownItem(String),
    /// Go `ConsentError` (apply.go:23): the selected items that were not
    /// consented to.
    #[error("configbackup: some items need consent before they are restored: {0:?}")]
    ConsentRequired(Vec<String>),
    /// Go `ErrMalformed` (snapshot.go:108), which every structural arm of decode
    /// wraps. The detail names what failed; the variant is the identity.
    #[error("configbackup: snapshot is malformed: {0}")]
    Malformed(String),
    /// An OS or entropy failure under a refusal: whoever touched the disk owns it.
    #[error("configbackup: {0}")]
    Io(String),
}

impl BackupError {
    /// Whether the mount maps this to its single `backup.malformed` refusal, which
    /// is how Go's `errors.Is(err, ErrMalformed)` reads across the four arms.
    pub fn is_malformed(&self) -> bool {
        matches!(self, Self::Malformed(_))
    }
}

/// Go folds the three envelope header arms into `ErrMalformed` with a detail
/// (envelope.go:131-148); they are one refusal code apart from a damaged
/// snapshot only in detail, so they are spelled here rather than at the seam.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HeaderError {
    #[error("not a Reasonix backup")]
    NotABackup,
    #[error("truncated header")]
    Truncated,
    #[error("header is unreadable")]
    Unreadable,
    #[error("parameters out of range")]
    OutOfRange,
}

impl From<HeaderError> for BackupError {
    fn from(err: HeaderError) -> Self {
        Self::Malformed(err.to_string())
    }
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            format: FORMAT_VERSION,
            created_at: epoch(),
            app_version: String::new(),
            platform: String::new(),
            categories: Vec::new(),
            items: Vec::new(),
            omitted: Vec::new(),
        }
    }
}

/// Go's zero `time.Time`, which is what an absent `createdAt` decodes to.
pub(crate) fn epoch() -> DateTime<FixedOffset> {
    NaiveDate::from_ymd_opt(1, 1, 1)
        .expect("year 1")
        .and_hms_opt(0, 0, 0)
        .expect("midnight")
        .and_utc()
        .fixed_offset()
}

/// Go `itemID` (snapshot.go:119).
pub fn item_id(kind: &str, name: &str) -> String {
    format!("{kind}:{name}")
}

impl Item {
    /// The raw JSON bytes of this item's payload, or Go's `null` for none.
    pub fn data_json(&self) -> &str {
        self.data.as_deref().map(RawValue::get).unwrap_or("null")
    }

    /// Reads the payload into one of the shapes in [`crate::backup::items`].
    pub fn decode_data<T: serde::de::DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_str(self.data_json()).ok()
    }
}

/// Go `encode` (snapshot.go:122): gzipped JSON, the plaintext `seal` encrypts.
pub(crate) fn encode(snapshot: &Snapshot) -> Result<Vec<u8>, BackupError> {
    let raw = serde_json::to_vec(snapshot)
        .map_err(|err| BackupError::Io(format!("encode snapshot: {err}")))?;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&raw)
        .map_err(|err| BackupError::Io(format!("gzip snapshot: {err}")))?;
    encoder
        .finish()
        .map_err(|err| BackupError::Io(format!("gzip snapshot: {err}")))
}

/// Go `decode` (snapshot.go:140) — `encode`'s inverse, with the decompressed
/// size bounded because the bytes came off a network.
pub(crate) fn decode(compressed: &[u8]) -> Result<Snapshot, BackupError> {
    let mut reader = flate2::read::GzDecoder::new(compressed);
    let mut raw = Vec::new();
    reader
        .by_ref()
        .take(MAX_SNAPSHOT_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|_| BackupError::Malformed("not gzip".to_owned()))?;
    if raw.len() > MAX_SNAPSHOT_BYTES {
        return Err(BackupError::TooLarge);
    }
    let snapshot: Snapshot = serde_json::from_slice(&raw)
        .map_err(|err| BackupError::Malformed(format!("unreadable JSON: {err}")))?;
    snapshot.validate()?;
    Ok(snapshot)
}

impl Snapshot {
    /// Go `Snapshot.validate` (snapshot.go:162): the structure a reader may trust,
    /// including that an item is filed where its kind is filed.
    pub fn validate(&self) -> Result<(), BackupError> {
        if self.format < 1 {
            return Err(BackupError::Malformed("missing format".to_owned()));
        }
        if self.format > FORMAT_VERSION {
            return Err(BackupError::UnsupportedFormat);
        }
        if self.items.len() > MAX_ITEMS {
            return Err(BackupError::TooLarge);
        }
        let mut seen: Vec<&str> = Vec::with_capacity(self.items.len());
        for item in &self.items {
            if item.id != item_id(&item.kind, &item.name)
                || seen.contains(&item.id.as_str())
                || !item.category.is_known()
            {
                return Err(BackupError::Malformed(format!("item {:?}", item.id)));
            }
            if category_of_kind(&item.kind).as_ref() != Some(&item.category) {
                return Err(BackupError::Malformed(format!(
                    "item {:?} is filed under {:?}",
                    item.id, item.category
                )));
            }
            seen.push(&item.id);
        }
        consent::validate_restorable(self)
    }
}

/// Go `categoryOfKind` (snapshot.go:187): fixed per kind, so a snapshot cannot
/// file a hook under settings to dodge the consent automation carries.
pub fn category_of_kind(kind: &str) -> Option<Category> {
    match kind {
        kind::GENERAL | kind::PROVIDER | kind::INTERFACE | kind::AGENT_PRESET => {
            Some(Category::SETTINGS)
        }
        kind::SKILL | kind::PLUGIN | kind::MCP => Some(Category::EXTENSIONS),
        kind::MEMORY => Some(Category::MEMORY),
        kind::HOOK | kind::STATUSLINE => Some(Category::AUTOMATION),
        kind::SECRET => Some(Category::SECRETS),
        _ => None,
    }
}

/// Go `ParseCategories` (snapshot.go:204): validate a requested set and return it
/// in display order. Asking for secrets implies settings, because a key without
/// the provider that reads it restores nothing.
pub fn parse_categories(raw: &[String]) -> Result<Vec<Category>, BackupError> {
    let mut want: Vec<Category> = Vec::new();
    for entry in raw {
        let category = Category(Cow::Owned(entry.trim().to_owned()));
        if !category.is_known() {
            return Err(BackupError::UnknownCategory(entry.clone()));
        }
        if !want.contains(&category) {
            want.push(category);
        }
    }
    if want.contains(&Category::SECRETS) && !want.contains(&Category::SETTINGS) {
        want.push(Category::SETTINGS);
    }
    let ordered: Vec<Category> = categories()
        .into_iter()
        .map(|info| info.id)
        .filter(|id| want.contains(id))
        .collect();
    if ordered.is_empty() {
        return Err(BackupError::NoCategories);
    }
    Ok(ordered)
}

/// RFC 3339 both ways, the shape Go's `time.Time` marshals to. The workspace's
/// chrono carries no serde feature, so the conversion is spelled here.
pub(crate) mod ts {
    use chrono::{DateTime, FixedOffset, SecondsFormat};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(
        value: &DateTime<FixedOffset>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value
            .to_rfc3339_opts(SecondsFormat::AutoSi, true)
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<DateTime<FixedOffset>, D::Error> {
        let raw = String::deserialize(deserializer)?;
        DateTime::parse_from_rfc3339(&raw).map_err(serde::de::Error::custom)
    }
}

/// One item of every shape the machine reads, with a non-zero UTC offset and an
/// omission, so a lost field or a dropped offset is visible in a round trip.
#[cfg(test)]
pub(crate) fn sample() -> Snapshot {
    let raw = |text: &str| Some(RawValue::from_string(text.to_owned()).expect("payload"));
    Snapshot {
        format: FORMAT_VERSION,
        created_at: DateTime::parse_from_rfc3339("2026-01-02T03:04:05.123456+02:00")
            .expect("timestamp"),
        app_version: "1.0.0-alpha.8".to_owned(),
        platform: "windows/amd64".to_owned(),
        categories: vec![
            Category::SETTINGS,
            Category::EXTENSIONS,
            Category::MEMORY,
            Category::AUTOMATION,
            Category::SECRETS, // consent.go:140 refuses a secret item without it
        ],
        items: vec![
            item(
                kind::GENERAL,
                "appearance",
                r#"{"defaultModel":"deepseek/deepseek-chat","language":"en"}"#,
            ),
            item(
                kind::MEMORY,
                "notes.md",
                r#"{"root":"docs","path":"notes.md","data":"aGVsbG8="}"#,
            ),
            item(
                kind::SKILL,
                "notes",
                r#"{"files":[{"path":"SKILL.md","data":"IyBub3Rlcw=="}]}"#,
            ),
            item(
                kind::HOOK,
                "pre_tool_use#a1b2c3d4e5f6",
                r#"{"event":"pre_tool_use","hook":{"command":"cargo fmt --all","timeout":5000,"env":{"RUST_LOG":"debug"}}}"#,
            ),
            item(
                kind::STATUSLINE,
                "statusline",
                r#"{"command":"C:/bin/status.sh"}"#,
            ),
            item(
                kind::PROVIDER,
                "deepseek",
                r#"{"toml":"name = \"deepseek\"\nkind = \"openai\"\nbase_url = \"https://api.deepseek.com\"\napi_key_env = \"DEEPSEEK_RS_KEY\"\n"}"#,
            ),
            item(
                kind::SECRET,
                "DEEPSEEK_RS_KEY",
                r#"{"key":"DEEPSEEK_RS_KEY","value":"sk-injected-token"}"#,
            ),
            Item {
                id: format!("{}:{}", kind::MCP, "notes"),
                category: Category::EXTENSIONS,
                kind: kind::MCP.to_owned(),
                name: "notes".to_owned(),
                data: raw(
                    r#"{"toml":"name = \"notes\"\ntype = \"stdio\"\ncommand = \"npx\"\nargs = [\"-y\", \"srv\"]\n"}"#,
                ),
            },
        ],
        omitted: vec![Omission {
            kind: kind::SKILL.to_owned(),
            name: "huge".to_owned(),
            reason: omission::TOO_LARGE.to_owned(),
        }],
    }
}

/// A settings item: id derived from kind and name, filed where its kind belongs.
#[cfg(test)]
pub(crate) fn item(item_kind: &str, name: &str, data: &str) -> Item {
    Item {
        id: item_id(item_kind, name),
        category: category_of_kind(item_kind).expect("known kind"),
        kind: item_kind.to_owned(),
        name: name.to_owned(),
        data: Some(RawValue::from_string(data.to_owned()).expect("payload")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(raw: &[&str]) -> Vec<String> {
        raw.iter().map(|entry| (*entry).to_owned()).collect()
    }

    /// A category spelling this build has never heard of, which a snapshot off the
    /// wire may carry and `is_known` must catch.
    fn foreign(raw: &str) -> Category {
        Category(Cow::Owned(raw.to_owned()))
    }

    #[test]
    fn the_category_catalog_is_the_export_form() {
        let catalog = categories();
        let ids: Vec<&str> = catalog.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            ["settings", "extensions", "memory", "automation", "secrets"]
        );
        let secrets = categories().pop().expect("secrets");
        assert!(!secrets.default_on, "keys are opt-in");
        let automation = categories()
            .into_iter()
            .find(|c| c.id == Category::AUTOMATION)
            .expect("automation");
        assert!(automation.consent, "hooks and status lines ask per item");
        assert!(automation.default_on);
    }

    #[test]
    fn parse_categories_orders_and_deduplicates() {
        assert_eq!(
            parse_categories(&strings(&["secrets"])).expect("one"),
            vec![Category::SETTINGS, Category::SECRETS],
            "a key without the provider that reads it restores nothing"
        );
        assert_eq!(
            parse_categories(&strings(&["memory", " settings", "memory"])).expect("some"),
            vec![Category::SETTINGS, Category::MEMORY],
            "the answer is display order, not request order"
        );
        assert_eq!(
            parse_categories(&strings(&["settings"])).expect("some"),
            vec![Category::SETTINGS]
        );
        assert!(matches!(
            parse_categories(&[]),
            Err(BackupError::NoCategories)
        ));
        assert!(matches!(
            parse_categories(&strings(&["hooks"])),
            Err(BackupError::UnknownCategory(name)) if name == "hooks"
        ));
    }

    #[test]
    fn a_kind_is_filed_in_one_category() {
        assert_eq!(category_of_kind(kind::HOOK), Some(Category::AUTOMATION));
        assert_eq!(category_of_kind(kind::SECRET), Some(Category::SECRETS));
        assert_eq!(
            category_of_kind(kind::AGENT_PRESET),
            Some(Category::SETTINGS)
        );
        assert_eq!(category_of_kind("no-such-kind"), None);
        assert!(!foreign("no-such-category").is_known());
        assert!(Category::SETTINGS.is_known());
    }

    #[test]
    fn the_plaintext_round_trips_and_carries_the_wire_shape() {
        let raw = encode(&sample()).expect("encode");
        let back = decode(&raw).expect("decode");
        assert_eq!(back, sample());
        let json: serde_json::Value = {
            let mut plain = Vec::new();
            flate2::read::GzDecoder::new(&raw[..])
                .read_to_end(&mut plain)
                .expect("inflate");
            serde_json::from_slice(&plain).expect("json")
        };
        assert_eq!(json["format"], serde_json::json!(FORMAT_VERSION));
        assert_eq!(
            json["createdAt"].as_str().expect("timestamp"),
            "2026-01-02T03:04:05.123456+02:00",
            "Go's time.Time layout, offset included"
        );
        assert_eq!(
            json["items"][0]["id"].as_str().expect("id"),
            "general:appearance"
        );
        assert_eq!(
            json["items"][6]["data"]["key"].as_str().expect("key"),
            "DEEPSEEK_RS_KEY"
        );
        assert_eq!(
            json["omitted"][0]["reason"].as_str().expect("reason"),
            omission::TOO_LARGE
        );
        assert!(json.get("appVersion").is_some());
    }

    #[test]
    fn an_empty_version_or_a_newer_one_is_not_a_snapshot() {
        let mut older = sample();
        older.format = 0;
        assert!(matches!(
            older.validate(),
            Err(BackupError::Malformed(detail)) if detail == "missing format"
        ));
        let mut newer = sample();
        newer.format = FORMAT_VERSION + 1;
        assert_eq!(newer.validate(), Err(BackupError::UnsupportedFormat));
        assert_eq!(sample().validate(), Ok(()));
    }

    #[test]
    fn an_item_must_belong_to_the_collection_it_claims() {
        let mut misfiled = sample();
        misfiled.items[0].category = Category::MEMORY;
        assert!(matches!(
            misfiled.validate(),
            Err(BackupError::Malformed(_))
        ));
        let mut renamed = sample();
        renamed.items[0].id = "general:other".to_owned();
        assert!(matches!(renamed.validate(), Err(BackupError::Malformed(_))));
        let mut unknown = sample();
        unknown.items[0].category = foreign("nowhere");
        assert!(matches!(unknown.validate(), Err(BackupError::Malformed(_))));
        let mut doubled = sample();
        doubled.items.push(doubled.items[0].clone());
        assert!(matches!(doubled.validate(), Err(BackupError::Malformed(_))));
    }

    #[test]
    fn too_many_items_is_too_large_not_malformed() {
        let mut big = sample();
        big.items = (0..=MAX_ITEMS)
            .map(|index| {
                item(
                    kind::MEMORY,
                    &format!("m{index}.md"),
                    r#"{"path":"m.md","data":""}"#,
                )
            })
            .collect();
        assert_eq!(big.validate(), Err(BackupError::TooLarge));
    }

    #[test]
    fn a_decompression_bomb_is_refused_before_it_is_read() {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(&vec![b'a'; MAX_SNAPSHOT_BYTES + 64 * 1024])
            .expect("write");
        let bomb = encoder.finish().expect("finish");
        assert!(bomb.len() < 1 << 20, "the bomb is small: {}", bomb.len());
        assert_eq!(decode(&bomb), Err(BackupError::TooLarge));
        assert!(
            matches!(decode(b"not gzip at all"), Err(BackupError::Malformed(_))),
            "a foreign byte stream is malformed, not a snapshot"
        );
    }

    #[test]
    fn an_absent_timestamp_is_gos_zero_time() {
        let json = br#"{"format":3,"platform":"x","categories":[],"items":[]}"#;
        let quiet: Snapshot = serde_json::from_slice(json).expect("read");
        assert_eq!(quiet.created_at, epoch());
        assert!(quiet.app_version.is_empty());
    }

    #[test]
    fn item_ids_and_payload_reads() {
        assert_eq!(item_id(kind::HOOK, "x"), "hook:x");
        let bare = Item {
            id: "hook:x".to_owned(),
            kind: kind::HOOK.to_owned(),
            category: Category::AUTOMATION,
            name: "x".to_owned(),
            data: None,
        };
        assert_eq!(
            bare.data_json(),
            "null",
            "Go's nil RawMessage marshals as null"
        );
        assert_eq!(bare.decode_data::<String>(), None);
        assert_eq!(
            sample().items[7].data_json(),
            r#"{"toml":"name = \"notes\"\ntype = \"stdio\"\ncommand = \"npx\"\nargs = [\"-y\", \"srv\"]\n"}"#,
            "the payload survives as the bytes it came as"
        );
    }
}
