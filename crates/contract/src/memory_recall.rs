#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryRecallAudit {
    pub hits: Vec<MemoryRecallHit>,
    pub char_budget: i64,
    pub used_chars: i64,
    pub omitted: i64,
    pub omitted_by_limit: i64,
    pub omitted_by_budget: i64,
    pub suppressed: String,
    pub suppression_code: String,
    pub shadow: Vec<MemoryRecallHit>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryRecallHit {
    pub id: String,
    pub revision: i64,
    pub scope: String,
    pub kind: String,
    pub freshness: String,
    pub score: f64,
}
