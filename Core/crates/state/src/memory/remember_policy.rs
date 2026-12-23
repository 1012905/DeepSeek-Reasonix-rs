use std::fmt;
use std::sync::OnceLock;

use regex::Regex;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::model::{
    Memory, normalize_activation, normalize_fact_scope, normalize_type, trim_go_space_bytes,
};
use super::paths::{parse_memory_reference, slug};
use super::retrieval::{go_lower, go_lowercase, is_digit, is_letter};
use super::{Activation, FactScope, FactType, Store};

pub const MAX_AUTO_REMEMBER_BODY_RUNES: usize = 6000;

#[derive(Clone, Debug, Default)]
pub struct RememberRequest {
    pub id: String,
    pub expected_revision: i64,
    pub name: String,
    pub title: String,
    pub description: String,
    pub fact_type: String,
    pub scope: String,
    pub activation: String,
    pub volatility: String,
    pub subject_key: String,
    pub expires_at: String,
    pub verified: bool,
    pub keywords: String,
    pub galaxy: String,
    pub importance: i64,
    pub body: String,
}

#[derive(Clone, Copy)]
enum RememberField {
    Id,
    ExpectedRevision,
    Name,
    Title,
    Description,
    FactType,
    Scope,
    Activation,
    Volatility,
    SubjectKey,
    ExpiresAt,
    Verified,
    Keywords,
    Galaxy,
    Importance,
    Body,
}

impl RememberField {
    fn from_key(key: &str) -> Option<Self> {
        // Go's JSON field matching uses Unicode simple folding; these two
        // non-ASCII folds are the ones that reach ASCII field names.
        let folded: String = key
            .chars()
            .map(|ch| match ch {
                'ſ' => 's',
                'K' => 'k',
                ch if ch.is_ascii() => ch.to_ascii_lowercase(),
                ch => ch,
            })
            .collect();
        match folded.as_str() {
            "id" => Some(Self::Id),
            "expected_revision" => Some(Self::ExpectedRevision),
            "name" => Some(Self::Name),
            "title" => Some(Self::Title),
            "description" => Some(Self::Description),
            "type" => Some(Self::FactType),
            "scope" => Some(Self::Scope),
            "activation" => Some(Self::Activation),
            "volatility" => Some(Self::Volatility),
            "subject_key" => Some(Self::SubjectKey),
            "expires_at" => Some(Self::ExpiresAt),
            "verified" => Some(Self::Verified),
            "keywords" => Some(Self::Keywords),
            "galaxy" => Some(Self::Galaxy),
            "importance" => Some(Self::Importance),
            "body" => Some(Self::Body),
            _ => None,
        }
    }
}

fn nullable_field<'de, T, M>(map: &mut M) -> Result<T, M::Error>
where
    T: Deserialize<'de> + Default,
    M: MapAccess<'de>,
{
    Ok(map.next_value::<Option<T>>()?.unwrap_or_default())
}

// Go accepts case-insensitive keys and the last duplicate value, but rejects an
// invalid value even when a later duplicate would replace it.
impl<'de> Deserialize<'de> for RememberRequest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(RememberRequestVisitor)
    }
}

struct RememberRequestVisitor;

