//! Usage reports (Go `internal/frontend/serve/usage.go`): what this machine
//! spent, read out of the daily stats files and the rollup projection over them.
//! A window is either a trailing count of whole local days or an explicit
//! calendar range, and the field names are the shell's contract
//! (`gui/desktop-tauri/src/port/usage.ts`), never a rendering of ours.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use axum::Router;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use chrono::{DateTime, Local, NaiveDate, TimeDelta, Timelike};
use serde::{Deserialize, Serialize};

use reasonix_config::Config;
use reasonix_contract::pricing::Money;
use reasonix_contract::pricing::amount::{format_amount, normalize_currency};
use reasonix_state::usagecatalog::{
    self, Catalog, Entry, Options, RawRecord, Rollup, entry_from_raw, provider_of,
};

use crate::refuse::{BAD_VALUE, Reason, refuse_response};
use crate::router::{RouterState, method_not_allowed_response, query_value, write_json};

/// Go `usageDefaultDays`.
const DEFAULT_DAYS: i64 = 30;
/// Go `usageMaxDays`.
const MAX_DAYS: i64 = 365;
/// The calendar day both the query and the stats files are named in (Go
/// `usageDayLayout`).
const DAY_LAYOUT: &str = "%Y-%m-%d";
/// The model a row that named none is counted under.
const UNKNOWN_MODEL: &str = "(unknown)";
/// Go `uploadDirName`.
const UPLOAD_DIR: &str = "upload";

/// The handle the usage family reads: the stats root, and the rollup
/// projection over it opened once for the life of the router.
pub struct UsageSource {
    stats_dir: PathBuf,
    cache_dir: PathBuf,
    catalog: OnceLock<Option<Arc<Catalog>>>,
}

impl std::fmt::Debug for UsageSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageSource")
            .field("stats_dir", &self.stats_dir)
            .field("cache_dir", &self.cache_dir)
            .field("catalog", &self.catalog.get().is_some())
            .finish()
    }
}

impl UsageSource {
    /// A handle over the roots a binding resolves: `<state>/stats` and the
    /// catalog under `<cache>` — the same pair `reasonix catalog usage` replays.
    pub fn from_binding(binding: &reasonix_config::RootEnv) -> Self {
        Self::new(
            binding.stats_dir(),
            binding.dir(reasonix_config::RootId::Cache),
        )
    }

    /// A handle over named roots: what a host with its own stats directory, or
    /// a test seeding one, states instead of inheriting the process roots.
    pub fn new(stats_dir: PathBuf, cache_dir: PathBuf) -> Self {
        Self {
            stats_dir,
            cache_dir,
            catalog: OnceLock::new(),
        }
    }

    /// The stats root the day files live in.
    pub fn stats_dir(&self) -> &Path {
        &self.stats_dir
    }

    /// The projection, opened on first use. One that cannot open is not a
    /// failure: the authoritative day files still answer.
    fn catalog(&self) -> Option<&Catalog> {
        self.catalog
            .get_or_init(|| {
                Catalog::open(Options {
                    cache_dir: self.cache_dir.to_string_lossy().into_owned(),
                    ..Options::default()
                })
                .ok()
                .map(Arc::new)
            })
            .as_ref()
            .map(|catalog| catalog.as_ref())
    }
}

pub(crate) fn usage_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/usage",
            get(usage_report).fallback(method_not_allowed_response),
        )
        .route(
            "/usage/upload",
            get(upload_usage).fallback(method_not_allowed_response),
        )
}

async fn usage_report(State(state): State<RouterState>, RawQuery(query): RawQuery) -> Response {
    let window = match usage_window(query.as_deref()) {
        Ok(window) => window,
        Err(bad) => return bad.refuse(),
    };
    let source = query_value(query.as_deref(), "source");
    let currency = display_currency(&state);
    let read = state.usage.clone();
    let answer =
        tokio::task::spawn_blocking(move || read.report(&window, &source, &currency)).await;
    match answer {
        Ok(Ok(report)) => write_json(&report),
        Ok(Err(_)) | Err(_) => internal_failed("could not read the usage records"),
    }
}

