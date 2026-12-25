//! Hook settings (Go `internal/frontend/serve/hooks.go` over `internal/ext/hook`):
//! the catalog both scopes expose, the wholesale per-scope save, and a real
//! one-shot dry run.
//!
//! Hooks live in each scope's `settings.json` (docs/contracts/config.md §6:
//! `<Reasonix home>/settings.json` global, `<project>/.reasonix/settings.json`
//! project). The save replaces that file's `hooks` block and preserves every
//! other key, because the same file carries unrelated settings.
//!
//! The event table below is the kernel's answer, not the editor's: only
//! `PreToolUse` and `UserPromptSubmit` can stop the loop, and only the four tool
//! events read `match` (docs/GUIDE.md §Hooks, `internal/ext/hook/hook.go`).

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::refuse::{
    HOOKS_BAD_RULE, HOOKS_CWD_INVALID, HOOKS_CWD_OUTSIDE, HOOKS_EMPTY_COMMAND, HOOKS_INVALID_MATCH,
    HOOKS_NO_PROJECT, HOOKS_READ_ONLY, HOOKS_SAVE_FAILED, HOOKS_SETTINGS_MALFORMED,
    HOOKS_SETTINGS_UNREADABLE, HOOKS_TIMEOUT_OUT_OF_RANGE, HOOKS_UNKNOWN_EVENT, Reason, bad_body,
    bad_value, missing_field, refuse_response,
};
use crate::router::{method_not_allowed_response, write_json};

/// The native hook events, in the kernel's stable order (`hook.Events`).
const EVENTS: [&str; 14] = [
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "UserPromptSubmit",
    "Stop",
    "StopFailure",
    "PostLLMCall",
    "SessionStart",
    "SessionEnd",
    "SubagentStart",
    "SubagentStop",
    "Notification",
    "PreCompact",
];

/// `hook.DefaultTimeout`: gating events get the short fuse.
const GATING_TIMEOUT_MS: i64 = 5_000;
const EVENT_TIMEOUT_MS: i64 = 30_000;
/// A hook that blocks a tool call must not hold it for longer than this. The
/// contract states no ceiling, so the editor sets one; a longer command belongs
/// in a background job the hook starts, not in the hook.
const MAX_TIMEOUT_MS: i64 = 600_000;

/// Per-stream capture cap (`hook.outputCapBytes`).
const OUTPUT_CAP: usize = 256 << 10;
const SETTINGS_FILE: &str = "settings.json";
/// Catalog-derived fields the editor echoes back; they are not settings.
const DERIVED_FIELDS: [&str; 7] = [
    "event",
    "scope",
    "source",
    "blocking",
    "usesMatch",
    "readOnly",
    "issues",
];

/// The two scopes this build can write. Plugin hooks belong to their package
/// and are read-only everywhere (`hooks.read_only`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Global,
    Project,
    Plugin,
}

#[derive(Clone)]
struct HookState {
    home: PathBuf,
    project_root: String,
}

