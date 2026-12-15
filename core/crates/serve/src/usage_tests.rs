use super::*;
use std::path::PathBuf;

const CALL: &str = concat!(
    r#"{"ts":"2026-11-02T09:15:00+00:00","model":"openai/gpt-x","source":"tui","#,
    r#""total":1000,"requests":1,"cache_hit":200,"cache_miss":80,"#,
    r#""cost_amount":"1.5","cost_currency":"CNY"}"#
);
const TURN: &str =
    r#"{"ts":"2026-11-02T09:45:00+00:00","model":"openai/gpt-x","source":"tui","turn":true}"#;
const UNPRICED: &str = concat!(
    r#"{"ts":"2026-11-02T21:05:00+08:00","model":"other/model","source":"cli","#,
    r#""total":500,"requests":2}"#
);

fn seeded(day: &str, lines: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("stats scratch");
    std::fs::write(
        dir.path().join(format!("{day}.jsonl")),
        format!("{}\n", lines.join("\n")),
    )
    .expect("seed the day file");
    dir
}

fn window(query: &str) -> Window {
    usage_window(Some(query)).expect("a valid window")
}

/// A handle over a scratch root; an empty cache directory keeps the projection
/// in memory, so a test never touches the installed cache.
fn reading(stats: &Path) -> UsageSource {
    UsageSource::new(stats.to_path_buf(), PathBuf::new())
}

fn encoded<T: Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).expect("the report encodes")
}

async fn refusal(query: &str) -> serde_json::Value {
    let bad = usage_window(Some(query)).expect_err("a typed refusal was owed");
    let response = bad.refuse();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 1 << 16)
        .await
        .expect("the refusal body");
    serde_json::from_slice(&body).expect("a JSON refusal")
}

#[test]
fn the_default_window_is_thirty_whole_local_days() {
    let got = usage_window(None).expect("the empty query is the default");
    assert_eq!(got.days().len(), DEFAULT_DAYS as usize);
    assert_eq!(got.to, Local::now().date_naive());
    assert!(!got.single_day());
    let oldest = got
        .to
        .checked_sub_signed(chrono::TimeDelta::days(DEFAULT_DAYS - 1))
        .expect("a thirty-day window");
    assert_eq!(got.days()[0], oldest.format(DAY_LAYOUT).to_string());
}

#[test]
fn a_named_day_count_trails_the_local_today() {
    let got = window("days=3");
    assert_eq!(got.days().len(), 3);
    assert_eq!(got.to, Local::now().date_naive());
    assert!(usage_window(Some("days=1")).is_ok_and(|one| one.single_day()));
}

#[test]
fn a_date_range_is_inclusive_and_needs_no_zone() {
    assert_eq!(
        window("from=2026-11-01&to=2026-11-03").days(),
        vec!["2026-11-01", "2026-11-02", "2026-11-03"]
    );
    assert!(window("from=2026-11-02&to=2026-11-02").single_day());
    // 365 whole days is the widest window the query accepts.
    assert!(usage_window(Some("from=2025-11-03&to=2026-11-02")).is_ok());
}

#[tokio::test]
async fn combining_days_with_a_range_is_refused() {
    let json = refusal("from=2026-11-01&to=2026-11-02&days=7").await;
    assert_eq!(json["code"], BAD_VALUE);
    assert_eq!(json["error"], "from/to and days cannot be combined");
    assert_eq!(json["params"]["field"], "range");
    assert_eq!(json["params"]["allowed"], "days or from/to");
}

#[tokio::test]
async fn a_half_given_range_is_refused() {
    for query in ["from=2026-11-01", "to=2026-11-02"] {
        let json = refusal(query).await;
        assert_eq!(json["code"], BAD_VALUE);
        assert_eq!(json["error"], "from and to must be provided together");
        assert_eq!(json["params"]["field"], "range");
        assert_eq!(json["params"]["allowed"], "from and to together");
    }
}

