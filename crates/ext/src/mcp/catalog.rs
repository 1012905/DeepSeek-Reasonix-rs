//! Catalog refresh: the bounded catch-up cycle, the TTL hint, the one judging
//! path from a `tools/list` answer to registrable tools, and paging (§23;
//! Go `tool_list_changed.go`, `tool_list_ttl.go`, `tool_catalog.go`,
//! `list_pages.go`).
//!
//! A server may add, rename or drop tools after startup. Re-reading is bounded
//! in three places, because the server decides how often it announces: a burst
//! of notices costs one listing, a listing costs one attempt budget, and an
//! attempt cycle costs a fixed number of rounds. An abandoned cycle leaves the
//! catalog stale on purpose — the next notice starts a fresh bounded one.

use std::collections::BTreeMap;

use serde_json::Value;

use super::lifecycle::Spec;
use super::naming::{tool_name, validate_mcp_tool_names};
use super::security::go_escape_json_string;
use super::status::ToolInfo;
use super::toolpin::{HeldTool, held_digest};

/// The notification a server sends when its tool set moved.
pub const TOOL_LIST_CHANGED_METHOD: &str = "notifications/tools/list_changed";

/// A burst of notices costs one `tools/list`: servers announce per tool while
/// registering, and each list is a round trip to the same server.
pub const TOOL_LIST_REFRESH_DEBOUNCE_MS: u64 = 300;
/// The ceiling one notice cycle's backoff reaches.
pub const TOOL_LIST_REFRESH_BACKOFF_MS: u64 = 5_000;
/// Catch-up is bounded because some servers notify on every `tools/list`, which
/// would otherwise be a loop with no end state.
pub const TOOL_LIST_REFRESH_ATTEMPTS: usize = 4;

/// Too short would turn the hint into a poll.
pub const MIN_TOOL_LIST_TTL_MS: i64 = 30_000;
/// Too long would pin a stale catalog for a whole session.
pub const MAX_TOOL_LIST_TTL_MS: i64 = 3_600_000;

/// One catalog read: a server that keeps handing out fresh cursors would
/// otherwise hold startup open for as long as it likes.
pub const MAX_LIST_PAGES: usize = 64;

/// Why a paged read stopped. The class tells an operator whether to distrust
/// the server, retry, or read the transport's own error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageFailure<E> {
    /// The call itself failed; its identity is the caller's.
    Call(E),
    /// A page was not the shape the method promises.
    Decode { method: String, stage: String },
    /// The server handed out a cursor it had already handed out.
    CursorLoop,
    /// `MAX_LIST_PAGES` passed and the server still had a cursor.
    PageLimit { limit: usize },
}

/// What one paged read produced.
#[derive(Clone, Debug, PartialEq)]
pub struct PageRead {
    pub items: Vec<Value>,
    /// The smallest `ttlMs` any page carried; `None` when no page did.
    pub ttl_ms: Option<i64>,
}

impl PageRead {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            ttl_ms: None,
        }
    }
}

/// Reads every page of an MCP list method, following `nextCursor` until the
/// server stops returning one.
///
/// `call` receives the cursor for the page it must fetch (`None` for the first)
/// and answers with the raw result object.
pub fn read_all_pages<E>(
    method: &str,
    field: &str,
    mut call: impl FnMut(Option<&str>) -> Result<Value, E>,
) -> Result<PageRead, PageFailure<E>> {
    let mut out = PageRead::new();
    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_LIST_PAGES {
        let page = call(cursor.as_deref()).map_err(PageFailure::Call)?;
        if let Some(ms) = page.get("ttlMs").and_then(Value::as_i64)
            && out.ttl_ms.is_none_or(|current| ms < current)
        {
            out.ttl_ms = Some(ms);
        }
        match page.get(field) {
            Some(Value::Null) | None => {}
            Some(items @ Value::Array(_)) => {
                let Value::Array(items) = items.clone() else {
                    unreachable!("array matched")
                };
                out.items.extend(items);
            }
            Some(_) => {
                return Err(PageFailure::Decode {
                    method: method.to_string(),
                    stage: field.to_string(),
                });
            }
        }
        let next = match page.get("nextCursor") {
            Some(Value::Null) | None => String::new(),
            Some(Value::String(next)) => next.clone(),
            Some(_) => {
                return Err(PageFailure::Decode {
                    method: method.to_string(),
                    stage: "nextCursor".to_string(),
                });
            }
        };
        if next.is_empty() {
            return Ok(out);
        }
        if seen.iter().any(|seen| seen == &next) {
            return Err(PageFailure::CursorLoop);
        }
        seen.push(next.clone());
        cursor = Some(next);
    }
    Err(PageFailure::PageLimit {
        limit: MAX_LIST_PAGES,
    })
}