/// The hook settings surface for one runtime: its project root names the
/// project scope, the home names the global one.
pub fn hook_routes(home: PathBuf, project_root: String) -> Router {
    Router::new()
        .route(
            "/hooks",
            get(catalog)
                .post(save)
                .fallback(method_not_allowed_response),
        )
        .route(
            "/hooks/dry-run",
            post(dry_run).fallback(method_not_allowed_response),
        )
        .with_state(HookState { home, project_root })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookCatalog {
    hooks: Vec<HookEntry>,
    sources: Vec<HookSource>,
    events: Vec<HookEventInfo>,
    project_path: String,
    global_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEntry {
    event: String,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    match_pattern: Option<String>,
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    blocking: bool,
    #[serde(rename = "usesMatch", skip_serializing_if = "is_false")]
    uses_match: bool,
    #[serde(rename = "readOnly", skip_serializing_if = "is_false")]
    read_only: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    issues: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookSource {
    scope: String,
    path: String,
    status: String,
    hook_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    parse_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEventInfo {
    name: &'static str,
    blocking: bool,
    uses_match: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDryRun {
    decision: &'static str,
    exit_code: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    stdout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stderr: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    timed_out: bool,
    duration_ms: i64,
    blocks: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_blocking(event: &str) -> bool {
    matches!(event, "PreToolUse" | "UserPromptSubmit")
}

/// `hook.defaultTimeout`: the permission prompt gets the same short fuse as
/// the two gating events, even though it is not blocking on its own.
fn short_timeout(event: &str) -> bool {
    is_blocking(event) || event == "PermissionRequest"
}

fn uses_match(event: &str) -> bool {
    matches!(
        event,
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest"
    )
}

fn is_known(event: &str) -> bool {
    EVENTS.contains(&event)
}

fn project_settings_path(root: &str) -> Option<PathBuf> {
    let root = root.trim();
    (!root.is_empty()).then(|| Path::new(root).join(".reasonix").join(SETTINGS_FILE))
}

async fn catalog(State(state): State<HookState>) -> Response {
    let snapshot = tokio::task::spawn_blocking(move || catalog_sync(&state))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    write_json(&snapshot)
}

fn catalog_sync(state: &HookState) -> HookCatalog {
    let global_path = state.home.join(SETTINGS_FILE);
    let project_path = project_settings_path(&state.project_root);
    let mut sources = Vec::new();
    if let Some(path) = &project_path {
        sources.push(load_source("project", path.clone()));
    }
    sources.push(load_source("global", global_path.clone()));

    let hooks = sources
        .iter()
        .flat_map(|source| source.entries.iter().cloned())
        .collect();
    let sources = sources
        .iter()
        .map(|source| HookSource {
            scope: source.scope.to_owned(),
            path: source.path.display().to_string(),
            status: source.status.to_owned(),
            hook_count: source.entries.len(),
            parse_error: source.parse_error.clone(),
        })
        .collect();

    HookCatalog {
        hooks,
        sources,
        events: EVENTS
            .iter()
            .map(|event| HookEventInfo {
                name: event,
                blocking: is_blocking(event),
                uses_match: uses_match(event),
            })
            .collect(),
        project_path: project_path
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        global_path: global_path.display().to_string(),
    }
}

struct SourceSnapshot {
    scope: &'static str,
    path: PathBuf,
    status: &'static str,
    entries: Vec<HookEntry>,
    parse_error: Option<String>,
}

struct Rule {
    match_pattern: String,
    command: String,
    description: String,
    timeout: i64,
    cwd: String,
}

fn load_source(scope: &'static str, path: PathBuf) -> SourceSnapshot {
    let mut snapshot = SourceSnapshot {
        scope,
        path,
        status: "missing",
        entries: Vec::new(),
        parse_error: None,
    };
    let raw = match std::fs::read(&snapshot.path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return snapshot,
        Err(err) => {
            snapshot.status = "unreadable";
            snapshot.parse_error = Some(err.to_string());
            return snapshot;
        }
    };
    // Go reads settings through the UTF-8 reader, which drops a byte-order mark.
    let body = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    let parsed: Value = match serde_json::from_slice(body) {
        Ok(parsed) => parsed,
        Err(err) => return malformed(snapshot, err.to_string()),
    };
    let Some(root) = parsed.as_object() else {
        return malformed(snapshot, "the file must hold a JSON object".to_owned());
    };
    let hooks = match root.get("hooks") {
        None | Some(Value::Null) => {
            snapshot.status = "empty";
            return snapshot;
        }
        Some(Value::Object(hooks)) => hooks,
        Some(_) => {
            return malformed(
                snapshot,
                "hooks must be an object of event arrays".to_owned(),
            );
        }
    };
    let rules = match parse_hooks(hooks) {
        Ok(rules) => rules,
        Err(message) => return malformed(snapshot, message),
    };

    let source = snapshot.path.display().to_string();
    let mut remaining = rules;
    for event in EVENTS {
        if let Some(list) = remaining.remove(event) {
            for rule in list {
                snapshot
                    .entries
                    .push(hook_entry(scope, &source, event, rule));
            }
        }
    }
    // Unknown event names still surface (with an issue): a hand-edited key the
    // kernel ignores should be visible in the editor rather than silently lost.
    for (event, list) in remaining {
        for rule in list {
            snapshot
                .entries
                .push(hook_entry(scope, &source, &event, rule));
        }
    }
    snapshot.status = if snapshot.entries.is_empty() {
        "empty"
    } else {
        "ok"
    };
    snapshot
}

fn malformed(mut snapshot: SourceSnapshot, message: String) -> SourceSnapshot {
    snapshot.status = "malformed";
    snapshot.parse_error = Some(message);
    snapshot
}

fn parse_hooks(hooks: &Map<String, Value>) -> Result<BTreeMap<String, Vec<Rule>>, String> {
    let mut parsed = BTreeMap::new();
    for (event, value) in hooks {
        let Some(list) = value.as_array() else {
            return Err(format!("hooks.{event} must be an array"));
        };
        let mut rules = Vec::with_capacity(list.len());
        for (index, item) in list.iter().enumerate() {
            let Some(map) = item.as_object() else {
                return Err(format!("hooks.{event}[{index}] must be an object"));
            };
            let rule = rule_from_map(map)
                .map_err(|message| format!("hooks.{event}[{index}]: {message}"))?;
            rules.push(rule);
        }
        parsed.insert(event.clone(), rules);
    }
    Ok(parsed)
}

fn rule_from_map(map: &Map<String, Value>) -> Result<Rule, String> {
    let rule = Rule {
        match_pattern: string_field(map, "match")?,
        command: string_field(map, "command")?,
        description: string_field(map, "description")?,
        timeout: int_field(map, "timeout")?,
        cwd: string_field(map, "cwd")?,
    };
    if let Some(env) = map.get("env")
        && !env.is_null()
    {
        let Some(env) = env.as_object() else {
            return Err(String::from("env must be an object of strings"));
        };
        if env
            .values()
            .any(|value| !value.is_string() && !value.is_null())
        {
            return Err(String::from("env values must be strings"));
        }
    }
    Ok(rule)
}

fn string_field(map: &Map<String, Value>, key: &str) -> Result<String, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(value)) => Ok(value.clone()),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn int_field(map: &Map<String, Value>, key: &str) -> Result<i64, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(value)) => value
            .as_i64()
            .ok_or_else(|| format!("{key} must be a whole number")),
        Some(_) => Err(format!("{key} must be a whole number")),
    }
}

fn hook_entry(scope: &str, source: &str, event: &str, rule: Rule) -> HookEntry {
    let known = is_known(event);
    let mut issues = Vec::new();
    if !known {
        issues.push(String::from(
            "this event name does not exist, so the hook never fires",
        ));
    } else if uses_match(event)
        && !matcher_matches_all(&rule.match_pattern)
        && let Err(err) = compile_match(&rule.match_pattern)
    {
        issues.push(format!("invalid matcher regex: {err}"));
    }
    if rule.command.trim().is_empty() {
        issues.push(String::from("this hook has no command, so it never runs"));
    }
    HookEntry {
        event: event.to_owned(),
        match_pattern: (!rule.match_pattern.is_empty()).then_some(rule.match_pattern),
        command: rule.command,
        description: (!rule.description.is_empty()).then_some(rule.description),
        timeout: (rule.timeout > 0).then_some(rule.timeout),
        cwd: (!rule.cwd.is_empty()).then_some(rule.cwd),
        scope: scope.to_owned(),
        source: Some(source.to_owned()),
        blocking: is_blocking(event),
        uses_match: uses_match(event),
        read_only: false,
        issues,
    }
}

async fn save(State(state): State<HookState>, request: Request) -> Response {
    let body = match read_json(request.into_body()).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(body) = body.as_object() else {
        return bad_body();
    };
    let scope = match body.get("scope") {
        None | Some(Value::Null) => return missing_field("scope"),
        Some(Value::String(raw)) => raw.trim(),
        Some(_) => return bad_value("scope", &["user", "global", "project"]),
    };
    let Some(scope) = parse_scope(scope) else {
        return bad_value("scope", &["user", "global", "project"]);
    };
    let Some(hooks) = body.get("hooks") else {
        return missing_field("hooks");
    };
    let Some(hooks) = hooks.as_array() else {
        return bad_body();
    };
    let hooks = hooks.clone();
    let result = tokio::task::spawn_blocking(move || save_sync(&state, scope, &hooks))
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err((status, reason)) => refuse_response(status, &reason),
    }
}

fn parse_scope(raw: &str) -> Option<Scope> {
    match raw.to_ascii_lowercase().as_str() {
        "user" | "global" => Some(Scope::Global),
        "project" => Some(Scope::Project),
        "plugin" => Some(Scope::Plugin),
        _ => None,
    }
}

fn save_sync(
    state: &HookState,
    scope: Scope,
    posted: &[Value],
) -> Result<(), (StatusCode, Reason)> {
    let path = settings_save_path(state, scope)?;
    let existing = read_doc_for_save(&path)?;
    let roots = allowed_roots(state);
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (index, value) in posted.iter().enumerate() {
        let (event, rule) = normalized_rule(value, index, &roots)?;
        groups.entry(event).or_default().push(rule);
    }

    let mut root = existing.unwrap_or_default();
    root.insert(
        String::from("hooks"),
        Value::Object(
            groups
                .into_iter()
                .map(|(event, rules)| (event, Value::Array(rules)))
                .collect(),
        ),
    );
    let mut body = serde_json::to_vec_pretty(&Value::Object(root)).map_err(|err| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Reason::new(HOOKS_SAVE_FAILED, err.to_string()),
        )
    })?;
    body.push(b'\n');
    if let Some(parent) = path.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return Err(save_failed(&path, &err));
    }
    reasonix_core::fileutil::atomic_write_file(&path, &body, 0o644)
        .map_err(|err| save_failed(&path, &err))
}

