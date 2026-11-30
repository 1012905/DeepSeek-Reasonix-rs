//! The remembered-project surface serve edits per request (Go
//! `internal/frontend/serve/workspace_list.go`, docs/contracts/session-format.md
//! §19.2): ordering, the user's capacity limit, and the add/keep/forget/move/
//! place operations the tree routes call.
//!
//! The stored list itself, its lock and its repair path belong to
//! [`reasonix_state::workspacelist`]; this module is the policy above it.

use std::path::PathBuf;

use axum::http::StatusCode;

use reasonix_config::WorkspaceTrust;
use reasonix_session::tree::{RootRef, group_workspaces, project_identity};
use reasonix_state::workspacelist;

use crate::refuse::{Reason, WORKSPACE_LIMIT_REACHED};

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