#[tokio::test]
async fn a_malformed_calendar_day_is_refused_by_name() {
    let from = refusal("from=2026-1-1&to=2026-11-02").await;
    assert_eq!(from["error"], "from must be YYYY-MM-DD");
    assert_eq!(from["params"]["field"], "from");
    assert_eq!(from["params"]["allowed"], "YYYY-MM-DD");
    let to = refusal("from=2026-11-01&to=2026-13-01").await;
    assert_eq!(to["error"], "to must be YYYY-MM-DD");
    assert_eq!(to["params"]["field"], "to");
}

#[tokio::test]
async fn a_range_outside_the_limit_is_refused() {
    let wide = refusal("from=2025-11-02&to=2026-11-02").await;
    assert_eq!(wide["error"], "range must be between 1 and 365 days");
    assert_eq!(wide["params"]["allowed"], "1-365");
    let backwards = refusal("from=2026-11-03&to=2026-11-02").await;
    assert_eq!(backwards["error"], "range must be between 1 and 365 days");
}

#[tokio::test]
async fn days_outside_one_to_three_hundred_sixty_five_are_refused() {
    for query in ["days=0", "days=366", "days=ten", "days=-1", "days=1.5"] {
        let json = refusal(query).await;
        assert_eq!(json["code"], BAD_VALUE, "{query}");
        assert_eq!(json["error"], "days must be between 1 and 365");
        assert_eq!(json["params"]["field"], "days");
        assert_eq!(json["params"]["allowed"], "1-365");
    }
}

#[test]
fn a_single_day_answers_twenty_four_hour_buckets() {
    let dir = seeded("2026-11-02", &[CALL, TURN, UNPRICED]);
    let report = reading(dir.path())
        .report(&window("from=2026-11-02&to=2026-11-02"), "", "")
        .expect("the day reads");
    let hourly = report
        .hourly
        .clone()
        .expect("a single day answers its hours");
    assert_eq!(hourly.len(), 24);
    assert_eq!(hourly[0].hour, "00:00");
    assert_eq!(hourly[9].total, 1000);
    assert_eq!(hourly[9].turns, 1);
    assert_eq!(hourly[9].by_model["openai/gpt-x"], 1000);
    assert_eq!(hourly[21].total, 500);
    assert_eq!(hourly[21].by_provider["other"], 500);
    assert_eq!(report.tokens, 1500);
    assert_eq!(report.requests, 3);
    assert_eq!(report.turns, 1);
    assert_eq!(report.cache_hit, 200);
    assert_eq!(report.active_days, 1);
    assert_eq!(report.top_model, "openai/gpt-x");
    assert_eq!(report.top_provider, "openai");
    assert_eq!(report.daily.len(), 1);
    assert_eq!(report.daily[0].total, 1500);
    assert_eq!(report.daily[0].by_provider["other"], 500);
    assert_eq!(report.cost.len(), 1);
    assert_eq!(report.cost[0].amount, "1.5");
    assert_eq!(report.cost[0].currency, "CNY");
    assert!(report.cost_incomplete);
    assert_eq!(report.unpriced_calls, 1);
    assert_eq!(report.incomplete_reasons, vec!["no_price"]);
    // The hour a record falls in is the hour its own instant carries: a +08:00
    // call lands at 21:00 here, not wherever this kernel runs.
    let hour_of = |bucket: &UsageHour| bucket.total;
    assert_eq!(hour_of(&hourly[21]), 500);
}

#[test]
fn a_wider_window_omits_the_hours_the_rollup_cannot_answer() {
    let dir = seeded("2026-11-02", &[CALL]);
    let report = reading(dir.path())
        .report(&window("from=2026-11-01&to=2026-11-02"), "", "")
        .expect("the range reads");
    assert!(report.hourly.is_none());
    assert_eq!(report.daily.len(), 2);
    assert_eq!(report.daily[0].day, "2026-11-01");
    assert_eq!(report.daily[0].total, 0);
    assert!(report.daily[0].by_model.is_empty());
    assert_eq!(report.daily[1].total, 1000);
    assert_eq!(report.active_days, 1);
}

