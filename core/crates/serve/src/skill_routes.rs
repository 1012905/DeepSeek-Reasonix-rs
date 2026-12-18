//! The skill surface: the catalogue read (Go `serve.skills`, registered at
//! `routes.go:100`), the activation switch (Go `serve/catalog.go` `skillEnabled`,
//! registered at `routes.go:101`), the removal route (Go `serve/skill_remove.go`)
//! and the update pair (Go `serve/skill_update.go`, `routes.go:103`). Only removal
//! asks for host reach in Go; an update replaces a copy the listing already
//! showed, so the pair carries the launch token every mutation needs and nothing
//! more.
//!
//! Nothing here re-projects the running session. Go's comment at
//! `catalog.go:188-191` promises the flip is live in the session; this build has
//! no skill-catalogue invalidation behind the write, so `restartRequired` is the
//! literal the ledger records, not a claim that the next turn changed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as UrlPath, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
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

/// The skill family's five mounted verbs. The update pair carries the skill name
/// as a path segment, as Go registers it (`routes.go:103`), because the plan and
/// the apply address one installed copy and nothing else.
pub(crate) fn skill_routes(home: PathBuf, root: String, binding: RootEnv) -> Router {
    Router::new()
        .route("/skills", get(skill_catalogue).fallback(wrong_method))
        .route(
            "/skills/enabled",
            post(skill_enabled).fallback(wrong_method),
        )
        .route("/skills/remove", post(skill_remove).fallback(wrong_method))
        .route(
            "/skills/{name}/update/plan",
            post(skill_update_plan).fallback(wrong_method),
        )
        .route(
            "/skills/{name}/update/apply",
            post(skill_update_apply).fallback(wrong_method),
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

/// Go `serve.skills` (catalog.go:106-157): every discoverable skill, disabled
/// ones included, plus the session-wide discovery switch. Go also carries
/// `scope`, the capability-scope view of which project is answering; no Rust
/// producer of that view exists yet, so the field is absent rather than invented
/// — the shell declares it optional.
async fn skill_catalogue(State(state): State<SkillState>, request: Request) -> Response {
    let asked = request
        .uri()
        .query()
        .and_then(|query| crate::auth::query_param(query, "root"))
        .unwrap_or_default();
    let asked = asked.trim().to_owned();
    if !asked.is_empty() && asked != state.root {
        return refuse::unknown_project(&asked);
    }
    match tokio::task::spawn_blocking(move || catalogue_blocking(&state)).await {
        Ok(response) => response,
        Err(error) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                refuse::ACTIVATION_UNAVAILABLE,
                format!("the listing task ended: {error}"),
            ),
        ),
    }
}

fn catalogue_blocking(state: &SkillState) -> Response {
    let sources = reasonix_ext::skill::SkillSources::load(&state.home);
    let skills = all_skill_store(state).entries(&sources);
    write_json(&json!({
        "implicit": !loaded(state).skills.disable_implicit_invocation,
        "skills": skills,
    }))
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
    let key = skill_name_key(name);
    !loaded(state)
        .skills
        .disabled_skills
        .iter()
        .any(|row| skill_name_key(row) == key)
}

// ---------------------------------------------------------------------------
// POST /skills/remove (skill_remove.go:22-68)
// ---------------------------------------------------------------------------

/// Go `skillRemove`'s body: `name`, `scope`, `path` are the listing's own words
/// and all three are required; `root` is optional and names another project.
#[derive(Debug, Default, Deserialize)]
struct RemoveBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    root: String,
}

async fn skill_remove(State(state): State<SkillState>, request: Request) -> Response {
    // Go's bare `hostReach` at skill_remove.go:23 runs before the body is read:
    // deleting a file on this machine is the window's alone, and the route is in
    // neither reach table, so nothing else enforces it.
    if !crate::reach::host_reach(&request) {
        return crate::reach::device_host_only();
    }
    let body: RemoveBody = match refuse::read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    match tokio::task::spawn_blocking(move || remove_blocking(&state, body)).await {
        Ok(response) => response,
        Err(error) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                refuse::ACTIVATION_UNAVAILABLE,
                format!("the removal task ended: {error}"),
            ),
        ),
    }
}

fn remove_blocking(state: &SkillState, body: RemoveBody) -> Response {
    let name = body.name.trim().to_owned();
    let scope = body.scope.trim().to_owned();
    let path = body.path.trim().to_owned();
    // Go reads these out of a map (skill_remove.go:38-43), so which missing field
    // it names when several are empty is unspecified; this order is the body's.
    for (field, value) in [("name", &name), ("scope", &scope), ("path", &path)] {
        if value.is_empty() {
            return refuse::missing_field(field);
        }
    }
    // The same lane as the switch: the capability-scope picker that resolves a
    // second open project is unported, so a stated root this runtime is not
    // opened on is refused rather than read as the open one.
    let asked = body.root.trim();
    if !asked.is_empty() && asked != state.root.as_str() {
        return refuse::unknown_project(asked);
    }
    match skill_store(state).remove(&name, &scope, &path) {
        // Go writes 204 with no body: there is nothing left to describe. The
        // activation row survives the delete, as it does in Go.
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => refuse::skill_removal(&error),
    }
}

