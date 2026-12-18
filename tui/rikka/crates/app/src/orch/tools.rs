//! RCIP 的编排工具：调用体解析、请求构造与结果 JSON
//!
//! 读工具不在 UI 线程里起任务：`view` 的补历史与 `catalog` 的分支读取都排给
//! 宿主已有的 worker；写工具只下发效果，最终结果由事件通知回灌。这里只把请求
//! 交给 [`OrchHost`] 再格式化应答

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use tui_model::{AdapterRequest, RequestId, SessionId, TurnId};
use tui_orch::{
    Caller, InheritSpec, ItemId, ItemKind, ItemKinds, ItemRef, OrchFailure, OrchRequest,
    OrchResponse, RespondAction, Scope, SendMode, SpawnId, SpawnSpec, SpawnTarget, Truncate,
    TurnRange, WatchEvent, WatchId, WatchMode, WatchSpec, WatchTarget, WorktreeMode, WorktreeSpec,
};
use tui_rcip::{CallResult, Status};
use tui_shell::Shell;

use crate::orch::host::OrchHost;

/// 结果正文上限：超过就报 `result_too_large`，让模型缩小范围，避免撑爆回灌信封
const MAX_RESULT_BYTES: usize = 64 * 1024;
/// `list` 一次最多报这么多行，多余的在 `truncated` 里标出来
const MAX_LIST_ROWS: usize = 50;
/// 单条内容的字节上限，与 `view` / `read` 的 `bytes` 上限一致
const MAX_ITEM_BYTES: usize = 64 * 1024;

/// 一次工具调用能用的宿主状态：调用者会话、shell 与发命令的出口
pub(crate) struct ToolContext<'a> {
    pub shell: &'a mut Shell,
    pub orch: &'a mut OrchHost,
    /// 发起这次调用的会话，固定作为 `Caller::Session`
    pub session: SessionId,
    /// 这条宿主调用的 id；派遣收尾靠它把结果回填到卡片
    pub call_id: String,
    /// 派遣已受理：结果等管线收尾再回填，执行器不要现在 settle
    pub deferred: Option<SpawnId>,
    pub send: &'a mut dyn FnMut(AdapterRequest),
}

/// 执行一个编排工具；调用体不合法统一回 `invalid_value`
pub(crate) fn execute(tool: &str, body: &str, ctx: &mut ToolContext<'_>) -> CallResult {
    let cwd = ctx
        .shell
        .state
        .sessions
        .get(&ctx.session)
        .and_then(|entry| entry.meta.cwd.as_deref())
        .map(PathBuf::from);
    let request = match request_of(tool, body, cwd.as_deref()) {
        Ok(request) => request,
        Err(detail) => return invalid(tool, detail),
    };
    // 自寻址会把自己排进队列，直接拒绝
    if let OrchRequest::Send { session, .. } = &request
        && *session == ctx.session
    {
        return invalid(
            tool,
            "cannot send to the caller session; write the question in your reply",
        );
    }
    // 监听自己只会把自己的事件注入回来，直接拒绝
    if let OrchRequest::Watch(spec) = &request
        && matches!(&spec.target, WatchTarget::Session(target) if *target == ctx.session)
    {
        return invalid(
            tool,
            "cannot watch the caller session; watch `children` or another session",
        );
    }
    let write = is_write_tool(tool);
    let response_session = request_session(&request).cloned();
    let caller = Caller::Session(ctx.session.clone());
    let output = ctx.orch.handle_tool_call(
        &caller,
        request,
        &ctx.call_id,
        &mut *ctx.shell,
        &mut *ctx.send,
    );
    // 写工具的同步失败已经落在效果上：折回工具结果，不再等事件
    if write && let Some(failure) = ctx.orch.take_effect_failures().into_iter().next() {
        return rejected(tool, failure);
    }
    // 派遣受理：结果等管线收尾由阻塞窗口回填，这里只交代执行器别 settle
    if tool == "agent_spawn"
        && let Ok(OrchResponse::Spawned { spawn }) = &output.response
    {
        ctx.deferred = Some(*spawn);
        return CallResult {
            tool: tool.to_owned(),
            status: Status::Ok,
            text: String::new(),
        };
    }
    match output.response {
        Ok(response) if write => formatted_write(tool, response, response_session.as_ref()),
        Ok(response) => formatted_read(tool, response),
        Err(failure) => rejected(tool, failure),
    }
}

fn is_write_tool(tool: &str) -> bool {
    matches!(
        tool,
        "agent_spawn"
            | "agent_send"
            | "agent_interrupt"
            | "agent_respond"
            | "agent_watch"
            | "agent_unwatch"
    )
}

fn request_session(request: &OrchRequest) -> Option<&SessionId> {
    match request {
        OrchRequest::Get { session }
        | OrchRequest::View { session, .. }
        | OrchRequest::Read { session, .. }
        | OrchRequest::Send { session, .. }
        | OrchRequest::Respond { session, .. }
        | OrchRequest::Interrupt { session, .. } => Some(session),
        _ => None,
    }
}