async fn upload_usage(State(state): State<RouterState>, RawQuery(query): RawQuery) -> Response {
    let window = match usage_window(query.as_deref()) {
        Ok(window) => window,
        Err(bad) => return bad.refuse(),
    };
    let read = state.usage.clone();
    let answer = tokio::task::spawn_blocking(move || read.uploads(&window)).await;
    match answer {
        Ok(Ok(report)) => write_json(&report),
        Ok(Err(_)) | Err(_) => internal_failed("could not read the upload records"),
    }
}

/// Go `usageBadValue`: the bad query field and the shape it accepts travel as
/// params, so the caller never reads the sentence to learn which one was wrong.
#[derive(Debug)]
struct BadValue {
    message: &'static str,
    field: &'static str,
    allowed: &'static str,
}

impl BadValue {
    fn refuse(self) -> Response {
        refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(BAD_VALUE, self.message)
                .with_param("field", self.field)
                .with_param("allowed", self.allowed),
        )
    }
}

fn bad_value(message: &'static str, field: &'static str, allowed: &'static str) -> BadValue {
    BadValue {
        message,
        field,
        allowed,
    }
}

/// Go `refuse(w, 500, "internal.failed", …)` — the read failed, and which file
/// or query was behind it is the kernel's to know, not the shell's.
fn internal_failed(message: &str) -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new("internal.failed", message),
    )
}

/// The currency this machine reads costs in (Go `Broadcaster.DisplayCurrency`).
/// Empty is automatic: each turn in the currency it was billed.
fn display_currency(state: &RouterState) -> String {
    let (path, _) = state.appearance.config_target();
    Config::load_for_edit(path).billing.display_currency
}

/// One inclusive calendar window (Go `usageWindowIn`); explicit ranges never
/// consult the local zone, which only trailing windows need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    from: NaiveDate,
    to: NaiveDate,
}

impl Window {
    /// Every day of the window, oldest first (Go `daysInRange`).
    fn days(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut day = self.from;
        while day <= self.to {
            out.push(day.format(DAY_LAYOUT).to_string());
            let Some(next) = day.checked_add_signed(TimeDelta::days(1)) else {
                break;
            };
            day = next;
        }
        out
    }

    /// Whether the projection can answer it: a day rollup carries no hour.
    fn single_day(&self) -> bool {
        self.from == self.to
    }
}

fn usage_window(raw: Option<&str>) -> Result<Window, BadValue> {
    let from_raw = query_value(raw, "from");
    let to_raw = query_value(raw, "to");
    let days_raw = query_value(raw, "days");
    if !from_raw.is_empty() || !to_raw.is_empty() {
        if !days_raw.is_empty() {
            return Err(bad_value(
                "from/to and days cannot be combined",
                "range",
                "days or from/to",
            ));
        }
        if from_raw.is_empty() || to_raw.is_empty() {
            return Err(bad_value(
                "from and to must be provided together",
                "range",
                "from and to together",
            ));
        }
        // A date input sends a calendar day, not an instant, so the day the
        // panel picked is the day read no matter where this kernel sits.
        let Some(from) = parse_day(&from_raw) else {
            return Err(bad_value("from must be YYYY-MM-DD", "from", "YYYY-MM-DD"));
        };
        let Some(to) = parse_day(&to_raw) else {
            return Err(bad_value("to must be YYYY-MM-DD", "to", "YYYY-MM-DD"));
        };
        if to < from || to.signed_duration_since(from).num_days() > MAX_DAYS - 1 {
            return Err(bad_value(
                "range must be between 1 and 365 days",
                "range",
                "1-365",
            ));
        }
        return Ok(Window { from, to });
    }
    let mut days = DEFAULT_DAYS;
    if !days_raw.is_empty() {
        let parsed = days_raw.parse::<i64>().unwrap_or(i64::MIN);
        if !(1..=MAX_DAYS).contains(&parsed) {
            return Err(bad_value("days must be between 1 and 365", "days", "1-365"));
        }
        days = parsed;
    }
    // Whole days in local time: a range ending mid-afternoon would drop this
    // morning's turns out of "today".
    let today = Local::now().date_naive();
    let from = today
        .checked_sub_signed(TimeDelta::days(days - 1))
        .unwrap_or(today);
    Ok(Window { from, to: today })
}

