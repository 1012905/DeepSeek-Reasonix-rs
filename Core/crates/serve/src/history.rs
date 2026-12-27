//! History read routes (Go `serve/history.go`, `serve/history_page.go`):
//! `GET /history` returns the full transcript projection,
//! `GET /history/page` returns one anchored page with a cursor, and
//! `GET /history/tool/{call}` returns one window of a call's stored output.
//! `GET /history/search` is the hub's own read (`serve/history_search.go`):
//! it asks the hub's projection with no runtime in the picture.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use reasonix_contract::provider::{ArgumentNormalization, Message, Role, ToolCall, Via};
use reasonix_contract::surfacespec::ACTION_MESSAGE_NAME;
use reasonix_session::turns::TurnController;
use reasonix_state::historycatalog::SearchRequest;
use reasonix_state::sessionstore::preview::{steer_kind, user_message_text};
use reasonix_state::sessionstore::session::{
    HistoryPageError, HistoryPageRead, HistoryPageRequest,
};

use crate::refuse::{
    HISTORY_QUERY_REQUIRED, HISTORY_SEARCH_FAILED, Reason, bad_value, refuse_response,
};
use crate::router::{RouterState, write_json, write_json_cached};

// ---------------------------------------------------------------------------
// Wire DTOs (Go `historyMessage`, `historyToolCall`, `historyPageResponse`).
// These are serve-layer projections: not stored in state, never round-tripped.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
struct HistoryToolCall {
    id: String,
    name: String,
    arguments: String,
    #[serde(
        rename = "argumentNormalization",
        skip_serializing_if = "Option::is_none"
    )]
    argument_normalization: Option<ArgumentNormalization>,
    #[serde(rename = "resolvedName", skip_serializing_if = "String::is_empty")]
    resolved_name: String,
    #[serde(rename = "capabilityId", skip_serializing_if = "String::is_empty")]
    capability_id: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct HistoryMessage {
    role: String,
    content: String,
    #[serde(rename = "msgIndex")]
    pub(crate) msg_index: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    deliveries: Vec<reasonix_contract::delivery::File>,
    #[serde(skip_serializing_if = "String::is_empty")]
    reasoning: String,
    #[serde(skip_serializing_if = "is_zero_usize")]
    images: usize,
    #[serde(rename = "hostAuthored", skip_serializing_if = "is_false")]
    host_authored: bool,
    #[serde(rename = "steer", skip_serializing_if = "is_false")]
    steer: bool,
    #[serde(rename = "via", skip_serializing_if = "Option::is_none")]
    via: Option<Via>,
    #[serde(rename = "modelRef", skip_serializing_if = "String::is_empty")]
    model_ref: String,
    #[serde(rename = "thoughtMs", skip_serializing_if = "is_zero_i64")]
    thought_ms: i64,
    #[serde(rename = "createdAt", skip_serializing_if = "is_zero_i64")]
    created_at: i64,
    #[serde(rename = "workDurationMs", skip_serializing_if = "is_zero_i64")]
    work_duration_ms: i64,
    #[serde(rename = "toolCalls", skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<HistoryToolCall>,
    #[serde(rename = "toolCallId", skip_serializing_if = "String::is_empty")]
    tool_call_id: String,
    #[serde(rename = "toolFailed", skip_serializing_if = "is_false")]
    tool_failed: bool,
    #[serde(rename = "toolRefusalCode", skip_serializing_if = "String::is_empty")]
    tool_refusal_code: String,
    #[serde(rename = "toolName", skip_serializing_if = "String::is_empty")]
    tool_name: String,
    #[serde(rename = "outputDiff", skip_serializing_if = "is_false")]
    output_diff: bool,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !v
}

#[derive(Debug, Clone, Default, Serialize)]
struct HistoryPageToolContext {
    #[serde(rename = "messageIndex")]
    message_index: i64,
    ordinal: i64,
    call: HistoryToolCall,
}