#[test]
fn the_source_filter_selects_what_a_day_counts() {
    let dir = seeded("2026-11-02", &[CALL, TURN, UNPRICED]);
    let read = reading(dir.path());
    let one = report_of(&read, "source=tui");
    assert_eq!(one.tokens, 1000);
    assert_eq!(one.providers.len(), 1);
    assert_eq!(one.turns, 1);
    let all = report_of(&read, "source=all");
    assert_eq!(all.tokens, 1500);
    let none = report_of(&read, "source=serve");
    assert_eq!(none.tokens, 0);
    assert_eq!(none.turns, 0);
    assert_eq!(none.active_days, 0);
    assert!(none.daily[0].by_model.is_empty());
}

fn report_of(read: &UsageSource, query: &str) -> UsageReport {
    read.report(
        &window(&format!("from=2026-11-02&to=2026-11-02&{query}")),
        &query_value(Some(query), "source"),
        "",
    )
    .expect("the day reads")
}

#[test]
fn the_ready_projection_answers_what_the_day_files_answer() {
    let dir = tempfile::tempdir().expect("stats scratch");
    std::fs::write(
        dir.path().join("2026-11-01.jsonl"),
        format!("{CALL}\n{TURN}\n"),
    )
    .expect("seed a day");
    std::fs::write(dir.path().join("2026-11-02.jsonl"), format!("{UNPRICED}\n"))
        .expect("seed a day");
    let read = reading(dir.path());
    // The first read falls back to the authoritative files and drains the
    // replay; the next finds the projection ready and answers from the rollups.
    let range = window("from=2026-11-01&to=2026-11-02");
    let files = read.report(&range, "", "").expect("the files answer");
    assert!(
        read.catalog().is_some_and(
            |catalog| catalog.ready(&read.stats_dir().to_string_lossy(), &range.days())
        )
    );
    let rollups = read.report(&range, "", "").expect("the projection answers");
    assert_eq!(files.tokens, 1500);
    assert_eq!(encoded(&rollups), encoded(&files));
    assert_eq!(rollups.active_days, 2);
    assert_eq!(rollups.unpriced_calls, 1);
    assert_eq!(rollups.incomplete_reasons, files.incomplete_reasons);
    assert!(rollups.hourly.is_none());
    assert_eq!(rollups.models[0].model, "openai/gpt-x");
    assert_eq!(rollups.models[0].provider, "openai");
    assert_eq!(rollups.providers[0].provider, "openai");
}

#[test]
fn the_view_reads_the_quoted_amount_in_that_currency() {
    let priced = concat!(
        r#"{"ts":"2026-11-02T09:15:00+00:00","model":"openai/gpt-x","source":"tui","#,
        r#""total":1000,"requests":1,"cost_amount":"0.2","cost_currency":"USD","#,
        r#""valuation_cny":"1.4"}"#
    );
    let dir = seeded("2026-11-02", &[priced]);
    let read = reading(dir.path());
    let day = window("from=2026-11-02&to=2026-11-02");
    let billed = read.report(&day, "", "").expect("the day reads");
    assert_eq!(billed.cost[0].currency, "USD");
    assert_eq!(billed.cost[0].amount, "0.2");
    assert!(billed.estimate_cost.is_empty());
    assert!(!billed.cost_estimated);
    let in_cny = read.report(&day, "", "CNY").expect("the day reads");
    assert_eq!(in_cny.cost[0].currency, "CNY");
    assert_eq!(in_cny.cost[0].amount, "1.4");
}