/// A calendar day in the layout and no wider: `YYYY-M-D` is a malformed day, as
/// it is to Go's `time.Parse`.
fn parse_day(text: &str) -> Option<NaiveDate> {
    let bytes = text.as_bytes();
    let shape = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(at, byte)| matches!(at, 4 | 7) || byte.is_ascii_digit());
    if !shape {
        return None;
    }
    NaiveDate::parse_from_str(text, DAY_LAYOUT).ok()
}

impl UsageSource {
    /// The window's report (Go `Writer.Query`): a single day reads the
    /// authoritative file, because that is the only place an hour survives; a
    /// wider one reads the projection once it covers every day of the range.
    fn report(&self, window: &Window, source: &str, currency: &str) -> io::Result<UsageReport> {
        let view = usagecatalog::cost_view(currency);
        let days = window.days();
        if days.is_empty() {
            return Ok(UsageReport::default());
        }
        if window.single_day() {
            let first = days[0].clone();
            let mut files = BTreeMap::new();
            files.insert(first.clone(), self.read_day(&first)?);
            let mut report = report_from_lines(&days, &files, &view, source);
            let lines = files.get(&first).map(Vec::as_slice).unwrap_or_default();
            report.hourly = Some(hourly_buckets(lines, &view, source));
            return Ok(report);
        }
        let dir = self.stats_dir.to_string_lossy().into_owned();
        if let Some(catalog) = self.catalog() {
            if catalog.ready(&dir, &days)
                && let Some(report) = report_from_catalog(catalog, &days, source, &view)
            {
                return Ok(report);
            }
            catalog.request_reconcile_dir(&dir);
            catalog.note_fallback();
            let report = self.report_from_files(&days, &view, source)?;
            // The reference hands the replay to a worker goroutine and answers
            // this query from the day files. This port has no such worker, so
            // the same drain runs once the answer is built, on this thread.
            let _ = catalog.flush();
            return Ok(report);
        }
        self.report_from_files(&days, &view, source)
    }

    fn report_from_files(
        &self,
        days: &[String],
        view: &str,
        source: &str,
    ) -> io::Result<UsageReport> {
        let files = self.read_range(days)?;
        Ok(report_from_lines(days, &files, view, source))
    }

    /// What the model providers were sent over the window (Go `QueryUpload`).
    fn uploads(&self, window: &Window) -> io::Result<UploadReport> {
        let days = window.days();
        let mut out = UploadReport {
            from: days.first().cloned().unwrap_or_default(),
            to: days.last().cloned().unwrap_or_default(),
            ..UploadReport::default()
        };
        if days.is_empty() {
            return Ok(out);
        }
        let root = self.stats_dir.join(UPLOAD_DIR);
        // A directory that is not there yet is no uploads, not a failed read:
        // the series still carries every day of the window.
        let found = match std::fs::read_dir(&root) {
            Ok(entries) => entries.filter_map(Result::ok).collect::<Vec<_>>(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err),
        };
        let mut per_day: BTreeMap<String, i64> = BTreeMap::new();
        let mut per_provider: BTreeMap<String, UploadCount> = BTreeMap::new();
        for entry in found {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(day) = upload_file_day(&name) else {
                continue;
            };
            if day < out.from || day > out.to {
                continue;
            }
            let Ok(body) = std::fs::read(root.join(&name)) else {
                continue;
            };
            let Ok(file) = serde_json::from_slice::<UploadFile>(&body) else {
                continue;
            };
            for (provider, count) in file.providers {
                *per_day.entry(day.clone()).or_default() += count.bytes;
                let slot = per_provider.entry(provider).or_default();
                slot.bytes += count.bytes;
                slot.requests += count.requests;
                out.bytes += count.bytes;
                out.requests += count.requests;
            }
        }
        out.daily = days
            .iter()
            .map(|day| UploadDay {
                day: day.clone(),
                bytes: per_day.get(day).copied().unwrap_or_default(),
            })
            .collect();
        let mut rows: Vec<UploadProvider> = per_provider
            .into_iter()
            .map(|(provider, count)| UploadProvider {
                provider,
                bytes: count.bytes,
                requests: count.requests,
                percent: 0.0,
            })
            .collect();
        for row in &mut rows {
            if out.bytes > 0 {
                row.percent = row.bytes as f64 * 100.0 / out.bytes as f64;
            }
        }
        rows.sort_by(|a, b| {
            b.bytes
                .cmp(&a.bytes)
                .then_with(|| a.provider.cmp(&b.provider))
        });
        out.providers = rows;
        Ok(out)
    }