/// 调用体 → 请求；字段缺失与取值非法都给一句可读说明
fn request_of(tool: &str, body: &str, cwd: Option<&Path>) -> Result<OrchRequest, String> {
    let map = object(body)?;
    match tool {
        "agent_list" => Ok(OrchRequest::List {
            scope: scope_field(&map)?,
        }),
        "agent_get" => Ok(OrchRequest::Get {
            session: required_session(&map)?,
        }),
        "agent_view" => Ok(OrchRequest::View {
            session: required_session(&map)?,
            range: TurnRange {
                offset: count_field(&map, "offset", 0)?,
                limit: count_field(&map, "limit", TurnRange::DEFAULT_LIMIT)?
                    .clamp(1, TurnRange::MAX_LIMIT),
            },
            kinds: kinds_field(&map)?,
            truncate: Truncate {
                bytes: count_field(&map, "bytes", Truncate::DEFAULT_BYTES)?
                    .clamp(1, MAX_ITEM_BYTES),
            },
        }),
        "agent_read" => Ok(OrchRequest::Read {
            session: required_session(&map)?,
            items: item_ref(&map)?,
            truncate: Truncate {
                bytes: count_field(&map, "bytes", Truncate::DEFAULT_BYTES)?
                    .clamp(1, MAX_ITEM_BYTES),
            },
        }),
        "agent_catalog" => Ok(OrchRequest::Catalog {
            session: optional_session(&map)?,
            repo: match map.get("repo") {
                None => cwd.map(Path::to_path_buf),
                // 显式 null：调用者 cwd 不是仓库时仍要能只取模型、agent 与权限
                Some(Value::Null) => None,
                Some(Value::String(repo)) => Some(PathBuf::from(repo)),
                Some(_) => return Err("`repo` must be a string or null".to_owned()),
            },
        }),
        "agent_spawn" => {
            let prompt = required_str(&map, "prompt")?;
            let cwd_field = optional_str(&map, "cwd")?;
            let worktree = object_field(&map, "worktree")?;
            let inherit = object_field(&map, "inherit")?;
            let given = [cwd_field.is_some(), worktree.is_some(), inherit.is_some()]
                .into_iter()
                .filter(|given| *given)
                .count();
            if given > 1 {
                return Err("`cwd`, `worktree` and `inherit` are mutually exclusive".to_owned());
            }
            let target = if let Some(worktree) = worktree {
                Some(SpawnTarget::Worktree(worktree_spec(worktree)?))
            } else if let Some(cwd) = cwd_field {
                Some(SpawnTarget::Directory {
                    cwd: PathBuf::from(cwd),
                })
            } else if inherit.is_none() {
                // 都不给：落在调用者当前目录；没有 cwd 就交给核心报 `missing_target`
                cwd.map(|cwd| SpawnTarget::Directory {
                    cwd: cwd.to_path_buf(),
                })
            } else {
                None
            };
            Ok(OrchRequest::Spawn(SpawnSpec {
                prompt: prompt.to_owned(),
                title: optional_str(&map, "title")?.map(str::to_owned),
                target,
                inherit: inherit.map(inherit_spec).transpose()?,
                model: optional_str(&map, "model")?.map(str::to_owned),
                agent: optional_str(&map, "agent")?.map(str::to_owned),
                effort: optional_str(&map, "effort")?.map(str::to_owned),
                permission: optional_str(&map, "permission")?.map(str::to_owned),
            }))
        }
        "agent_send" => Ok(OrchRequest::Send {
            session: required_session(&map)?,
            text: required_str(&map, "text")?.to_owned(),
            mode: match optional_str(&map, "mode")? {
                None | Some("auto") => SendMode::Auto,
                Some("queue") => SendMode::Queue,
                Some("steer") => SendMode::Steer,
                Some("restart") => SendMode::Restart,
                Some(other) => {
                    return Err(format!(
                        "unknown send mode `{other}`; expected auto|queue|steer|restart"
                    ));
                }
            },
            attachments: Vec::new(),
        }),
        "agent_interrupt" => Ok(OrchRequest::Interrupt {
            session: required_session(&map)?,
            keep_queue: bool_field(&map, "keep_queue", false)?,
            with_children: bool_field(&map, "with_children", false)?,
        }),
        "agent_respond" => {
            let session = required_session(&map)?;
            let request = RequestId::new(required_str(&map, "request")?);
            let dismiss = bool_field(&map, "dismiss", false)?;
            let action = match (map.get("answer"), dismiss) {
                (Some(_), true) => {
                    return Err("`answer` and `dismiss` are mutually exclusive".to_owned());
                }
                (Some(answer), false) => RespondAction::Answer(answer.clone()),
                (None, true) => RespondAction::Dismiss,
                (None, false) => return Err("give `answer`, or `dismiss: true`".to_owned()),
            };
            Ok(OrchRequest::Respond {
                session,
                request,
                action,
            })
        }
        "agent_watch" => {
            let target = match optional_str(&map, "target")? {
                None | Some("children") => WatchTarget::Children,
                Some("visible") => WatchTarget::Visible,
                Some(session) => WatchTarget::Session(SessionId::new(session)),
            };
            let events = match map.get("events") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    let mut events = Vec::with_capacity(items.len());
                    for item in items {
                        let Some(name) = item.as_str() else {
                            return Err("`events` must be an array of strings".to_owned());
                        };
                        let Some(event) = watch_event(name) else {
                            return Err(format!("unknown watch event `{name}`"));
                        };
                        events.push(event);
                    }
                    events
                }
                Some(_) => return Err("`events` must be an array of strings".to_owned()),
            };
            let mode = match optional_str(&map, "mode")? {
                None | Some("async") => WatchMode::Async,
                Some("blocking") => WatchMode::Blocking,
                Some(other) => {
                    return Err(format!(
                        "unknown watch mode `{other}`; expected async|blocking"
                    ));
                }
            };
            let count = match map.get("count") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let Some(count) = value.as_u64().and_then(|count| u32::try_from(count).ok())
                    else {
                        return Err("`count` must be a non-negative integer".to_owned());
                    };
                    Some(count)
                }
            };
            Ok(OrchRequest::Watch(WatchSpec {
                target,
                events,
                mode,
                count,
            }))
        }
        "agent_unwatch" => {
            let Some(watch) = map.get("watch") else {
                return Err("missing `watch`".to_owned());
            };
            let Some(watch) = watch.as_u64() else {
                return Err("`watch` must be a non-negative integer".to_owned());
            };
            Ok(OrchRequest::Unwatch {
                id: WatchId::new(watch),
            })
        }
        _ => Err(format!("`{tool}` is not an orchestration tool")),
    }
}