#[derive(Debug, Clone, Serialize)]
struct HistoryPageResponse {
    messages: Vec<HistoryMessage>,
    #[serde(rename = "toolContext")]
    tool_context: Vec<HistoryPageToolContext>,
    snapshot: String,
    start: i64,
    end: i64,
    total: i64,
    #[serde(rename = "hasMoreBefore")]
    has_more_before: bool,
    #[serde(rename = "nextCursor", skip_serializing_if = "String::is_empty")]
    next_cursor: String,
    #[serde(rename = "turnStartedAt", skip_serializing_if = "is_zero_i64")]
    turn_started_at: i64,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct HistoryCursor {
    identity: String,
    anchor: i64,
    before: i64,
}

// ---------------------------------------------------------------------------
// Route factory.
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct HistoryState {
    ctrl: Option<Arc<TurnController>>,
}

pub(crate) fn history_routes(ctrl: Option<Arc<TurnController>>) -> Router {
    Router::new()
        .route("/history", get(get_history).fallback(wrong_method))
        .route(
            "/history/page",
            get(get_history_page).fallback(wrong_method),
        )
        .route(
            "/history/tool/{call}",
            get(get_history_tool_output).fallback(wrong_method),
        )
        .with_state(HistoryState { ctrl })
}

async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

fn no_controller() -> Response {
    crate::refuse::http_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "runtime state is not part of this build",
    )
}

/// The hub mux's transcript search (Go `hub_tree.go:31`, `historySearch`).
/// It is a hub route, not a runtime one: the rail's search box asks it before
/// any conversation is open, and the answer covers every root the hub indexed.
pub(crate) fn history_hub_routes() -> Router<RouterState> {
    Router::new().route(
        "/history/search",
        get(hub_history_search).fallback(wrong_method),
    )
}

async fn hub_history_search(State(state): State<RouterState>, RawQuery(raw): RawQuery) -> Response {
    let query = raw.unwrap_or_default();
    // Go trims the decoded `q` before it asks, so a whitespace-only rail input
    // is the wordless refusal rather than a search for the literal spaces.
    let words = crate::auth::query_param(&query, "q").unwrap_or_default();
    let words = words.trim();
    if words.is_empty() {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(HISTORY_QUERY_REQUIRED, "a search needs words to look for"),
        );
    }
    let request = SearchRequest {
        query: words.to_owned(),
        limit: crate::auth::query_param(&query, "limit")
            .and_then(|raw| raw.parse().ok())
            .unwrap_or(0),
        ..SearchRequest::default()
    };
    match state.hub.history_hits(&request) {
        Ok(answer) => write_json(&answer),
        // Go has one error arm here: a hub with no projection and a projection
        // that could not read are the same answer to the rail.
        Err(_) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                HISTORY_SEARCH_FAILED,
                "the conversation index could not answer",
            ),
        ),
    }
}

// ---------------------------------------------------------------------------
// GET /history
// ---------------------------------------------------------------------------

async fn get_history(State(state): State<HistoryState>, headers: HeaderMap) -> Response {
    let Some(ctrl) = state.ctrl else {
        return no_controller();
    };
    let session = ctrl.session().clone();
    let msgs = tokio::task::spawn_blocking(move || session.snapshot())
        .await
        .unwrap_or_default();
    let projected = project_messages(&msgs, 0, &full_work_ms(&msgs), &mut HashMap::new());
    let marked = mark_diffs(projected);
    write_json_cached(&headers, &marked)
}

// ---------------------------------------------------------------------------
// GET /history/page
// ---------------------------------------------------------------------------

async fn get_history_page(
    State(state): State<HistoryState>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let Some(ctrl) = state.ctrl else {
        return no_controller();
    };
    let request = match parse_history_page_request(&params) {
        Ok(r) => r,
        Err(resp) => return *resp,
    };
    let session = ctrl.session().clone();
    let result = tokio::task::spawn_blocking(move || session.read_history_page(&request))
        .await
        .unwrap_or(Err(HistoryPageError::PageRange));
    match result {
        Ok(page) => {
            let response = project_history_page(page);
            write_json_cached(&headers, &response)
        }
        Err(error) => page_refusal(error),
    }
}

/// The two read-side refusals of `GET /history/page` (Go: the `errHistory*`
/// sentinels behind `badValue` and a 409).
fn page_refusal(error: HistoryPageError) -> Response {
    match error {
        HistoryPageError::SnapshotChanged => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                "history.snapshot_changed",
                "history changed; reload the latest page",
            ),
        ),
        HistoryPageError::PageRange => bad_value("cursor", &["a valid history range"]),
    }
}

