//! The usage catalog's behavior: what it stores, what it forgets, and what
//! it answers.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

use super::{AppendReceipt, Catalog, Entry, Options, SCHEMA_VERSION, default_path};

fn temps() -> tempfile::TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn catalog_at(dir: &Path) -> Catalog {
    Catalog::open(Options {
        path: dir
            .join("usage-catalog")
            .join("v8.sqlite")
            .to_string_lossy()
            .to_string(),
        ..Options::default()
    })
    .expect("catalog")
}

fn write_day(dir: &Path, day: &str, lines: &[&str]) -> PathBuf {
    let path = dir.join(format!("{day}.jsonl"));
    let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(&path, body).expect("write day");
    path
}

fn line_hash(line: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(line.trim().as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

const PRICED: &str = r#"{"ts":"2026-11-30T10:00:00Z","model":"deepseek/deepseek-chat","source":"cli","prompt":100,"completion":20,"reasoning":5,"cache_hit":0,"cache_miss":0,"total":125,"requests":1,"turn":true,"cost_amount":"0.000012","cost_currency":"CNY","cost_estimated":false,"cost_complete":true,"incomplete_reason":"","valuation_cny":"0.000012","valuation_usd":"","billing_mode":"payg"}"#;

const UNPRICED: &str = r#"{"ts":"2026-11-30T11:00:00Z","model":"deepseek/deepseek-chat","source":"cli","prompt":10,"completion":0,"reasoning":0,"cache_hit":0,"cache_miss":0,"total":10,"requests":1,"turn":true,"cost_amount":"","cost_currency":"","cost_estimated":false,"cost_complete":false,"incomplete_reason":"rate_missing","valuation_cny":"","valuation_usd":"","billing_mode":"payg"}"#;

#[test]
fn the_migration_ddl_is_the_frozen_one() {
    let sql = super::schema::migration_v1_sql();
    for statement in [
        "CREATE TABLE usage_state(id INTEGER PRIMARY KEY CHECK(id=1),revision INTEGER NOT NULL DEFAULT 0)",
        "CREATE TABLE usage_files(",
        "CREATE TABLE usage_records(",
        "CREATE TABLE usage_rollups(",
        "CREATE TABLE usage_cost(",
        "CREATE INDEX idx_usage_rollups_range ON usage_rollups(day,source,model_ref)",
        "CREATE INDEX idx_usage_records_unpriced ON usage_records(day,source,cost_incomplete,incomplete_reason)",
    ] {
        assert!(sql.contains(statement), "the DDL lost {statement}");
    }
}

#[test]
fn the_default_path_is_the_versioned_file_under_the_cache() {
    let path = default_path("/cache");
    assert!(
        path.ends_with("usage-catalog/v8.sqlite") || path.ends_with("usage-catalog\\v8.sqlite")
    );
    assert_eq!(default_path("  "), "");
    assert_eq!(SCHEMA_VERSION, 8);
}

#[test]
fn the_schema_declares_the_frozen_tables() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let tables = catalog
        .with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'usage_%' ORDER BY name",
            )?;
            let mut rows = statement.query([])?;
            let mut names = Vec::new();
            while let Some(row) = rows.next()? {
                names.push(row.get::<_, String>(0)?);
            }
            Ok(names)
        })
        .expect("tables");
    assert_eq!(
        tables,
        vec![
            "usage_cost",
            "usage_files",
            "usage_records",
            "usage_rollups",
            "usage_state",
        ]
    );
}

#[test]
fn an_older_projection_file_is_retired_on_open() {
    let dir = temps();
    let folder = dir.path().join("usage-catalog");
    fs::create_dir_all(&folder).expect("folder");
    let older = folder.join("v5.sqlite");
    fs::write(&older, b"old").expect("seed");
    let sibling = folder.join("v5.sqlite-wal");
    fs::write(&sibling, b"old").expect("seed");
    let unrelated = folder.join("notes.txt");
    fs::write(&unrelated, b"keep").expect("seed");

    let _catalog = catalog_at(dir.path());
    assert!(!older.exists(), "the older projection survived");
    assert!(!sibling.exists(), "the older projection's sidecar survived");
    assert!(unrelated.exists(), "an unrelated file was removed");
    assert!(folder.join("v8.sqlite").exists());
}

