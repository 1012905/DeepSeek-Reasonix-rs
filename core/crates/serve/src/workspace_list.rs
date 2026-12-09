//! The remembered-project surface serve edits per request (Go
//! `internal/frontend/serve/workspace_list.go`, docs/contracts/session-format.md
//! §19.2): ordering, the user's capacity limit, and the add/keep/forget/move/
//! place operations the tree routes call.
//!
//! The stored list itself, its lock and its repair path belong to
//! [`reasonix_state::workspacelist`]; this module is the policy above it.

use std::path::PathBuf;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;

use reasonix_config::WorkspaceTrust;
use reasonix_session::tree::{RootRef, group_workspaces, project_identity};
use reasonix_state::workspacelist;

use crate::refuse::{
    Reason, RefuseError, WORKSPACE_FOLDER_MISSING, WORKSPACE_LIMIT_REACHED, bad_body, bad_value,
    missing_field, not_found, refuse_response, write_err,
};
use crate::router::RouterState;

/// Where the surface reads and writes, resolved once per process or injected
/// by a test.
#[derive(Debug, Clone)]
pub struct WorkspaceListContext {
    /// The state root; the list is `serve-workspaces.json` at its top.
    pub state_root: PathBuf,
    /// The folder a launch with no project opens; never listed.
    pub auto_workspace: PathBuf,
    /// Durable worktree storage, so a managed checkout keeps project identity.
    pub managed_root: PathBuf,
    /// The user's `desktop.max_workspaces`; 0 is no limit.
    pub limit: usize,
}

impl WorkspaceListContext {
    /// The environment-resolved context (Go `processRoots()` + LoadForEdit).
    pub fn from_process() -> Self {
        let config = reasonix_config::Config::load(&[reasonix_config::user_config_path()])
            .unwrap_or_default();
        Self {
            state_root: reasonix_config::reasonix_state_dir(),
            auto_workspace: reasonix_config::auto_workspace_dir(&config),
            managed_root: reasonix_config::delivery_worktree_dir(),
            limit: config.desktop.workspace_limit(),
        }
    }

    fn list_file(&self) -> PathBuf {
        workspacelist::workspaces_file(&self.state_root)
    }

    fn managed(&self) -> String {
        self.managed_root.to_string_lossy().into_owned()
    }

    fn full(&self, paths: &[String]) -> bool {
        self.limit > 0 && self.project_order(paths).len() >= self.limit
    }

    fn project_order(&self, paths: &[String]) -> Vec<String> {
        let managed = self.managed();
        let refs: Vec<RootRef> = paths
            .iter()
            .map(|dir| RootRef {
                dir: dir.clone(),
                remembered: true,
            })
            .collect();
        group_workspaces(&refs, &managed)
            .into_iter()
            .map(|group| project_identity(&group.root, &managed))
            .collect()
    }
}

/// Why a list edit was refused. The limit refusal is the one a client has to
/// tell apart from a storage failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkspaceListError {
    #[error("workspace is not remembered")]
    NotRemembered,
    #[error(
        "the project list is at the limit you set (desktop.max_workspaces); remove one before adding another"
    )]
    Full,
    #[error("{0}")]
    Store(String),
}

impl WorkspaceListError {
    /// The refusal envelope a route answers with, `None` for a storage
    /// failure (which is not the client's mistake).
    pub fn refusal(&self) -> Option<(StatusCode, Reason)> {
        match self {
            WorkspaceListError::Full => Some((
                StatusCode::CONFLICT,
                Reason::new(WORKSPACE_LIMIT_REACHED, self.to_string()),
            )),
            _ => None,
        }
    }
}

/// The sidebar's remembered project order.
pub fn workspaces(ctx: &WorkspaceListContext) -> Vec<String> {
    workspacelist::workspaces(&ctx.list_file())
}

/// The launch project first without changing the stored order.
pub fn launch_workspaces(ctx: &WorkspaceListContext) -> Vec<String> {
    workspacelist::launch_workspaces(&ctx.list_file())
}

/// Lists `dir`, or answers the capacity refusal. A new project identity
/// prepends; a known one inserts right after its existing entry. Launch moves
/// to the added folder either way.
pub fn add_remembered_workspace(
    ctx: &WorkspaceListContext,
    dir: &str,
) -> Result<(), WorkspaceListError> {
    if dir.trim().is_empty() || is_auto_workspace(ctx, dir) {
        return Ok(());
    }
    workspacelist::update(&ctx.list_file(), true, |list| update_add(ctx, list, dir))
        .map_err(store_error)
}