fn settings_save_path(state: &HookState, scope: Scope) -> Result<PathBuf, (StatusCode, Reason)> {
    match scope {
        Scope::Global => Ok(state.home.join(SETTINGS_FILE)),
        Scope::Project => project_settings_path(&state.project_root).ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Reason::new(
                    HOOKS_NO_PROJECT,
                    "no project workspace is open to save project hooks into",
                ),
            )
        }),
        Scope::Plugin => Err((
            StatusCode::BAD_REQUEST,
            Reason::new(
                HOOKS_READ_ONLY,
                "plugin hooks belong to their package; disable the plugin instead",
            ),
        )),
    }
}

fn read_doc_for_save(path: &Path) -> Result<Option<Map<String, Value>>, (StatusCode, Reason)> {
    match read_doc(path) {
        Ok(doc) => Ok(doc),
        Err(DocError::Unreadable(message)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Reason::new(
                HOOKS_SETTINGS_UNREADABLE,
                format!("{}: {message}", path.display()),
            )
            .with_param("path", path.display().to_string()),
        )),
        Err(DocError::Malformed(message)) => Err((
            StatusCode::CONFLICT,
            Reason::new(
                HOOKS_SETTINGS_MALFORMED,
                format!(
                    "{} is not valid settings JSON; fix it before saving hooks: {message}",
                    path.display()
                ),
            )
            .with_param("path", path.display().to_string()),
        )),
    }
}