fn parse_history_page_request(
    params: &std::collections::HashMap<String, String>,
) -> Result<HistoryPageRequest, Box<Response>> {
    let mut request = HistoryPageRequest {
        limit: 200,
        ..HistoryPageRequest::default()
    };
    if let Some(raw) = params.get("limit") {
        let n: i64 = raw.parse().unwrap_or(-1);
        if n <= 0 || n > 500 {
            return Err(Box::new(bad_value("limit", &["an integer from 1 to 500"])));
        }
        request.limit = n;
    }
    if let Some(raw) = params.get("cursor") {
        if raw.len() > 1024 {
            return Err(Box::new(bad_value("cursor", &["a history cursor"])));
        }
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(raw.as_bytes())
            .ok();
        let cursor: Option<HistoryCursor> = decoded
            .as_deref()
            .and_then(|b| serde_json::from_slice(b).ok());
        match cursor {
            Some(c) if !c.identity.is_empty() => {
                request.identity = c.identity;
                request.anchor = c.anchor;
                request.before = c.before;
            }
            _ => {
                return Err(Box::new(bad_value("cursor", &["a history cursor"])));
            }
        }
    }
    Ok(request)
}

fn project_history_page(page: HistoryPageRead) -> HistoryPageResponse {
    let mut calls: HashMap<String, ToolCall> = HashMap::new();
    let tool_context: Vec<HistoryPageToolContext> = page
        .tool_context
        .iter()
        .map(|ref_| {
            calls.insert(ref_.call.id.clone(), ref_.call.clone());
            HistoryPageToolContext {
                message_index: ref_.message_index,
                ordinal: ref_.ordinal,
                call: project_tool_call(&ref_.call),
            }
        })
        .collect();
    let start = page.start as usize;
    let messages = project_messages(&page.messages, start, &page.work_ms, &mut calls);
    let messages = mark_diffs(messages);
    let has_more_before = page.start > 0;
    let next_cursor = if has_more_before {
        let cursor = HistoryCursor {
            identity: page.identity.clone(),
            anchor: page.total,
            before: page.start,
        };
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&cursor).unwrap_or_default())
    } else {
        String::new()
    };
    HistoryPageResponse {
        messages,
        tool_context,
        snapshot: page.identity,
        start: page.start,
        end: page.end,
        total: page.total,
        has_more_before,
        next_cursor,
        turn_started_at: page.turn_started_at,
    }
}

// ---------------------------------------------------------------------------
// GET /history/tool/{call}
// ---------------------------------------------------------------------------

const TOOL_OUTPUT_DEFAULT: usize = 64 << 10;
const TOOL_OUTPUT_MAX: usize = 256 << 10;

/// One call's id off the route. A named struct, not `Path<String>`: the hub's
/// `/rt/{id}/{*rest}` dispatch leaves its own params in the map axum appends
/// ours to, and a scalar target counts every one. `{call}` dodges `{id}` itself.
#[derive(Debug, Deserialize)]
struct ToolPath {
    call: String,
}

#[derive(Debug, Clone, Serialize)]
struct ToolOutputPage {
    #[serde(rename = "callId")]
    call_id: String,
    text: String,
    bytes: usize,
    offset: usize,
    truncated: bool,
}

async fn get_history_tool_output(
    State(state): State<HistoryState>,
    UrlPath(ToolPath { call }): UrlPath<ToolPath>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let (offset, limit) = match parse_tool_output_window(&params) {
        Some(pair) => pair,
        None => {
            return refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(
                    "tool.output_range",
                    "offset and limit must be whole numbers, limit above zero",
                ),
            );
        }
    };
    let Some(ctrl) = state.ctrl else {
        return no_controller();
    };
    let session = ctrl.session().clone();
    let call_clone = call.clone();
    let text = tokio::task::spawn_blocking(move || session.read_history_tool_output(&call_clone))
        .await
        .unwrap_or(None);
    let Some(text) = text else {
        return refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new(
                "tool.output_unknown",
                "no tool call with this id in this session",
            ),
        );
    };
    if offset > text.len() || (offset == text.len() && !text.is_empty()) {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("tool.output_range", "offset is past the end of the output"),
        );
    }
    let start = rune_start_at_or_before(&text, offset);
    let raw_end = std::cmp::min(text.len(), start + limit);
    let mut end = rune_start_at_or_before(&text, raw_end);
    if end <= start && start < text.len() {
        end = std::cmp::min(text.len(), start + 4);
    }
    let total_bytes = text.len();
    write_json(&ToolOutputPage {
        call_id: call,
        text: text[start..end].to_owned(),
        bytes: total_bytes,
        offset: start,
        truncated: end < total_bytes,
    })
}