/// 调用体必须是 JSON 对象；空调用体按 `{}` 处理，等价于全用缺省值
fn object(body: &str) -> Result<Map<String, Value>, String> {
    let body = body.trim();
    if body.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(body) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err("body must be a JSON object".to_owned()),
        Err(error) => Err(format!("body is not valid JSON: {error}")),
    }
}

fn optional_str<'a>(map: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

fn required_session(map: &Map<String, Value>) -> Result<SessionId, String> {
    let Some(session) = optional_str(map, "session")? else {
        return Err("missing `session`".to_owned());
    };
    if session.trim().is_empty() {
        return Err("`session` must not be empty".to_owned());
    }
    Ok(SessionId::new(session))
}

fn optional_session(map: &Map<String, Value>) -> Result<Option<SessionId>, String> {
    match optional_str(map, "session")? {
        Some(session) if !session.trim().is_empty() => Ok(Some(SessionId::new(session))),
        Some(_) => Err("`session` must not be empty".to_owned()),
        None => Ok(None),
    }
}

fn required_str<'a>(map: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    let Some(value) = optional_str(map, key)? else {
        return Err(format!("missing `{key}`"));
    };
    if value.trim().is_empty() {
        return Err(format!("`{key}` must not be empty"));
    }
    Ok(value)
}

fn object_field<'a>(
    map: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a Map<String, Value>>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(object)) => Ok(Some(object)),
        Some(_) => Err(format!("`{key}` must be an object")),
    }
}

fn bool_field(map: &Map<String, Value>, key: &str, default: bool) -> Result<bool, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("`{key}` must be a boolean")),
    }
}

fn worktree_spec(map: &Map<String, Value>) -> Result<WorktreeSpec, String> {
    let branch = required_str(map, "branch")?;
    let mode = match optional_str(map, "mode")? {
        None | Some("new") => WorktreeMode::New,
        Some("existing") => WorktreeMode::Existing,
        Some(other) => {
            return Err(format!(
                "unknown worktree mode `{other}`; expected new|existing"
            ));
        }
    };
    Ok(WorktreeSpec {
        repo: optional_str(map, "repo")?.map(PathBuf::from),
        branch: branch.to_owned(),
        mode,
        base: optional_str(map, "base")?.map(str::to_owned),
    })
}

fn inherit_spec(map: &Map<String, Value>) -> Result<InheritSpec, String> {
    Ok(InheritSpec {
        session: SessionId::new(required_str(map, "session")?),
        at: TurnId::new(required_str(map, "at")?),
    })
}

fn watch_event(name: &str) -> Option<WatchEvent> {
    Some(match name {
        "turn_completed" => WatchEvent::TurnCompleted,
        "turn_failed" => WatchEvent::TurnFailed,
        "request_pending" => WatchEvent::RequestPending,
        "request_resolved" => WatchEvent::RequestResolved,
        "session_removed" => WatchEvent::SessionRemoved,
        _ => return None,
    })
}