fn normalized_rule(
    value: &Value,
    index: usize,
    roots: &[PathBuf],
) -> Result<(String, Value), (StatusCode, Reason)> {
    let Some(map) = value.as_object() else {
        return Err(bad_rule(index, "the rule must be an object"));
    };
    let event = map
        .get("event")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if event.is_empty() {
        return Err(bad_rule(index, "event is required"));
    }
    if !is_known(event) {
        return Err((
            StatusCode::BAD_REQUEST,
            Reason::new(HOOKS_UNKNOWN_EVENT, format!("{event} is not a hook event"))
                .with_param("event", event)
                .with_param("index", index as i64),
        ));
    }
    let command = map
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if command.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Reason::new(
                HOOKS_EMPTY_COMMAND,
                format!("{event} hook at index {index} has no command"),
            )
            .with_param("event", event)
            .with_param("index", index as i64),
        ));
    }
    let match_pattern = optional_string(map, "match", index)?;
    if uses_match(event)
        && !matcher_matches_all(&match_pattern)
        && let Err(message) = compile_match(&match_pattern)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            Reason::new(
                HOOKS_INVALID_MATCH,
                format!("{event} hook at index {index}: {message}"),
            )
            .with_param("event", event)
            .with_param("index", index as i64)
            .with_param("match", match_pattern.clone()),
        ));
    }
    let description = optional_string(map, "description", index)?;
    let cwd = optional_string(map, "cwd", index)?;
    let timeout = match map.get("timeout") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(value)) => value
            .as_i64()
            .ok_or_else(|| bad_rule(index, "timeout must be a whole number"))?,
        Some(_) => return Err(bad_rule(index, "timeout must be a whole number")),
    };
    if !(0..=MAX_TIMEOUT_MS).contains(&timeout) {
        return Err((
            StatusCode::BAD_REQUEST,
            Reason::new(
                HOOKS_TIMEOUT_OUT_OF_RANGE,
                format!("timeout {timeout} is outside 0..={MAX_TIMEOUT_MS} ms"),
            )
            .with_param("timeout", timeout)
            .with_param("min", 0)
            .with_param("max", MAX_TIMEOUT_MS),
        ));
    }
    if !cwd.trim().is_empty() {
        validate_cwd(&cwd, roots).map_err(|(status, reason)| {
            (
                status,
                reason
                    .with_param("event", event)
                    .with_param("index", index as i64),
            )
        })?;
    }
    validate_env(map, index)?;

    let mut rule = map.clone();
    for field in DERIVED_FIELDS {
        rule.remove(field);
    }
    set_or_remove(&mut rule, "match", match_pattern);
    rule.insert(String::from("command"), Value::String(command.to_owned()));
    set_or_remove(&mut rule, "description", description);
    set_or_remove(&mut rule, "cwd", cwd);
    if timeout == 0 {
        rule.remove("timeout");
    } else {
        rule.insert(String::from("timeout"), json!(timeout));
    }
    Ok((event.to_owned(), Value::Object(rule)))
}

