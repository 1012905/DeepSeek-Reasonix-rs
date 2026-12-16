//! The skill switch write side (Go `serve/catalog.go` `skillEnabled`, registered
//! at `routes.go:101`): one durable row in the activation store, read back
//! through the same `ActivationStore` the resolver uses.
//!
//! Nothing here re-projects the running session. Go's comment at
//! `catalog.go:188-191` promises the flip is live in the session; this build has
//! no skill-catalogue invalidation behind the write, so `restartRequired` is the
//! literal the ledger records, not a claim that the next turn changed.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use serde::Deserialize;
use serde_json::json;

use reasonix_config::RootEnv;
use reasonix_config::capability_activation::{ActivationScope, ActivationStore};
use reasonix_config::root_load::LoadForRootOptions;
use reasonix_config::{FlagOverrides, root_load};
use reasonix_contract::skill_name::skill_name_key;

use crate::refuse::{self, Reason, refuse_response};
use crate::router::write_json;

/// Go's own body cap on this handler is absent; the shared read bound keeps a
/// lying Content-Length from allocating first.
const BODY_LIMIT: usize = 64 << 10;

/// Go `skillEnabled`'s body. Every field is optional: an absent `enabled` is the
/// zero bool, as Go's decode leaves it, and an absent `scope` reads as project.
#[derive(Debug, Default, Deserialize)]
struct EnabledBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    root: String,
}

/// The store's home and the workspace whose layer a project row is written
/// under, both stated by the runtime the route is mounted for.
#[derive(Clone)]
struct SkillState {
    home: PathBuf,
    root: String,
    binding: RootEnv,
}

/// The skill family's one mounted verb. Go registers `/skills` reads and the
/// remove/update arms beside it; those slices have not landed.
pub(crate) fn skill_routes(home: PathBuf, root: String, binding: RootEnv) -> Router {
    Router::new()
        .route(
            "/skills/enabled",
            post(skill_enabled).fallback(wrong_method),
        )
        .with_state(SkillState {
            home,
            root,
            binding,
        })
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

async fn skill_enabled(State(state): State<SkillState>, request: Request) -> Response {
    // Go's `err := Decode(..) || TrimSpace(Name)==""` answers one refusal for a
    // body that did not read and a body that named nothing, so both collapse.
    let body: EnabledBody = match refuse::read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(_) => return refuse::missing_field("name"),
    };
    match tokio::task::spawn_blocking(move || enable_blocking(&state, body)).await {
        Ok(response) => response,
        Err(error) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                refuse::ACTIVATION_UNAVAILABLE,
                format!("the switch task ended: {error}"),
            ),
        ),
    }
}

fn enable_blocking(state: &SkillState, body: EnabledBody) -> Response {
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return refuse::missing_field("name");
    }
    // The store keys every skill row through `skill_name_key`, so a name it
    // rejects would write nothing and still answer 200. Go refuses it in
    // `canonicalSkillName` (skill.go:326-333) against the loaded registry.
    if skill_name_key(&name).is_empty() {
        return refuse::not_found("skill", &name);
    }
    let scope = activation_scope(&body.scope);
    let asked = body.root.trim();
    // Go's other-root arm moves the switch under a project the picker names
    // (`catalog.go:210-217`). The capability-scope registry that resolves that
    // name is not ported, so nothing here can tell a second open project from
    // a path that is not one: both answer as a project this server cannot see.
    if !asked.is_empty() && asked != state.root.as_str() {
        return refuse::unknown_project(asked);
    }
    let store = ActivationStore::new(&state.home);
    if body.clear {
        if let Err(error) = store.clear_skill(&name, &state.root, scope) {
            return refuse::activation_refusal(&error);
        }
        let enabled = match store.skill_enabled(&name, &state.root, declared(state, &name)) {
            Ok(enabled) => enabled,
            Err(error) => return refuse::activation_refusal(&error),
        };
        return write_json(&json!({
            "enabled": enabled,
            "cleared": true,
            "restartRequired": false,
        }));
    }
    if let Err(error) = store.set_skill_enabled(&name, &state.root, scope, body.enabled) {
        return refuse::activation_refusal(&error);
    }
    write_json(&json!({
        "enabled": body.enabled,
        "scope": scope.as_str(),
        "restartRequired": false,
    }))
}

/// Go `activationScope` (catalog.go:240-245): project is the default, and only
/// the word `global`, in any case, asks for the layer above every project.
fn activation_scope(raw: &str) -> ActivationScope {
    if raw.trim().eq_ignore_ascii_case("global") {
        ActivationScope::Global
    } else {
        ActivationScope::Project
    }
}

/// What the skill asks for when no override governs it — Go's `declared` in
/// `SkillActivation` (skill.go:277-290), which is the config's own
/// `skills.disabled_skills` list read the way the switch writes it.
fn declared(state: &SkillState, name: &str) -> bool {
    let config = root_load::load_for_root_with_flags(
        &state.binding,
        Path::new(&state.root),
        LoadForRootOptions::default(),
        &FlagOverrides::default(),
    );
    let key = skill_name_key(name);
    !config
        .skills
        .disabled_skills
        .iter()
        .any(|row| skill_name_key(row) == key)
}