impl<'de> Visitor<'de> for RememberRequestVisitor {
    type Value = RememberRequest;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a remember request object or null")
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(RememberRequest::default())
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let mut request = RememberRequest::default();
        while let Some(key) = map.next_key::<String>()? {
            let Some(field) = RememberField::from_key(&key) else {
                map.next_value::<IgnoredAny>()?;
                continue;
            };
            match field {
                RememberField::Id => request.id = nullable_field(&mut map)?,
                RememberField::ExpectedRevision => {
                    request.expected_revision = nullable_field(&mut map)?;
                }
                RememberField::Name => request.name = nullable_field(&mut map)?,
                RememberField::Title => request.title = nullable_field(&mut map)?,
                RememberField::Description => {
                    request.description = nullable_field(&mut map)?;
                }
                RememberField::FactType => request.fact_type = nullable_field(&mut map)?,
                RememberField::Scope => request.scope = nullable_field(&mut map)?,
                RememberField::Activation => request.activation = nullable_field(&mut map)?,
                RememberField::Volatility => request.volatility = nullable_field(&mut map)?,
                RememberField::SubjectKey => request.subject_key = nullable_field(&mut map)?,
                RememberField::ExpiresAt => request.expires_at = nullable_field(&mut map)?,
                RememberField::Verified => request.verified = nullable_field(&mut map)?,
                RememberField::Keywords => request.keywords = nullable_field(&mut map)?,
                RememberField::Galaxy => request.galaxy = nullable_field(&mut map)?,
                RememberField::Importance => request.importance = nullable_field(&mut map)?,
                RememberField::Body => request.body = nullable_field(&mut map)?,
            }
        }
        Ok(request)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RememberReason {
    InvalidRequest,
    ReferenceScopeConflict,
    DescriptionAndBodyRequired,
    ProjectStoreUnavailable,
    TypeNotLowRisk,
    GlobalRequiresConfirmation,
    UpdateRequiresConfirmation,
    PinningRequiresConfirmation,
    NameNotDerivable,
    BodyExceedsBudget,
    SensitiveContent,
    StoreUnreadable,
    PossibleDuplicate,
    NewLowRiskProjectFact,
}

impl RememberReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid remember request",
            Self::ReferenceScopeConflict => "memory reference scope conflicts with explicit scope",
            Self::DescriptionAndBodyRequired => "description and body are required",
            Self::ProjectStoreUnavailable => "project memory store is unavailable",
            Self::TypeNotLowRisk => {
                "only explicitly classified project/reference facts are low-risk"
            }
            Self::GlobalRequiresConfirmation => "global memory requires confirmation",
            Self::UpdateRequiresConfirmation => "memory updates require confirmation",
            Self::PinningRequiresConfirmation => {
                "pinning a memory loads it into every session and requires confirmation"
            }
            Self::NameNotDerivable => "memory name cannot be derived",
            Self::BodyExceedsBudget => "memory body exceeds the automatic-write budget",
            Self::SensitiveContent => "memory may contain sensitive information",
            Self::StoreUnreadable => {
                "memory store cannot be read; automatic writes are unavailable"
            }
            Self::PossibleDuplicate => "an existing memory may already cover this fact",
            Self::NewLowRiskProjectFact => "new low-risk project fact",
        }
    }
}

impl fmt::Display for RememberReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RememberAssessment {
    pub auto_allow: bool,
    pub reason: RememberReason,
    pub name: String,
    pub fact_type: Option<FactType>,
    pub scope: Option<FactScope>,
}

pub fn parse_remember_request(args: &[u8]) -> Result<RememberRequest, serde_json::Error> {
    serde_json::from_slice(args)
}

pub fn remember_request_name(request: &RememberRequest) -> String {
    let name = go_trim(&request.name);
    if !name.is_empty() {
        return name.to_owned();
    }
    if request.id.is_empty() {
        if !request.title.is_empty() {
            return slug(&request.title);
        }
        return slug(&request.description);
    }
    String::new()
}

pub fn assess_remember_write(store: &Store, args: &[u8]) -> RememberAssessment {
    let Ok(request) = parse_remember_request(args) else {
        return RememberAssessment {
            auto_allow: false,
            reason: RememberReason::InvalidRequest,
            name: String::new(),
            fact_type: None,
            scope: None,
        };
    };
    let reference = parse_memory_reference(&remember_request_name(&request));
    let mut assessment = RememberAssessment {
        auto_allow: false,
        reason: RememberReason::InvalidRequest,
        name: reference.name,
        fact_type: Some(normalize_type(&request.fact_type)),
        scope: Some(normalize_fact_scope(&request.scope)),
    };
    if reference.qualified {
        if !go_trim(&request.scope).is_empty() && assessment.scope != Some(reference.scope) {
            assessment.reason = RememberReason::ReferenceScopeConflict;
            return assessment;
        }
        assessment.scope = Some(reference.scope);
    }
    if go_trim(&request.description).is_empty() || go_trim(&request.body).is_empty() {
        assessment.reason = RememberReason::DescriptionAndBodyRequired;
        return assessment;
    }
    if store.dir.as_os_str().is_empty() {
        assessment.reason = RememberReason::ProjectStoreUnavailable;
        return assessment;
    }
    let fact_type = go_lowercase(go_trim(&request.fact_type));
    if fact_type != "project" && fact_type != "reference" {
        assessment.reason = RememberReason::TypeNotLowRisk;
        return assessment;
    }
    if assessment.scope != Some(FactScope::Project) {
        assessment.reason = RememberReason::GlobalRequiresConfirmation;
        return assessment;
    }
    if !go_trim(&request.id).is_empty() || request.expected_revision > 0 {
        assessment.reason = RememberReason::UpdateRequiresConfirmation;
        return assessment;
    }
    if normalize_activation(&request.activation) == Some(Activation::Pinned) {
        assessment.reason = RememberReason::PinningRequiresConfirmation;
        return assessment;
    }
    if assessment.name.is_empty() {
        assessment.reason = RememberReason::NameNotDerivable;
        return assessment;
    }
    if request.body.chars().count() > MAX_AUTO_REMEMBER_BODY_RUNES {
        assessment.reason = RememberReason::BodyExceedsBudget;
        return assessment;
    }
    if remember_request_sensitive(&request) {
        assessment.reason = RememberReason::SensitiveContent;
        return assessment;
    }
    let memories = match store.list_all() {
        Ok(memories) => memories,
        Err(_) => {
            assessment.reason = RememberReason::StoreUnreadable;
            return assessment;
        }
    };
    if remember_request_overlaps(&memories, &request, &assessment.name) {
        assessment.reason = RememberReason::PossibleDuplicate;
        return assessment;
    }
    assessment.auto_allow = true;
    assessment.reason = RememberReason::NewLowRiskProjectFact;
    assessment
}