fn bad_rule(index: usize, message: &str) -> (StatusCode, Reason) {
    (
        StatusCode::BAD_REQUEST,
        Reason::new(
            HOOKS_BAD_RULE,
            format!("hook rule at index {index}: {message}"),
        )
        .with_param("index", index as i64),
    )
}

fn save_failed(path: &Path, err: &std::io::Error) -> (StatusCode, Reason) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Reason::new(
            HOOKS_SAVE_FAILED,
            format!("could not write {}: {err}", path.display()),
        )
        .with_param("path", path.display().to_string()),
    )
}

fn optional_string(
    map: &Map<String, Value>,
    key: &str,
    index: usize,
) -> Result<String, (StatusCode, Reason)> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(value)) => Ok(value.trim().to_owned()),
        Some(_) => Err(bad_rule(index, &format!("{key} must be a string"))),
    }
}

fn validate_env(map: &Map<String, Value>, index: usize) -> Result<(), (StatusCode, Reason)> {
    let Some(env) = map.get("env") else {
        return Ok(());
    };
    if env.is_null() {
        return Ok(());
    }
    let Some(env) = env.as_object() else {
        return Err(bad_rule(index, "env must be an object of strings"));
    };
    if env
        .values()
        .any(|value| !value.is_string() && !value.is_null())
    {
        return Err(bad_rule(index, "env values must be strings"));
    }
    Ok(())
}

fn set_or_remove(rule: &mut Map<String, Value>, key: &str, value: String) {
    if value.is_empty() {
        rule.remove(key);
    } else {
        rule.insert(key.to_owned(), Value::String(value));
    }
}

enum DocError {
    Unreadable(String),
    Malformed(String),
}

fn read_doc(path: &Path) -> Result<Option<Map<String, Value>>, DocError> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(DocError::Unreadable(err.to_string())),
    };
    let body = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    let parsed: Value =
        serde_json::from_slice(body).map_err(|err| DocError::Malformed(err.to_string()))?;
    match parsed {
        Value::Object(map) => Ok(Some(map)),
        _ => Err(DocError::Malformed(String::from(
            "the file must hold a JSON object",
        ))),
    }
}

fn matcher_matches_all(pattern: &str) -> bool {
    pattern.trim().is_empty() || pattern.trim() == "*"
}

fn compile_match(pattern: &str) -> Result<regex::Regex, String> {
    regex::Regex::new(&format!("^(?:{})$", pattern.trim())).map_err(|err| err.to_string())
}

/// Every directory a hook's `cwd` may name: the open project and the Reasonix
/// home. A path outside both is refused, and a symlink is judged after
/// resolution so it cannot smuggle a hook out of the workspace.
fn allowed_roots(state: &HookState) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(home) = std::fs::canonicalize(&state.home) {
        roots.push(home);
    }
    let project = state.project_root.trim();
    if !project.is_empty()
        && let Ok(root) = std::fs::canonicalize(project)
    {
        roots.push(root);
    }
    roots
}

fn validate_cwd(raw: &str, roots: &[PathBuf]) -> Result<PathBuf, (StatusCode, Reason)> {
    let path = Path::new(raw.trim());
    if !path.is_absolute() {
        return Err(cwd_invalid(raw, "cwd must be an absolute path that exists"));
    }
    let resolved = std::fs::canonicalize(path)
        .map_err(|_| cwd_invalid(raw, "cwd must be an absolute path that exists"))?;
    if !resolved.is_dir() {
        return Err(cwd_invalid(raw, "cwd must name a directory"));
    }
    if !roots.iter().any(|root| resolved.starts_with(root)) {
        return Err((
            StatusCode::BAD_REQUEST,
            Reason::new(
                HOOKS_CWD_OUTSIDE,
                format!("{raw} is outside this project and the Reasonix home"),
            )
            .with_param("path", raw),
        ));
    }
    Ok(resolved)
}