#[test]
fn an_estimate_never_shares_a_figure_with_a_charge() {
    let plan = concat!(
        r#"{"ts":"2026-11-02T09:15:00+00:00","model":"openai/gpt-x","source":"tui","#,
        r#""total":1000,"requests":1,"cost_amount":"1.5","cost_currency":"CNY","#,
        r#""billing_mode":"subscription_equivalent"}"#
    );
    let fallback = concat!(
        r#"{"ts":"2026-11-02T10:15:00+00:00","model":"openai/gpt-x","source":"tui","#,
        r#""total":400,"requests":1,"cost_amount":"0.5","cost_currency":"USD","#,
        r#""cost_estimated":true}"#
    );
    let dir = seeded("2026-11-02", &[plan, fallback]);
    let report = reading(dir.path())
        .report(&window("from=2026-11-02&to=2026-11-02"), "", "")
        .expect("the day reads");
    assert_eq!(report.cost.len(), 1);
    assert_eq!(report.cost[0].currency, "USD");
    assert_eq!(report.estimate_cost[0].currency, "CNY");
    assert_eq!(report.estimate_cost[0].amount, "1.5");
    assert_eq!(report.daily[0].estimate_cost[0].amount, "1.5");
    assert_eq!(report.daily[0].cost[0].amount, "0.5");
    // Only a billed quote folded in from a fallback rate marks the total.
    assert!(report.cost_estimated);
}

#[test]
fn a_line_that_does_not_decode_is_dropped() {
    let dir = seeded(
        "2026-11-02",
        &["{not json", r#"{"ts":"nope","total":9}"#, CALL],
    );
    let report = reading(dir.path())
        .report(&window("from=2026-11-02&to=2026-11-02"), "", "")
        .expect("the day reads");
    assert_eq!(report.tokens, 1000);
    assert_eq!(report.requests, 1);
    let hourly = report.hourly.expect("the day answers its hours");
    assert_eq!(hourly[0].total, 0);
}

#[test]
fn the_upload_report_adds_every_process_file_of_the_window() {
    let dir = tempfile::tempdir().expect("stats scratch");
    let root = dir.path().join(UPLOAD_DIR);
    std::fs::create_dir_all(&root).expect("the upload root");
    std::fs::write(
        root.join("2026-11-01.111.json"),
        r#"{"day":"2026-11-01","providers":{"openai":{"bytes":100,"requests":2}}}"#,
    )
    .expect("seed one process");
    std::fs::write(
        root.join("2026-11-02.222-9.json"),
        r#"{"day":"2026-11-02","providers":{"openai":{"bytes":300,"requests":3},"deepseek":{"bytes":200,"requests":1}}}"#,
    )
    .expect("seed another process");
    std::fs::write(root.join("2026-11-02.json"), b"{}").expect("an unowned file");
    std::fs::write(root.join("notes.txt"), b"{}").expect("a stray file");
    let report = reading(dir.path())
        .uploads(&window("from=2026-11-01&to=2026-11-03"))
        .expect("the window reads");
    let json = encoded(&report);
    assert_eq!(json["from"], "2026-11-01");
    assert_eq!(json["to"], "2026-11-03");
    assert_eq!(json["bytes"], 600);
    assert_eq!(json["requests"], 6);
    assert_eq!(
        json["daily"],
        serde_json::json!([
            { "day": "2026-11-01", "bytes": 100 },
            { "day": "2026-11-02", "bytes": 500 },
            { "day": "2026-11-03", "bytes": 0 }
        ])
    );
    assert_eq!(json["providers"][0]["provider"], "openai");
    assert_eq!(json["providers"][0]["bytes"], 400);
    assert_eq!(json["providers"][0]["requests"], 5);
    assert_eq!(json["providers"][1]["provider"], "deepseek");
    assert_eq!(json["providers"][1]["percent"], 200.0 * 100.0 / 600.0);
}

#[test]
fn an_absent_upload_root_is_an_empty_answer() {
    let dir = tempfile::tempdir().expect("stats scratch");
    let report = reading(dir.path())
        .uploads(&window("from=2026-11-01&to=2026-11-02"))
        .expect("no files is no uploads");
    assert_eq!(report.daily.len(), 2);
    assert_eq!(report.bytes, 0);
    assert!(report.providers.is_empty());
    assert_eq!(report.from, "2026-11-01");
    assert_eq!(report.to, "2026-11-02");
    // The day is the name's, and only a dated tally counts.
    assert!(upload_file_day("2026-11-02.json").is_none());
    assert_eq!(
        upload_file_day("2026-11-02.9-1.json").as_deref(),
        Some("2026-11-02")
    );
    assert!(upload_file_day("02-11-2026.9.json").is_none());
}
