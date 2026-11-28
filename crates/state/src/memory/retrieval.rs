#![allow(non_snake_case)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::OnceLock;

use regex::Regex;
use unicode_general_category::{GeneralCategory, get_general_category};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct NoSearchableTerms;

impl fmt::Display for NoSearchableTerms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("query must contain at least one letter or number")
    }
}

impl std::error::Error for NoSearchableTerms {}

pub(super) fn is_letter(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
    )
}

pub(super) fn is_digit(ch: char) -> bool {
    get_general_category(ch) == GeneralCategory::DecimalNumber
}

pub(super) fn is_upper(ch: char) -> bool {
    get_general_category(ch) == GeneralCategory::UppercaseLetter
}

pub(super) fn go_lower(ch: char) -> char {
    if get_general_category(ch) == GeneralCategory::Unassigned {
        return ch;
    }
    ch.to_lowercase().next().unwrap_or(ch)
}

pub(super) fn go_lowercase(value: &str) -> String {
    value.chars().map(go_lower).collect()
}

fn cjk() -> &'static Regex {
    static CJK: OnceLock<Regex> = OnceLock::new();
    CJK.get_or_init(|| {
        Regex::new(r"^[\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}]$")
            .expect("valid CJK script expression")
    })
}

pub(super) fn is_cjk(ch: char) -> bool {
    // Go 1.26.11 uses Unicode 15.0; regex's Unicode 16 tables add Han Extension I.
    if (0x2ebf0..=0x2ee5d).contains(&(ch as u32)) {
        return false;
    }
    cjk().is_match(&ch.to_string())
}