    /// One day's authoritative lines (Go `readDaily`): a file that is not there
    /// is an empty day, and a line that does not decode is dropped rather than
    /// guessed at.
    fn read_day(&self, day: &str) -> io::Result<Vec<Line>> {
        let path = self.stats_dir.join(format!("{day}.jsonl"));
        let body = match std::fs::read(&path) {
            Ok(body) => body,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        Ok(split_lines(&body)
            .filter_map(|line| {
                let raw: RawRecord = serde_json::from_slice(line).ok()?;
                if raw
                    .ts
                    .as_deref()
                    .is_some_and(|ts| DateTime::parse_from_rfc3339(ts).is_err())
                {
                    return None;
                }
                Some(Line {
                    entry: entry_from_raw(day, &raw),
                    ts: raw.ts,
                })
            })
            .collect())
    }

    /// The day files the range names, found in one directory scan (Go
    /// `readDailyRange`): a long custom range is mostly absent days, and one
    /// failed open per absent day would price the query off the calendar.
    fn read_range(&self, days: &[String]) -> io::Result<BTreeMap<String, Vec<Line>>> {
        let mut out = BTreeMap::new();
        let entries = match std::fs::read_dir(&self.stats_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(err) => return Err(err),
        };
        for entry in entries.flatten() {
            if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(day) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if !days.iter().any(|wanted| wanted == day) {
                continue;
            }
            out.insert(day.to_owned(), self.read_day(day)?);
        }
        Ok(out)
    }
}

fn split_lines(body: &[u8]) -> impl Iterator<Item = &[u8]> {
    body.split(|byte| *byte == b'\n')
        .map(|line| line.trim_ascii())
}

/// The day a tally file names, taken from its name and not its contents (Go
/// `uploadFileDay`).
fn upload_file_day(name: &str) -> Option<String> {
    let (day, rest) = name.split_once('.')?;
    if !rest.ends_with(".json") || parse_day(day).is_none() {
        return None;
    }
    Some(day.to_owned())
}

/// One stats line plus the instant it carries: the projection keeps no hour, so
/// a single-day question replays the file.
struct Line {
    entry: Entry,
    ts: Option<String>,
}

/// The hour a line falls in, read in the zone its instant carries (Go
/// `rec.Timestamp.Hour()`); a line that named no instant is hour zero.
fn hour_of(ts: Option<&str>) -> usize {
    ts.and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.hour() as usize)
        .unwrap_or(0)
}

/// Go `matchesSource`: an empty filter, or "all", reads every source.
fn matches_source(record: &str, filter: &str) -> bool {
    filter.is_empty() || filter == "all" || record == filter
}

fn model_name(reference: &str) -> String {
    if reference.is_empty() {
        UNKNOWN_MODEL.to_owned()
    } else {
        reference.to_owned()
    }
}

fn providers_of(models: &BTreeMap<String, i64>) -> BTreeMap<String, i64> {
    let mut out: BTreeMap<String, i64> = BTreeMap::new();
    for (model, tokens) in models {
        *out.entry(provider_of(model)).or_default() += tokens;
    }
    out
}

