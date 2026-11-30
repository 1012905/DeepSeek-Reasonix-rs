use chrono::{DateTime, Datelike, Duration, Timelike, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FactType {
    User,
    Feedback,
    #[default]
    Project,
    Reference,
    Constraint,
}

impl FactType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Feedback => "feedback",
            Self::Project => "project",
            Self::Reference => "reference",
            Self::Constraint => "constraint",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FactScope {
    #[default]
    Project,
    Global,
}

impl FactScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
        }
    }
}

impl std::fmt::Display for FactScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Activation {
    Relevant,
    Pinned,
}

impl Activation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Relevant => "relevant",
            Self::Pinned => "pinned",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Volatility {
    Evergreen,
    Stable,
    Volatile,
}

impl Volatility {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Evergreen => "evergreen",
            Self::Stable => "stable",
            Self::Volatile => "volatile",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MemoryBody(Vec<u8>);

impl MemoryBody {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn trimmed(&self) -> &[u8] {
        trim_go_space_bytes(&self.0)
    }

    pub(crate) fn trimmed_rune_count(&self) -> usize {
        go_rune_count(self.trimmed())
    }
}

impl AsRef<[u8]> for MemoryBody {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl From<&str> for MemoryBody {
    fn from(value: &str) -> Self {
        Self(value.as_bytes().to_vec())
    }
}

impl From<String> for MemoryBody {
    fn from(value: String) -> Self {
        Self(value.into_bytes())
    }
}

impl From<&[u8]> for MemoryBody {
    fn from(value: &[u8]) -> Self {
        Self(value.to_vec())
    }
}

impl From<Vec<u8>> for MemoryBody {
    fn from(value: Vec<u8>) -> Self {
        Self(value)
    }
}

impl PartialEq<str> for MemoryBody {
    fn eq(&self, other: &str) -> bool {
        self.0 == other.as_bytes()
    }
}

impl PartialEq<&str> for MemoryBody {
    fn eq(&self, other: &&str) -> bool {
        self.0 == other.as_bytes()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Memory {
    pub id: String,
    pub revision: i64,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub name: String,
    pub title: String,
    pub description: String,
    pub fact_type: FactType,
    pub scope: Option<FactScope>,
    pub activation: Option<Activation>,
    pub volatility: Option<Volatility>,
    pub subject_key: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_verified_at: Option<DateTime<Utc>>,
    pub keywords: String,
    pub galaxy: String,
    pub importance: i64,
    pub strength: f64,
    pub last_used_at: Option<DateTime<Utc>>,
    pub uses: i64,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub body: MemoryBody,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            id: String::new(),
            revision: 0,
            created_at: None,
            updated_at: None,
            name: String::new(),
            title: String::new(),
            description: String::new(),
            fact_type: FactType::Project,
            scope: None,
            activation: None,
            volatility: None,
            subject_key: String::new(),
            expires_at: None,
            last_verified_at: None,
            keywords: String::new(),
            galaxy: String::new(),
            importance: 0,
            strength: 0.0,
            last_used_at: None,
            uses: 0,
            reviewed_at: None,
            body: MemoryBody::default(),
        }
    }
}

impl Memory {
    pub fn resolved_scope(&self) -> FactScope {
        self.scope.unwrap_or(FactScope::Project)
    }

    pub fn resolved_importance(&self) -> i64 {
        let importance = normalize_importance(self.importance);
        if importance != 0 {
            importance
        } else {
            default_importance(self.fact_type)
        }
    }

    pub fn no_decay(&self) -> bool {
        self.fact_type == FactType::Constraint
            || resolve_activation(self) == Activation::Pinned
            || self.volatility == Some(Volatility::Evergreen)
    }

    pub fn initial_strength_days(&self) -> f64 {
        match self.volatility {
            Some(Volatility::Stable) => 120.0,
            Some(Volatility::Volatile) => 14.0,
            _ => match self.resolved_importance() {
                1 => 7.0,
                3 => 120.0,
                _ => 30.0,
            },
        }
    }