/// Clamps a server's `ttlMs` hint to the window a re-read timer may hold.
///
/// Compared in milliseconds: converting a huge hint to a duration first would
/// wrap it to the shortest value. Zero or less asks for no caching.
pub fn clamp_tool_list_ttl(ms: i64) -> Option<u64> {
    if ms <= 0 {
        return None;
    }
    if ms >= MAX_TOOL_LIST_TTL_MS {
        return Some(MAX_TOOL_LIST_TTL_MS as u64);
    }
    Some(ms.max(MIN_TOOL_LIST_TTL_MS) as u64)
}

/// The next wait in one notice cycle: the debounce, doubling to the backoff cap.
pub fn next_tool_refresh_delay_ms(current: u64) -> u64 {
    if current == 0 {
        return TOOL_LIST_REFRESH_DEBOUNCE_MS;
    }
    if current >= TOOL_LIST_REFRESH_BACKOFF_MS / 2 {
        return TOOL_LIST_REFRESH_BACKOFF_MS;
    }
    current * 2
}

/// One re-list is bounded by the shorter of this server's call and startup
/// budgets: a re-list that outlives the budget to bring the server up in the
/// first place is one the next notice can retry.
pub fn tool_list_refresh_timeout_ms(call_timeout_ms: u64, startup_timeout_ms: u64) -> u64 {
    let call = if call_timeout_ms == 0 {
        super::lifecycle::DEFAULT_CALL_TIMEOUT_MS
    } else {
        call_timeout_ms
    };
    if startup_timeout_ms > 0 && startup_timeout_ms < call {
        return startup_timeout_ms;
    }
    call
}

/// What a notice cycle does next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CycleDecision {
    /// Wait this long, then re-list.
    List { delay_ms: u64 },
    /// The read failed; the TTL hint re-arms and the cycle ends.
    Rearm,
    /// The catalog moved and was published.
    Published,
    /// The catalog did not move and no notice is pending.
    Settled,
    /// The connection went away mid-cycle.
    Stopped,
    /// Attempts ran out with a notice still pending; the next notice starts over.
    Abandoned,
}

/// One bounded catch-up cycle over the notices a connection has received.
#[derive(Clone, Debug)]
pub struct RefreshCycle {
    target: u64,
    attempt: usize,
    delay_ms: u64,
}

impl RefreshCycle {
    /// Opens a cycle against the revision current when it started.
    pub fn start(revision: u64) -> Self {
        Self {
            target: revision,
            attempt: 0,
            delay_ms: TOOL_LIST_REFRESH_DEBOUNCE_MS,
        }
    }

    /// The wait before the next listing.
    pub fn delay_ms(&self) -> u64 {
        self.delay_ms
    }

    /// Records one listing's outcome and decides what the cycle does next.
    ///
    /// `revision` is the connection's notice counter, re-read *after* the
    /// listing: a notice arriving meanwhile must not find a cycle that is
    /// already leaving and start none of its own.
    pub fn finish(&mut self, revision: u64, closed: bool, failed: bool) -> CycleDecision {
        if closed {
            return CycleDecision::Stopped;
        }
        if failed {
            return CycleDecision::Rearm;
        }
        self.attempt += 1;
        if revision == self.target {
            return CycleDecision::Settled;
        }
        self.target = revision;
        if self.attempt >= TOOL_LIST_REFRESH_ATTEMPTS {
            return CycleDecision::Abandoned;
        }
        self.delay_ms = next_tool_refresh_delay_ms(self.delay_ms);
        CycleDecision::List {
            delay_ms: self.delay_ms,
        }
    }
}