pub(super) fn Tokens(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut previous = '\0';
    let mut cjk_run = 0usize;
    for ch in value.chars() {
        if is_cjk(ch) {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            if cjk_run > 0 {
                out.push(format!("{previous}{ch}"));
            }
            previous = ch;
            cjk_run += 1;
        } else if is_letter(ch) || is_digit(ch) || ch == '_' {
            if cjk_run == 1 {
                out.push(previous.to_string());
            }
            cjk_run = 0;
            word.push(go_lower(ch));
        } else {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            if cjk_run == 1 {
                out.push(previous.to_string());
            }
            cjk_run = 0;
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    if cjk_run == 1 {
        out.push(previous.to_string());
    }
    out
}

pub(super) fn Unique(input: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(input.len());
    for term in input {
        if !term.is_empty() && seen.insert(term.clone()) {
            out.push(term.clone());
        }
    }
    out
}

pub(super) fn Counts(terms: &[String]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for term in terms {
        *counts.entry(term.clone()).or_default() += 1;
    }
    counts
}

pub(super) fn BM25Score(
    counts: &BTreeMap<String, usize>,
    length: usize,
    query_terms: &[String],
    df: &BTreeMap<String, usize>,
    total_docs: usize,
    avg_len: f64,
) -> f64 {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    if length == 0 || total_docs == 0 {
        return 0.0;
    }
    let avg_len = if avg_len <= 0.0 { 1.0 } else { avg_len };
    let mut score = 0.0;
    for term in query_terms {
        let tf = counts.get(term).copied().unwrap_or(0);
        let term_df = df.get(term).copied().unwrap_or(0);
        if tf == 0 || term_df == 0 {
            continue;
        }
        let idf = (1.0 + (total_docs as f64 - term_df as f64 + 0.5) / (term_df as f64 + 0.5)).ln();
        let tf = tf as f64;
        let doc_len = length as f64;
        score += idf * (tf * (K1 + 1.0)) / (tf + K1 * (1.0 - B + B * doc_len / avg_len));
    }
    score
}

pub(super) fn DocumentFrequency(docs: &[BTreeMap<String, usize>]) -> BTreeMap<String, usize> {
    let mut df = BTreeMap::new();
    for counts in docs {
        for term in counts.keys() {
            *df.entry(term.clone()).or_default() += 1;
        }
    }
    df
}

pub(super) fn KeepTopRelativeScore<T>(
    items: Vec<T>,
    ratio: f64,
    mut score: impl FnMut(&T) -> f64,
) -> Vec<T> {
    if items.is_empty() || ratio <= 0.0 {
        return items;
    }
    let top = score(&items[0]);
    if top <= 0.0 {
        return items;
    }
    let cutoff = top * ratio;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        if index == 0 || score(&item) >= cutoff {
            out.push(item);
        }
    }
    out
}

pub(super) fn QueryTerms(query: &str) -> Result<Vec<String>, NoSearchableTerms> {
    let terms = Unique(&Tokens(query.trim()));
    if terms.is_empty() {
        Err(NoSearchableTerms)
    } else {
        Ok(terms)
    }
}

pub(super) fn compact_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn MakeSnippet(text: &str, query: &str, terms: &[String], max_runes: usize) -> String {
    let text = compact_whitespace(text);
    if max_runes == 0 || text.chars().count() <= max_runes {
        return text;
    }
    let lower = go_lowercase(&text);
    let query = go_lowercase(query.trim());
    let mut index = None;
    if !query.is_empty() {
        index = lower.find(&query);
    }
    if index.is_none() {
        for term in terms {
            if term.chars().count() == 1 && !is_cjk(term.chars().next().unwrap_or('\0')) {
                continue;
            }
            if let Some(found) = lower.find(term) {
                index = Some(found);
                break;
            }
        }
    }
    snippet_around(&text, index.unwrap_or(0) as isize, max_runes)
}

pub(super) fn snippet_around(text: &str, byte_index: isize, max_runes: usize) -> String {
    let mut byte_index = byte_index.clamp(0, text.len() as isize) as usize;
    while byte_index > 0 && byte_index < text.len() && !text.is_char_boundary(byte_index) {
        byte_index -= 1;
    }
    let runes = text.chars().collect::<Vec<_>>();
    let position = text[..byte_index].chars().count();
    let mut start = position.saturating_sub(max_runes / 2);
    let end = start.saturating_add(max_runes).min(runes.len());
    if end == runes.len() {
        start = end.saturating_sub(max_runes);
    }
    let prefix = if start > 0 { "..." } else { "" };
    let suffix = if end < runes.len() { "..." } else { "" };
    format!(
        "{prefix}{}{suffix}",
        runes[start..end].iter().collect::<String>()
    )
}

pub(super) fn TokensV2(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = Vec::new();
    let mut previous = '\0';
    let mut cjk_run = 0usize;
    for ch in value.chars() {
        if is_cjk(ch) {
            flush_v2_word(&mut word, &mut out);
            out.push(ch.to_string());
            if cjk_run > 0 {
                out.push(format!("{previous}{ch}"));
            }
            previous = ch;
            cjk_run += 1;
        } else if is_letter(ch) || is_digit(ch) || ch == '_' {
            cjk_run = 0;
            word.push(ch);
        } else {
            flush_v2_word(&mut word, &mut out);
            cjk_run = 0;
        }
    }
    flush_v2_word(&mut word, &mut out);
    out
}

fn flush_v2_word(word: &mut Vec<char>, out: &mut Vec<String>) {
    if word.is_empty() {
        return;
    }
    let lower = word.iter().map(|ch| go_lower(*ch)).collect::<String>();
    out.push(lower.clone());
    for segment in split_code_symbol(word) {
        if segment != lower {
            out.push(segment);
        }
    }
    word.clear();
}

pub(super) fn split_code_symbol(word: &[char]) -> Vec<String> {
    let mut segments = Vec::new();
    let mut segment = Vec::new();
    for (index, ch) in word.iter().copied().enumerate() {
        let boundary = ch == '_'
            || (index > 0 && is_upper(ch) && !is_upper(word[index - 1]))
            || (index > 0 && is_digit(ch) != is_digit(word[index - 1]));
        if boundary {
            flush_code_segment(&mut segment, &mut segments);
        }
        if ch != '_' {
            segment.push(ch);
        }
    }
    flush_code_segment(&mut segment, &mut segments);
    if segments.len() < 2 {
        Vec::new()
    } else {
        segments
    }
}

fn flush_code_segment(segment: &mut Vec<char>, segments: &mut Vec<String>) {
    if segment.len() > 1 {
        segments.push(segment.iter().map(|ch| go_lower(*ch)).collect());
    }
    segment.clear();
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct FieldedDoc {
    pub id: String,
    pub fields: BTreeMap<String, String>,
}

impl FieldedDoc {
    pub(super) fn new<K, V>(id: impl Into<String>, fields: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<String>,
    {
        Self {
            id: id.into(),
            fields: fields
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct V2Hit {
    pub id: String,
    pub score: f64,
}

impl V2Hit {
    pub(super) fn new(id: impl Into<String>, score: f64) -> Self {
        Self {
            id: id.into(),
            score,
        }
    }
}

fn field_weight(field: &str) -> f64 {
    match field {
        "name" | "title" => 2.5,
        "keywords" | "subject" => 2.0,
        "description" => 1.5,
        "body" => 1.0,
        _ => 1.0,
    }
}

pub(super) fn RankV2(query: &str, docs: &[FieldedDoc]) -> Vec<V2Hit> {
    let query_terms = Unique(&TokensV2(query));
    if query_terms.is_empty() || docs.is_empty() {
        return Vec::new();
    }
    let mut corpus = Vec::with_capacity(docs.len());
    let mut df = BTreeMap::new();
    let mut total_len = 0.0;
    for doc in docs {
        let mut tf = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut length = 0.0;
        for (field, text) in &doc.fields {
            let weight = field_weight(field);
            for term in TokensV2(text) {
                *tf.entry(term.clone()).or_default() += weight;
                length += weight;
                seen.insert(term);
            }
        }
        for term in seen {
            *df.entry(term).or_default() += 1;
        }
        total_len += length;
        corpus.push((doc.id.clone(), tf, length));
    }
    let avg_len = if total_len <= 0.0 {
        1.0
    } else {
        total_len / corpus.len() as f64
    };
    let mut hits = Vec::new();
    for (id, tf, length) in corpus {
        let mut score = 0.0;
        for term in &query_terms {
            let frequency = tf.get(term).copied().unwrap_or(0.0);
            let term_df = df.get(term).copied().unwrap_or(0);
            if frequency == 0.0 || term_df == 0 {
                continue;
            }
            let idf =
                (1.0 + (docs.len() as f64 - term_df as f64 + 0.5) / (term_df as f64 + 0.5)).ln();
            score += idf * (frequency * 2.2) / (frequency + 1.2 * (0.25 + 0.75 * length / avg_len));
        }
        if score > 0.0 {
            hits.push(V2Hit::new(id, score));
        }
    }
    SortHitsDesc(&mut hits);
    hits
}

pub(super) fn SortHitsDesc(hits: &mut [V2Hit]) {
    hits.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| left.id.cmp(&right.id))
    });
}