fn cwd_invalid(raw: &str, message: &str) -> (StatusCode, Reason) {
    (
        StatusCode::BAD_REQUEST,
        Reason::new(HOOKS_CWD_INVALID, format!("{raw}: {message}")).with_param("path", raw),
    )
}

/// The hook rule a dry run is asked to exercise. The editor holds it unsaved, so
/// every field arrives optional and untyped, and a zero timeout means the event's
/// own fuse rather than none — the same default `hook.defaultTimeout` applies.
#[derive(Debug)]
struct DraftRule {
    event: String,
    command: String,
    match_pattern: String,
    timeout_ms: i64,
}

#[allow(clippy::result_large_err)] // the refusal is a finished response
fn draft_rule(body: &Map<String, Value>) -> Result<DraftRule, Response> {
    let event = match body.get("event") {
        None | Some(Value::Null) => return Err(missing_field("event")),
        Some(Value::String(event)) => event.trim().to_owned(),
        Some(_) => return Err(dry_run_field("event")),
    };
    if event.is_empty() {
        return Err(missing_field("event"));
    }
    if !is_known(&event) {
        return Err(unknown_event(&event));
    }
    let command = match body.get("command") {
        None | Some(Value::Null) => return Err(missing_field("command")),
        Some(Value::String(command)) => command.trim().to_owned(),
        Some(_) => return Err(dry_run_field("command")),
    };
    if command.is_empty() {
        return Err(empty_command(&event));
    }
    let match_pattern = match body.get("match") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(value)) => value.trim().to_owned(),
        Some(_) => return Err(dry_run_field("match")),
    };
    if let Err(message) = compile_match(&match_pattern) {
        return Err(invalid_match(&event, &match_pattern, &message));
    }
    let timeout = match body.get("timeout") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(value)) => match value.as_i64() {
            Some(timeout) => timeout,
            None => return Err(dry_run_field("timeout")),
        },
        Some(_) => return Err(dry_run_field("timeout")),
    };
    if !(0..=MAX_TIMEOUT_MS).contains(&timeout) {
        return Err(timeout_out_of_range(&event));
    }
    let timeout_ms = if timeout > 0 {
        timeout
    } else if short_timeout(&event) {
        GATING_TIMEOUT_MS
    } else {
        EVENT_TIMEOUT_MS
    };
    Ok(DraftRule {
        event,
        command,
        match_pattern,
        timeout_ms,
    })
}

async fn dry_run(State(state): State<HookState>, request: Request) -> Response {
    let body = match read_json(request.into_body()).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(body) = body.as_object() else {
        return bad_body();
    };
    let DraftRule {
        event,
        command,
        match_pattern,
        timeout_ms,
    } = match draft_rule(body) {
        Ok(rule) => rule,
        Err(response) => return response,
    };

    let roots = allowed_roots(&state);
    let cwd = match body.get("cwd") {
        None | Some(Value::Null) => match default_cwd(&state) {
            Ok(cwd) => cwd,
            Err(reason) => return refuse_response(StatusCode::BAD_REQUEST, &reason),
        },
        Some(Value::String(raw)) if raw.trim().is_empty() => match default_cwd(&state) {
            Ok(cwd) => cwd,
            Err(reason) => return refuse_response(StatusCode::BAD_REQUEST, &reason),
        },
        Some(Value::String(raw)) => match validate_cwd(raw, &roots) {
            Ok(cwd) => cwd,
            Err((status, reason)) => return refuse_response(status, &reason),
        },
        Some(_) => return dry_run_field("cwd"),
    };

    // The matcher is tried against the sample tool the payload names, so a rule
    // that would not fire reports "pass" without pretending it ran.
    if uses_match(&event)
        && !matcher_matches_all(&match_pattern)
        && let Ok(matcher) = compile_match(&match_pattern)
        && !matcher.is_match("edit_file")
    {
        return write_json(&HookDryRun {
            decision: "pass",
            exit_code: 0,
            stdout: None,
            stderr: None,
            timed_out: false,
            duration_ms: 0,
            blocks: false,
        });
    }

    let payload = sample_payload(&event, &cwd);
    let payload = serde_json::to_string(&payload).unwrap_or_else(|_| String::from("{}"));
    let result = tokio::task::spawn_blocking(move || {
        run_command(
            &command,
            &cwd,
            &payload,
            Duration::from_millis(timeout_ms as u64),
        )
    })
    .await;
    let result = match result {
        Ok(result) => result,
        Err(err) => RunResult::failed(&err.to_string()),
    };
    let decision = decide(&result, &event);
    write_json(&HookDryRun {
        decision,
        exit_code: result.exit_code,
        stdout: (!result.stdout.is_empty()).then_some(result.stdout),
        stderr: (!result.stderr.is_empty()).then_some(result.stderr),
        timed_out: result.timed_out,
        duration_ms: i64::try_from(result.duration.as_millis()).unwrap_or(i64::MAX),
        blocks: decision == "block" && is_blocking(&event),
    })
}