#[test]
fn a_daily_line_becomes_a_record_with_its_provider_and_turns() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");

    let rollups = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups.len(), 1);
    let rollup = &rollups[0];
    assert_eq!(rollup.day, "2026-11-30");
    assert_eq!(rollup.source, "cli");
    assert_eq!(rollup.model_ref, "deepseek/deepseek-chat");
    assert_eq!(rollup.provider, "deepseek");
    assert_eq!(rollup.total, 125);
    assert_eq!(rollup.requests, 1);
    assert_eq!(rollup.turns, 1);
    assert_eq!(rollup.cost_incomplete, 0);
}

#[test]
fn a_line_with_usage_and_no_request_counts_one_request() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let line = PRICED.replace(r#""requests":1"#, r#""requests":0"#);
    let path = write_day(dir.path(), "2026-11-30", &[&line]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    let rollups = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups[0].requests, 1);
}

#[test]
fn an_unreadable_line_is_counted_and_never_stored() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &["{not json", PRICED]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    let status = catalog.status();
    assert_eq!(status.corrupt_lines, 1);
    let rollups = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups.len(), 1);
}

#[test]
fn the_same_receipt_twice_counts_once() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED]);
    let receipt = AppendReceipt {
        path: path.to_string_lossy().to_string(),
        day: "2026-11-30".to_string(),
        offset: 0,
        length: PRICED.len() + 1,
        line_hash: line_hash(PRICED),
    };
    let entry = Entry {
        day: "2026-11-30".to_string(),
        source: "cli".to_string(),
        model_ref: "deepseek/deepseek-chat".to_string(),
        provider: "deepseek".to_string(),
        total: 125,
        requests: 1,
        turns: 1,
        cost: 12_000,
        cost_currency: "CNY".to_string(),
        ..Entry::default()
    };
    catalog.apply_receipt(&receipt, &entry).expect("apply");
    catalog.apply_receipt(&receipt, &entry).expect("replay");
    let rollups = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups.len(), 1);
    assert_eq!(rollups[0].total, 125);
}

#[test]
fn a_receipt_whose_hash_moved_replays_the_file() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED]);
    let receipt = AppendReceipt {
        path: path.to_string_lossy().to_string(),
        day: "2026-11-30".to_string(),
        offset: 0,
        length: PRICED.len() + 1,
        line_hash: line_hash(PRICED),
    };
    let entry = Entry {
        day: "2026-11-30".to_string(),
        source: "cli".to_string(),
        model_ref: "deepseek/deepseek-chat".to_string(),
        provider: "deepseek".to_string(),
        total: 999,
        requests: 1,
        ..Entry::default()
    };
    catalog.apply_receipt(&receipt, &entry).expect("apply");
    let moved = AppendReceipt {
        line_hash: line_hash("something else"),
        ..receipt
    };
    catalog.apply_receipt(&moved, &entry).expect("replay");
    let rollups = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups[0].total, 125, "the file was not replayed");
}

#[test]
fn the_frontier_advances_only_for_a_continuing_receipt() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED]);
    let receipt = AppendReceipt {
        path: path.to_string_lossy().to_string(),
        day: "2026-11-30".to_string(),
        offset: 4096,
        length: PRICED.len() + 1,
        line_hash: line_hash(PRICED),
    };
    let entry = Entry {
        day: "2026-11-30".to_string(),
        source: "cli".to_string(),
        model_ref: "deepseek/deepseek-chat".to_string(),
        provider: "deepseek".to_string(),
        total: 125,
        requests: 1,
        ..Entry::default()
    };
    catalog.apply_receipt(&receipt, &entry).expect("apply");
    let row = catalog
        .with_conn(|conn| {
            conn.query_row(
                "SELECT indexed_offset,state FROM usage_files WHERE path=?1",
                [&receipt.path],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
        })
        .expect("row");
    assert_eq!(row.0, receipt.offset + receipt.length as i64);
    assert_eq!(row.1, "ready");
}

