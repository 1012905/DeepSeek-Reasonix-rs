//! Which model takes which job, over HTTP (`GET /roles`, `POST /roles`,
//! `GET /roles/overrides`, `POST /roles/overrides/clear`; Go `serve/roles.go`).
//!
//! Mounted per runtime because that is the folder whose project layer the
//! effective table is read from, exactly as the roots family reads its grant
//! record. The decisions belong to `reasonix_config::roles`; this module renders
//! the wire and the refusals and restates no rule about which field answers a
//! role.
//!
//! Three of Go's arms have no producer in this build and are said, not faked.
//! `agent.role_efforts` is not modelled, so a request naming a concrete effort is
//! refused rather than written to a key nothing reads. `web_search` is not a role
//! here: Go routes it to the search-model resolver, whose five refusals need a
//! provider catalog this mount does not have, so the name answers the same
//! `roles.unknown` any other unbacked name does. And the search fields report the
//! stored value alone, because no resolver computes an effective search model.
//! No rebuild follows a save (HOST-086's persist-only ruling): the saved field is
//! what the runtime reads when it next assembles.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use reasonix_config::roles::{
    Answers as RoleAnswers, Role, RolesError, clear_subagent_override, role_models, role_overrides,
    set_role_model,
};
use reasonix_config::root_load::{LoadForRootOptions, load_for_root};
use reasonix_config::{Config, answers_for_kind};
use reasonix_contract::provider::Answers;
use serde::{Deserialize, Serialize};

use crate::appearance::AppearanceRuntime;
use crate::providers::slot_has_key;
use crate::refuse::{self, Reason, refuse_response};
use crate::router::write_json;

/// Go `http.MaxBytesReader(w, r.Body, 8<<10)` on both bodies (roles.go:95, :172).
const ROLE_BODY_LIMIT: usize = 8 << 10;

/// The user file this surface writes, and the folder whose project layer the
/// effective table reads through.
#[derive(Clone)]
pub(crate) struct RolesTarget {
    pub(crate) root: String,
    pub(crate) appearance: Arc<AppearanceRuntime>,
    pub(crate) credentials: PathBuf,
}

/// Go `registerRoleRoutes` (roles.go:47-52): the table, one assignment, and the
/// override list with its clear.
pub(crate) fn roles_routes(
    root: String,
    appearance: Arc<AppearanceRuntime>,
    credentials: PathBuf,
) -> Router {
    Router::new()
        .route(
            "/roles",
            get(read_roles).post(assign_role).fallback(wrong_method),
        )
        .route(
            "/roles/overrides",
            get(read_overrides).fallback(wrong_method),
        )
        .route(
            "/roles/overrides/clear",
            post(clear_override).fallback(wrong_method),
        )
        .with_state(RolesTarget {
            root,
            appearance,
            credentials,
        })
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// `rolesResponse` (roles.go:22-27): the role table, the per-role efforts, and
/// the search row. `efforts` is the empty map because no per-role effort is
/// modelled here — the same thing Go renders when nobody set one.
#[derive(Serialize)]
struct RolesView {
    roles: BTreeMap<&'static str, String>,
    efforts: BTreeMap<String, String>,
    web_search: String,
}

/// One `roleOverride` (roles.go:55-60); `scope` names the file holding it.
#[derive(Serialize)]
struct RoleOverrideView {
    key: String,
    model: String,
    scope: &'static str,
}

/// Go's body, with `effort` a pointer so an absent one is distinguishable from an
/// empty one: only a stated effort touches the effort map.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AssignBody {
    role: String,
    #[serde(rename = "ref")]
    reference: String,
    effort: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ClearBody {
    role: String,
    key: String,
}

async fn read_roles(State(target): State<RolesTarget>) -> Response {
    let outcome = tokio::task::spawn_blocking(move || roles_view(&target)).await;
    match outcome {
        Ok(view) => write_json(&view),
        Err(err) => {
            tracing::warn!("serve: role table read task ended: {err}");
            read_failed()
        }
    }
}

/// Go `roles` (roles.go:137-153): every role is a row, an unset one reads empty,
/// and the search row is the value the layers wrote.
fn roles_view(target: &RolesTarget) -> RolesView {
    let effective = effective_config(target);
    RolesView {
        roles: role_models(&effective.agent),
        efforts: BTreeMap::new(),
        web_search: effective.agent.web_search_model.trim().to_owned(),
    }
}

/// Go `config.Load()` for this runtime's folder: the user layers plus its project
/// file, which is what the runtime assembles from.
fn effective_config(target: &RolesTarget) -> Config {
    let (_, binding) = target.appearance.config_target();
    load_for_root(
        binding,
        Path::new(target.root.trim()),
        LoadForRootOptions {
            with_project: true,
            migrate_on_disk: false,
        },
    )
}

async fn assign_role(State(target): State<RolesTarget>, request: Request) -> Response {
    let body: AssignBody = match refuse::read_lenient_bounded(request, ROLE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(role) = Role::parse(&body.role) else {
        return unknown_role(&body.role);
    };
    let effort = body.effort.as_deref().map(str::trim).map(str::to_owned);
    let outcome =
        tokio::task::spawn_blocking(move || apply_assign(&target, role, &body, effort)).await;
    match outcome {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!("serve: role assignment task ended: {err}");
            read_failed()
        }
    }
}

/// Go `setRole` (roles.go:166-243): the reference is judged against the effective
/// table, the role's answers are required, and only then is the one field written.
fn apply_assign(
    target: &RolesTarget,
    role: Role,
    body: &AssignBody,
    effort: Option<String>,
) -> Response {
    let reference = body.reference.trim();
    if !reference.is_empty() {
        let effective = effective_config(target);
        let Some(entry) = effective.resolve_model(reference) else {
            return model_unknown(reference);
        };
        let answers = answers_for_kind(&entry.kind);
        if role == Role::Title
            && (answers != RoleAnswers::Chat || !entry_can_answer(target, &entry))
        {
            return model_unknown(reference);
        }
        let want = role.answers();
        if answers != want {
            return refuse::write_err(
                StatusCode::CONFLICT,
                &refuse::RefuseError::AnswersMismatch {
                    has: provider_answers(answers),
                    want: provider_answers(want),
                    model_ref: reference.to_owned(),
                },
            );
        }
    }
    // `normalizeRoleEffort` writes `agent.role_efforts`, a key this build models
    // nowhere; clearing is the one move that needs no new field.
    match effort {
        None => write_role(target, role, reference),
        Some(level) if level.is_empty() || level == "auto" => write_role(target, role, reference),
        Some(level) => refuse::write_err(
            StatusCode::BAD_REQUEST,
            &refuse::RefuseError::Plain(format!(
                "role {} effort {level} is not a setting this build stores",
                role.as_str()
            )),
        ),
    }
}

/// Go's `entry.Configured()` half of the title arm: the slot the entry reads its
/// key from has to hold one, through the same seam `/model` lists by.
fn entry_can_answer(target: &RolesTarget, entry: &reasonix_config::ProviderEntry) -> bool {
    !entry.requires_api_key() || slot_has_key(&target.credentials, &entry.api_key_env)
}

/// The answers carrier the refusal envelope speaks.
fn provider_answers(answers: reasonix_config::roles::Answers) -> Answers {
    match answers {
        RoleAnswers::Chat => Answers::Chat,
        RoleAnswers::Decision => Answers::Decision,
    }
}

/// Go's write arm (roles.go:217-235) without the effort map: the load, the one
/// field, the atomic save, all under the config-edit lock every other writer in
/// this build takes.
fn write_role(target: &RolesTarget, role: Role, reference: &str) -> Response {
    let (path, binding) = target.appearance.config_target();
    let _guard = target.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    set_role_model(&mut config.agent, role, reference);
    match config.save_to_in(binding, path) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => refuse::save_refusal(refuse::SETTINGS_SAVE_FAILED, &error),
    }
}

