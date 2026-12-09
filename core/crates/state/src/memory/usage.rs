use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cap_fs_ext::OpenOptionsFollowExt;
use chrono::{DateTime, Utc};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use super::Store;
use super::error::Error;
use super::lock;
use super::model::{
    Memory, format_memory_time, parse_memory_time_including_zero, present_memory_time,
};
use super::root::{Root, read_nofollow, remove_nofollow, rename_nofollow};

const USAGE_FILE: &str = ".usage.json";
const REINFORCE_FULL: f64 = 1.8;
const REINFORCE_WEAK: f64 = 1.2;
const MAX_STRENGTH_DAYS: f64 = 365.0;
const GO_ZERO_TIME_JSON: &str = "0001-01-01T00:00:00Z";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

reasonix_contract::go_struct! {
    #[derive(PartialEq)]
    pub struct UsageRecord : UsageRecordWire {
        #[serde(
            default,
            deserialize_with = "reasonix_contract::gojson::null_default",
            serialize_with = "serialize_go_float",
            skip_serializing_if = "is_zero_f64"
        )]
        pub strength: f64,
        #[serde(
            default,
            deserialize_with = "deserialize_usage_time",
            serialize_with = "serialize_usage_time"
        )]
        pub last_used_at: Option<DateTime<Utc>>,
        #[serde(
            default,
            deserialize_with = "reasonix_contract::gojson::null_default",
            skip_serializing_if = "reasonix_contract::gojson::is_zero_i64"
        )]
        pub uses: i64,
        #[serde(
            default,
            deserialize_with = "deserialize_usage_time",
            serialize_with = "serialize_usage_time"
        )]
        pub reviewed_at: Option<DateTime<Utc>>,
    }
}

reasonix_contract::go_struct! {
    #[derive(PartialEq)]
    pub struct UsageData : UsageDataWire {
        #[serde(
            default,
            deserialize_with = "null_default_map",
            skip_serializing_if = "BTreeMap::is_empty"
        )]
        pub facts: BTreeMap<String, UsageRecord>,
        #[serde(
            default,
            deserialize_with = "null_default_map",
            serialize_with = "serialize_links",
            skip_serializing_if = "BTreeMap::is_empty"
        )]
        pub links: BTreeMap<String, f64>,
    }
}

fn is_zero_f64(value: &f64) -> bool {
    *value == 0.0
}

fn serialize_usage_time<S>(value: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    let text = value.map_or_else(|| GO_ZERO_TIME_JSON.to_owned(), format_memory_time);
    serializer.serialize_str(&text)
}

fn deserialize_usage_time<'de, D>(de: D) -> Result<Option<DateTime<Utc>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<String>::deserialize(de)?;
    value
        .map(|text| {
            parse_usage_time(&text).ok_or_else(|| D::Error::custom("invalid usage timestamp"))
        })
        .transpose()
}

fn parse_usage_time(value: &str) -> Option<DateTime<Utc>> {
    if value != value.trim() {
        return None;
    }
    let bytes = value.as_bytes();
    // Go's RFC3339 fallback accepts a one-digit hour.
    if bytes.len() >= 19
        && bytes[10] == b'T'
        && bytes[11].is_ascii_digit()
        && bytes[12] == b':'
        && bytes[15] == b':'
    {
        let mut normalized = String::with_capacity(value.len() + 1);
        normalized.push_str(&value[..11]);
        normalized.push('0');
        normalized.push_str(&value[11..]);
        return parse_memory_time_including_zero(&normalized);
    }
    parse_memory_time_including_zero(value)
}

fn null_default_map<'de, D, T>(de: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    let values = Option::<BTreeMap<String, Option<T>>>::deserialize(de)?;
    Ok(values
        .unwrap_or_default()
        .into_iter()
        .map(|(key, value)| (key, value.unwrap_or_default()))
        .collect())
}

fn serialize_links<S>(links: &BTreeMap<String, f64>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    use serde::ser::SerializeMap;

    let mut map = serializer.serialize_map(Some(links.len()))?;
    for (key, value) in links {
        map.serialize_entry(key, &go_raw_float(*value)?)?;
    }
    map.end()
}