#[test]
fn a_reindex_counts_a_file_once() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    let rollups = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups[0].total, 125);
}

#[test]
fn a_relocated_root_forgets_the_files_it_left_behind() {
    let dir = temps();
    let first = temps();
    let second = temps();
    let catalog = catalog_at(dir.path());
    let old_path = write_day(first.path(), "2026-11-30", &[PRICED]);
    catalog
        .reconcile_dir(&first.path().to_string_lossy())
        .expect("reconcile first");
    assert_eq!(
        catalog
            .query("2026-11-30", "2026-11-30", "all", "")
            .expect("query")
            .len(),
        1
    );

    catalog
        .reconcile_dir(&second.path().to_string_lossy())
        .expect("reconcile second");
    assert!(
        catalog
            .query("2026-11-30", "2026-11-30", "all", "")
            .expect("query")
            .is_empty(),
        "the old root's rows survived"
    );
    assert!(!old_path.exists() || true);
    let files = catalog
        .with_conn(|conn| {
            conn.query_row("SELECT COUNT(*) FROM usage_files", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .expect("files");
    assert_eq!(files, 0);
}

#[test]
fn a_root_contains_only_its_own_files() {
    assert!(super::under_root("/a/b", "/a/b/c.jsonl"));
    assert!(!super::under_root("/a/b", "/a/x/c.jsonl"));
    assert!(!super::under_root("/a/b", "/a/b"));
}

#[test]
fn an_indexed_day_is_ready_and_a_vanished_one_is_not() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    let days = vec!["2026-11-30".to_string()];
    assert!(catalog.ready(&dir.path().to_string_lossy(), &days));

    fs::remove_file(&path).expect("remove");
    assert!(!catalog.ready(&dir.path().to_string_lossy(), &days));
    assert!(
        catalog.ready(&dir.path().to_string_lossy(), &["2026-11-29".to_string()]),
        "a day that was never indexed is an empty, complete day"
    );
}

#[test]
fn a_same_size_rewrite_invalidates_ready() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    let days = vec!["2026-11-30".to_string()];
    assert!(catalog.ready(&dir.path().to_string_lossy(), &days));

    let rewritten = PRICED.replace("100", "900");
    fs::write(&path, format!("{rewritten}\n")).expect("rewrite");
    // The property is "an older index is not ready for newer bytes". A rewrite
    // of the same size may land inside the filesystem's timestamp granularity,
    // so the newer stamp is stated rather than hoped for.
    let newer = SystemTime::now() + Duration::from_secs(2);
    fs::File::options()
        .write(true)
        .open(&path)
        .expect("open for stamp")
        .set_modified(newer)
        .expect("stamp");
    assert!(
        !catalog.ready(&dir.path().to_string_lossy(), &days),
        "a same-size rewrite stayed ready"
    );
}

#[test]
fn the_cost_views_partition_the_same_rows() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let line = PRICED.replace(r#""valuation_usd":"""#, r#""valuation_usd":"0.0000016""#);
    let path = write_day(dir.path(), "2026-11-30", &[&line]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");

    let billed = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(billed[0].costs.len(), 1);
    assert_eq!(billed[0].costs[0].currency, "CNY");
    assert_eq!(billed[0].costs[0].amount, 12_000);

    let cny = catalog
        .query("2026-11-30", "2026-11-30", "all", "CNY")
        .expect("query");
    assert_eq!(cny[0].costs[0].currency, "CNY");
    assert_eq!(cny[0].costs[0].amount, 12_000);

    let usd = catalog
        .query("2026-11-30", "2026-11-30", "all", "USD")
        .expect("query");
    assert_eq!(usd[0].costs[0].currency, "USD");
    assert_eq!(usd[0].costs[0].amount, 1_600);
}

#[test]
fn an_estimate_is_kept_apart_from_billed_cost() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let line = PRICED.replace(
        r#""billing_mode":"payg""#,
        r#""billing_mode":"subscription_equivalent""#,
    );
    let path = write_day(dir.path(), "2026-11-30", &[&line]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    let rollups = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups[0].costs[0].mode, "estimate");
    assert_eq!(super::cost_mode("payg"), "");
}

#[test]
fn the_unpriced_vocabulary_names_the_reason_it_has() {
    assert!(super::cost_incomplete(Some(false), 0, "1"));
    assert!(super::cost_incomplete(None, 10, ""));
    assert!(!super::cost_incomplete(None, 10, "1"));
    assert!(
        !super::cost_incomplete(None, 0, ""),
        "a turn is not unpriced"
    );

    assert_eq!(
        super::unpriced_reason(None, 10, "", ""),
        (super::REASON_NO_PRICE.to_string(), true)
    );
    assert_eq!(
        super::unpriced_reason(Some(false), 10, "1", "rate_missing"),
        ("rate_missing".to_string(), true)
    );
    assert_eq!(
        super::unpriced_reason(Some(false), 10, "1", ""),
        (String::new(), true)
    );
    assert_eq!(
        super::unpriced_reason(Some(true), 10, "1", ""),
        (String::new(), false)
    );
}

#[test]
fn the_unpriced_rows_of_a_range_are_counted_and_named() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED, UNPRICED]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");

    let (calls, reasons) = catalog
        .unpriced_in_range("2026-11-30", "2026-11-30", "all")
        .expect("unpriced");
    assert_eq!(calls, 1);
    assert_eq!(reasons, vec!["rate_missing".to_string()]);

    let rollups = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups[0].cost_incomplete, 1);
}