async fn read_overrides(State(target): State<RolesTarget>) -> Response {
    let outcome = tokio::task::spawn_blocking(move || overrides_view(&target)).await;
    match outcome {
        Ok(view) => write_json(&view),
        Err(err) => {
            tracing::warn!("serve: role override read task ended: {err}");
            read_failed()
        }
    }
}

/// Go `roleOverrides` (roles.go:65-81): the profiles that outrank the global
/// subagent model, under the one role that can hold any, and an empty list —
/// never a missing key — when none does.
fn overrides_view(target: &RolesTarget) -> BTreeMap<&'static str, Vec<RoleOverrideView>> {
    let effective = effective_config(target);
    let (path, _) = target.appearance.config_target();
    let user = Config::load_for_edit(path);
    let rows = role_overrides(&effective.agent, &user.agent)
        .into_iter()
        .map(|row| RoleOverrideView {
            key: row.key,
            model: row.model,
            scope: row.scope.as_str(),
        })
        .collect();
    BTreeMap::from([("subagent", rows)])
}

async fn clear_override(State(target): State<RolesTarget>, request: Request) -> Response {
    let body: ClearBody = match refuse::read_lenient_bounded(request, ROLE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let outcome = tokio::task::spawn_blocking(move || apply_clear(&target, &body)).await;
    match outcome {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!("serve: role override clear task ended: {err}");
            read_failed()
        }
    }
}

/// Go `clearRoleOverride` (roles.go:87-129): only the user layer is cleared, and
/// only a profile that file actually holds, under every spelling it answers to.
fn apply_clear(target: &RolesTarget, body: &ClearBody) -> Response {
    let (path, binding) = target.appearance.config_target();
    let _guard = target.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    let removed = clear_subagent_override(&body.role, &mut config.agent, &body.key);
    match removed {
        Ok(_) => match config.save_to_in(binding, path) {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(error) => refuse::save_refusal(refuse::SETTINGS_SAVE_FAILED, &error),
        },
        Err(RolesError::UnknownRole { role }) => unknown_role(&role),
        Err(RolesError::OverrideNotInUserConfig { key }) => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                refuse::ROLES_OVERRIDE_NOT_IN_USER_CONFIG,
                "that entry is not in the user config",
            )
            .with_param("key", key),
        ),
        Err(RolesError::Unreachable(error)) => {
            refuse::save_refusal(refuse::SETTINGS_SAVE_FAILED, &error)
        }
    }
}

fn unknown_role(role: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(refuse::ROLES_UNKNOWN, "no such role").with_param("role", role.to_owned()),
    )
}

fn model_unknown(model: &str) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(
            refuse::ROLES_MODEL_UNKNOWN,
            "no configured model matches that reference",
        )
        .with_param("model", model.to_owned()),
    )
}

fn read_failed() -> Response {
    refuse::http_error(StatusCode::INTERNAL_SERVER_ERROR, "roles could not be read")
}