/// Costs per currency, billed and estimated apart (Go `costBooks`). An estimate
/// never shares a figure with a charge.
#[derive(Debug, Clone, Default)]
struct CostBooks {
    billed: BTreeMap<String, i64>,
    estimate: BTreeMap<String, i64>,
}

impl CostBooks {
    fn add(&mut self, mode: &str, currency: &str, amount: i64) {
        let tally = if mode == usagecatalog::MODE_ESTIMATE {
            &mut self.estimate
        } else {
            &mut self.billed
        };
        *tally.entry(currency.to_owned()).or_default() += amount;
    }

    fn billed(&self) -> Vec<Money> {
        money(&self.billed)
    }

    fn estimated(&self) -> Vec<Money> {
        money(&self.estimate)
    }
}

fn money(tally: &BTreeMap<String, i64>) -> Vec<Money> {
    tally
        .iter()
        .map(|(currency, amount)| Money {
            amount: format_amount(*amount),
            currency: currency.clone(),
        })
        .collect()
}

impl UsageReport {
    fn empty(from: &str, to: &str) -> Self {
        Self {
            from: from.to_owned(),
            to: to.to_owned(),
            ..Self::default()
        }
    }
}

/// The projection's answer for a ready range (Go `rangeStatsFromCatalog`): the
/// rollups and the unpriced facts are read from the same stored rows, so the
/// pair answers what the exact file read answers.
fn report_from_catalog(
    catalog: &Catalog,
    days: &[String],
    source: &str,
    view: &str,
) -> Option<UsageReport> {
    let from = days.first()?;
    let to = days.last()?;
    let rows = catalog.query(from, to, source, view).ok()?;
    let unpriced = catalog.unpriced_in_range(from, to, source).ok()?;
    Some(report_from_rollups(days, &rows, unpriced))
}

fn report_from_rollups(
    days: &[String],
    rows: &[Rollup],
    unpriced: (i64, Vec<String>),
) -> UsageReport {
    let mut out = UsageReport::empty(
        days.first().map(String::as_str).unwrap_or_default(),
        days.last().map(String::as_str).unwrap_or_default(),
    );
    let mut by_day: BTreeMap<&str, Vec<&Rollup>> = BTreeMap::new();
    for row in rows {
        by_day.entry(row.day.as_str()).or_default().push(row);
    }
    let mut models: BTreeMap<String, i64> = BTreeMap::new();
    let mut providers: BTreeMap<String, i64> = BTreeMap::new();
    let mut total_cost = CostBooks::default();
    let mut active = 0;
    for day in days {
        let mut day_models: BTreeMap<String, i64> = BTreeMap::new();
        let mut day_providers: BTreeMap<String, i64> = BTreeMap::new();
        let mut day_cost = CostBooks::default();
        let mut tallies = DayTally::default();
        let mut day_active = false;
        for row in by_day
            .get(day.as_str())
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            out.tokens += row.total;
            out.requests += row.requests;
            out.turns += row.turns;
            out.cache_hit += row.cache_hit;
            out.cache_miss += row.cache_miss;
            tallies.requests += row.requests;
            tallies.turns += row.turns;
            tallies.cache_hit += row.cache_hit;
            tallies.cache_miss += row.cache_miss;
            if row.total > 0 {
                let model = model_name(&row.model_ref);
                let provider = if row.provider.is_empty() {
                    provider_of(&model)
                } else {
                    row.provider.clone()
                };
                *models.entry(model.clone()).or_default() += row.total;
                *providers.entry(provider.clone()).or_default() += row.total;
                *day_models.entry(model).or_default() += row.total;
                *day_providers.entry(provider).or_default() += row.total;
            }
            for cost in &row.costs {
                let currency = normalize_currency(&cost.currency);
                if currency.is_empty() {
                    continue;
                }
                // A currency with a zero amount is a priced free quote: the
                // exact read reports it, and so does this one.
                day_cost.add(&cost.mode, &currency, cost.amount);
                total_cost.add(&cost.mode, &currency, cost.amount);
                out.cost_estimated |= cost.mode.is_empty() && cost.estimated;
            }
            if row.cost_incomplete > 0 {
                out.cost_incomplete = true;
            }
            day_active |= row.total > 0 || row.requests > 0;
        }
        if day_active {
            active += 1;
        }
        out.daily.push(UsageDay {
            total: day_models.values().sum(),
            by_model: day_models,
            by_provider: day_providers,
            requests: tallies.requests,
            turns: tallies.turns,
            cache_hit: tallies.cache_hit,
            cache_miss: tallies.cache_miss,
            cost: day_cost.billed(),
            estimate_cost: day_cost.estimated(),
            day: day.clone(),
        });
    }
    out.active_days = active;
    out.unpriced_calls = unpriced.0;
    out.incomplete_reasons = unpriced.1;
    out.cost = total_cost.billed();
    out.estimate_cost = total_cost.estimated();
    settle(&mut out, models, providers);
    out
}