fn update_add(
    ctx: &WorkspaceListContext,
    list: &mut workspacelist::WorkspaceList,
    dir: &str,
) -> Result<(), WorkspaceListError> {
    if list.paths.iter().any(|path| path == dir) {
        return Ok(());
    }
    if ctx.full(&list.paths) && !has_project(ctx, &list.paths, dir) {
        return Err(WorkspaceListError::Full);
    }
    let root = identity(ctx, dir);
    match list
        .paths
        .iter()
        .position(|path| identity(ctx, path) == root)
    {
        Some(at) => list.paths.insert(at + 1, dir.to_owned()),
        None => list.paths.insert(0, dir.to_owned()),
    }
    list.launch = dir.to_owned();
    Ok(())
}

/// Appends a folder a conversation now lives in behind the existing entries —
/// neither order nor launch moves. A full list skips it silently.
pub fn keep_used_workspace(ctx: &WorkspaceListContext, dir: &str) {
    if dir.trim().is_empty() || is_auto_workspace(ctx, dir) {
        return;
    }
    let result = workspacelist::update(&ctx.list_file(), true, |list| {
        if list.paths.iter().any(|path| path == dir)
            || (ctx.full(&list.paths) && !has_project(ctx, &list.paths, dir))
        {
            return Ok(());
        }
        list.paths.push(dir.to_owned());
        Ok::<(), WorkspaceListError>(())
    });
    if let Err(err) = result {
        tracing::warn!(err = %err, "serve: list the folder a conversation lives in");
    }
}

/// Drops every entry with `dir`'s project identity. Launch resets to the first
/// remaining path.
pub fn forget_workspace(ctx: &WorkspaceListContext, dir: &str) {
    if dir.trim().is_empty() {
        return;
    }
    let result = workspacelist::update(&ctx.list_file(), true, |list| {
        let root = identity(ctx, dir);
        list.paths.retain(|path| identity(ctx, path) != root);
        if identity(ctx, &list.launch) == root {
            list.launch = list.paths.first().cloned().unwrap_or_default();
        }
        Ok::<(), WorkspaceListError>(())
    });
    if let Err(err) = result {
        tracing::warn!(err = %err, "serve: forget workspace");
    }
}

/// Swaps `dir` with its neighbour among project roots.
pub fn move_workspace(
    ctx: &WorkspaceListContext,
    dir: &str,
    direction: i32,
) -> Result<(), WorkspaceListError> {
    workspacelist::update(&ctx.list_file(), false, |list| {
        let mut roots = ctx.project_order(&list.paths);
        let Some(at) = roots.iter().position(|root| *root == identity(ctx, dir)) else {
            return Err(WorkspaceListError::NotRemembered);
        };
        let to = at as i64 + i64::from(direction);
        if to >= 0 && (to as usize) < roots.len() {
            roots.swap(at, to as usize);
            list.paths = order_members(ctx, &list.paths, &roots);
        }
        Ok(())
    })
    .map_err(store_error)
}

/// Drops `dir` where a drag left it: before the remembered project named by
/// `before`, or at the end when `before` is empty. Launch stays.
pub fn place_workspace(
    ctx: &WorkspaceListContext,
    dir: &str,
    before: &str,
) -> Result<(), WorkspaceListError> {
    workspacelist::update(&ctx.list_file(), false, |list| {
        let roots = ctx.project_order(&list.paths);
        let dir = identity(ctx, dir);
        let before = if before.trim().is_empty() {
            String::new()
        } else {
            identity(ctx, before)
        };
        if !roots.contains(&dir) || (!before.is_empty() && !roots.contains(&before)) {
            return Err(WorkspaceListError::NotRemembered);
        }
        if dir == before {
            return Ok(());
        }
        let mut rest: Vec<String> = roots.into_iter().filter(|root| *root != dir).collect();
        let at = if before.is_empty() {
            rest.len()
        } else {
            rest.iter().position(|root| *root == before).unwrap_or(0)
        };
        rest.insert(at, dir);
        list.paths = order_members(ctx, &list.paths, &rest);
        Ok(())
    })
    .map_err(store_error)
}

/// Makes the app's own folder on demand and answers it, empty when the state
/// root will not take it.
pub fn ensure_auto_workspace(ctx: &WorkspaceListContext) -> PathBuf {
    if ctx.auto_workspace.as_os_str().is_empty()
        || reasonix_core::fileutil::mkdir_all_mode(&ctx.auto_workspace, 0o755).is_err()
    {
        return PathBuf::new();
    }
    ctx.auto_workspace.clone()
}