    pub fn strength_days(&self) -> f64 {
        if self.strength > 0.0 && self.strength.is_finite() {
            self.strength
        } else {
            self.initial_strength_days()
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SaveOptions {
    pub expected_revision: i64,
    pub require_expected_revision: bool,
    pub require_create: bool,
    pub clear_expiry: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SaveResult {
    pub path: std::path::PathBuf,
    pub memory: Memory,
    pub previous: Option<Box<Memory>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ListFilter {
    pub fact_type: Option<FactType>,
    pub scope: Option<FactScope>,
    pub activation: Option<Activation>,
    pub volatility: Option<Volatility>,
    pub subject_key: Option<String>,
}

#[derive(Debug, Default)]
pub struct ListReport {
    pub facts: Vec<Memory>,
    pub unreadable: Vec<super::error::FactReadError>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArchivedMemory {
    pub memory: Memory,
    pub path: std::path::PathBuf,
    pub archived_at: Option<DateTime<Utc>>,
}

pub fn normalize_type(value: &str) -> FactType {
    match value.trim().to_lowercase().as_str() {
        "user" => FactType::User,
        "feedback" => FactType::Feedback,
        "reference" => FactType::Reference,
        "constraint" => FactType::Constraint,
        _ => FactType::Project,
    }
}

pub fn normalize_fact_scope(value: &str) -> FactScope {
    if value.trim().eq_ignore_ascii_case("global") {
        FactScope::Global
    } else {
        FactScope::Project
    }
}

pub fn parse_fact_scope(value: &str) -> Option<FactScope> {
    match value.trim().to_lowercase().as_str() {
        "project" => Some(FactScope::Project),
        "global" => Some(FactScope::Global),
        _ => None,
    }
}

pub fn normalize_activation(value: &str) -> Option<Activation> {
    match value.trim().to_lowercase().as_str() {
        "relevant" => Some(Activation::Relevant),
        "pinned" => Some(Activation::Pinned),
        _ => None,
    }
}

pub fn normalize_volatility(value: &str) -> Option<Volatility> {
    match value.trim().to_lowercase().as_str() {
        "evergreen" => Some(Volatility::Evergreen),
        "stable" => Some(Volatility::Stable),
        "volatile" => Some(Volatility::Volatile),
        _ => None,
    }
}

pub fn resolve_activation(memory: &Memory) -> Activation {
    if let Some(activation) =
        normalize_activation(memory.activation.map(Activation::as_str).unwrap_or(""))
    {
        return activation;
    }
    if memory.resolved_scope() == FactScope::Global
        && matches!(memory.fact_type, FactType::User | FactType::Feedback)
    {
        Activation::Pinned
    } else {
        Activation::Relevant
    }
}

pub fn normalize_galaxy(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(40)
        .collect()
}

pub fn normalize_importance(value: i64) -> i64 {
    if (1..=3).contains(&value) { value } else { 0 }
}

pub fn default_importance(fact_type: FactType) -> i64 {
    match fact_type {
        FactType::Constraint => 3,
        FactType::Reference => 1,
        _ => 2,
    }
}

pub fn normalize_subject_key(value: &str) -> String {
    let mut segments: Vec<String> = Vec::new();
    for segment in value.trim().to_lowercase().split('.') {
        let cleaned: String = segment
            .chars()
            .filter_map(|ch| match ch {
                'a'..='z' | '0'..='9' | '-' => Some(ch),
                ' ' | '_' => Some('_'),
                _ => None,
            })
            .collect();
        let cleaned = cleaned.trim_matches(['_', '-']);
        if !cleaned.is_empty() {
            segments.push(cleaned.to_owned());
        }
    }
    segments.join(".")
}

pub(crate) fn trim_go_space_bytes(mut input: &[u8]) -> &[u8] {
    let mut offset = 0;
    while offset < input.len() {
        let (rune, width) = go_rune_at(&input[offset..]);
        if rune.is_some_and(char::is_whitespace) {
            offset += width;
        } else {
            break;
        }
    }
    input = &input[offset..];
    let mut end = input.len();
    while end > 0 {
        let Some((rune, width)) = go_rune_before(&input[..end]) else {
            end -= 1;
            continue;
        };
        if rune.is_some_and(char::is_whitespace) {
            end -= width;
        } else {
            break;
        }
    }
    &input[..end]
}

pub(crate) fn one_line_bytes(input: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut offset = 0;
    let mut pending_space = false;
    while offset < input.len() {
        let (rune, width) = go_rune_at(&input[offset..]);
        if rune.is_some_and(char::is_whitespace) {
            pending_space = !output.is_empty();
        } else {
            if pending_space {
                output.push(b' ');
                pending_space = false;
            }
            output.extend_from_slice(&input[offset..offset + width]);
        }
        offset += width;
    }
    output
}

fn go_rune_count(input: &[u8]) -> usize {
    let mut count = 0;
    let mut offset = 0;
    while offset < input.len() {
        let (_, width) = go_rune_at(&input[offset..]);
        offset += width;
        count += 1;
    }
    count
}

fn go_rune_at(input: &[u8]) -> (Option<char>, usize) {
    let Some(&first) = input.first() else {
        return (None, 0);
    };
    if first.is_ascii() {
        return (Some(char::from(first)), 1);
    }
    let width = match first {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return (None, 1),
    };
    if input.len() >= width
        && let Ok(text) = std::str::from_utf8(&input[..width])
        && let Some(character) = text.chars().next()
    {
        return (Some(character), width);
    }
    (None, 1)
}

fn go_rune_before(input: &[u8]) -> Option<(Option<char>, usize)> {
    let start = input.len().saturating_sub(4);
    let mut fallback = None;
    for index in (start..input.len()).rev() {
        let (rune, width) = go_rune_at(&input[index..]);
        if index + width == input.len() {
            if rune.is_some() {
                return Some((rune, width));
            }
            fallback = Some((rune, width));
        }
    }
    fallback
}

pub fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn html_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn legacy_memory_id(name: &str, scope: FactScope) -> String {
    let input = format!(
        "reasonix-memory-v2\0{}\0{}",
        scope.as_str(),
        super::paths::slug(name)
    );
    let digest = Sha256::digest(input.as_bytes());
    format!("legacy-{}", hex(&digest[..12]))
}

pub(crate) fn new_memory_id(name: &str, now: DateTime<Utc>) -> String {
    let mut random = [0_u8; 16];
    if getrandom::fill(&mut random).is_ok() {
        return format!("mem-{}", hex(&random));
    }
    let digest = Sha256::digest(
        format!("{name}\0{}", now.timestamp_nanos_opt().unwrap_or_default()).as_bytes(),
    );
    format!("mem-{}", hex(&digest[..16]))
}

pub(crate) fn parse_positive_int(value: &str) -> i64 {
    value
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .unwrap_or(0)
}

pub(crate) fn parse_memory_time(value: &str) -> Option<DateTime<Utc>> {
    parse_memory_time_value(value).filter(present_memory_time)
}

pub(crate) fn parse_memory_time_including_zero(value: &str) -> Option<DateTime<Utc>> {
    parse_memory_time_value(value)
}

pub fn parse_memory_expiry(value: &str) -> Option<DateTime<Utc>> {
    let value = value.trim();
    if let Some(value) = parse_memory_time_value(value) {
        return Some(value);
    }
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 4 | 7) || byte.is_ascii_digit())
    {
        return None;
    }
    let date = chrono::NaiveDate::from_ymd_opt(
        decimal(&bytes[0..4])? as i32,
        decimal(&bytes[5..7])?,
        decimal(&bytes[8..10])?,
    )?;
    Some(date.and_hms_opt(0, 0, 0)?.and_utc())
}

fn parse_memory_time_value(value: &str) -> Option<DateTime<Utc>> {
    let value = value.trim();
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let date = chrono::NaiveDate::from_ymd_opt(
        decimal(&bytes[0..4])? as i32,
        decimal(&bytes[5..7])?,
        decimal(&bytes[8..10])?,
    )?;
    let hour = decimal(&bytes[11..13])?;
    let minute = decimal(&bytes[14..16])?;
    let second = decimal(&bytes[17..19])?;
    let mut index = 19;
    let mut nanos = 0;
    if matches!(bytes[index], b'.' | b',') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == start {
            return None;
        }
        let digits = (index - start).min(9);
        nanos = decimal(&bytes[start..start + digits])? * 10_u32.pow(9 - digits as u32);
    }
    let offset = match bytes.get(index) {
        Some(b'Z') if index + 1 == bytes.len() => 0,
        Some(sign @ (b'+' | b'-')) if index + 6 == bytes.len() => {
            let zone = &bytes[index + 1..];
            if zone[2] != b':' {
                return None;
            }
            let hours = decimal(&zone[0..2])?;
            let minutes = decimal(&zone[3..5])?;
            // Go accepts zone hours through 24 and minutes through 60.
            if hours > 24 || minutes > 60 {
                return None;
            }
            let minutes = i64::from(hours) * 60 + i64::from(minutes);
            if *sign == b'-' { -minutes } else { minutes }
        }
        _ => return None,
    };
    let local = date
        .and_hms_opt(hour, minute, second)?
        .with_nanosecond(nanos)?;
    let utc = local.checked_sub_signed(Duration::minutes(offset))?;
    Some(DateTime::from_naive_utc_and_offset(utc, Utc))
}

const GO_ZERO_TIME: i64 = -62_135_596_800;

pub(crate) fn present_memory_time(value: &DateTime<Utc>) -> bool {
    value.timestamp() != GO_ZERO_TIME || value.timestamp_subsec_nanos() != 0
}

fn decimal(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    bytes.iter().try_fold(0_u32, |value, byte| {
        value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))
    })
}

pub(crate) fn format_memory_time(value: DateTime<Utc>) -> String {
    let mut text = value.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = value.timestamp_subsec_nanos();
    if nanos != 0 {
        let fraction = format!("{nanos:09}");
        text.push('.');
        text.push_str(fraction.trim_end_matches('0'));
    }
    text.push('Z');
    text
}

pub(crate) fn format_archive_time(value: DateTime<Utc>) -> String {
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}.{:03}",
        value.year(),
        value.month(),
        value.day(),
        value.hour(),
        value.minute(),
        value.second(),
        value.timestamp_subsec_millis(),
    )
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}