fn parse_tool_output_window(
    params: &std::collections::HashMap<String, String>,
) -> Option<(usize, usize)> {
    let mut offset = 0usize;
    let mut limit = TOOL_OUTPUT_DEFAULT;
    if let Some(raw) = params.get("offset") {
        let n: i64 = raw.parse().ok()?;
        if n < 0 {
            return None;
        }
        offset = n as usize;
    }
    if let Some(raw) = params.get("limit") {
        let n: i64 = raw.parse().ok()?;
        if n <= 0 {
            return None;
        }
        limit = std::cmp::min(n as usize, TOOL_OUTPUT_MAX);
    }
    Some((offset, limit))
}

/// Move `i` back to the start byte of the UTF-8 character it falls inside.
fn rune_start_at_or_before(s: &str, mut i: usize) -> usize {
    let b = s.as_bytes();
    while i > 0 && i < b.len() && (b[i] & 0xc0) == 0x80 {
        i -= 1;
    }
    i
}

// ---------------------------------------------------------------------------
// Message projection helpers (Go `historyMessageWindow`).
// ---------------------------------------------------------------------------

/// Compute work_ms for every message position in the same way `TurnWorkMs`
/// does in Go: a plain full-work pass for the whole transcript.
pub(crate) fn full_work_ms(msgs: &[Message]) -> Vec<i64> {
    let mut work = vec![0i64; msgs.len()];
    // Simple forward pass mirroring the Go `TurnWorkMs` logic.
    let mut run = 0i64;
    let mut closing: Option<usize> = None;
    for (i, m) in msgs.iter().enumerate() {
        if m.role == Role::ASSISTANT && m.tool_calls.is_empty() && m.work_duration_ms > 0 {
            if m.work_duration_ms > run {
                run = m.work_duration_ms;
            }
            closing = Some(i);
        }
        if m.role == Role::USER {
            let (_, _, is_steer) = steer_kind(&m.content);
            if !is_steer {
                if let Some(c) = closing.take() {
                    work[c] = run;
                }
                run = 0;
            }
        }
    }
    work
}

pub(crate) fn project_messages(
    msgs: &[Message],
    offset: usize,
    work_ms: &[i64],
    calls: &mut HashMap<String, ToolCall>,
) -> Vec<HistoryMessage> {
    let mut out = Vec::with_capacity(msgs.len());
    for (i, m) in msgs.iter().enumerate() {
        if m.local_only && m.name == ACTION_MESSAGE_NAME {
            continue;
        }
        if m.role == Role::USER {
            let (steer_text, host, is_steer) = steer_kind(&m.content);
            if is_steer {
                let text = if !m.raw_content.is_empty() {
                    m.raw_content.clone()
                } else {
                    steer_text
                };
                out.push(HistoryMessage {
                    role: "user".to_owned(),
                    content: text,
                    steer: true,
                    host_authored: host || m.host_authored,
                    msg_index: offset + i,
                    via: m.via.clone(),
                    ..HistoryMessage::default()
                });
                continue;
            }
        }
        let mut hm = HistoryMessage {
            role: format!("{}", m.role),
            content: m.content.clone(),
            msg_index: offset + i,
            host_authored: m.host_authored,
            ..HistoryMessage::default()
        };
        if m.role == Role::USER {
            hm.content = user_message_text(m);
            hm.images = m.images.len();
            hm.via = m.via.clone();
            hm.created_at = m.created_at;
        }
        if m.role == Role::ASSISTANT {
            hm.model_ref = m.model_ref.clone();
            hm.reasoning = m.reasoning_content.clone();
            hm.thought_ms = m.thought_ms;
            hm.work_duration_ms = work_ms.get(i).copied().unwrap_or(0);
            if !m.tool_calls.is_empty() {
                hm.tool_calls = m
                    .tool_calls
                    .iter()
                    .map(|tc| {
                        calls.insert(tc.id.clone(), tc.clone());
                        project_tool_call(tc)
                    })
                    .collect();
            }
        }
        if m.role == Role::TOOL {
            let manifest = if !m.raw_content.is_empty() {
                &m.raw_content
            } else {
                &m.content
            };
            let call_opt = calls.get(&m.tool_call_id);
            if let Some(call) = call_opt {
                hm.deliveries = decode_deliveries(
                    &call.resolved_name,
                    &call.capability_id,
                    m.tool_failure.is_some(),
                    manifest,
                );
            }
            hm.tool_call_id = m.tool_call_id.clone();
            hm.tool_name = m.name.clone();
            if let Some(failure) = &m.tool_failure {
                hm.tool_failed = true;
                hm.tool_refusal_code = failure.refusal_code.clone();
            }
        }
        out.push(hm);
    }
    out
}