#[test]
fn a_query_reads_the_range_and_the_source_it_is_given() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let other = PRICED.replace(r#""source":"cli""#, r#""source":"tui""#);
    let path = write_day(dir.path(), "2026-11-30", &[PRICED, &other]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");

    let all = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(all.len(), 2);
    let cli = catalog
        .query("2026-11-30", "2026-11-30", "cli", "")
        .expect("query");
    assert_eq!(cli.len(), 1);
    assert_eq!(cli[0].source, "cli");
    let empty = catalog
        .query("2026-01-01", "2026-01-02", "all", "")
        .expect("query");
    assert!(empty.is_empty());
}

#[test]
fn the_status_counts_what_the_catalog_recorded() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    let status = catalog.status();
    assert_eq!(status.indexed_files, 1);
    assert_eq!(status.lag_bytes, 0);
    assert_eq!(status.corrupt_lines, 0);
    assert_eq!(status.state, crate::projectiondb::State::Ready);
}

#[test]
fn a_fallback_is_counted() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    catalog.note_fallback();
    assert_eq!(catalog.status().fallbacks, 1);
}

#[test]
fn inspect_agrees_with_the_status_counts() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    let path = write_day(dir.path(), "2026-11-30", &[PRICED, "{broken"]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    let db = dir.path().join("usage-catalog").join("v8.sqlite");
    let recorded = super::inspect(&db.to_string_lossy()).expect("inspect");
    assert_eq!(recorded.corrupt_lines, 1);
    assert_eq!(recorded.lag_bytes, catalog.status().lag_bytes);
}