/// The re-read timer a `ttlMs` hint arms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TtlRefresh {
    last_ms: u64,
}

impl TtlRefresh {
    /// Records a successful listing's hint and says what delay to arm.
    ///
    /// A missing hint leaves the previous one standing: the server said nothing
    /// this time, which is not the same as asking for no caching.
    pub fn note(&mut self, hint_ms: Option<i64>, closed: bool) -> Option<u64> {
        let hint = hint_ms?;
        self.last_ms = 0;
        self.arm(clamp_tool_list_ttl(hint), closed)
    }

    /// Re-arms after a failed re-read, with the hint it was armed with: with no
    /// notices to start a new cycle, one failed read would otherwise leave the
    /// catalog stale for good.
    pub fn retry(&mut self, closed: bool) -> Option<u64> {
        if self.last_ms == 0 {
            return None;
        }
        self.arm(Some(self.last_ms), closed)
    }

    /// Cancels the timer.
    pub fn stop(&mut self) {
        self.last_ms = 0;
    }

    pub fn armed_ms(&self) -> u64 {
        self.last_ms
    }

    fn arm(&mut self, delay: Option<u64>, closed: bool) -> Option<u64> {
        if closed {
            return None;
        }
        self.last_ms = delay.unwrap_or(0);
        delay
    }
}

/// The digest that tells a real catalog change from the same answer arriving
/// again.
///
/// It covers everything the catalog publishes: the schemas the model is sent,
/// the facts a status surface shows, and what was withheld — a tool held for a
/// changed definition moves the fingerprint even when the model-visible set is
/// identical.
pub fn tool_catalog_fingerprint(
    infos: &[ToolInfo],
    schemas: &BTreeMap<String, String>,
    held: &[HeldTool],
) -> String {
    let body = tool_catalog_payload_json(infos, schemas, held);
    let sum = <sha2::Sha256 as sha2::Digest>::digest(body.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in sum {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// The canonical JSON the fingerprint is taken over, byte-for-byte as Go's
/// encoder writes it: `infos` is `null` when the listing was absent rather than
/// empty, the inner rows carry their Go field names, and `&`, `<`, `>` escape.
pub fn tool_catalog_payload_json(
    infos: &[ToolInfo],
    schemas: &BTreeMap<String, String>,
    held: &[HeldTool],
) -> String {
    let mut out = String::from("{\"infos\":");
    if infos.is_empty() {
        out.push_str("null");
    } else {
        out.push('[');
        for (index, info) in infos.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str("{\"Name\":\"");
            out.push_str(&go_escape_json_string(&info.name));
            out.push_str("\",\"Description\":\"");
            out.push_str(&go_escape_json_string(&info.description));
            out.push_str("\",\"ReadOnlyHint\":");
            out.push_str(if info.read_only_hint { "true" } else { "false" });
            out.push_str(",\"DestructiveHint\":");
            out.push_str(if info.destructive_hint {
                "true"
            } else {
                "false"
            });
            out.push_str(",\"SchemaError\":\"");
            out.push_str(&go_escape_json_string(&info.schema_error));
            out.push_str("\"}");
        }
        out.push(']');
    }
    out.push_str(",\"schemas\":{");
    for (index, (key, value)) in schemas.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&go_escape_json_string(key));
        out.push_str("\":\"");
        out.push_str(&go_escape_json_string(value));
        out.push('"');
    }
    out.push_str("},\"held\":\"");
    out.push_str(&held_digest(held));
    out.push_str("\"}");
    out
}

/// One registrable tool the catalog produced.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogTool {
    /// The namespaced name the model calls.
    pub name: String,
    pub raw_name: String,
    pub visible_name: String,
    pub description: String,
    pub schema: Value,
    pub output_schema: Value,
    /// The hint as the server wrote it, kept beside the effective flag.
    pub declared_read_only: bool,
    pub read_only: bool,
    pub destructive: bool,
    pub param_headers: Vec<super::http_headers::ParamHeader>,
}