fn project_tool_call(tc: &ToolCall) -> HistoryToolCall {
    HistoryToolCall {
        id: tc.id.clone(),
        name: tc.name.clone(),
        arguments: tc.execution_arguments().to_owned(),
        argument_normalization: tc.argument_normalization.clone(),
        resolved_name: tc.resolved_name.clone(),
        capability_id: tc.capability_id.clone(),
    }
}

/// Go `delivery.Decode`: decode delivered files from a tool result, requiring
/// the canonical tool name and identity and a successful, reasonably-sized output.
fn decode_deliveries(
    name: &str,
    identity: &str,
    failed: bool,
    output: &str,
) -> Vec<reasonix_contract::delivery::File> {
    const TOOL_NAME: &str = "present_files";
    const TOOL_IDENTITY: &str = "tool:present_files";
    const MAX_FILES: usize = 4;
    if failed || name != TOOL_NAME || identity != TOOL_IDENTITY || output.len() > 32 << 10 {
        return Vec::new();
    }
    #[derive(serde::Deserialize)]
    struct Result {
        version: i64,
        files: Vec<reasonix_contract::delivery::File>,
    }
    let result: Result = match serde_json::from_str(output) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    if result.version != 1 || result.files.is_empty() || result.files.len() > MAX_FILES {
        return Vec::new();
    }
    for file in &result.files {
        // Reject non-local paths: a path with ".." or an absolute path.
        if file.path == "."
            || file.path.contains("..")
            || file.path.starts_with('/')
            || file.path.starts_with('\\')
            || file.description.len() > 1024
        {
            return Vec::new();
        }
    }
    result.files
}

/// Re-derive `outputDiff` for shell tool results (Go `markHistoryDiffs`).
fn mark_diffs(mut msgs: Vec<HistoryMessage>) -> Vec<HistoryMessage> {
    for m in &mut msgs {
        if m.role == "tool" && !m.tool_failed && reasonix_tools::is_shell_tool(&m.tool_name) {
            m.output_diff = reasonix_core::diff::is_unified_diff(&m.content);
        }
    }
    msgs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rune_start_handles_ascii() {
        let s = "hello";
        assert_eq!(rune_start_at_or_before(s, 2), 2);
        assert_eq!(rune_start_at_or_before(s, 5), 5);
    }

    #[test]
    fn rune_start_handles_multibyte() {
        // "café" — the é is two bytes (0xc3 0xa9 in UTF-8)
        let s = "caf\u{00e9}";
        assert_eq!(s.len(), 5);
        // Index 4 is a continuation byte — should walk back to 3
        assert_eq!(rune_start_at_or_before(s, 4), 3);
    }

    #[test]
    fn full_history_route_accepts_get() {
        // Smoke: a None controller answers 500, not 404.
        let router = history_routes(None);
        // The route is registered — axum::Router::routes() is not stable API,
        // so we just confirm it compiles and the factory produces a Router.
        let _ = router;
    }

    fn query(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    async fn refusal(response: Response) -> serde_json::Value {
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        serde_json::from_slice(&body).expect("refusal body")
    }

    /// The shell sentence interpolates `{field}` and `{allowed}`; the Go
    /// original named the accepted value at each of these four sites, so an
    /// unfilled one shows the reader braces rather than what to send.
    #[tokio::test]
    async fn history_page_refusals_name_the_field_and_what_it_accepts() {
        let json =
            refusal(*parse_history_page_request(&query(&[("limit", "0")])).unwrap_err()).await;
        assert_eq!(json["code"], crate::refuse::BAD_VALUE);
        assert_eq!(json["params"]["field"], "limit");
        assert_eq!(json["params"]["allowed"][0], "an integer from 1 to 500");

        let json = refusal(
            *parse_history_page_request(&query(&[("cursor", "not a cursor")])).unwrap_err(),
        )
        .await;
        assert_eq!(json["params"]["field"], "cursor");
        assert_eq!(json["params"]["allowed"][0], "a history cursor");

        let long = "a".repeat(1025);
        let json =
            refusal(*parse_history_page_request(&query(&[("cursor", &long)])).unwrap_err()).await;
        assert_eq!(json["params"]["field"], "cursor");
        assert_eq!(json["params"]["allowed"][0], "a history cursor");

        let json = refusal(page_refusal(HistoryPageError::PageRange)).await;
        assert_eq!(json["code"], crate::refuse::BAD_VALUE);
        assert_eq!(json["params"]["field"], "cursor");
        assert_eq!(json["params"]["allowed"][0], "a valid history range");
    }
}
