//! The editable approval boundary over HTTP (`GET /permissions`,
//! `POST /permissions`, `POST /permissions/revoke`,
//! `POST /permissions/remembered/revoke`; Go `serve/boundary.go` over
//! `control/boundary.go:93-151`).
//!
//! Mounted per runtime because the view is the runtime's: which rules name no
//! tool comes from that runtime's live registry, and what a prompt allowed for
//! this session lives in its broker. The user config the lists land in is the
//! one the machine settings write, under the same edit lock.
//!
//! Two of Go's arms are not reproduced, because this build has no producer for
//! them. The `shadowedBy` / `effective` half needs the project-layer comparison
//! Go reads through `shadowingConfig`, which has no Rust counterpart; an editor
//! sees the file it writes and nothing about a layer that outranks it. And no
//! rebuild follows a save (HOST-086's persist-only ruling): the answer is
//! rendered from the config just written, so a later read cannot contradict it.
//! `/permissions/remembered/revoke` carries the same ruling and drops Go's two
//! rebuild guards: both protect a rebuild this build does not run.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use reasonix_config::project_grants::{ProjectGrantStore, ProjectGrantsError};
use reasonix_config::sandbox::PermissionLists;
use reasonix_config::{Config, MutatorError};
use reasonix_contract::eventwire::notice_payload::DormantPermissionRule;
use reasonix_safety::permission::{UnknownToolError, Vocabulary};
use reasonix_session::controller::Controller as _;
use reasonix_session::permission_vocabulary::SavedRules;
use reasonix_session::turns::TurnController;
use serde::{Deserialize, Serialize};

use crate::appearance::AppearanceRuntime;
use crate::refuse::{self, Reason, refuse_response};
use crate::router::write_json;

/// Go `http.MaxBytesReader(w, r.Body, 64<<10)` on the lists (boundary.go:58).
const LISTS_LIMIT: usize = 64 << 10;
/// Go's 8 KiB on the revoke body (boundary.go:81).
const REVOKE_LIMIT: usize = 8 << 10;

/// Where one mounted route writes, and whose runtime it reports.
#[derive(Clone)]
pub(crate) struct PermissionsTarget {
    pub(crate) home: PathBuf,
    pub(crate) root: String,
    pub(crate) ctrl: Option<Arc<TurnController>>,
    pub(crate) appearance: Arc<AppearanceRuntime>,
}

/// Go `registerBoundaryRoutes` (boundary.go:16-19) for the four paths this
/// family carries; each answers a wrong method with the typed 405 envelope.
pub(crate) fn permissions_routes(
    home: PathBuf,
    root: String,
    ctrl: Option<Arc<TurnController>>,
    appearance: Arc<AppearanceRuntime>,
) -> Router {
    Router::new()
        .route(
            "/permissions",
            get(read_rules).post(save_rules).fallback(wrong_method),
        )
        .route(
            "/permissions/revoke",
            post(revoke_grant).fallback(wrong_method),
        )
        .route(
            "/permissions/remembered/revoke",
            post(revoke_remembered).fallback(wrong_method),
        )
        .with_state(PermissionsTarget {
            home,
            root,
            ctrl,
            appearance,
        })
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// `control.PermissionRules` (boundary.go:38-56) as `port/boundary.ts` reads it,
/// less the shadowing pair this build cannot compute.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RulesView {
    #[serde(flatten)]
    lists: PermissionLists,
    path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    granted: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dormant: Vec<DormantPermissionRule>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    remembered: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remembered_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remembered_error_code: Option<String>,
}

/// Go `control.PermissionLists` on the wire. The config's own carrier is a read
/// projection with no deserializer, so the request shape is declared here.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ListsBody {
    mode: String,
    allow: Vec<String>,
    ask: Vec<String>,
    deny: Vec<String>,
    ask_on_external_origin: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RevokeBody {
    rule: String,
}

async fn read_rules(State(target): State<PermissionsTarget>) -> Response {
    let outcome = tokio::task::spawn_blocking(move || rules_view(&target)).await;
    match outcome {
        Ok(view) => write_json(&view),
        Err(err) => {
            tracing::warn!("serve: permission rules read task ended: {err}");
            read_failed()
        }
    }
}

/// Go `PermissionRules` (boundary.go:93-122): the file as written, the session
/// grants over it, the rules that name no tool, and the remembered record.
fn rules_view(target: &PermissionsTarget) -> RulesView {
    let (path, _) = target.appearance.config_target();
    let config = Config::load_for_edit(path);
    rules_from(target, PermissionLists::from_config(&config), path)
}

/// The halves that do not come from the file, so a save answers the shape a
/// read does and the two can never report different lists.
fn rules_from(target: &PermissionsTarget, lists: PermissionLists, path: &Path) -> RulesView {
    let saved = SavedRules::from_lists(&lists.allow, &lists.ask, &lists.deny);
    let (granted, dormant) = match target.ctrl.as_ref() {
        Some(ctrl) => (ctrl.session_grants(), ctrl.dormant_permission_rules(&saved)),
        None => (Vec::new(), Vec::new()),
    };
    let (remembered, remembered_path, remembered_error_code) = remembered(target);
    RulesView {
        lists,
        path: path.display().to_string(),
        granted,
        dormant,
        remembered,
        remembered_path,
        remembered_error_code,
    }
}