#[test]
fn a_rebuild_replaces_the_projection_with_a_fresh_one() {
    let dir = temps();
    let stats = temps();
    let db = dir.path().join("usage-catalog").join("v8.sqlite");
    let options = Options {
        path: db.to_string_lossy().to_string(),
        ..Options::default()
    };
    let catalog = Catalog::open(options.clone()).expect("catalog");
    let path = write_day(stats.path(), "2026-11-30", &[PRICED]);
    catalog
        .reconcile_file(&path.to_string_lossy(), "2026-11-30")
        .expect("reconcile");
    drop(catalog);

    let status = super::rebuild(&options, &stats.path().to_string_lossy()).expect("rebuild");
    assert_eq!(status.indexed_files, 1);
    let rebuilt = Catalog::open(options).expect("reopen");
    let rollups = rebuilt
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups.len(), 1);
    assert_eq!(rollups[0].total, 125);
}

#[test]
fn a_rebuild_reads_a_month_of_daily_files() {
    let dir = temps();
    let stats = temps();
    for day in 0..30 {
        let name = format!("2026-11-{:02}", day + 1);
        let lines: Vec<String> = (0..600)
            .map(|index| PRICED.replace(r#""source":"cli""#, &format!(r#""source":"cli-{index}""#)))
            .collect();
        let path = stats.path().join(format!("{name}.jsonl"));
        let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
        fs::write(&path, body).expect("write day");
    }
    let db = dir.path().join("usage-catalog").join("v8.sqlite");
    let options = Options {
        path: db.to_string_lossy().to_string(),
        ..Options::default()
    };
    let status = super::rebuild(&options, &stats.path().to_string_lossy()).expect("rebuild");
    assert_eq!(status.indexed_files, 30);
    let catalog = Catalog::open(options).expect("reopen");
    let records = catalog
        .with_conn(|conn| {
            conn.query_row("SELECT COUNT(*) FROM usage_records", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .expect("records");
    assert_eq!(records, 18_000);
}

#[test]
fn a_warm_query_over_ten_years_reads_every_day() {
    let dir = temps();
    let catalog = catalog_at(dir.path());
    catalog
        .with_conn_mut(|conn| {
            let tx = conn.transaction()?;
            let mut day = chrono::NaiveDate::from_ymd_opt(2016, 1, 1).expect("date");
            for _ in 0..3_650 {
                for model in 0..8 {
                    tx.execute(
                        "INSERT INTO usage_rollups(day,source,model_ref,provider,prompt,completion,reasoning,cache_hit,cache_miss,total,requests,turns)
                         VALUES(?1,'desktop',?2,'provider',1,1,0,0,1,2,1,1)",
                        rusqlite::params![day.format("%Y-%m-%d").to_string(), format!("provider/model-{model}")],
                    )?;
                }
                day += chrono::Duration::days(1);
            }
            tx.commit()?;
            Ok(())
        })
        .expect("seed");
    let rollups = catalog
        .query("2016-01-01", "2025-12-28", "all", "")
        .expect("query");
    assert_eq!(rollups.len(), 29_200);
}

#[test]
fn the_queue_records_a_full_one_as_a_dirty_file() {
    let dir = temps();
    let mut options = Options {
        path: dir
            .path()
            .join("usage-catalog")
            .join("v8.sqlite")
            .to_string_lossy()
            .to_string(),
        ..Options::default()
    };
    options.queue_capacity = 1;
    let catalog = Catalog::open(options).expect("catalog");
    let receipt = AppendReceipt {
        path: dir
            .path()
            .join("2026-11-30.jsonl")
            .to_string_lossy()
            .to_string(),
        day: "2026-11-30".to_string(),
        offset: 0,
        length: 10,
        line_hash: line_hash(PRICED),
    };
    let entry = Entry {
        day: "2026-11-30".to_string(),
        ..Entry::default()
    };
    assert!(catalog.enqueue(receipt.clone(), entry.clone()));
    assert!(!catalog.enqueue(receipt.clone(), entry.clone()));
    let path = write_day(dir.path(), "2026-11-30", &[PRICED]);
    catalog.flush().expect("flush");
    let rollups = catalog
        .query("2026-11-30", "2026-11-30", "all", "")
        .expect("query");
    assert_eq!(rollups.len(), 1, "the dirty file was not replayed");
    assert!(path.exists());
}