/// The tallies a day's rows share, kept together so one row of the series is
/// built from one place.
#[derive(Debug, Default, Clone, Copy)]
struct DayTally {
    requests: i64,
    turns: i64,
    cache_hit: i64,
    cache_miss: i64,
}

/// The report the authoritative lines project to (Go `aggregateDays`): every
/// day of the range gets a row, so the trend keeps its full timeline, and an
/// inactive day carries zeros rather than being hidden.
fn report_from_lines(
    days: &[String],
    files: &BTreeMap<String, Vec<Line>>,
    view: &str,
    source: &str,
) -> UsageReport {
    let mut out = UsageReport::empty(
        days.first().map(String::as_str).unwrap_or_default(),
        days.last().map(String::as_str).unwrap_or_default(),
    );
    let mut models: BTreeMap<String, i64> = BTreeMap::new();
    let mut providers: BTreeMap<String, i64> = BTreeMap::new();
    let mut total_cost = CostBooks::default();
    let mut reasons: BTreeSet<String> = BTreeSet::new();
    let mut active = 0;
    for day in days {
        let mut day_models: BTreeMap<String, i64> = BTreeMap::new();
        let mut day_cost = CostBooks::default();
        let mut tallies = DayTally::default();
        let mut day_active = false;
        for line in files.get(day).map(Vec::as_slice).unwrap_or_default() {
            let entry = &line.entry;
            if !matches_source(&entry.source, source) {
                continue;
            }
            if entry.turns > 0 {
                tallies.turns += entry.turns;
                continue;
            }
            // Tokens keep the provider's total as it was reported; the cache
            // rate is derived from the input side alone, so the two
            // denominators never mix.
            out.tokens += entry.total;
            out.cache_hit += entry.cache_hit;
            out.cache_miss += entry.cache_miss;
            tallies.cache_hit += entry.cache_hit;
            tallies.cache_miss += entry.cache_miss;
            let mut requests = entry.requests;
            if entry.total > 0 && requests <= 0 {
                // Rows written before request accounting existed represented one
                // successful provider call.
                requests = 1;
            }
            if requests > 0 {
                out.requests += requests;
                tallies.requests += requests;
            }
            if entry.total > 0 {
                let model = model_name(&entry.model_ref);
                *models.entry(model.clone()).or_default() += entry.total;
                *providers.entry(provider_of(&model)).or_default() += entry.total;
                *day_models.entry(model).or_default() += entry.total;
            }
            let (currency, amount) = entry.cost_in(view);
            if !currency.is_empty() {
                let mode = usagecatalog::cost_mode(&entry.billing_mode);
                day_cost.add(&mode, &currency, amount);
                total_cost.add(&mode, &currency, amount);
                out.cost_estimated |= mode.is_empty() && entry.cost_estimated;
            }
            if entry.cost_incomplete {
                out.cost_incomplete = true;
                out.unpriced_calls += 1;
                if !entry.incomplete_reason.is_empty() {
                    reasons.insert(entry.incomplete_reason.clone());
                }
            }
            day_active |= entry.total > 0 || requests > 0;
        }
        if day_active {
            active += 1;
        }
        out.turns += tallies.turns;
        let day_providers = providers_of(&day_models);
        out.daily.push(UsageDay {
            total: day_models.values().sum(),
            by_model: day_models,
            by_provider: day_providers,
            requests: tallies.requests,
            turns: tallies.turns,
            cache_hit: tallies.cache_hit,
            cache_miss: tallies.cache_miss,
            cost: day_cost.billed(),
            estimate_cost: day_cost.estimated(),
            day: day.clone(),
        });
    }
    out.active_days = active;
    out.incomplete_reasons = reasons.into_iter().collect();
    out.cost = total_cost.billed();
    out.estimate_cost = total_cost.estimated();
    settle(&mut out, models, providers);
    out
}