fn default_cwd(state: &HookState) -> Result<PathBuf, Reason> {
    let project = state.project_root.trim();
    if !project.is_empty()
        && let Ok(root) = std::fs::canonicalize(project)
        && root.is_dir()
    {
        return Ok(root);
    }
    std::fs::canonicalize(&state.home).map_err(|err| {
        Reason::new(
            HOOKS_CWD_INVALID,
            format!("{}: {err}", state.home.display()),
        )
        .with_param("path", state.home.display().to_string())
    })
}

fn dry_run_field(field: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(
            HOOKS_BAD_RULE,
            format!("{field} has the wrong type for a dry run"),
        )
        .with_param("field", field),
    )
}

fn unknown_event(event: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(HOOKS_UNKNOWN_EVENT, format!("{event} is not a hook event"))
            .with_param("event", event),
    )
}

fn empty_command(event: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(HOOKS_EMPTY_COMMAND, "this hook has no command to run")
            .with_param("event", event),
    )
}

fn invalid_match(event: &str, pattern: &str, message: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(
            HOOKS_INVALID_MATCH,
            format!("invalid matcher regex: {message}"),
        )
        .with_param("event", event)
        .with_param("match", pattern),
    )
}

fn timeout_out_of_range(event: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(
            HOOKS_TIMEOUT_OUT_OF_RANGE,
            format!("timeout must be within 0..={MAX_TIMEOUT_MS} ms"),
        )
        .with_param("event", event)
        .with_param("max", MAX_TIMEOUT_MS),
    )
}

fn sample_payload(event: &str, cwd: &Path) -> Value {
    let mut payload = Map::new();
    payload.insert(String::from("event"), json!(event));
    payload.insert(String::from("sessionId"), json!("dry-run"));
    payload.insert(String::from("cwd"), json!(cwd.display().to_string()));
    match event {
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest" => {
            payload.insert(String::from("toolName"), json!("edit_file"));
            payload.insert(String::from("toolArgs"), json!({"path": "README.md"}));
            payload.insert(String::from("subject"), json!("README.md"));
            if event == "PostToolUse" {
                payload.insert(String::from("toolResult"), json!("ok"));
            }
            if event == "PostToolUseFailure" {
                payload.insert(String::from("error"), json!("permission denied"));
            }
        }
        "UserPromptSubmit" => {
            payload.insert(String::from("prompt"), json!("把这个仓库跑一遍测试"));
        }
        "SubagentStart" => {
            payload.insert(String::from("callId"), json!("call_1"));
            payload.insert(
                String::from("toolArgs"),
                json!({"prompt": "把这个仓库跑一遍测试"}),
            );
        }
        "SubagentStop" => {
            payload.insert(String::from("callId"), json!("call_1"));
            payload.insert(String::from("lastAssistantText"), json!("测试全绿。"));
        }
        "Stop" | "StopFailure" => {
            payload.insert(String::from("lastAssistantText"), json!("测试全绿。"));
            payload.insert(String::from("turn"), json!(1));
        }
        "PostLLMCall" => {
            payload.insert(
                String::from("reasoning"),
                json!("这是一次试跑，用来看 hook 会不会改写推理文本。"),
            );
        }
        "Notification" => {
            payload.insert(String::from("message"), json!("有一个工具调用在等你批准"));
            payload.insert(String::from("notificationType"), json!("approval"));
        }
        "PreCompact" => {
            payload.insert(String::from("trigger"), json!("manual"));
        }
        "SessionStart" | "SessionEnd" => {
            payload.insert(String::from("source"), json!("dry-run"));
        }
        _ => {}
    }
    Value::Object(payload)
}

struct RunResult {
    exit_code: i64,
    stdout: String,
    stderr: String,
    timed_out: bool,
    duration: Duration,
    spawn_error: bool,
}

