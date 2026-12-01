//! How one record reaches the tables: the row itself, the rollup and cost it
//! projects into, and the re-derivation a reindex performs.

use rusqlite::Transaction;
use rusqlite::params;

use super::costview::{COST_VIEWS, cost_mode};
use super::types::{AppendReceipt, Entry};

/// Stores one row with the cost it was quoted at, so a day's rollups can be
/// derived again from its records alone.
pub(crate) fn insert_record(
    tx: &Transaction<'_>,
    receipt: &AppendReceipt,
    entry: &Entry,
) -> rusqlite::Result<()> {
    let mut entry = entry.clone();
    if entry.total > 0 && entry.requests <= 0 {
        entry.requests = 1;
    }
    let estimated = i64::from(entry.cost_estimated);
    let incomplete = i64::from(entry.cost_incomplete);
    tx.execute(
        "INSERT OR IGNORE INTO usage_records(file_path,byte_offset,byte_length,line_hash,day,source,
         model_ref,provider,prompt,completion,reasoning,cache_hit,cache_miss,total,requests,turns,cost,cost_currency,cost_estimated,
         cost_incomplete,incomplete_reason,valuation_cny,valuation_usd,billing_mode) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24)",
        params![
            receipt.path,
            receipt.offset,
            receipt.length as i64,
            receipt.line_hash,
            entry.day,
            entry.source,
            entry.model_ref,
            entry.provider,
            entry.prompt,
            entry.completion,
            entry.reasoning,
            entry.cache_hit,
            entry.cache_miss,
            entry.total,
            entry.requests,
            entry.turns,
            entry.cost,
            entry.cost_currency,
            estimated,
            incomplete,
            entry.incomplete_reason,
            entry.valuations.get("CNY").copied(),
            entry.valuations.get("USD").copied(),
            entry.billing_mode,
        ],
    )?;
    Ok(())
}

/// Adds one new row to its day's rollup and cost. Only a row that was just
/// inserted may be projected; anything else is rederived.
pub(crate) fn project_record(tx: &Transaction<'_>, entry: &Entry) -> rusqlite::Result<()> {
    let mut entry = entry.clone();
    if entry.total > 0 && entry.requests <= 0 {
        entry.requests = 1;
    }
    let incomplete = i64::from(entry.cost_incomplete);
    tx.execute(
        "INSERT INTO usage_rollups(day,source,model_ref,provider,prompt,completion,reasoning,cache_hit,
         cache_miss,total,requests,turns,cost_incomplete) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
         ON CONFLICT(day,source,model_ref) DO UPDATE SET
         prompt=prompt+excluded.prompt,completion=completion+excluded.completion,reasoning=reasoning+excluded.reasoning,
         cache_hit=cache_hit+excluded.cache_hit,cache_miss=cache_miss+excluded.cache_miss,total=total+excluded.total,
         requests=requests+excluded.requests,turns=turns+excluded.turns,cost_incomplete=cost_incomplete+excluded.cost_incomplete",
        params![
            entry.day,
            entry.source,
            entry.model_ref,
            entry.provider,
            entry.prompt,
            entry.completion,
            entry.reasoning,
            entry.cache_hit,
            entry.cache_miss,
            entry.total,
            entry.requests,
            entry.turns,
            incomplete,
        ],
    )?;
    // A currency means the line was priced; its amount may genuinely be zero
    // (a free or zero-rate quote). Only a line with no currency carries no
    // price at all, so only that one has no cost rows.
    if entry.cost_currency.is_empty() {
        return Ok(());
    }
    let estimated = i64::from(entry.cost_estimated);
    let mode = cost_mode(&entry.billing_mode);
    for view in COST_VIEWS {
        let (currency, amount) = entry.cost_in(view);
        tx.execute(
            "INSERT INTO usage_cost(day,source,model_ref,view,currency,mode,cost,estimated)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(day,source,model_ref,view,currency,mode) DO UPDATE SET cost=cost+excluded.cost,
             estimated=MAX(estimated,excluded.estimated)",
            params![
                entry.day,
                entry.source,
                entry.model_ref,
                view,
                currency,
                mode,
                amount,
                estimated,
            ],
        )?;
    }
    Ok(())
}

/// Rebuilds the rollups and costs of the given days from every record that
/// remains for them, whichever file wrote it. Adding to what was there would
/// count a reindexed file once per pass.
pub(crate) fn rederive_days(tx: &Transaction<'_>, days: &[String]) -> rusqlite::Result<()> {
    for day in days {
        tx.execute("DELETE FROM usage_rollups WHERE day=?1", [day])?;
        tx.execute("DELETE FROM usage_cost WHERE day=?1", [day])?;
        tx.execute(
            "INSERT INTO usage_rollups(day,source,model_ref,provider,prompt,completion,reasoning,cache_hit,cache_miss,total,requests,turns,cost_incomplete)
             SELECT day,source,model_ref,MAX(provider),SUM(prompt),SUM(completion),SUM(reasoning),SUM(cache_hit),SUM(cache_miss),
             SUM(total),SUM(requests),SUM(turns),SUM(cost_incomplete) FROM usage_records WHERE day=?1 GROUP BY day,source,model_ref",
            [day],
        )?;
        for view in COST_VIEWS {
            tx.execute(&view_cost_select(view), [day])?;
        }
    }
    Ok(())
}

/// The statement that derives one view's tallies for a day from its records.
fn view_cost_select(view: &str) -> String {
    let (valuation, currency) = match view {
        "" => ("NULL".to_string(), "cost_currency".to_string()),
        "CNY" => (
            "valuation_cny".to_string(),
            "CASE WHEN valuation_cny IS NULL THEN cost_currency ELSE 'CNY' END".to_string(),
        ),
        _ => (
            "valuation_usd".to_string(),
            "CASE WHEN valuation_usd IS NULL THEN cost_currency ELSE 'USD' END".to_string(),
        ),
    };
    // cost_currency<>'' is the whole test for "priced": a priced line whose
    // amount is 0 is free, not unknown, and keeps its currency, its zero and
    // its estimate flag in the money the JSONL read reports.
    format!(
        "INSERT INTO usage_cost(day,source,model_ref,view,currency,mode,cost,estimated)
         SELECT day,source,model_ref,'{view}',{currency},
         CASE WHEN billing_mode='subscription_equivalent' THEN 'estimate' ELSE '' END,
         SUM(COALESCE({valuation},cost)),MAX(cost_estimated)
         FROM usage_records WHERE day=?1 AND cost_currency<>'' GROUP BY day,source,model_ref,{currency},
         CASE WHEN billing_mode='subscription_equivalent' THEN 'estimate' ELSE '' END"
    )
}

/// Advances the projection's revision.
pub(crate) fn bump(tx: &Transaction<'_>) -> rusqlite::Result<u64> {
    tx.execute("UPDATE usage_state SET revision=revision+1 WHERE id=1", [])?;
    tx.query_row("SELECT revision FROM usage_state WHERE id=1", [], |row| {
        row.get(0)
    })
}