/// The model and provider series with their shares of the range's tokens (Go
/// `modelsSorted`, `providersSorted`): tokens descending, name breaking a tie.
fn settle(out: &mut UsageReport, models: BTreeMap<String, i64>, providers: BTreeMap<String, i64>) {
    let mut model_rows: Vec<UsageModel> = models
        .into_iter()
        .map(|(model, tokens)| UsageModel {
            provider: provider_of(&model),
            model,
            tokens,
            percent: 0.0,
        })
        .collect();
    model_rows.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.model.cmp(&b.model)));
    let mut provider_rows: Vec<UsageProvider> = providers
        .into_iter()
        .map(|(provider, tokens)| UsageProvider {
            provider,
            tokens,
            percent: 0.0,
        })
        .collect();
    provider_rows.sort_by(|a, b| {
        b.tokens
            .cmp(&a.tokens)
            .then_with(|| a.provider.cmp(&b.provider))
    });
    if out.tokens > 0 {
        for row in &mut model_rows {
            row.percent = row.tokens as f64 / out.tokens as f64 * 100.0;
        }
        for row in &mut provider_rows {
            row.percent = row.tokens as f64 / out.tokens as f64 * 100.0;
        }
    }
    out.top_model = model_rows
        .first()
        .map(|row| row.model.clone())
        .unwrap_or_default();
    out.top_provider = provider_rows
        .first()
        .map(|row| row.provider.clone())
        .unwrap_or_default();
    out.models = model_rows;
    out.providers = provider_rows;
}

/// The hour buckets of one day (Go `hourlyBuckets`): all twenty-four are
/// emitted, empty ones included, so the panel's axis never shifts.
fn hourly_buckets(lines: &[Line], view: &str, source: &str) -> Vec<UsageHour> {
    let mut buckets: Vec<UsageHour> = (0..24)
        .map(|hour| UsageHour {
            hour: format!("{hour:02}:00"),
            ..UsageHour::default()
        })
        .collect();
    let mut costs = vec![CostBooks::default(); 24];
    for line in lines {
        let entry = &line.entry;
        if !matches_source(&entry.source, source) {
            continue;
        }
        let hour = hour_of(line.ts.as_deref());
        let bucket = &mut buckets[hour];
        if entry.turns > 0 {
            bucket.turns += entry.turns;
            continue;
        }
        let mut requests = entry.requests;
        if entry.total > 0 && requests <= 0 {
            requests = 1;
        }
        bucket.total += entry.total;
        bucket.requests += requests;
        bucket.cache_hit += entry.cache_hit;
        bucket.cache_miss += entry.cache_miss;
        if entry.total > 0 {
            let model = model_name(&entry.model_ref);
            *bucket.by_model.entry(model.clone()).or_default() += entry.total;
            *bucket.by_provider.entry(provider_of(&model)).or_default() += entry.total;
        }
        let (currency, amount) = entry.cost_in(view);
        if !currency.is_empty() {
            costs[hour].add(
                &usagecatalog::cost_mode(&entry.billing_mode),
                &currency,
                amount,
            );
        }
    }
    for (hour, bucket) in buckets.iter_mut().enumerate() {
        bucket.cost = costs[hour].billed();
        bucket.estimate_cost = costs[hour].estimated();
    }
    buckets
}