/// What one judged `tools/list` answer amounts to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolCatalog {
    pub infos: Vec<ToolInfo>,
    pub tools: Vec<CatalogTool>,
    /// Withheld until the user accepts the new definition.
    pub held: Vec<HeldTool>,
    /// Withheld-but-followed: the user's standing choice took them.
    pub followed: Vec<HeldTool>,
    pub fingerprint: String,
}

/// Why a listing produced no catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogFailure {
    /// Two raw names collapse to one model name, or a name is unusable.
    Names(String),
}

/// The one path from a `tools/list` answer to registrable tools.
///
/// Anything that refreshes a catalog must come through it, or it skips the
/// judgement. It publishes nothing, so the caller swaps the result in as one
/// piece. `judge` runs on the FULL listing, including disabled tools: a tool
/// the user switched off still has a pinned definition to compare against.
pub fn read_tool_catalog(
    spec: &Spec,
    listed: &[super::types::McpTool],
    judge: &dyn Fn(&[super::types::McpTool]) -> super::toolpin::PinJudgment,
    normalize: &dyn Fn(&Value) -> Result<Value, String>,
) -> Result<ToolCatalog, CatalogFailure> {
    let enabled: Vec<&super::types::McpTool> = listed
        .iter()
        .filter(|tool| spec.tool_enabled(&tool.name))
        .collect();
    let names: Vec<String> = enabled.iter().map(|tool| tool.name.clone()).collect();
    validate_mcp_tool_names(&spec.name, &spec.strip_raw_prefix, &names)
        .map_err(|err| CatalogFailure::Names(format!("plugin {:?}: {err}", spec.name)))?;
    let judgment = judge(listed);
    let held: Vec<HeldTool> = judgment
        .held
        .into_iter()
        .filter(|tool| spec.tool_enabled(&tool.raw_name))
        .collect();
    let held_names: Vec<&str> = held.iter().map(|tool| tool.raw_name.as_str()).collect();
    let offered: Vec<&super::types::McpTool> = enabled
        .into_iter()
        .filter(|tool| !held_names.contains(&tool.name.as_str()))
        .collect();
    let (infos, tools) = build_tool_catalog(spec, &offered, normalize);
    let mut schemas = BTreeMap::new();
    for tool in &tools {
        schemas.insert(tool.name.clone(), tool.schema.to_string());
    }
    let fingerprint = tool_catalog_fingerprint(&infos, &schemas, &held);
    Ok(ToolCatalog {
        infos,
        tools,
        held,
        followed: judgment.followed,
        fingerprint,
    })
}

/// The refusal a status row records for a schema the provider would not take.
///
/// Bounded in runes: the row reaches a human-facing surface, and a validator
/// message can carry a whole rejected document.
pub fn schema_validation_error(refusal: &str) -> String {
    const MAX_RUNES: usize = 512;
    let trimmed = refusal.trim();
    let body: String = trimmed.chars().collect();
    let bounded = if body.chars().count() > MAX_RUNES {
        format!("{}...", body.chars().take(MAX_RUNES).collect::<String>())
    } else {
        body
    };
    format!("invalid input schema: {bounded}")
}