/// Go's remembered block (boundary.go:102-112): the store's path, its rules, or
/// the one code that says the record could not be read.
fn remembered(target: &PermissionsTarget) -> (Vec<String>, Option<String>, Option<String>) {
    let root = target.root.trim();
    if root.is_empty() {
        return (Vec::new(), None, None);
    }
    let store = ProjectGrantStore::new(&target.home);
    let path = store.path().display().to_string();
    match store.grant(root) {
        Ok(grant) => (grant.allow, Some(path), None),
        Err(error) if error.is_unavailable() => (
            Vec::new(),
            Some(path),
            Some(refuse::PROJECT_GRANTS_UNAVAILABLE.to_owned()),
        ),
        Err(error) => {
            tracing::warn!("serve: remembered rules read failed: {error}");
            (Vec::new(), Some(path), None)
        }
    }
}

async fn save_rules(State(target): State<PermissionsTarget>, request: Request) -> Response {
    let body: ListsBody = match refuse::read_lenient_bounded(request, LISTS_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let outcome = tokio::task::spawn_blocking(move || apply_rules(&target, &body)).await;
    match outcome {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!("serve: permission rules save task ended: {err}");
            read_failed()
        }
    }
}

/// Go `savePermissions` (boundary.go:53-77): the mode, then every non-blank rule
/// validated against this runtime's registry before it is written, then the
/// atomic save. A client without the grant is turned away by the gate middleware
/// before it reaches here.
fn apply_rules(target: &PermissionsTarget, body: &ListsBody) -> Response {
    write_rules(target, body).unwrap_or_else(|refused| *refused)
}

/// A refusal is a finished response, so it travels boxed: `Response` is wide
/// enough that an unboxed `Result` trips `result_large_err`.
fn write_rules(target: &PermissionsTarget, body: &ListsBody) -> Result<Response, Box<Response>> {
    let vocabulary = runtime_vocabulary(target).ok_or_else(|| Box::new(no_runtime()))?;
    let (path, binding) = target.appearance.config_target();
    let _guard = target.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    let saved = PermissionLists::from_config(&config);
    config
        .set_permission_mode(&body.mode)
        .map_err(|error| Box::new(rejected(&error)))?;
    config.permissions.allow = Vec::new();
    config.permissions.ask = Vec::new();
    config.permissions.deny = Vec::new();
    for (list, rules) in [
        ("allow", &body.allow),
        ("ask", &body.ask),
        ("deny", &body.deny),
    ] {
        for rule in rules {
            if rule.trim().is_empty() {
                continue;
            }
            if !saved_holds(&saved, list, rule) {
                vocabulary
                    .check(list, rule)
                    .map_err(|unknown| Box::new(rule_unknown(&unknown)))?;
            }
            config
                .add_permission_rule(list, rule)
                .map_err(|error| Box::new(rejected(&error)))?;
        }
    }
    if let Some(ask_external) = body.ask_on_external_origin {
        config.permissions.ask_on_external_origin = ask_external;
    }
    config
        .save_to_in(binding, path)
        .map_err(|error| Box::new(refuse::save_refusal(refuse::PERMISSIONS_REJECTED, &error)))?;
    Ok(write_json(&rules_from(
        target,
        PermissionLists::from_config(&config),
        path,
    )))
}

/// A rule naming an unregistered tool is refused from the file, so the walk
/// needs the live registry; a runtime with no turn group cannot judge one.
fn runtime_vocabulary(target: &PermissionsTarget) -> Option<Vocabulary> {
    target
        .ctrl
        .as_ref()
        .map(|ctrl| ctrl.permission_vocabulary())
}

/// Go's `slices.Contains(saved.of(list), rule)`: a rule the file already holds is
/// re-accepted without consulting the registry, so uninstalling a plugin does not
/// make the saved file unsavable.
fn saved_holds(saved: &PermissionLists, list: &str, rule: &str) -> bool {
    let held: &[String] = match list {
        "allow" => &saved.allow,
        "ask" => &saved.ask,
        _ => &saved.deny,
    };
    held.iter().any(|saved| saved == rule)
}

async fn revoke_grant(State(target): State<PermissionsTarget>, request: Request) -> Response {
    let body: RevokeBody = match refuse::read_lenient_bounded(request, REVOKE_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(ctrl) = target.ctrl.clone() else {
        return no_runtime();
    };
    ctrl.revoke_session_grant(&body.rule);
    let outcome = tokio::task::spawn_blocking(move || rules_view(&target)).await;
    match outcome {
        Ok(view) => write_json(&view),
        Err(err) => {
            tracing::warn!("serve: revoked grant read task ended: {err}");
            read_failed()
        }
    }
}

/// Why a remembered-rule revoke refused: the variant is the identity, so the
/// caller never reads the sentence (Go: the empty-root guard beside
/// `config.ErrProjectGrantsUnavailable`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RememberedRevokeRefusal {
    /// No workspace or no rule was named, so nothing is recorded to remove.
    Incomplete,
    /// The grant record could not be read or written.
    Unavailable,
    /// The record holds a rule the store refuses to rewrite.
    InvalidRule { rule: String },
}