// ---------------------------------------------------------------------------
// POST /skills/{name}/update/plan · /apply (skill_update.go:29-86)
// ---------------------------------------------------------------------------

/// Go `applySkillUpdate`'s body: the id of the plan the person was shown, and the
/// yes that lets an edited installed copy be replaced.
#[derive(Debug, Default, Deserialize)]
struct UpdateBody {
    #[serde(default, rename = "planId")]
    plan_id: String,
    #[serde(default, rename = "overwriteLocal")]
    overwrite_local: bool,
}

/// One skill's name off the route. A named struct, not `Path<String>`: the hub's
/// `/rt/{id}/{*rest}` dispatch leaves its own params in the map axum appends ours
/// to, and a scalar target counts every one of them.
#[derive(Debug, Deserialize)]
struct SkillPath {
    name: String,
}

/// An update reads both trees and the record, so it runs on the blocking thread
/// like every other route here that walks the home.
async fn skill_update_plan(
    State(state): State<SkillState>,
    UrlPath(SkillPath { name }): UrlPath<SkillPath>,
) -> Response {
    let name = name.trim().to_owned();
    let work = tokio::task::spawn_blocking(move || {
        reasonix_ext::skillupdate::Updater::new(state.home).plan(&name)
    })
    .await;
    match joined(work, "the plan") {
        Ok(plan) => write_json(&plan),
        Err(error) => refuse::skill_update(&error),
    }
}

async fn skill_update_apply(
    State(state): State<SkillState>,
    UrlPath(SkillPath { name }): UrlPath<SkillPath>,
    request: Request,
) -> Response {
    let body: UpdateBody = match refuse::read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    // Go's arm before the updater runs: an apply carries the plan it answers, so
    // a body that named none is not a stale plan, it is no request at all.
    if body.plan_id.trim().is_empty() {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                refuse::SKILLS_UPDATE_PLAN_REQUIRED,
                "an update applies the plan that was shown; planId is required",
            ),
        );
    }
    let name = name.trim().to_owned();
    let work = tokio::task::spawn_blocking(move || {
        reasonix_ext::skillupdate::Updater::new(state.home)
            .apply(&name, &body.plan_id, body.overwrite_local)
            .map(|_| name.clone())
    })
    .await;
    match joined(work, "the update") {
        // Go's `reloadError` arm is absent here on purpose: this host has no
        // extension-reload seam yet (`plugin_store.rs:49`), and the shell's
        // declared port for apply reads no body at all (`port/skill.ts:50-53`).
        Ok(name) => write_json(&json!({ "name": name, "updated": true })),
        Err(error) => refuse::skill_update(&error),
    }
}

fn joined<T>(
    work: Result<Result<T, reasonix_ext::skillupdate::Error>, tokio::task::JoinError>,
    what: &str,
) -> Result<T, reasonix_ext::skillupdate::Error> {
    match work {
        Ok(done) => done,
        Err(error) => Err(reasonix_ext::skillupdate::Error::Failed {
            cause: format!(": {what} task ended: {error}"),
        }),
    }
}

/// Go `config.ConventionDirs` (contract/config/paths.go:560): the folders a
/// project's skills may live under, lowest priority first as listed.
const CONVENTION_DIRS: [&str; 4] = [".reasonix", ".agents", ".agent", ".claude"];
/// Go `skill.SkillsDirname`.
const SKILLS_DIRNAME: &str = "skills";

/// The store `remove` reads, filtered by what the config hides (Go's writer-side
/// `SkillStore`, whose scan drops `skills.disabled_skills`).
fn skill_store(state: &SkillState) -> reasonix_ext::skill::SkillStore {
    let disabled = loaded(state).skills.disabled_skills;
    skill_store_with(state, &disabled)
}

/// The store the catalogue lists through. Go keeps a second store whose scan
/// ignores the hidden list (`allSkillStore`, boot/prompt.go) precisely so a
/// management surface can re-enable what the config hid; the activation answer
/// still reports the hidden skill as off, because `declared` reads the config.
fn all_skill_store(state: &SkillState) -> reasonix_ext::skill::SkillStore {
    skill_store_with(state, &[])
}