impl RunResult {
    fn failed(message: &str) -> Self {
        Self {
            exit_code: -1,
            stdout: String::new(),
            stderr: message.to_owned(),
            timed_out: false,
            duration: Duration::ZERO,
            spawn_error: true,
        }
    }
}

fn decide(result: &RunResult, event: &str) -> &'static str {
    if result.spawn_error {
        return if is_blocking(event) { "block" } else { "error" };
    }
    if result.timed_out {
        return if is_blocking(event) { "block" } else { "warn" };
    }
    match result.exit_code {
        0 => "pass",
        2 if is_blocking(event) => "block",
        2 => "warn",
        _ => "warn",
    }
}

fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let comspec = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
        let mut cmd = Command::new(comspec);
        cmd.arg("/C").arg(command);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(command);
        cmd
    }
}

fn run_command(command: &str, cwd: &Path, payload: &str, timeout: Duration) -> RunResult {
    let started = Instant::now();
    let mut cmd = shell_command(command);
    cmd.current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
    reasonix_safety::sandbox::shell::hide_window(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return RunResult {
                exit_code: -1,
                stdout: String::new(),
                stderr: err.to_string(),
                timed_out: false,
                duration: started.elapsed(),
                spawn_error: true,
            };
        }
    };
    if let Some(mut stdin) = child.stdin.take() {
        let mut bytes = payload.as_bytes().to_vec();
        bytes.push(b'\n');
        let _ = stdin.write_all(&bytes);
    }

    let out = Collector::new(OUTPUT_CAP);
    let err = Collector::new(OUTPUT_CAP);
    let (finished, done) = mpsc::channel();
    let mut readers = 0;
    if let Some(pipe) = child.stdout.take() {
        spawn_reader(pipe, out.clone(), finished.clone());
        readers += 1;
    }
    if let Some(pipe) = child.stderr.take() {
        spawn_reader(pipe, err.clone(), finished.clone());
        readers += 1;
    }
    drop(finished);

    let deadline = started + timeout;
    let mut timed_out = false;

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait().ok();
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) => {
                let _ = child.kill();
                return RunResult {
                    exit_code: -1,
                    stdout: out.text(),
                    stderr: err.to_string(),
                    timed_out: false,
                    duration: started.elapsed(),
                    spawn_error: false,
                };
            }
        }
    };

    // A grandchild can keep a pipe open after the shell exits; the cap is the
    // same grace the foreground shell runner gives its readers.
    let grace = Instant::now() + Duration::from_millis(300);
    for _ in 0..readers {
        let left = grace.saturating_duration_since(Instant::now());
        if done.recv_timeout(left).is_err() {
            break;
        }
    }

    RunResult {
        exit_code: status
            .and_then(|status| status.code())
            .map(i64::from)
            .unwrap_or(-1),
        stdout: out.text(),
        stderr: err.text(),
        timed_out,
        duration: started.elapsed(),
        spawn_error: false,
    }
}

fn spawn_reader(
    mut pipe: impl std::io::Read + Send + 'static,
    collector: Collector,
    finished: mpsc::Sender<()>,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(read) => collector.push(&buf[..read]),
            }
        }
        let _ = finished.send(());
    });
}

#[derive(Clone)]
struct Collector {
    data: Arc<Mutex<Vec<u8>>>,
    cap: usize,
}

impl Collector {
    fn new(cap: usize) -> Self {
        Self {
            data: Arc::new(Mutex::new(Vec::new())),
            cap,
        }
    }

    fn push(&self, chunk: &[u8]) {
        let mut data = self.data.lock().unwrap_or_else(|err| err.into_inner());
        let room = self.cap.saturating_sub(data.len());
        if room > 0 {
            data.extend_from_slice(&chunk[..chunk.len().min(room)]);
        }
    }

    fn text(&self) -> String {
        let data = self.data.lock().unwrap_or_else(|err| err.into_inner());
        String::from_utf8_lossy(&data).into_owned()
    }
}

#[allow(clippy::result_large_err)] // the refusal response is shared, not boxed per call
async fn read_json(body: Body) -> Result<Value, Response> {
    let raw = axum::body::to_bytes(body, crate::refuse::BODY_LIMIT)
        .await
        .map_err(|_| bad_body())?;
    serde_json::from_slice(&raw).map_err(|_| bad_body())
}

#[cfg(test)]
#[path = "hook_routes_tests.rs"]
mod tests;