fn serialize_go_float<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    go_raw_float(*value)?.serialize(serializer)
}

fn go_raw_float<E>(value: f64) -> Result<Box<RawValue>, E>
where
    E: serde::ser::Error,
{
    if !value.is_finite() {
        return Err(E::custom("non-finite usage number"));
    }
    RawValue::from_string(go_float(value)).map_err(E::custom)
}

fn go_float(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("lowercase exponential float has an exponent");
    let exponent = exponent
        .parse::<i32>()
        .expect("float exponent is an integer");
    let absolute = value.abs();
    if absolute < 1e-6 || absolute >= 1e21 {
        let sign = if exponent >= 0 { "+" } else { "" };
        return format!("{mantissa}e{sign}{exponent}");
    }

    let negative = mantissa.starts_with('-');
    let digits = mantissa
        .trim_start_matches('-')
        .replace('.', "")
        .trim_end_matches('0')
        .to_owned();
    let point = exponent + 1;
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if point <= 0 {
        out.push_str("0.");
        out.push_str(&"0".repeat(usize::try_from(-point).unwrap_or(usize::MAX)));
        out.push_str(&digits);
    } else if point >= digits.len() as i32 {
        out.push_str(&digits);
        out.push_str(
            &"0".repeat(usize::try_from(point - digits.len() as i32).unwrap_or(usize::MAX)),
        );
    } else {
        let point = usize::try_from(point).unwrap_or(0);
        out.push_str(&digits[..point]);
        out.push('.');
        out.push_str(&digits[point..]);
    }
    out
}

pub(crate) fn encode_usage(data: &UsageData) -> Result<Vec<u8>, Error> {
    let json = serde_json::to_string_pretty(data)
        .map_err(|source| Error::io("encode usage", USAGE_FILE, io::Error::other(source)))?;
    let mut json = reasonix_contract::gojson::escape_html(&json);
    json.push('\n');
    Ok(json.into_bytes())
}

pub(crate) fn sanitize_links(links: &mut BTreeMap<String, f64>) {
    links.retain(|_, weight| *weight > 0.0 && weight.is_finite());
}

pub(crate) fn read_usage(dir: &Path) -> UsageData {
    if dir.as_os_str().is_empty() {
        return UsageData::default();
    }
    let path = dir.join(USAGE_FILE);
    if super::fault::fault("read-usage", &path).is_err() {
        return UsageData::default();
    }
    let Ok(raw) = read_nofollow(&path) else {
        return UsageData::default();
    };
    let Ok(mut parsed) = serde_json::from_slice::<UsageData>(&raw) else {
        return UsageData::default();
    };
    sanitize_links(&mut parsed.links);
    parsed
}

fn write_usage(dir: &Path, data: &UsageData) -> Result<(), Error> {
    if dir.as_os_str().is_empty() {
        return Err(Error::io(
            "write usage",
            dir,
            io::Error::from(io::ErrorKind::InvalidInput),
        ));
    }
    reasonix_core::fileutil::mkdir_all_mode(dir, 0o755)
        .map_err(|source| Error::io("create usage directory", dir, source))?;
    let bytes = encode_usage(data)?;
    let path = dir.join(USAGE_FILE);
    let root = Root::open(dir)?;
    let (mut file, temporary) = create_usage_temp(&root, dir)?;
    let result = (|| -> io::Result<()> {
        super::fault::fault("write-usage", &path)?;
        file.write_all(&bytes)
    })();
    drop(file);
    if let Err(source) = result {
        let _ = remove_nofollow(&temporary);
        return Err(Error::io("write usage", path, source));
    }
    rename_nofollow(&temporary, &path)
}