impl From<ProjectGrantsError> for RememberedRevokeRefusal {
    fn from(err: ProjectGrantsError) -> Self {
        match err {
            ProjectGrantsError::InvalidRule { rule } => Self::InvalidRule { rule },
            // Every other arm is the record itself: unreadable, unwritable, or
            // missing, which is one answer for the caller.
            _ => Self::Unavailable,
        }
    }
}

/// Removes one remembered allow rule for the controller's workspace and takes
/// back the matching same-session grant before a rebuild carries it forward
/// (Go `Controller.RevokeRememberedProjectRule`), answering how many grants it
/// removed. Taking permission away needs no write grant: it is always the
/// reader's to do.
pub fn revoke_remembered_project_rule(
    home: &Path,
    ctrl: &TurnController,
    rule: &str,
) -> Result<usize, RememberedRevokeRefusal> {
    let root = ctrl.workspace_root();
    let rule = rule.trim();
    if root.is_empty() || rule.is_empty() {
        return Err(RememberedRevokeRefusal::Incomplete);
    }
    let store = ProjectGrantStore::new(home);
    let outcome = store.update(&root, |mut grant| {
        grant.allow.retain(|saved| saved != rule);
        grant
    });
    let Err(err) = outcome else {
        return Ok(ctrl.revoke_session_grant(rule));
    };
    Err(err.into())
}

async fn revoke_remembered(State(target): State<PermissionsTarget>, request: Request) -> Response {
    let body: RevokeBody = match refuse::read_lenient_bounded(request, REVOKE_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if body.rule.trim().is_empty() {
        return rule_required();
    }
    let Some(ctrl) = target.ctrl.clone() else {
        return no_runtime();
    };
    let home = target.home.clone();
    let rule = body.rule.clone();
    let outcome =
        tokio::task::spawn_blocking(move || revoke_remembered_project_rule(&home, &ctrl, &rule))
            .await;
    match outcome {
        Ok(Ok(_)) => {}
        // The handler already refused a blank rule, so this arm can only be the
        // workspace root: no record to remove, which is Go's unavailable answer.
        Ok(Err(RememberedRevokeRefusal::Incomplete)) => return grants_unavailable(),
        Ok(Err(RememberedRevokeRefusal::InvalidRule { rule })) => {
            return refused_rule(&rule);
        }
        Ok(Err(RememberedRevokeRefusal::Unavailable)) => return grants_unavailable(),
        Err(err) => {
            tracing::warn!("serve: remembered rule revoke task ended: {err}");
            return read_failed();
        }
    }
    let outcome = tokio::task::spawn_blocking(move || rules_view(&target)).await;
    match outcome {
        Ok(view) => write_json(&view),
        Err(err) => {
            tracing::warn!("serve: remembered revoke read task ended: {err}");
            read_failed()
        }
    }
}

/// Go `refuse(400, "permissions.rule_required")` (boundary.go:105-107).
fn rule_required() -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(refuse::PERMISSIONS_RULE_REQUIRED, "a rule is required"),
    )
}

/// Go's `project_grants.unavailable` arm (boundary.go:121-124): the record, not
/// the request, is what would not answer.
fn grants_unavailable() -> Response {
    refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(
            refuse::PROJECT_GRANTS_UNAVAILABLE,
            "remembered project rules could not be updated",
        ),
    )
}

/// The store rejected the rule text it was asked to rewrite, which is the same
/// answer a save gives for a rule it will not hold.
fn refused_rule(rule: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(
            refuse::PERMISSIONS_REJECTED,
            format!("the remembered rule {rule:?} is not a rule the store will hold"),
        )
        .with_param("rule", rule.to_owned()),
    )
}

fn rule_unknown(unknown: &UnknownToolError) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(refuse::PERMISSIONS_RULE_UNKNOWN_TOOL, unknown.to_string())
            .with_param("list", unknown.list.clone())
            .with_param("rule", unknown.rule.clone())
            .with_param("tool", unknown.tool.clone()),
    )
}

/// Go `saveFailed`'s fallthrough for a mode or rule the caller can still fix.
fn rejected(error: &MutatorError) -> Response {
    let message = error.to_string();
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(refuse::PERMISSIONS_REJECTED, message.clone()).with_param("detail", message),
    )
}

fn no_runtime() -> Response {
    refuse::http_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "runtime state is not part of this build",
    )
}

fn read_failed() -> Response {
    refuse::http_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "permissions could not be read",
    )
}