/// 计数类字段：缺省取默认值，只接受非负整数；上限由调用方收
fn count_field(map: &Map<String, Value>, key: &str, default: usize) -> Result<usize, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .map(|count| usize::try_from(count).unwrap_or(usize::MAX))
            .ok_or_else(|| format!("`{key}` must be a non-negative integer")),
    }
}

fn scope_field(map: &Map<String, Value>) -> Result<Scope, String> {
    match optional_str(map, "scope")? {
        None | Some("children") => Ok(Scope::Children),
        Some("frontend") => Ok(Scope::Frontend),
        Some("all") => Ok(Scope::All),
        Some(other) => Err(format!(
            "unknown scope `{other}`; expected children|frontend|all"
        )),
    }
}

fn kinds_field(map: &Map<String, Value>) -> Result<ItemKinds, String> {
    let Some(value) = map.get("kinds") else {
        return Ok(ItemKinds::all());
    };
    // null 与字段缺省同义：可选字段显式置空不应被拒
    if value.is_null() {
        return Ok(ItemKinds::all());
    }
    let Some(items) = value.as_array() else {
        return Err("`kinds` must be an array of strings".to_owned());
    };
    let mut kinds = Vec::with_capacity(items.len());
    for item in items {
        let Some(name) = item.as_str() else {
            return Err("`kinds` must be an array of strings".to_owned());
        };
        let Some(kind) = item_kind(name) else {
            return Err(format!("unknown item kind `{name}`"));
        };
        kinds.push(kind);
    }
    Ok(ItemKinds::only(kinds))
}

fn item_kind(name: &str) -> Option<ItemKind> {
    Some(match name {
        "user" => ItemKind::User,
        "text" => ItemKind::Text,
        "thinking" => ItemKind::Thinking,
        "tool_call" => ItemKind::ToolCall,
        "tool_result" => ItemKind::ToolResult,
        "diff" => ItemKind::Diff,
        "image" => ItemKind::Image,
        "file_ref" => ItemKind::FileRef,
        "file_content" => ItemKind::FileContent,
        "notice" => ItemKind::Notice,
        "request" => ItemKind::Request,
        "compaction" => ItemKind::Compaction,
        "context" => ItemKind::Context,
        "host_call" => ItemKind::HostCall,
        _ => return None,
    })
}

/// 单条或区间二选一；`item` 与 `from`/`to` 同时出现直接拒绝
fn item_ref(map: &Map<String, Value>) -> Result<ItemRef, String> {
    let item = optional_str(map, "item")?;
    let from = optional_str(map, "from")?;
    let to = optional_str(map, "to")?;
    if item.is_some() && (from.is_some() || to.is_some()) {
        return Err("`item` and `from`/`to` are mutually exclusive".to_owned());
    }
    match (item, from, to) {
        (Some(item), _, _) => Ok(ItemRef::One(ItemId::new(item))),
        (None, Some(from), Some(to)) => Ok(ItemRef::Range {
            from: ItemId::new(from),
            to: ItemId::new(to),
        }),
        (None, Some(_), None) => Err("missing `to`".to_owned()),
        (None, None, Some(_)) => Err("missing `from`".to_owned()),
        (None, None, None) => Err("give `item`, or both `from` and `to`".to_owned()),
    }
}

/// 读应答 → 紧凑 JSON；超过上限回 `result_too_large`，让模型缩小范围
fn formatted_read(tool: &str, response: OrchResponse) -> CallResult {
    let value = match response {
        OrchResponse::Sessions(rows) => {
            let total = rows.len();
            let shown = &rows[..total.min(MAX_LIST_ROWS)];
            json!({
                "sessions": shown,
                "total": total,
                "truncated": total > MAX_LIST_ROWS,
            })
        }
        OrchResponse::Session(detail) => json!({ "session": detail }),
        OrchResponse::View(tree) => json!({
            "session": tree.session,
            "complete": tree.complete,
            "gaps": tree.gaps,
            "loading": tree.loading,
            "turns": tree.turns,
        }),
        OrchResponse::Items(items) => json!({ "items": items }),
        OrchResponse::Catalog(catalog) => json!({
            "models": catalog.models,
            "agents": catalog.agents,
            "permissions": catalog.permissions,
            "branches": catalog.branches,
        }),
        _ => return failed(tool, "unexpected_response"),
    };
    finish_json(tool, value)
}

/// 写应答只表示受理：异步写后续结果由事件注入；派遣走阻塞窗口，不经过这里
fn formatted_write(tool: &str, response: OrchResponse, session: Option<&SessionId>) -> CallResult {
    let value = match response {
        OrchResponse::Accepted => match session {
            Some(session) => json!({ "accepted": true, "session": session }),
            None => json!({ "accepted": true }),
        },
        OrchResponse::Watching { watch } => json!({ "watch": watch }),
        OrchResponse::Unwatched => json!({ "unwatched": true }),
        _ => return failed(tool, "unexpected_response"),
    };
    finish_json(tool, value)
}