fn remember_request_sensitive(request: &RememberRequest) -> bool {
    let text = [
        request.name.as_str(),
        request.title.as_str(),
        request.description.as_str(),
        request.body.as_str(),
    ]
    .join("\n");
    redact_changes(&text)
        || email_pattern().is_match(&text)
        || text.to_uppercase().contains("BEGIN PRIVATE KEY")
        || text.to_uppercase().contains("BEGIN OPENSSH PRIVATE KEY")
}

fn remember_request_overlaps(memories: &[Memory], request: &RememberRequest, name: &str) -> bool {
    let wanted_title = normalized_memory_phrase(&request.title);
    let wanted_description = normalized_memory_phrase(&request.description);
    memories.iter().any(|existing| {
        slug(&existing.name) == name
            || (!wanted_title.is_empty()
                && normalized_memory_phrase(&existing.title) == wanted_title)
            || (!wanted_description.is_empty()
                && normalized_memory_phrase(&existing.description) == wanted_description)
    })
}

fn normalized_memory_phrase(value: &str) -> String {
    value
        .chars()
        .filter(|ch| is_letter(*ch) || is_digit(*ch))
        .map(go_lower)
        .collect()
}

struct SensitivePatterns {
    url_userinfo: Regex,
    cookie_header: Regex,
    cookie_pair: Regex,
    bearer: Regex,
    openai: Regex,
    github: Regex,
    slack: Regex,
    aws: Regex,
    jwt: Regex,
    email: Regex,
}

fn sensitive_patterns() -> &'static SensitivePatterns {
    static PATTERNS: OnceLock<SensitivePatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| SensitivePatterns {
        url_userinfo: Regex::new(r"(?i)(?-u:\b)([a-z][a-z0-9+.-]*://)([^/\t\n\f\r ]+)@").expect("valid URL userinfo pattern"),
        cookie_header: Regex::new(r"(?i)(?-u:\b)((?:set-)?cookie)([\t\n\f\r ]*[:=][\t\n\f\r ]*)([^=;\t\n\f\r ]+=[^;\t\n\f\r ]*(?:;[\t\n\f\r ]*[^=;\t\n\f\r ]+(?:=[^;\t\n\f\r ]*)?)*)").expect("valid cookie pattern"),
        cookie_pair: Regex::new(r"([^=;\t\n\f\r ]+)=([^;\t\n\f\r ]*)").expect("valid cookie pair pattern"),
        bearer: Regex::new(r"(?i)(?-u:\b)Bearer[\t\n\f\r ]+([A-Za-z0-9._~+/=-]{16,})").expect("valid bearer pattern"),
        openai: Regex::new(r"(?-u:\b)((?:sk|rk)-(?:proj-)?[A-Za-z0-9_-]{12,})(?-u:\b)").expect("valid OpenAI key pattern"),
        github: Regex::new(r"(?-u:\b)(gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,})(?-u:\b)").expect("valid GitHub token pattern"),
        slack: Regex::new(r"(?-u:\b)(xox[baprs]-[A-Za-z0-9-]{16,})(?-u:\b)").expect("valid Slack token pattern"),
        aws: Regex::new(r"(?-u:\b)(AKIA[0-9A-Z]{16}|ASIA[0-9A-Z]{16})(?-u:\b)").expect("valid AWS key pattern"),
        jwt: Regex::new(r"(?-u:\b)(eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+)(?-u:\b)").expect("valid JWT pattern"),
        email: Regex::new(r#"(?i)(?-u:\b)[a-z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+(?-u:\b)"#).expect("valid email pattern"),
    })
}

