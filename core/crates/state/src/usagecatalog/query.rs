//! Reading the projection back: a day's rollups, the costs that belong to
//! them, and the unpriced calls a range carries.

use super::Catalog;
use crate::projectiondb::ProjectionError;

/// One currency's total. Currencies never add, so they never share a column
/// with each other or with the token counts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CostAmount {
    pub currency: String,
    /// The empty mode is billed cost and "estimate" a subscription-equivalent
    /// estimate; the two are never added.
    pub mode: String,
    pub amount: i64,
    /// Set when any row folded in here was priced from a fallback rate card
    /// rather than a provider-reported amount.
    pub estimated: bool,
}

/// A day's usage of one model, with the costs that belong to it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rollup {
    pub day: String,
    pub source: String,
    pub model_ref: String,
    pub provider: String,
    pub prompt: i64,
    pub completion: i64,
    pub reasoning: i64,
    pub cache_hit: i64,
    pub cache_miss: i64,
    pub total: i64,
    pub requests: i64,
    pub turns: i64,
    /// The rows behind this rollup whose money is unknown; the sum of their
    /// costs is a floor.
    pub cost_incomplete: i64,
    pub costs: Vec<CostAmount>,
}

impl Catalog {
    /// Reads the rollups of a day range, with their costs as the view reads
    /// them. The source filter is optional; "all" reads every source.
    pub fn query(
        &self,
        from_day: &str,
        to_day: &str,
        source: &str,
        view: &str,
    ) -> Result<Vec<Rollup>, ProjectionError> {
        let (where_clause, args) = range_filter(from_day, to_day, source);
        let mut rollups = self.with_conn(|conn| {
            let sql = format!(
                "SELECT day,source,model_ref,provider,prompt,completion,reasoning,cache_hit,cache_miss,total,requests,turns,cost_incomplete
                 FROM usage_rollups WHERE {where_clause} ORDER BY day,source,model_ref"
            );
            let mut statement = conn.prepare(&sql)?;
            let mut rows = statement.query(rusqlite::params_from_iter(args.iter()))?;
            let mut found = Vec::new();
            while let Some(row) = rows.next()? {
                found.push(Rollup {
                    day: row.get(0)?,
                    source: row.get(1)?,
                    model_ref: row.get(2)?,
                    provider: row.get(3)?,
                    prompt: row.get(4)?,
                    completion: row.get(5)?,
                    reasoning: row.get(6)?,
                    cache_hit: row.get(7)?,
                    cache_miss: row.get(8)?,
                    total: row.get(9)?,
                    requests: row.get(10)?,
                    turns: row.get(11)?,
                    cost_incomplete: row.get(12)?,
                    costs: Vec::new(),
                });
            }
            Ok(found)
        })?;
        if rollups.is_empty() {
            return Ok(rollups);
        }
        let mut cost_args = args.clone();
        cost_args.push(view.to_string());
        let costs = self.with_conn(|conn| {
            let sql = format!(
                "SELECT day,source,model_ref,currency,mode,cost,estimated
                 FROM usage_cost WHERE {where_clause} AND view=?"
            );
            let mut statement = conn.prepare(&sql)?;
            let mut rows = statement.query(rusqlite::params_from_iter(cost_args.iter()))?;
            let mut found = Vec::new();
            while let Some(row) = rows.next()? {
                found.push((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    CostAmount {
                        currency: row.get(3)?,
                        mode: row.get(4)?,
                        amount: row.get(5)?,
                        estimated: row.get::<_, i64>(6)? != 0,
                    },
                ));
            }
            Ok(found)
        })?;
        for (day, source, model_ref, amount) in costs {
            if let Some(rollup) = rollups.iter_mut().find(|rollup| {
                rollup.day == day && rollup.source == source && rollup.model_ref == model_ref
            }) {
                rollup.costs.push(amount);
            }
        }
        Ok(rollups)
    }

    /// Counts the range's unpriced calls and names the distinct reasons their
    /// rows recorded, sorted. It reads the stored predicate, so it answers
    /// what the exact JSONL read answers.
    pub fn unpriced_in_range(
        &self,
        from_day: &str,
        to_day: &str,
        source: &str,
    ) -> Result<(i64, Vec<String>), ProjectionError> {
        let (where_clause, args) = range_filter(from_day, to_day, source);
        let sql = format!(
            "SELECT incomplete_reason,COUNT(*) FROM usage_records
             WHERE {where_clause} AND cost_incomplete=1 GROUP BY incomplete_reason"
        );
        let found = self.with_conn(|conn| {
            let mut statement = conn.prepare(&sql)?;
            let mut rows = statement.query(rusqlite::params_from_iter(args.iter()))?;
            let mut grouped = Vec::new();
            while let Some(row) = rows.next()? {
                grouped.push((row.get::<_, String>(0)?, row.get::<_, i64>(1)?));
            }
            Ok(grouped)
        })?;
        let mut calls = 0;
        let mut reasons = Vec::new();
        for (reason, count) in found {
            calls += count;
            if !reason.is_empty() {
                reasons.push(reason);
            }
        }
        reasons.sort();
        Ok((calls, reasons))
    }
}

/// The predicate a range read shares: the days, and the optional source.
fn range_filter(from_day: &str, to_day: &str, source: &str) -> (String, Vec<String>) {
    let mut where_clause = String::from("day>=?1 AND day<=?2");
    let mut args = vec![from_day.to_string(), to_day.to_string()];
    if !source.is_empty() && source != "all" {
        where_clause.push_str(" AND source=?3");
        args.push(source.to_string());
    }
    (where_clause, args)
}