fn finish_json(tool: &str, value: Value) -> CallResult {
    let Ok(text) = serde_json::to_string(&value) else {
        return failed(tool, "unexpected_response");
    };
    if text.len() > MAX_RESULT_BYTES {
        return CallResult {
            tool: tool.to_owned(),
            status: Status::Error("result_too_large"),
            text: format!(
                "result is {} bytes, over the {} byte limit; narrow the request (`scope`, `limit`, `bytes` or item range)",
                text.len(),
                MAX_RESULT_BYTES
            ),
        };
    }
    CallResult {
        tool: tool.to_owned(),
        status: Status::Ok,
        text,
    }
}

fn rejected(tool: &str, failure: OrchFailure) -> CallResult {
    CallResult {
        tool: tool.to_owned(),
        status: Status::Error(failure.code.as_str()),
        // 失败码之外带上原因，模型才知道下一步该怎么改
        text: failure.detail,
    }
}

fn invalid(tool: &str, detail: impl Into<String>) -> CallResult {
    CallResult {
        tool: tool.to_owned(),
        status: Status::Error("invalid_value"),
        text: detail.into(),
    }
}

fn failed(tool: &str, code: &'static str) -> CallResult {
    CallResult {
        tool: tool.to_owned(),
        status: Status::Error(code),
        text: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use tui_orch::{Catalog, ContextTree, FailureCode};
    use tui_orch::{LastOutcome, SessionState};

    use super::*;

    fn view(body: &str) -> Result<OrchRequest, String> {
        request_of("agent_view", body, None)
    }

    fn read(body: &str) -> Result<OrchRequest, String> {
        request_of("agent_read", body, None)
    }

    fn row(id: &str) -> tui_orch::SessionRow {
        tui_orch::SessionRow {
            session: SessionId::new(id),
            title: id.to_owned(),
            cwd: None,
            state: SessionState::Idle,
            last_outcome: None,
            model: None,
            agent: None,
            effort: None,
            permission: None,
            parent: None,
            children: 0,
            queued: 0,
            watchers: 0,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn an_empty_body_uses_the_defaults() {
        assert_eq!(
            request_of("agent_list", "", None).expect("list"),
            OrchRequest::List {
                scope: Scope::Children
            }
        );
        assert_eq!(
            request_of("agent_list", "  \n", None).expect("list"),
            OrchRequest::List {
                scope: Scope::Children
            }
        );
        // 只有全可选参数的工具有缺省值；会话类工具缺 `session` 就是错
        assert!(view("").is_err());
    }

    #[test]
    fn a_non_object_body_is_rejected() {
        for body in ["[]", "\"x\"", "{broken"] {
            let error = request_of("agent_list", body, None).expect_err(body);
            assert!(!error.is_empty(), "{body}");
        }
    }

    #[test]
    fn scopes_accept_the_three_names_only() {
        for (body, scope) in [
            (r#"{"scope":"children"}"#, Scope::Children),
            (r#"{"scope":"frontend"}"#, Scope::Frontend),
            (r#"{"scope":"all"}"#, Scope::All),
        ] {
            assert_eq!(
                request_of("agent_list", body, None).expect(body),
                OrchRequest::List { scope }
            );
        }
        assert!(request_of("agent_list", r#"{"scope":"friends"}"#, None).is_err());
        assert!(request_of("agent_list", r#"{"scope":1}"#, None).is_err());
    }

    #[test]
    fn a_session_is_required_and_must_be_a_string() {
        assert!(request_of("agent_get", "{}", None).is_err());
        assert!(request_of("agent_get", r#"{"session":1}"#, None).is_err());
        assert!(request_of("agent_get", r#"{"session":" "}"#, None).is_err());
        assert_eq!(
            request_of("agent_get", r#"{"session":"s-2"}"#, None).expect("get"),
            OrchRequest::Get {
                session: SessionId::new("s-2")
            }
        );
    }

    #[test]
    fn view_range_and_truncation_stay_inside_their_bounds() {
        let OrchRequest::View {
            range, truncate, ..
        } = view(r#"{"session":"s-2","offset":2,"limit":0,"bytes":0}"#).expect("view")
        else {
            panic!("view request");
        };
        assert_eq!(range.offset, 2);
        assert_eq!(range.limit, 1);
        assert_eq!(truncate.bytes, 1);

        let OrchRequest::View {
            range, truncate, ..
        } = view(r#"{"session":"s-2","limit":999,"bytes":999999}"#).expect("view")
        else {
            panic!("view request");
        };
        assert_eq!(range.limit, TurnRange::MAX_LIMIT);
        assert_eq!(truncate.bytes, MAX_ITEM_BYTES);

        assert!(view(r#"{"session":"s-2","limit":-1}"#).is_err());
        assert!(view(r#"{"session":"s-2","offset":"x"}"#).is_err());
    }

    #[test]
    fn kinds_filter_by_their_wire_names() {
        let OrchRequest::View { kinds, .. } =
            view(r#"{"session":"s-2","kinds":["text","tool_call","text"]}"#).expect("view")
        else {
            panic!("view request");
        };
        assert!(kinds.allows(ItemKind::Text));
        assert!(kinds.allows(ItemKind::ToolCall));
        assert!(!kinds.allows(ItemKind::Thinking));

        // 空数组等于全要
        let OrchRequest::View { kinds, .. } =
            view(r#"{"session":"s-2","kinds":[]}"#).expect("view")
        else {
            panic!("view request");
        };
        assert!(kinds.allows(ItemKind::Thinking));

        // null 与缺省同义
        let OrchRequest::View { kinds, .. } =
            view(r#"{"session":"s-2","kinds":null}"#).expect("view")
        else {
            panic!("view request");
        };
        assert!(kinds.allows(ItemKind::Thinking));

        assert!(view(r#"{"session":"s-2","kinds":["voice"]}"#).is_err());
        assert!(view(r#"{"session":"s-2","kinds":"text"}"#).is_err());
        assert!(view(r#"{"session":"s-2","kinds":[1]}"#).is_err());
    }

    #[test]
    fn read_takes_one_item_or_a_range_but_not_both() {
        assert_eq!(
            read(r#"{"session":"s-2","item":"t-1:3"}"#).expect("read"),
            OrchRequest::Read {
                session: SessionId::new("s-2"),
                items: ItemRef::One(ItemId::new("t-1:3")),
                truncate: Truncate::default(),
            }
        );
        assert_eq!(
            read(r#"{"session":"s-2","from":"t-1:0","to":"t-2:4"}"#).expect("read"),
            OrchRequest::Read {
                session: SessionId::new("s-2"),
                items: ItemRef::Range {
                    from: ItemId::new("t-1:0"),
                    to: ItemId::new("t-2:4"),
                },
                truncate: Truncate::default(),
            }
        );
        assert!(read(r#"{"session":"s-2"}"#).is_err());
        assert!(read(r#"{"session":"s-2","item":"t-1:3","from":"t-1:0","to":"t-1:3"}"#).is_err());
        assert!(read(r#"{"session":"s-2","from":"t-1:0"}"#).is_err());
        assert!(read(r#"{"session":"s-2","to":"t-1:0"}"#).is_err());
    }

    #[test]
    fn catalog_falls_back_to_the_caller_cwd() {
        assert_eq!(
            request_of("agent_catalog", "", Some(Path::new("/repo"))).expect("catalog"),
            OrchRequest::Catalog {
                session: None,
                repo: Some(PathBuf::from("/repo")),
            }
        );
        assert_eq!(
            request_of(
                "agent_catalog",
                r#"{"session":"s-2","repo":"/other"}"#,
                None
            )
            .expect("catalog"),
            OrchRequest::Catalog {
                session: Some(SessionId::new("s-2")),
                repo: Some(PathBuf::from("/other")),
            }
        );
        assert_eq!(
            request_of("agent_catalog", "{}", None).expect("catalog"),
            OrchRequest::Catalog {
                session: None,
                repo: None,
            }
        );
        assert_eq!(
            request_of(
                "agent_catalog",
                r#"{"repo":null}"#,
                Some(Path::new("/repo"))
            )
            .expect("catalog"),
            OrchRequest::Catalog {
                session: None,
                repo: None,
            }
        );
        assert!(request_of("agent_catalog", r#"{"session":1}"#, None).is_err());
        assert!(request_of("agent_catalog", r#"{"repo":1}"#, None).is_err());
    }

    #[test]
    fn a_list_result_caps_the_rows_and_reports_the_total() {
        let rows: Vec<tui_orch::SessionRow> = (0..51).map(|n| row(&format!("s-{n}"))).collect();
        let result = formatted_read("agent_list", OrchResponse::Sessions(rows));
        assert_eq!(result.status, Status::Ok);
        let json: Value = serde_json::from_str(&result.text).expect("json");
        assert_eq!(json["total"], 51);
        assert_eq!(json["truncated"], true);
        assert_eq!(json["sessions"].as_array().expect("rows").len(), 50);
    }

    #[test]
    fn a_view_result_flattens_the_tree_under_its_session() {
        let tree = ContextTree {
            session: SessionId::new("s-2"),
            turns: Vec::new(),
            complete: false,
            gaps: 2,
            loading: true,
        };
        let result = formatted_read("agent_view", OrchResponse::View(tree));
        let json: Value = serde_json::from_str(&result.text).expect("json");
        assert_eq!(json["session"], "s-2");
        assert_eq!(json["complete"], false);
        assert_eq!(json["gaps"], 2);
        assert_eq!(json["loading"], true);
        assert!(json["turns"].as_array().expect("turns").is_empty());
    }

    #[test]
    fn a_catalog_result_keeps_each_section_at_the_top_level() {
        let result = formatted_read(
            "agent_catalog",
            OrchResponse::Catalog(Catalog {
                models: Vec::new(),
                agents: Vec::new(),
                permissions: Vec::new(),
                branches: None,
            }),
        );
        let json: Value = serde_json::from_str(&result.text).expect("json");
        assert!(json["models"].as_array().expect("models").is_empty());
        assert!(json["branches"].is_null());
    }

    #[test]
    fn a_failure_becomes_the_error_code_and_detail() {
        let result = rejected(
            "agent_get",
            OrchFailure::new(FailureCode::NotVisible, "session `s-9` is not visible"),
        );
        assert_eq!(result.status, Status::Error("not_visible"));
        assert!(result.text.contains("s-9"), "{}", result.text);
    }

    #[test]
    fn an_oversized_result_reports_result_too_large() {
        let mut entry = row("s-1");
        entry.title = "x".repeat(MAX_RESULT_BYTES);
        let result = formatted_read("agent_list", OrchResponse::Sessions(vec![entry]));
        assert_eq!(result.status, Status::Error("result_too_large"));
        assert!(result.text.contains("limit"), "{}", result.text);
    }

    #[test]
    fn a_last_outcome_still_serializes_when_present() {
        let mut entry = row("s-1");
        entry.last_outcome = Some(LastOutcome::Failed(tui_model::ErrorCode::ToolFailed));
        let result = formatted_read("agent_list", OrchResponse::Sessions(vec![entry]));
        let json: Value = serde_json::from_str(&result.text).expect("json");
        assert_eq!(json["sessions"][0]["last_outcome"]["failed"], "tool_failed");
    }

    fn spawn(body: &str, cwd: Option<&Path>) -> Result<OrchRequest, String> {
        request_of("agent_spawn", body, cwd)
    }

    #[test]
    fn a_spawn_target_defaults_to_the_caller_cwd() {
        let OrchRequest::Spawn(spec) =
            spawn(r#"{"prompt":"go"}"#, Some(Path::new("/repo"))).expect("spawn")
        else {
            panic!("spawn request");
        };
        assert_eq!(
            spec.target,
            Some(SpawnTarget::Directory {
                cwd: PathBuf::from("/repo")
            })
        );
        assert_eq!(spec.prompt, "go");

        // 没有 cwd 也没有目标：交给核心报 `missing_target`
        let OrchRequest::Spawn(spec) = spawn(r#"{"prompt":"go"}"#, None).expect("spawn") else {
            panic!("spawn request");
        };
        assert!(spec.target.is_none());
    }

    #[test]
    fn spawn_targets_are_mutually_exclusive_and_validated() {
        assert!(
            spawn(
                r#"{"prompt":"go","cwd":"/a","worktree":{"branch":"x"}}"#,
                None
            )
            .is_err()
        );
        assert!(
            spawn(
                r#"{"prompt":"go","cwd":"/a","inherit":{"session":"s","at":"t"}}"#,
                None
            )
            .is_err()
        );
        assert!(spawn(r#"{"prompt":""}"#, None).is_err());
        assert!(spawn("{}", None).is_err());
        assert!(spawn(r#"{"prompt":"go","worktree":{}}"#, None).is_err());
        assert!(
            spawn(
                r#"{"prompt":"go","worktree":{"branch":"x","mode":"merge"}}"#,
                None
            )
            .is_err()
        );
        assert!(spawn(r#"{"prompt":"go","inherit":{"session":"s"}}"#, None).is_err());
    }

    #[test]
    fn a_worktree_spawn_carries_its_branch_and_repo() {
        let OrchRequest::Spawn(spec) = spawn(
            r#"{"prompt":"go","worktree":{"branch":"agent/x","mode":"existing","base":"main","repo":"/repo"}}"#,
            None,
        )
        .expect("spawn")
        else {
            panic!("spawn request");
        };
        assert_eq!(
            spec.target,
            Some(SpawnTarget::Worktree(WorktreeSpec {
                repo: Some(PathBuf::from("/repo")),
                branch: "agent/x".to_owned(),
                mode: WorktreeMode::Existing,
                base: Some("main".to_owned()),
            }))
        );
    }

    #[test]
    fn an_inherit_spawn_needs_a_session_and_a_turn() {
        let OrchRequest::Spawn(spec) = spawn(
            r#"{"prompt":"go","inherit":{"session":"s-1","at":"t-3"}}"#,
            None,
        )
        .expect("spawn") else {
            panic!("spawn request");
        };
        assert_eq!(
            spec.inherit,
            Some(InheritSpec {
                session: SessionId::new("s-1"),
                at: TurnId::new("t-3"),
            })
        );
    }

    #[test]
    fn send_modes_use_their_wire_names() {
        for (body, mode) in [
            (r#"{"session":"s-2","text":"hi"}"#, SendMode::Auto),
            (
                r#"{"session":"s-2","text":"hi","mode":"queue"}"#,
                SendMode::Queue,
            ),
            (
                r#"{"session":"s-2","text":"hi","mode":"steer"}"#,
                SendMode::Steer,
            ),
            (
                r#"{"session":"s-2","text":"hi","mode":"restart"}"#,
                SendMode::Restart,
            ),
        ] {
            assert_eq!(
                request_of("agent_send", body, None).expect(body),
                OrchRequest::Send {
                    session: SessionId::new("s-2"),
                    text: "hi".to_owned(),
                    mode,
                    attachments: Vec::new(),
                }
            );
        }
        assert!(
            request_of(
                "agent_send",
                r#"{"session":"s-2","text":"hi","mode":"push"}"#,
                None
            )
            .is_err()
        );
        assert!(request_of("agent_send", r#"{"session":"s-2"}"#, None).is_err());
    }

    #[test]
    fn interrupt_flags_default_to_false() {
        assert_eq!(
            request_of("agent_interrupt", r#"{"session":"s-2"}"#, None).expect("interrupt"),
            OrchRequest::Interrupt {
                session: SessionId::new("s-2"),
                keep_queue: false,
                with_children: false,
            }
        );
        assert!(
            request_of(
                "agent_interrupt",
                r#"{"session":"s-2","keep_queue":"yes"}"#,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn respond_takes_an_answer_or_a_dismiss() {
        assert_eq!(
            request_of(
                "agent_respond",
                r#"{"session":"s-2","request":"r-1","answer":"allow"}"#,
                None
            )
            .expect("respond"),
            OrchRequest::Respond {
                session: SessionId::new("s-2"),
                request: RequestId::new("r-1"),
                action: RespondAction::Answer(json!("allow")),
            }
        );
        assert_eq!(
            request_of(
                "agent_respond",
                r#"{"session":"s-2","request":"r-1","dismiss":true}"#,
                None
            )
            .expect("respond"),
            OrchRequest::Respond {
                session: SessionId::new("s-2"),
                request: RequestId::new("r-1"),
                action: RespondAction::Dismiss,
            }
        );
        assert!(
            request_of(
                "agent_respond",
                r#"{"session":"s-2","request":"r-1"}"#,
                None
            )
            .is_err()
        );
        assert!(
            request_of(
                "agent_respond",
                r#"{"session":"s-2","request":"r-1","answer":"x","dismiss":true}"#,
                None
            )
            .is_err()
        );
        assert!(
            request_of(
                "agent_respond",
                r#"{"session":"s-2","request":"r-1","dismiss":false}"#,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn watch_defaults_and_count_zero() {
        assert_eq!(
            request_of("agent_watch", "{}", None).expect("watch"),
            OrchRequest::Watch(WatchSpec {
                target: WatchTarget::Children,
                events: Vec::new(),
                mode: WatchMode::Async,
                count: None,
            })
        );
        let OrchRequest::Watch(spec) = request_of(
            "agent_watch",
            r#"{"target":"s-2","events":["turn_completed","request_pending"],"mode":"blocking","count":0}"#,
            None,
        )
        .expect("watch")
        else {
            panic!("watch request");
        };
        assert_eq!(spec.target, WatchTarget::Session(SessionId::new("s-2")));
        assert_eq!(
            spec.events,
            [WatchEvent::TurnCompleted, WatchEvent::RequestPending]
        );
        assert_eq!(spec.mode, WatchMode::Blocking);
        assert_eq!(spec.count, Some(0));

        assert!(request_of("agent_watch", r#"{"events":["voice"]}"#, None).is_err());
        assert!(request_of("agent_watch", r#"{"mode":"later"}"#, None).is_err());
        assert!(request_of("agent_watch", r#"{"count":-1}"#, None).is_err());
    }

    #[test]
    fn unwatch_needs_an_id() {
        assert_eq!(
            request_of("agent_unwatch", r#"{"watch":3}"#, None).expect("unwatch"),
            OrchRequest::Unwatch {
                id: WatchId::new(3)
            }
        );
        assert!(request_of("agent_unwatch", "{}", None).is_err());
        assert!(request_of("agent_unwatch", r#"{"watch":-1}"#, None).is_err());
    }

    #[test]
    fn a_write_result_reports_the_accepted_session_or_id() {
        let result = formatted_write(
            "agent_send",
            OrchResponse::Accepted,
            Some(&SessionId::new("s-2")),
        );
        let json: Value = serde_json::from_str(&result.text).expect("json");
        assert_eq!(json["accepted"], true);
        assert_eq!(json["session"], "s-2");

        let result = formatted_write(
            "agent_watch",
            OrchResponse::Watching {
                watch: WatchId::new(3),
            },
            None,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&result.text).expect("json")["watch"],
            3
        );

        let result = formatted_write("agent_unwatch", OrchResponse::Unwatched, None);
        assert_eq!(
            serde_json::from_str::<Value>(&result.text).expect("json")["unwatched"],
            true
        );
    }
}