fn email_pattern() -> &'static Regex {
    &sensitive_patterns().email
}

fn redact_changes(text: &str) -> bool {
    let patterns = sensitive_patterns();
    if patterns.url_userinfo.captures_iter(text).any(|captures| {
        captures
            .get(2)
            .is_some_and(|userinfo| userinfo.as_str() != "[redacted]")
    }) {
        return true;
    }
    if key_values_change(text) {
        return true;
    }
    for captures in patterns.cookie_header.captures_iter(text) {
        let Some(value) = captures.get(3) else {
            continue;
        };
        if patterns
            .cookie_pair
            .captures_iter(value.as_str())
            .any(|pair| {
                pair.get(2)
                    .is_none_or(|value| value.as_str() != "[redacted]")
            })
        {
            return true;
        }
    }
    patterns.bearer.is_match(text)
        || patterns.openai.is_match(text)
        || patterns.github.is_match(text)
        || patterns.slack.is_match(text)
        || patterns.aws.is_match(text)
        || patterns.jwt.is_match(text)
}

/// The key a separator at `sep` closes, without the whitespace or the quote that
/// may sit between the name and the separator.
fn key_bounds(b: &[u8], sep: usize) -> (usize, usize) {
    let mut end = sep;
    while end > 0 && ascii_space(b[end - 1]) {
        end -= 1;
    }
    if end > 0 && is_quote(b[end - 1]) {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && credential_key_byte(b[start - 1]) {
        start -= 1;
    }
    (start, end)
}

/// The value half of a sensitive pair: past an authorization scheme and an
/// opening quote, ending at the token's own delimiter. `None` when the pair has
/// no value bytes left to read.
fn credential_bounds(s: &str, sep: usize) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let mut start = skip_spaces(b, sep + 1);
    if start < b.len() && is_quote(b[start]) {
        start += 1;
    }
    let scheme_start = start;
    start = skip_key_bytes(b, start);
    if start < b.len() && ascii_space(b[start]) && authorization_scheme(&s[scheme_start..start]) {
        start = skip_spaces(b, start);
        if start < b.len() && is_quote(b[start]) {
            start += 1;
        }
    } else {
        start = scheme_start;
    }
    let mut end = start;
    while end < b.len() && !ends_value_token(b[end]) {
        end += 1;
    }
    (end > start).then_some((start, end))
}

/// A credential value stops at whitespace or a pair delimiter, never inside one.
fn ends_value_token(byte: u8) -> bool {
    ascii_space(byte) || is_quote(byte) || matches!(byte, b',' | b';')
}

fn is_quote(byte: u8) -> bool {
    matches!(byte, b'\'' | b'"')
}

fn skip_spaces(b: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < b.len() && ascii_space(b[i]) {
        i += 1;
    }
    i
}

fn skip_key_bytes(b: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < b.len() && credential_key_byte(b[i]) {
        i += 1;
    }
    i
}

fn key_values_change(text: &str) -> bool {
    let bytes = text.as_bytes();
    for separator in 0..bytes.len() {
        if bytes[separator] != b':' && bytes[separator] != b'=' {
            continue;
        }
        let (key_start, key_end) = key_bounds(bytes, separator);
        let key = &text[key_start..key_end];
        if !credential_text_key_sensitive(key) {
            continue;
        }
        let Some((value_start, value_end)) = credential_bounds(text, separator) else {
            continue;
        };
        let value = &text[value_start..value_end];
        if value == "[redacted]" {
            continue;
        }
        if authorization_key(key) || !value.contains("**") {
            return true;
        }
    }
    false
}

fn credential_text_key_sensitive(key: &str) -> bool {
    let lower = go_lowercase(key);
    !matches!(lower.as_str(), "cookie" | "set-cookie")
        && reasonix_core::secrets::credential_key(key)
}

fn credential_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

fn ascii_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

fn authorization_key(key: &str) -> bool {
    let upper = key.to_uppercase();
    upper == "AUTHORIZATION"
        || upper.ends_with("-AUTHORIZATION")
        || upper.ends_with("_AUTHORIZATION")
        || upper.ends_with(".AUTHORIZATION")
}

fn authorization_scheme(scheme: &str) -> bool {
    matches!(
        go_lowercase(scheme).as_str(),
        "bearer" | "basic" | "digest" | "negotiate" | "ntlm" | "token" | "bot" | "apikey"
    )
}

fn go_trim(value: &str) -> &str {
    std::str::from_utf8(trim_go_space_bytes(value.as_bytes())).expect("trim valid UTF-8")
}