/// One root composition, over the roots Go's controller store walks
/// (`Store.roots`, skill.go:431-478): the project's convention dirs, the config's
/// custom paths — which the enabled plugin packages append to, so a package's
/// skill is discovered and then refused as not the user's — the Reasonix home's
/// skills dir, and the user home's convention dirs. `reasonix-ext` may not reach
/// `reasonix-config` (xtask/src/deps.rs:96), so the composition lives here.
fn skill_store_with(state: &SkillState, disabled: &[String]) -> reasonix_ext::skill::SkillStore {
    use reasonix_ext::skill::{SkillRoot, SkillScope};
    let mut config = loaded(state);
    let overlay =
        crate::boot::overlay_installed_packages_for_root(&mut config, &state.binding, &state.root);
    let excluded = canonical_set(&config.skills.excluded_paths);
    let mut roots: Vec<SkillRoot> = Vec::new();
    let mut add = |dir: PathBuf, scope: SkillScope, flat_marker: bool| {
        let spelled = dir.display().to_string();
        // An excluded root is dropped before it is ever walked (skill.go:466-470).
        if excluded.contains(&canonical(&spelled)) {
            return;
        }
        roots.push(SkillRoot {
            dir,
            scope,
            plugins: package_owners(&overlay, &spelled),
            flat_marker_required: flat_marker,
            force_subagent: package_agents(&overlay, &spelled),
        });
    };
    if !state.root.trim().is_empty() {
        for convention in CONVENTION_DIRS {
            add(
                Path::new(&state.root).join(convention).join(SKILLS_DIRNAME),
                SkillScope::Project,
                convention == ".claude",
            );
        }
    }
    for custom in config
        .skills
        .paths
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
    {
        add(PathBuf::from(custom), SkillScope::Custom, false);
    }
    add(state.home.join(SKILLS_DIRNAME), SkillScope::Global, false);
    if state.binding.pinned_home_dir().as_os_str().is_empty()
        && let Some(user_home) = reasonix_config::paths::user_home_dir_in(&state.binding.env)
    {
        let reasonix_home = canonical(&state.home.display().to_string());
        for convention in CONVENTION_DIRS {
            let dir = user_home.join(convention).join(SKILLS_DIRNAME);
            // Go skips a user-home root that *is* the Reasonix home: walking one
            // directory twice would list every skill inside it twice.
            if dir
                .parent()
                .is_some_and(|parent| canonical(&parent.display().to_string()) == reasonix_home)
            {
                continue;
            }
            add(dir, SkillScope::Global, convention == ".claude");
        }
    }
    let names: Vec<&str> = disabled.iter().map(|n| n.as_str()).collect();
    reasonix_ext::skill::SkillStore::new(reasonix_ext::skill::SkillStoreOptions {
        roots,
        max_depth: config.skills.max_depth.max(0) as usize,
        disabled: reasonix_ext::skill::static_disabled(&names),
        activations: activation_answer(state, &config),
    })
}

/// The activation record the switch writes, answered per skill through the same
/// store `enable_blocking` mutates, so a removal never reads a different list
/// from the one a switch governs.
fn activation_answer(
    state: &SkillState,
    config: &reasonix_config::Config,
) -> reasonix_ext::skill::Activations {
    use reasonix_ext::skill::Activation;
    let home = state.home.clone();
    let root = state.root.clone();
    let disabled: Vec<String> = config.skills.disabled_skills.clone();
    Arc::new(move |name: &str| {
        let key = skill_name_key(name);
        let stated = !disabled.iter().any(|row| skill_name_key(row) == key);
        let store = ActivationStore::new(&home);
        Activation {
            enabled: store.skill_enabled(name, &root, stated).unwrap_or(stated),
            switch_scope: store
                .skill_override_scope(name, &root)
                .ok()
                .flatten()
                .map(|scope| scope.as_str().to_owned())
                .unwrap_or_default(),
        }
    })
}

/// The packages owning one discovery directory, under either spelling: the
/// installer keys its overlay by the path it wrote, which can differ from the
/// joined one by a separator. A skill with an owner is never the user's to delete.
fn package_owners(
    overlay: &reasonix_config::plugin_packages::PackageOverlay,
    dir: &str,
) -> Vec<String> {
    owned_by(&overlay.skill_owners, dir)
}

fn package_agents(overlay: &reasonix_config::plugin_packages::PackageOverlay, dir: &str) -> bool {
    !owned_by(&overlay.agent_owners, dir).is_empty()
}

fn owned_by(owners: &BTreeMap<String, Vec<String>>, dir: &str) -> Vec<String> {
    let wanted = canonical(dir);
    let mut out: Vec<String> = Vec::new();
    for (owner, names) in owners {
        if canonical(owner) != wanted {
            continue;
        }
        for name in names {
            if !out.iter().any(|seen| seen == name) {
                out.push(name.clone());
            }
        }
    }
    out
}

/// The config layers this runtime resolves for its own root — the same read the
/// switch's `declared` answer uses, so the root list and the switch agree.
fn loaded(state: &SkillState) -> reasonix_config::Config {
    root_load::load_for_root_with_flags(
        &state.binding,
        Path::new(&state.root),
        LoadForRootOptions::default(),
        &FlagOverrides::default(),
    )
}

fn canonical(path: &str) -> String {
    reasonix_config::paths::clean_path(Path::new(path))
        .display()
        .to_string()
}

fn canonical_set(paths: &[String]) -> std::collections::HashSet<String> {
    paths.iter().map(|p| canonical(p)).collect()
}