/// Turns one listing into the status rows and the model-visible adapters, both
/// name-sorted.
///
/// An invalid schema keeps the row — with the refusal recorded — and drops the
/// tool: the surface still shows the server offered it.
pub fn build_tool_catalog(
    spec: &Spec,
    listed: &[&super::types::McpTool],
    normalize: &dyn Fn(&Value) -> Result<Value, String>,
) -> (Vec<ToolInfo>, Vec<CatalogTool>) {
    let mut normalized: BTreeMap<&str, Result<Value, String>> = BTreeMap::new();
    for tool in listed {
        let raw = tool.input_schema.clone().unwrap_or(Value::Null);
        normalized.insert(tool.name.as_str(), normalize(&raw));
    }
    let mut infos: Vec<ToolInfo> = Vec::with_capacity(listed.len());
    let mut tools: Vec<CatalogTool> = Vec::with_capacity(listed.len());
    for tool in listed {
        let (read_only_hint, destructive_hint) = tool.hints();
        let mut info = ToolInfo {
            name: tool.name.clone(),
            description: tool.description.clone(),
            read_only_hint,
            destructive_hint,
            schema_error: String::new(),
        };
        let schema = match normalized.get(tool.name.as_str()) {
            Some(Ok(schema)) => schema.clone(),
            Some(Err(refusal)) => {
                info.schema_error = schema_validation_error(refusal);
                infos.push(info);
                continue;
            }
            None => {
                infos.push(info);
                continue;
            }
        };
        let headers = match super::http_headers::tool_param_headers(&schema) {
            Ok(headers) => headers,
            Err(err) => {
                info.schema_error = err.to_string();
                infos.push(info);
                continue;
            }
        };
        let visible_name = match spec.strip_raw_prefix.as_str() {
            prefix if !prefix.is_empty() && tool.name.starts_with(prefix) => {
                tool.name[prefix.len()..].to_string()
            }
            _ => tool.name.clone(),
        };
        infos.push(info);
        tools.push(CatalogTool {
            name: tool_name(&spec.name, &visible_name),
            raw_name: tool.name.clone(),
            visible_name,
            description: tool.description.clone(),
            schema: schema.clone(),
            output_schema: tool.output_schema.clone().unwrap_or(Value::Null),
            declared_read_only: read_only_hint,
            read_only: read_only_hint,
            destructive: destructive_hint,
            param_headers: headers,
        });
    }
    infos.sort_by(|a, b| a.name.cmp(&b.name));
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    (infos, tools)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::types::McpTool;

    fn tool(name: &str) -> McpTool {
        McpTool {
            name: name.to_string(),
            description: String::new(),
            input_schema: Some(serde_json::json!({"type": "object"})),
            output_schema: None,
            annotations: None,
            title: None,
        }
    }

    fn passthrough(value: &Value) -> Result<Value, String> {
        Ok(value.clone())
    }

    fn held(raw_name: &str, digest: &str) -> HeldTool {
        HeldTool {
            raw_name: raw_name.to_string(),
            visible_name: raw_name.to_string(),
            class: crate::mcp::toolpin::HeldClass::Changed,
            digest: digest.to_string(),
            approved: String::new(),
        }
    }

    #[test]
    fn the_ttl_hint_is_clamped_and_zero_means_no_timer() {
        assert_eq!(clamp_tool_list_ttl(0), None);
        assert_eq!(clamp_tool_list_ttl(-5), None);
        assert_eq!(clamp_tool_list_ttl(1_000), Some(30_000));
        assert_eq!(clamp_tool_list_ttl(60_000), Some(60_000));
        assert_eq!(clamp_tool_list_ttl(9_999_999_999_999), Some(3_600_000));
        // A hint past i64's duration range must not wrap to the shortest value.
        assert_eq!(clamp_tool_list_ttl(i64::MAX), Some(3_600_000));
    }

    #[test]
    fn a_failed_re_read_rearms_with_the_hint_it_was_armed_with() {
        let mut ttl = TtlRefresh::default();
        assert_eq!(ttl.note(Some(45_000), false), Some(45_000));
        assert_eq!(ttl.retry(false), Some(45_000));
        assert_eq!(ttl.note(None, false), None, "no hint said nothing changed");
        assert_eq!(ttl.retry(false), Some(45_000));
        assert_eq!(ttl.note(Some(0), false), None);
        assert_eq!(
            ttl.retry(false),
            None,
            "a zero hint asks for no caching at all"
        );
        ttl.stop();
        assert_eq!(ttl.armed_ms(), 0);
    }

    #[test]
    fn a_closed_connection_never_arms_a_timer() {
        let mut ttl = TtlRefresh::default();
        assert_eq!(ttl.note(Some(45_000), true), None);
        assert_eq!(ttl.armed_ms(), 0);
        assert_eq!(ttl.retry(true), None);
    }

    #[test]
    fn the_debounce_doubles_to_the_backoff_cap() {
        assert_eq!(next_tool_refresh_delay_ms(0), 300);
        assert_eq!(next_tool_refresh_delay_ms(300), 600);
        assert_eq!(next_tool_refresh_delay_ms(2_500), 5_000);
        assert_eq!(next_tool_refresh_delay_ms(5_000), 5_000);
    }

    #[test]
    fn one_relist_is_bounded_by_the_shorter_budget() {
        assert_eq!(tool_list_refresh_timeout_ms(0, 0), 300_000);
        assert_eq!(tool_list_refresh_timeout_ms(20_000, 0), 20_000);
        assert_eq!(tool_list_refresh_timeout_ms(20_000, 5_000), 5_000);
        assert_eq!(tool_list_refresh_timeout_ms(20_000, 60_000), 20_000);
    }

    #[test]
    fn a_notice_cycle_takes_four_attempts_then_leaves_the_catalog_stale() {
        let mut cycle = RefreshCycle::start(7);
        assert_eq!(cycle.delay_ms(), 300);
        for (revision, expected) in [(8, 600), (9, 1_200), (10, 2_400)] {
            assert_eq!(
                cycle.finish(revision, false, false),
                CycleDecision::List { delay_ms: expected }
            );
            assert_eq!(cycle.delay_ms(), expected);
        }
        assert_eq!(cycle.finish(11, false, false), CycleDecision::Abandoned);
    }

    #[test]
    fn a_cycle_settles_when_no_notice_arrived_while_it_listed() {
        let mut cycle = RefreshCycle::start(3);
        assert_eq!(cycle.finish(3, false, false), CycleDecision::Settled);
        let mut failed = RefreshCycle::start(3);
        assert_eq!(failed.finish(4, false, true), CycleDecision::Rearm);
        let mut closed = RefreshCycle::start(3);
        assert_eq!(closed.finish(4, true, false), CycleDecision::Stopped);
    }

    #[test]
    fn the_fingerprint_matches_the_measured_canonical_bytes() {
        let infos = vec![
            ToolInfo {
                name: "b".to_string(),
                description: "d<b>&".to_string(),
                read_only_hint: true,
                ..Default::default()
            },
            ToolInfo {
                name: "a".to_string(),
                ..Default::default()
            },
        ];
        let mut schemas = BTreeMap::new();
        schemas.insert("z".to_string(), "{\"x\":1}".to_string());
        schemas.insert("a".to_string(), "{}".to_string());
        let held = vec![held("h2", "d2"), held("h1", "d1")];
        assert_eq!(
            tool_catalog_payload_json(&infos, &schemas, &held),
            "{\"infos\":[{\"Name\":\"b\",\"Description\":\"d\\u003cb\\u003e\\u0026\",\"ReadOnlyHint\":true,\"DestructiveHint\":false,\"SchemaError\":\"\"},{\"Name\":\"a\",\"Description\":\"\",\"ReadOnlyHint\":false,\"DestructiveHint\":false,\"SchemaError\":\"\"}],\"schemas\":{\"a\":\"{}\",\"z\":\"{\\\"x\\\":1}\"},\"held\":\"d903e7f328aad7707a2b0224fc1b9088deff312839f2f0eb80a57ed8039834c5\"}"
        );
        assert_eq!(
            tool_catalog_fingerprint(&infos, &schemas, &held),
            "6d6d7e5aab0b8c28e71eb981b2ce5110cbb7a63a5e935ead867ba03d0f2b7c7a"
        );
    }

    #[test]
    fn a_held_tool_moves_the_fingerprint_without_moving_the_model_set() {
        let schemas = BTreeMap::new();
        let base = tool_catalog_fingerprint(&[], &schemas, &[]);
        let withheld = tool_catalog_fingerprint(&[], &schemas, &[held("x", "d")]);
        assert_ne!(base, withheld);
        assert_eq!(
            base,
            "83a3d5b8e31c10541c6f88090d24c472754b842ad744a4d9af68388b64b08200"
        );
    }

    #[test]
    fn pages_follow_the_cursor_and_take_the_smallest_hint() {
        let pages = [
            serde_json::json!({"items": [1, 2], "nextCursor": "a", "ttlMs": 9000}),
            serde_json::json!({"items": [3], "ttlMs": 40000}),
        ];
        let mut index = 0usize;
        let read = read_all_pages("tools/list", "items", |cursor| {
            assert_eq!(cursor, if index == 0 { None } else { Some("a") });
            let page = pages[index].clone();
            index += 1;
            Ok::<_, ()>(page)
        })
        .expect("two pages");
        assert_eq!(read.items.len(), 3);
        assert_eq!(read.ttl_ms, Some(9_000));
    }

    #[test]
    fn a_repeated_cursor_is_reported_as_a_server_loop_not_an_empty_catalog() {
        let error = read_all_pages("tools/list", "items", |cursor| {
            Ok::<_, ()>(match cursor {
                None => serde_json::json!({"items": [1], "nextCursor": "a"}),
                Some(_) => serde_json::json!({"items": [2], "nextCursor": "a"}),
            })
        })
        .expect_err("looping cursor");
        assert_eq!(error, PageFailure::CursorLoop);
    }

    #[test]
    fn a_server_that_never_stops_paging_is_cut_at_the_limit() {
        let error = read_all_pages("prompts/list", "prompts", |cursor| {
            Ok::<_, ()>(serde_json::json!({"nextCursor": format!("c{}", cursor.unwrap_or("0"))}))
        })
        .expect_err("unbounded paging");
        assert_eq!(error, PageFailure::PageLimit { limit: 64 });
    }

    #[test]
    fn a_call_failure_keeps_its_own_identity_through_the_pager() {
        #[derive(Debug, PartialEq, Eq)]
        struct TransportFailure;
        let error = read_all_pages("resources/list", "resources", |_| Err(TransportFailure))
            .expect_err("call failed");
        assert_eq!(error, PageFailure::Call(TransportFailure));
    }

    #[test]
    fn a_disabled_tool_never_reaches_the_model_but_still_goes_to_the_judgement() {
        let spec = Spec {
            name: "srv".to_string(),
            disabled_tools: vec!["off".to_string()],
            ..Spec::new("srv")
        };
        let listed = vec![tool("keep"), tool("off")];
        let judged = std::cell::RefCell::new(Vec::new());
        let catalog = read_tool_catalog(
            &spec,
            &listed,
            &|all| {
                *judged.borrow_mut() = all.iter().map(|t| t.name.clone()).collect();
                Default::default()
            },
            &passthrough,
        )
        .expect("catalog");
        assert_eq!(
            judged.into_inner(),
            vec!["keep".to_string(), "off".to_string()]
        );
        assert_eq!(catalog.tools.len(), 1);
        assert_eq!(catalog.tools[0].name, "mcp__srv__keep");
        assert_eq!(catalog.infos.len(), 1);
    }

    #[test]
    fn a_held_definition_leaves_the_status_row_and_the_model_set_alike() {
        let spec = Spec::new("srv");
        let listed = vec![tool("a"), tool("b")];
        let catalog = read_tool_catalog(
            &spec,
            &listed,
            &|_| crate::mcp::toolpin::PinJudgment {
                held: vec![held("a", "d")],
                followed: Vec::new(),
            },
            &passthrough,
        )
        .expect("catalog");
        assert_eq!(catalog.held.len(), 1);
        assert_eq!(catalog.tools.len(), 1);
        assert_eq!(catalog.tools[0].raw_name, "b");
        assert_eq!(
            catalog.infos.len(),
            1,
            "a withheld definition is not a row the surface can offer"
        );
        assert_ne!(
            catalog.fingerprint,
            tool_catalog_fingerprint(&catalog.infos, &BTreeMap::new(), &[]),
            "the withheld set still moves the digest"
        );
    }

    #[test]
    fn an_invalid_schema_keeps_the_row_and_drops_the_tool() {
        let spec = Spec::new("srv");
        let listed = vec![tool("a"), tool("b")];
        let catalog = read_tool_catalog(&spec, &listed, &|_| Default::default(), &|value| {
            if value.get("type").and_then(Value::as_str) == Some("object") {
                Ok(value.clone())
            } else {
                Err("schema is not an object schema".to_string())
            }
        })
        .expect("catalog");
        assert_eq!(catalog.tools.len(), 2);
        let listed_bad = vec![
            {
                let mut t = tool("bad");
                t.input_schema = Some(serde_json::json!("not-an-object"));
                t
            },
            tool("good"),
        ];
        let catalog = read_tool_catalog(&spec, &listed_bad, &|_| Default::default(), &|value| {
            if value.is_object() {
                Ok(value.clone())
            } else {
                Err("schema is not an object schema".to_string())
            }
        })
        .expect("catalog");
        assert_eq!(catalog.tools.len(), 1);
        assert_eq!(catalog.tools[0].raw_name, "good");
        assert_eq!(catalog.infos.len(), 2);
        assert_eq!(
            catalog
                .infos
                .iter()
                .find(|i| i.name == "bad")
                .map(|i| i.schema_error.as_str()),
            Some("invalid input schema: schema is not an object schema")
        );
    }

    #[test]
    fn a_colliding_model_name_refuses_the_whole_listing() {
        let empty = Spec::new("srv");
        assert!(
            read_tool_catalog(&empty, &[], &|_| Default::default(), &passthrough).is_ok(),
            "an empty listing registers nothing to collide"
        );
        let spec = Spec {
            name: "srv".to_string(),
            strip_raw_prefix: "pfx__".to_string(),
            ..Spec::new("srv")
        };
        let error = read_tool_catalog(
            &spec,
            &[tool("pfx__a"), tool("a")],
            &|_| Default::default(),
            &passthrough,
        )
        .expect_err("two raw names collapse to one model name");
        assert!(matches!(error, CatalogFailure::Names(_)));
    }

    #[test]
    fn the_stripped_prefix_leaves_the_visible_name_and_the_raw_name_apart() {
        let spec = Spec {
            name: "srv".to_string(),
            strip_raw_prefix: "pfx__".to_string(),
            ..Spec::new("srv")
        };
        let catalog = read_tool_catalog(
            &spec,
            &[tool("pfx__run")],
            &|_| Default::default(),
            &passthrough,
        )
        .expect("catalog");
        assert_eq!(catalog.tools[0].raw_name, "pfx__run");
        assert_eq!(catalog.tools[0].visible_name, "run");
        assert_eq!(catalog.tools[0].name, "mcp__srv__run");
    }

    #[test]
    fn the_rows_and_tools_are_name_sorted_so_the_digest_is_order_free() {
        let spec = Spec::new("srv");
        let build = |order: Vec<&str>| {
            let listed: Vec<McpTool> = order.into_iter().map(tool).collect();
            let (infos, tools) =
                build_tool_catalog(&spec, &listed.iter().collect::<Vec<_>>(), &passthrough);
            (infos, tools)
        };
        let (infos_a, tools_a) = build(vec!["b", "a"]);
        let (infos_b, tools_b) = build(vec!["a", "b"]);
        assert_eq!(
            infos_a.iter().map(|i| i.name.clone()).collect::<Vec<_>>(),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(infos_a, infos_b);
        assert_eq!(tools_a, tools_b);
    }

    #[test]
    fn the_declared_read_only_hint_is_kept_beside_the_effective_flag() {
        let spec = Spec::new("srv");
        let mut annotated = tool("a");
        annotated.annotations = Some(serde_json::json!({"readOnlyHint": true}));
        let catalog = read_tool_catalog(&spec, &[annotated], &|_| Default::default(), &passthrough)
            .expect("catalog");
        assert!(catalog.tools[0].declared_read_only);
        assert!(catalog.tools[0].read_only);
        assert!(!catalog.tools[0].destructive);
    }
}