fn create_usage_temp(root: &Root, dir: &Path) -> Result<(cap_std::fs::File, PathBuf), Error> {
    for _ in 0..10_000 {
        let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = format!(
            ".usage.{}.{}.tmp",
            std::process::id(),
            nanos ^ u128::from(serial)
        );
        let mut options = cap_std::fs::OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .follow(cap_fs_ext::FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match root.as_dir().open_with(&name, &options) {
            Ok(file) => return Ok((file, dir.join(name))),
            Err(source) if source.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(source) => return Err(Error::io("create usage temp", dir, source)),
        }
    }
    Err(Error::io(
        "create usage temp",
        dir,
        io::Error::from(io::ErrorKind::AlreadyExists),
    ))
}

pub(crate) fn link_key(a: &str, b: &str) -> String {
    if a > b {
        format!("{b}|{a}")
    } else {
        format!("{a}|{b}")
    }
}

fn usage_dir_for(store: &Store, memory: &Memory) -> PathBuf {
    store.dir_for(memory.resolved_scope())
}

fn load_usage<'a>(by_dir: &'a mut BTreeMap<PathBuf, UsageData>, dir: &Path) -> &'a mut UsageData {
    by_dir
        .entry(dir.to_path_buf())
        .or_insert_with(|| read_usage(dir))
}

pub(crate) fn with_usage(store: &Store, memories: &mut [Memory]) {
    let mut by_dir = BTreeMap::new();
    for dir in store.dirs() {
        if !dir.as_os_str().is_empty() {
            by_dir.insert(dir.clone(), read_usage(&dir));
        }
    }
    for memory in memories {
        let dir = usage_dir_for(store, memory);
        let Some(record) = by_dir.get(&dir).and_then(|data| data.facts.get(&memory.id)) else {
            continue;
        };
        if record.strength > 0.0 {
            memory.strength = record.strength;
        }
        if let Some(last_used_at) = record.last_used_at.filter(present_memory_time) {
            memory.last_used_at = Some(last_used_at);
        }
        if record.uses > 0 {
            memory.uses = record.uses;
        }
        if let Some(reviewed_at) = record.reviewed_at.filter(present_memory_time) {
            memory.reviewed_at = Some(reviewed_at);
        }
    }
}

pub(crate) fn links(store: &Store) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for dir in store.dirs() {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for (key, weight) in read_usage(&dir).links {
            *out.entry(key).or_insert(0.0) += weight;
        }
    }
    out
}

pub(crate) fn record_use(
    store: &Store,
    used: &[Memory],
    weak: bool,
    now: DateTime<Utc>,
) -> Result<(), Error> {
    if store.disabled() || used.is_empty() {
        return Ok(());
    }
    let _files = lock::lock_files(store)?;
    let factor = if weak { REINFORCE_WEAK } else { REINFORCE_FULL };
    let mut by_dir = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for memory in used {
        if memory.id.is_empty() || !seen.insert(memory.id.clone()) {
            continue;
        }
        ids.push(memory.id.clone());
        let dir = usage_dir_for(store, memory);
        let data = load_usage(&mut by_dir, &dir);
        let record = data.facts.entry(memory.id.clone()).or_default();
        let current = if record.strength > 0.0 {
            record.strength
        } else {
            memory.strength_days()
        };
        if !memory.no_decay() {
            record.strength = (current * factor).min(MAX_STRENGTH_DAYS);
        }
        record.last_used_at = Some(now);
        record.uses = record.uses.wrapping_add(1);
    }
    if ids.len() > 1 && !store.dir.as_os_str().is_empty() {
        ids.sort();
        let data = load_usage(&mut by_dir, &store.dir);
        for (index, left) in ids.iter().enumerate() {
            for right in &ids[index + 1..] {
                let key = link_key(left, right);
                *data.links.entry(key).or_insert(0.0) += 1.0;
            }
        }
    }
    for dir in store.dirs() {
        if let Some(data) = by_dir.remove(&dir) {
            write_usage(&dir, &data)?;
        }
    }
    Ok(())
}

pub(crate) fn mark_reviewed(store: &Store, fact: &Memory, now: DateTime<Utc>) -> Result<(), Error> {
    if store.disabled() || fact.id.is_empty() {
        return Ok(());
    }
    let _files = lock::lock_files(store)?;
    let dir = usage_dir_for(store, fact);
    let mut data = read_usage(&dir);
    let record = data.facts.entry(fact.id.clone()).or_default();
    record.reviewed_at = Some(now);
    write_usage(&dir, &data)
}