fn identity(ctx: &WorkspaceListContext, dir: &str) -> String {
    project_identity(dir, &ctx.managed())
}

fn is_auto_workspace(ctx: &WorkspaceListContext, dir: &str) -> bool {
    if ctx.auto_workspace.as_os_str().is_empty() {
        return false;
    }
    identity(ctx, dir) == identity(ctx, &ctx.auto_workspace.to_string_lossy())
}

fn has_project(ctx: &WorkspaceListContext, paths: &[String], dir: &str) -> bool {
    let root = identity(ctx, dir);
    paths.iter().any(|path| identity(ctx, path) == root)
}

fn order_members(ctx: &WorkspaceListContext, paths: &[String], order: &[String]) -> Vec<String> {
    let mut members: Vec<(String, Vec<String>)> = Vec::with_capacity(order.len());
    for path in paths {
        let root = identity(ctx, path);
        match members.iter_mut().find(|(have, _)| *have == root) {
            Some((_, group)) => group.push(path.clone()),
            None => members.push((root, vec![path.clone()])),
        }
    }
    let mut out = Vec::with_capacity(paths.len());
    for root in order {
        if let Some((_, group)) = members.iter().find(|(have, _)| have == root) {
            out.extend(group.iter().cloned());
        }
    }
    out
}

fn store_error(err: workspacelist::UpdateError<WorkspaceListError>) -> WorkspaceListError {
    match err {
        workspacelist::UpdateError::Mutation(err) => err,
        other => WorkspaceListError::Store(other.to_string()),
    }
}

/// Whether a remembered project is trusted for scheduled work. The list and
/// the grant record are separate: listing a folder never grants trust.
pub fn workspace_trusted(
    grants: &reasonix_config::project_grants::ProjectGrantStore,
    dir: &str,
) -> bool {
    grants.workspace_trust(dir) == WorkspaceTrust::Trusted
}

// ---------------------------------------------------------------------------
// Tree routes (Go hub_tree.go:34-36, hub_tree_order.go:10-44).
// ---------------------------------------------------------------------------

/// `POST /tree/workspaces` body: the folder to remember (Go `addWorkspace`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PathBody {
    path: String,
}

/// `POST /tree/workspaces/move` body: a step names `direction` (-1/1); a drop
/// names `before`. Not both (Go `moveWorkspace`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MoveBody {
    path: String,
    direction: Option<i32>,
    before: Option<String>,
}

/// The add response echoes the remembered root the way the tree row does
/// (Go `treeWorkspace{Root, Name, Sessions: []}`).
#[derive(Debug, Serialize)]
struct AddedWorkspace {
    root: String,
    name: String,
    sessions: Vec<()>,
}

/// Go `addWorkspace`: resolve the folder, then remember it. A full list
/// answers the 409 `workspace.limit_reached` refusal; a missing or non-directory
/// folder is a 400 `workspace.folder_missing`.
pub(crate) async fn add_workspace(State(state): State<RouterState>, request: Request) -> Response {
    let body: PathBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let dir = body.path.trim().to_owned();
    if dir.is_empty() {
        return missing_field("path");
    }
    let dir = match resolve_dir(&dir) {
        Ok(dir) => dir,
        Err(response) => return response,
    };
    match add_remembered_workspace(&state.workspaces, &dir) {
        Ok(()) => {
            let name = reasonix_session::paths::root_name(&dir);
            crate::router::write_json(&AddedWorkspace {
                root: dir,
                name,
                sessions: Vec::new(),
            })
        }
        Err(WorkspaceListError::Full) => {
            let (status, reason) = WorkspaceListError::Full
                .refusal()
                .expect("full is a refusal");
            refuse_response(status, &reason)
        }
        Err(other) => write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &RefuseError::Plain(other.to_string()),
        ),
    }
}

/// Go `removeWorkspace`: drop every spelling of the project from the list.
/// Nothing on disk is touched. The pane release-or-refuse guard follows the
/// controller runtime slice, like `close_runtime` in this build.
pub(crate) async fn remove_workspace(
    State(state): State<RouterState>,
    request: Request,
) -> Response {
    let body: PathBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let dir = body.path.trim().to_owned();
    if dir.is_empty() {
        return missing_field("path");
    }
    forget_workspace(&state.workspaces, &dir);
    StatusCode::NO_CONTENT.into_response()
}