/// One day of the trend series (`port/usage.ts` `UsageDay`).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageDay {
    day: String,
    total: i64,
    by_model: BTreeMap<String, i64>,
    by_provider: BTreeMap<String, i64>,
    requests: i64,
    turns: i64,
    cache_hit: i64,
    cache_miss: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cost: Vec<Money>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    estimate_cost: Vec<Money>,
}

/// One hour of a single-day range (`port/usage.ts` `UsageHour`).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageHour {
    hour: String,
    total: i64,
    by_model: BTreeMap<String, i64>,
    by_provider: BTreeMap<String, i64>,
    requests: i64,
    turns: i64,
    cache_hit: i64,
    cache_miss: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cost: Vec<Money>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    estimate_cost: Vec<Money>,
}

/// One model's aggregate within the range (`port/usage.ts` `UsageModel`).
#[derive(Debug, Clone, Serialize)]
struct UsageModel {
    model: String,
    provider: String,
    tokens: i64,
    percent: f64,
}

/// One provider's aggregate within the range (`port/usage.ts` `UsageProvider`).
#[derive(Debug, Clone, Serialize)]
struct UsageProvider {
    provider: String,
    tokens: i64,
    percent: f64,
}

/// The range answer (`port/usage.ts` `UsageReport`). Four of these fields are
/// snake_case on the wire and the rest camelCase, so no one rename covers them.
#[derive(Debug, Default, Serialize)]
struct UsageReport {
    from: String,
    to: String,
    tokens: i64,
    requests: i64,
    turns: i64,
    cache_hit: i64,
    cache_miss: i64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cost: Vec<Money>,
    #[serde(
        rename = "estimateCost",
        skip_serializing_if = "Vec::is_empty",
        default
    )]
    estimate_cost: Vec<Money>,
    #[serde(rename = "costEstimated", skip_serializing_if = "is_false", default)]
    cost_estimated: bool,
    #[serde(rename = "costIncomplete", skip_serializing_if = "is_false", default)]
    cost_incomplete: bool,
    #[serde(rename = "unpricedCalls", skip_serializing_if = "is_zero", default)]
    unpriced_calls: i64,
    #[serde(
        rename = "incompleteReasons",
        skip_serializing_if = "Vec::is_empty",
        default
    )]
    incomplete_reasons: Vec<String>,
    active_days: usize,
    top_model: String,
    top_provider: String,
    daily: Vec<UsageDay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hourly: Option<Vec<UsageHour>>,
    models: Vec<UsageModel>,
    providers: Vec<UsageProvider>,
}

/// One day's upload total (`port/usage.ts` `UploadDay`).
#[derive(Debug, Clone, Serialize)]
struct UploadDay {
    day: String,
    bytes: i64,
}

/// One provider's share of the range's uploads (`port/usage.ts`
/// `UploadProvider`).
#[derive(Debug, Clone, Serialize)]
struct UploadProvider {
    provider: String,
    bytes: i64,
    requests: i64,
    percent: f64,
}

/// The upload answer (`port/usage.ts` `UploadReport`).
#[derive(Debug, Default, Serialize)]
struct UploadReport {
    from: String,
    to: String,
    bytes: i64,
    requests: i64,
    daily: Vec<UploadDay>,
    providers: Vec<UploadProvider>,
}

/// One process's upload tally, as the meter writes it. The day inside is the
/// reader's to take from the file name, so it is not read here.
#[derive(Deserialize)]
struct UploadFile {
    #[serde(default)]
    providers: BTreeMap<String, UploadCount>,
}

#[derive(Default, Deserialize)]
struct UploadCount {
    #[serde(default)]
    bytes: i64,
    #[serde(default)]
    requests: i64,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
