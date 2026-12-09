use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::error::Error;
use super::{FactReadError, Freshness, Memory};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RecallOptions {
    pub limit: i64,
    pub max_chars: i64,
    pub now: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecallHit {
    pub memory: Memory,
    pub score: f64,
    pub freshness: Freshness,
    pub reason: String,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShadowHit {
    pub id: String,
    pub score: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SuppressionCode {
    CarriedNote,
    RetrievalOff,
    GenericTurn,
    EmptyStore,
    StoreUnreadable,
    NoSearchableTerms,
    NoDistinctiveMatch,
    OverBudget,
}

impl SuppressionCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CarriedNote => "carried-note",
            Self::RetrievalOff => "retrieval-off",
            Self::GenericTurn => "generic-turn",
            Self::EmptyStore => "empty-store",
            Self::StoreUnreadable => "store-unreadable",
            Self::NoSearchableTerms => "no-searchable-terms",
            Self::NoDistinctiveMatch => "no-distinctive-match",
            Self::OverBudget => "over-budget",
        }
    }
}

impl fmt::Display for SuppressionCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SuppressionCode {
    type Err = UnknownSuppressionCode;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "carried-note" => Ok(Self::CarriedNote),
            "retrieval-off" => Ok(Self::RetrievalOff),
            "generic-turn" => Ok(Self::GenericTurn),
            "empty-store" => Ok(Self::EmptyStore),
            "store-unreadable" => Ok(Self::StoreUnreadable),
            "no-searchable-terms" => Ok(Self::NoSearchableTerms),
            "no-distinctive-match" => Ok(Self::NoDistinctiveMatch),
            "over-budget" => Ok(Self::OverBudget),
            _ => Err(UnknownSuppressionCode),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnknownSuppressionCode;

impl fmt::Display for UnknownSuppressionCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unknown memory recall suppression code")
    }
}

impl std::error::Error for UnknownSuppressionCode {}

#[allow(non_snake_case)]
pub fn SuppressReason(code: SuppressionCode, sentence: &str) -> String {
    format!("{}: {sentence}", code.as_str())
}

#[derive(Debug)]
pub struct RecallResult {
    pub query: String,
    pub hits: Vec<RecallHit>,
    pub omitted_by_limit: usize,
    pub omitted_by_budget: usize,
    pub char_budget: i64,
    pub used_chars: i64,
    pub suppressed: String,
    pub suppression_code: Option<SuppressionCode>,
    pub store_error: Option<Error>,
    pub store_error_code: Option<&'static str>,
    pub unreadable: Vec<FactReadError>,
    pub shadow_hits: Vec<ShadowHit>,
    block: String,
}

impl Default for RecallResult {
    fn default() -> Self {
        Self::new(String::new(), 0)
    }
}

impl RecallResult {
    pub fn new(query: String, char_budget: i64) -> Self {
        Self {
            query,
            hits: Vec::new(),
            omitted_by_limit: 0,
            omitted_by_budget: 0,
            char_budget,
            used_chars: 0,
            suppressed: String::new(),
            suppression_code: None,
            store_error: None,
            store_error_code: None,
            unreadable: Vec::new(),
            shadow_hits: Vec::new(),
            block: String::new(),
        }
    }

    pub fn block(&self) -> &str {
        &self.block
    }

    pub fn suppress(&mut self, code: SuppressionCode, sentence: &str) {
        self.suppression_code = Some(code);
        self.suppressed = SuppressReason(code, sentence);
    }

    pub(crate) fn set_block(&mut self, block: String) {
        self.used_chars = block.chars().count() as i64;
        self.block = block;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Override {
    pub project: Memory,
    pub global: Memory,
    pub key: String,
}