/// Go `moveWorkspace`: a `before` field is a drop (place); otherwise
/// `direction` must be -1 or 1. An unknown project is a 404 `workspace`;
/// success is 204.
pub(crate) async fn move_or_place_workspace(
    State(state): State<RouterState>,
    request: Request,
) -> Response {
    let body: MoveBody = match read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let dir = body.path.trim().to_owned();
    if dir.is_empty() {
        return missing_field("path");
    }
    let result = match body.before {
        Some(before) => place_workspace(&state.workspaces, &dir, before.trim()),
        None => match body.direction {
            Some(-1) | Some(1) => move_workspace(&state.workspaces, &dir, body.direction.unwrap()),
            _ => return bad_value("direction", &["-1", "1"]),
        },
    };
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(WorkspaceListError::NotRemembered) => not_found("workspace", &dir),
        Err(other) => write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &RefuseError::Plain(other.to_string()),
        ),
    }
}

/// Go `resolveWorkspaceDir`: lexical absolute, then a stat that distinguishes
/// a missing folder from one that is not a directory.
#[allow(clippy::result_large_err)]
fn resolve_dir(dir: &str) -> Result<String, Response> {
    let path = PathBuf::from(dir);
    let abs = if path.is_absolute() {
        path
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let metadata = match std::fs::metadata(&abs) {
        Ok(metadata) => metadata,
        Err(_) => {
            return Err(refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(
                    WORKSPACE_FOLDER_MISSING,
                    "the project folder is not on disk",
                )
                .with_param("path", abs.to_string_lossy().into_owned()),
            ));
        }
    };
    if !metadata.is_dir() {
        return Err(refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                WORKSPACE_FOLDER_MISSING,
                format!("{} is not a directory", abs.display()),
            )
            .with_param("path", abs.to_string_lossy().into_owned()),
        ));
    }
    Ok(abs.to_string_lossy().into_owned())
}

/// Reads the bounded JSON body leniently, as Go's plain `json.Decoder` does:
/// unknown fields ride through, a parse failure answers `bad_body`.
#[allow(clippy::result_large_err)]
async fn read_lenient<T: DeserializeOwned>(request: Request) -> Result<T, Response> {
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return Err(bad_body()),
    };
    let mut de = serde_json::Deserializer::from_slice(&raw);
    match serde_ignored::deserialize(&mut de, |_| {}).ok() {
        Some(body) => Ok(body),
        None => Err(bad_body()),
    }
}

#[cfg(test)]
mod route_tests {
    use super::*;
    use crate::auth::AuthGate;
    use crate::gate::TOKEN_COOKIE;
    use crate::router::{RouterConfig, build_router_with_auth};
    use crate::test_support::tempdir;
    use axum::body::Body;
    use axum::http::{HeaderValue, Method, StatusCode};
    use reasonix_session::hub::{Hub, HubPaths};
    use std::sync::Arc;
    use tower::ServiceExt as _;

    struct Fix {
        _tmp: tempfile::TempDir,
        ctx: WorkspaceListContext,
        root: PathBuf,
    }

    fn fix(limit: usize) -> Fix {
        let tmp = tempdir();
        let state_root = tmp.path().join("state");
        std::fs::create_dir_all(&state_root).unwrap();
        let auto = state_root.join("workspaces").join("auto");
        let managed = tmp.path().join("worktrees");
        let root = tmp.path().join("projects");
        std::fs::create_dir_all(&root).unwrap();
        Fix {
            _tmp: tmp,
            ctx: WorkspaceListContext {
                state_root,
                auto_workspace: auto,
                managed_root: managed,
                limit,
            },
            root,
        }
    }

    fn project(fix: &Fix, name: &str) -> String {
        let dir = fix.root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }

    fn seed(fix: &Fix, paths: &[&str], launch: &str) {
        let file = workspacelist::workspaces_file(&fix.ctx.state_root);
        let body = serde_json::json!({ "paths": paths, "launch": launch });
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body.to_string()).unwrap();
    }

    fn stored(fix: &Fix) -> Vec<String> {
        workspaces(&fix.ctx)
    }

    fn router(fix: &Fix) -> axum::Router {
        let tmp = tempdir();
        build_router_with_auth(
            Arc::new(Hub::new(HubPaths {
                state_root: tmp.path().to_path_buf(),
            })),
            RouterConfig {
                workspaces: Some(fix.ctx.clone()),
                ..RouterConfig::default()
            },
            Arc::new(AuthGate::token_mode("tkn").expect("a configured token is usable")),
        )
    }

    async fn post(
        router: &axum::Router,
        path: &str,
        body: &str,
    ) -> (StatusCode, serde_json::Value) {
        let cookie = HeaderValue::from_str(&format!("{TOKEN_COOKIE}=tkn")).unwrap();
        let request = axum::extract::Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .header(axum::http::header::COOKIE, cookie)
            .body(Body::from(body.to_owned()))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    #[tokio::test]
    async fn add_missing_folder_refuses_400_folder_missing() {
        let fix = fix(0);
        let gone = fix.root.join("gone");
        let (status, json) = post(
            &router(&fix),
            "/tree/workspaces",
            &serde_json::json!({ "path": gone.to_string_lossy().into_owned() }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], WORKSPACE_FOLDER_MISSING);
    }

    #[tokio::test]
    async fn add_real_folder_answers_the_tree_row() {
        let fix = fix(0);
        let a = project(&fix, "a");
        let (status, json) = post(
            &router(&fix),
            "/tree/workspaces",
            &serde_json::json!({ "path": a }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["root"], a);
        assert_eq!(json["name"], "a");
        assert_eq!(json["sessions"], serde_json::json!([]));
        assert_eq!(stored(&fix), vec![a.clone()]);
    }

    #[tokio::test]
    async fn add_at_limit_refuses_409_limit_reached_and_leaves_the_list_alone() {
        let fix = fix(2);
        let a = project(&fix, "a");
        let b = project(&fix, "b");
        let c = project(&fix, "c");
        post(
            &router(&fix),
            "/tree/workspaces",
            &serde_json::json!({ "path": a }).to_string(),
        )
        .await;
        post(
            &router(&fix),
            "/tree/workspaces",
            &serde_json::json!({ "path": b }).to_string(),
        )
        .await;
        let (status, json) = post(
            &router(&fix),
            "/tree/workspaces",
            &serde_json::json!({ "path": c }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(json["code"], WORKSPACE_LIMIT_REACHED);
        assert_eq!(stored(&fix), vec![b, a]);
    }

    #[tokio::test]
    async fn remove_forgets_the_project_and_answers_204() {
        let fix = fix(0);
        let a = project(&fix, "a");
        let b = project(&fix, "b");
        seed(&fix, &[&a, &b], &a);
        let (status, _) = post(
            &router(&fix),
            "/tree/workspaces/remove",
            &serde_json::json!({ "path": a }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(stored(&fix), vec![b]);
    }

    #[tokio::test]
    async fn move_unknown_project_is_a_typed_404() {
        let fix = fix(0);
        let a = project(&fix, "a");
        seed(&fix, &[&a], &a);
        let gone = fix.root.join("gone");
        let (status, json) = post(
            &router(&fix),
            "/tree/workspaces/move",
            &serde_json::json!({ "path": gone.to_string_lossy().into_owned(), "direction": 1 })
                .to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["code"], crate::refuse::NOT_FOUND);
        assert_eq!(json["params"]["kind"], "workspace");
    }

    #[tokio::test]
    async fn move_step_swaps_project_roots_and_answers_204() {
        let fix = fix(0);
        let a = project(&fix, "a");
        let b = project(&fix, "b");
        let c = project(&fix, "c");
        seed(&fix, &[&a, &b, &c], &a);
        let (status, _) = post(
            &router(&fix),
            "/tree/workspaces/move",
            &serde_json::json!({ "path": a, "direction": 1 }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(stored(&fix), vec![b, a, c]);
    }

    #[tokio::test]
    async fn place_before_a_named_project_answers_204() {
        let fix = fix(0);
        let a = project(&fix, "a");
        let b = project(&fix, "b");
        let c = project(&fix, "c");
        seed(&fix, &[&a, &b, &c], &a);
        let (status, _) = post(
            &router(&fix),
            "/tree/workspaces/move",
            &serde_json::json!({ "path": c, "before": a }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(stored(&fix), vec![c, a, b]);
    }

    #[tokio::test]
    async fn a_direction_outside_minus_one_one_refuses_bad_value() {
        let fix = fix(0);
        let a = project(&fix, "a");
        seed(&fix, &[&a], &a);
        let (status, json) = post(
            &router(&fix),
            "/tree/workspaces/move",
            &serde_json::json!({ "path": a, "direction": 2 }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::BAD_VALUE);
    }

    #[tokio::test]
    async fn unparseable_body_and_empty_path_answer_the_typed_400s() {
        let fix = fix(0);
        let r = router(&fix);
        let (status, json) = post(&r, "/tree/workspaces", "not json").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::BAD_BODY);

        let (status, json) = post(
            &r,
            "/tree/workspaces",
            &serde_json::json!({ "path": "  " }).to_string(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::MISSING_FIELD);
    }
}
