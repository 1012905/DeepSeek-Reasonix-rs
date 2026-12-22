//! The scheduled-runs board over HTTP (Go `internal/frontend/serve/
//! schedules.go`, mounted on the runtime mux at `routes.go:62`): the board,
//! the preview-then-create confirmation, the per-schedule verbs, and the
//! machine gate. Mounted per runtime so both faces answer, and the store is
//! opened per request exactly as Go's `OpenUserStore` does — the state root
//! and the user's `[schedule]` table can move between requests.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as PathArg, Query, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde::Deserialize;

use reasonix_agent::schedule::{DraftError, UserModels};
use reasonix_config::project_grants::ProjectGrantStore;
use reasonix_config::{Config, WorkspaceTrust};
use reasonix_session::hub::Hub;
use reasonix_session::schedules::{BoardFacts, ScheduleDraft, ScheduleError, Schedules};
use reasonix_state::schedule::{Error as StoreError, Model, Overrides, Store, resolve};

use crate::host_grants::{GrantField, HostGrants};
use crate::refuse::{
    self, Reason, SCHEDULE_BAD_TRIGGER, SCHEDULE_CONFIRMATION_REQUIRED, SCHEDULE_DIGEST_MISMATCH,
    SCHEDULE_EDITING_DISABLED, SCHEDULE_INTERVAL_TOO_SHORT, SCHEDULE_INVALID,
    SCHEDULE_LIMIT_REACHED, SCHEDULE_MODEL_UNCONFIGURED, SCHEDULE_NO_FOLDER, SCHEDULE_NOT_ACTIVE,
    SCHEDULE_NOT_FOUND, SCHEDULE_SAVE_FAILED, SCHEDULE_SCHEMA_READONLY, SCHEDULE_WORKSPACE_UNKNOWN,
    refuse_response,
};
use crate::router::write_json;

/// Go `http.MaxBytesReader(w, r.Body, 32<<10)` on both draft bodies.
const DRAFT_BODY_LIMIT: usize = 32 << 10;

/// The board's state root, the home the grant record lives in, and the user
/// file the model pins and the `[schedule]` ceilings are read from.
#[derive(Clone)]
struct ScheduleContext {
    schedules_dir: PathBuf,
    workspaces_path: PathBuf,
    runtime_root: String,
    home: PathBuf,
    config_path: PathBuf,
    binding: reasonix_config::RootEnv,
    grants: HostGrants,
}

/// Go `registerScheduleRoutes` (schedules.go:13-24): ten registrations on
/// nine path templates; each answers a wrong method with the typed 405 envelope.
pub(crate) fn schedule_routes(
    hub: &Hub,
    runtime_root: &str,
    home: PathBuf,
    config_path: PathBuf,
    binding: reasonix_config::RootEnv,
    grants: HostGrants,
) -> Router {
    let ctx = Arc::new(ScheduleContext {
        schedules_dir: hub.paths().state_root.join("schedules"),
        workspaces_path: hub.paths().workspaces_path(),
        runtime_root: runtime_root.to_owned(),
        home,
        config_path,
        binding,
        grants,
    });
    Router::new()
        .route(
            "/schedules",
            get(get_board).post(create_schedule).fallback(wrong_method),
        )
        .route("/schedules/result", get(get_result).fallback(wrong_method))
        .route(
            "/schedules/preview",
            post(preview_schedule).fallback(wrong_method),
        )
        .route(
            "/schedules/pause-all",
            post(pause_all).fallback(wrong_method),
        )
        .route(
            "/schedules/resume-all",
            post(resume_all).fallback(wrong_method),
        )
        .route(
            "/schedules/{schedule}/pause",
            post(one_pause).fallback(wrong_method),
        )
        .route(
            "/schedules/{schedule}/resume",
            post(one_resume).fallback(wrong_method),
        )
        .route(
            "/schedules/{schedule}/renew",
            post(one_renew).fallback(wrong_method),
        )
        .route(
            "/schedules/{schedule}/delete",
            post(one_delete).fallback(wrong_method),
        )
        .with_state(ctx)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// One schedule's id off the route. A named struct rather than `Path<String>`:
/// the hub's `/rt/{id}/{*rest}` dispatch leaves its own params in the map axum
/// appends ours to, and a scalar target counts every one of them. `{schedule}`
/// also keeps its name clear of the dispatch's `{id}`.
#[derive(Debug, Deserialize)]
struct SchedulePath {
    schedule: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ResultQuery {
    trigger: String,
}

/// Go's create body (schedules.go:78-81): the draft flat, plus the
/// confirmation token the preview handed back.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CreateBody {
    label: String,
    #[serde(rename = "everySec")]
    every_sec: i64,
    #[serde(rename = "atUnix")]
    at_unix: i64,
    workspace: String,
    prompt: String,
    model: String,
    confirm: String,
}

impl CreateBody {
    fn into_draft(self) -> (ScheduleDraft, String) {
        (
            ScheduleDraft {
                label: self.label,
                every_sec: self.every_sec,
                at_unix: self.at_unix,
                workspace: self.workspace,
                prompt: self.prompt,
                model: self.model,
            },
            self.confirm,
        )
    }
}

impl BoardFacts for ScheduleContext {
    fn workspace_root(&self) -> String {
        self.runtime_root.clone()
    }

    fn workspace_list_path(&self) -> Option<PathBuf> {
        Some(self.workspaces_path.clone())
    }

    fn is_folder_trusted(&self, path: &str) -> bool {
        ProjectGrantStore::new(&self.home).workspace_trust(path) == WorkspaceTrust::Trusted
    }

    fn workspace_trust(&self) -> String {
        ProjectGrantStore::new(&self.home)
            .workspace_trust(&self.runtime_root)
            .as_str()
            .to_owned()
    }

    fn trustable_folder(&self, path: &str) -> bool {
        reasonix_config::folder_grant_refusal(&self.binding, path).is_none()
    }
}

/// Go `scheduler.PinModel`'s config half: the user's own file answers for
/// every workspace, so a repository's config never moves the pin.
impl UserModels for ScheduleContext {
    fn default_reference(&self, _workspace: &str) -> Result<String, String> {
        Ok(Config::load_for_edit(&self.config_path)
            .default_model
            .trim()
            .to_owned())
    }

    fn resolve_reference(
        &self,
        _workspace: &str,
        reference: &str,
    ) -> Result<Option<Model>, String> {
        Ok(Config::load_for_edit(&self.config_path)
            .resolve_model(reference)
            .map(|entry| Model {
                provider: entry.name,
                model: entry.model,
                effort: String::new(),
            }))
    }
}

/// Go `scheduler.OpenUserStore`: open the machine store, read the user's
/// `[schedule]` table, and resolve against no project layer — a repository's
/// file never moves a ceiling. Every failure is the store's own identity and
/// reaches Go's `saveFailed` arm.
fn open_board(ctx: &ScheduleContext) -> Result<Schedules, ScheduleError> {
    let store = Store::open(&ctx.schedules_dir)?;
    let user = load_user_overrides(&ctx.config_path)?;
    let (policy, _ignored) = resolve(user, Overrides::default())?;
    let facts: Arc<dyn BoardFacts> = Arc::new(ctx.clone());
    let models: Arc<dyn UserModels> = Arc::new(ctx.clone());
    Ok(Schedules::new(store, policy, facts, models))
}

/// Go `schedule.LoadOverrides` (overrides.go): a missing file or table is no
/// overrides; a file over 1MiB, an unreadable one, and an unparsable one are
/// invalid policy, never defaults.
fn load_user_overrides(path: &Path) -> Result<Overrides, StoreError> {
    let raw = match read_capped(path) {
        Ok(None) => return Ok(Overrides::default()),
        Ok(Some(raw)) => raw,
        Err(detail) => return Err(StoreError::PolicyInvalid { detail }),
    };
    let doc: OverridesDoc = toml::from_str(&raw).map_err(|err| StoreError::PolicyInvalid {
        detail: format!("parse {}: {err}", path.display()),
    })?;
    let t = doc.schedule;
    Ok(Overrides {
        min_interval_minutes: t.min_interval_minutes,
        per_run_tokens: t.per_run_tokens,
        per_run_wall_seconds: t.per_run_wall_seconds,
        per_run_steps: t.per_run_steps,
        max_runs_per_schedule_day: t.max_runs_per_schedule_day,
        max_runs_global_day: t.max_runs_global_day,
        global_tokens_day: t.tokens_per_day,
        global_tokens_week: t.tokens_per_week,
        lifetime_tokens: t.lifetime_tokens,
        expiry_days: t.expiry_days,
        max_schedules: t.max_schedules,
        max_consecutive_fails: t.max_consecutive_failures,
        max_repeat_parks: t.max_repeat_parks,
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OverridesDoc {
    schedule: ScheduleTable,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ScheduleTable {
    min_interval_minutes: Option<i64>,
    per_run_tokens: Option<i64>,
    per_run_wall_seconds: Option<i64>,
    per_run_steps: Option<i64>,
    max_runs_per_schedule_day: Option<i64>,
    max_runs_global_day: Option<i64>,
    tokens_per_day: Option<i64>,
    tokens_per_week: Option<i64>,
    lifetime_tokens: Option<i64>,
    expiry_days: Option<i64>,
    max_schedules: Option<i64>,
    max_consecutive_failures: Option<i64>,
    max_repeat_parks: Option<i64>,
}

/// Go `readLimited`: at most 1MiB+1 bytes, and the one past the cap is a
/// refusal to parse rather than a truncated read.
fn read_capped(path: &Path) -> Result<Option<String>, String> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("read {}: {err}", path.display())),
    };
    let mut buf = Vec::new();
    use std::io::Read as _;
    match file
        .by_ref()
        .take(1 << 20)
        .read_to_end(&mut buf)
        .and_then(|_| {
            let mut probe = [0u8; 1];
            file.read(&mut probe)
        }) {
        Ok(n) if n > 0 => Err(format!(
            "read {}: configuration file is too large",
            path.display()
        )),
        Ok(_) => String::from_utf8(buf)
            .map(Some)
            .map_err(|err| format!("read {}: {err}", path.display())),
        Err(err) => Err(format!("read {}: {err}", path.display())),
    }
}

/// Run `f` on a freshly opened board. The store and the trust reads are file
/// I/O, so the whole build stays off the async workers.
#[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
async fn on_board<T, F>(ctx: Arc<ScheduleContext>, f: F) -> Result<T, Response>
where
    T: Send + 'static,
    F: FnOnce(Schedules) -> Result<T, ScheduleError> + Send + 'static,
{
    let outcome = tokio::task::spawn_blocking(move || f(open_board(&ctx)?)).await;
    match outcome {
        Ok(result) => result.map_err(|err| refuse_schedule(&err)),
        Err(_) => Err(refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(
                SCHEDULE_SAVE_FAILED,
                "the schedules machine was lost mid-request",
            ),
        )),
    }
}

/// Go `refuseSchedule` (schedules.go:138-165): every cause keeps its own code
/// and sentence; anything else is a save failure carrying the cause, as Go's
/// `saveFailed` sends it.
fn refuse_schedule(err: &ScheduleError) -> Response {
    let typed = |status: StatusCode, code: &'static str, message: &str| {
        refuse_response(status, &Reason::new(code, message))
    };
    match err {
        ScheduleError::Store(StoreError::NotFound | StoreError::ResultNotFound) => typed(
            StatusCode::NOT_FOUND,
            SCHEDULE_NOT_FOUND,
            "no such schedule or result",
        ),
        ScheduleError::ConfirmMismatch => typed(
            StatusCode::CONFLICT,
            SCHEDULE_DIGEST_MISMATCH,
            "what is being created is not what was previewed",
        ),
        ScheduleError::Store(StoreError::IntervalBelowFloor { .. }) => typed(
            StatusCode::BAD_REQUEST,
            SCHEDULE_INTERVAL_TOO_SHORT,
            "the interval is under the minimum",
        ),
        ScheduleError::Store(StoreError::TooMany { .. }) => typed(
            StatusCode::CONFLICT,
            SCHEDULE_LIMIT_REACHED,
            "the schedule limit is reached",
        ),
        ScheduleError::Draft(DraftError::Trigger) => typed(
            StatusCode::BAD_REQUEST,
            SCHEDULE_BAD_TRIGGER,
            "give exactly one of an interval and a time",
        ),
        ScheduleError::Draft(DraftError::FolderUnknown) => typed(
            StatusCode::BAD_REQUEST,
            SCHEDULE_WORKSPACE_UNKNOWN,
            "the folder is not a trusted project",
        ),
        ScheduleError::Draft(DraftError::Workspace { .. }) => typed(
            StatusCode::BAD_REQUEST,
            SCHEDULE_NO_FOLDER,
            "the folder does not exist",
        ),
        ScheduleError::Draft(DraftError::Model { .. }) => typed(
            StatusCode::BAD_REQUEST,
            SCHEDULE_MODEL_UNCONFIGURED,
            "the model is not configured",
        ),
        ScheduleError::Store(StoreError::Invalid { .. }) => typed(
            StatusCode::BAD_REQUEST,
            SCHEDULE_INVALID,
            "the schedule is not valid",
        ),
        ScheduleError::Store(StoreError::SchemaReadonly) => typed(
            StatusCode::CONFLICT,
            SCHEDULE_SCHEMA_READONLY,
            "the schedules were written by a newer version and are read-only here",
        ),
        ScheduleError::Store(StoreError::NotActive { .. } | StoreError::Expired) => typed(
            StatusCode::CONFLICT,
            SCHEDULE_NOT_ACTIVE,
            "the schedule is not active",
        ),
        ScheduleError::Store(other) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(SCHEDULE_SAVE_FAILED, other.to_string()),
        ),
    }
}

/// Go `s.schedules` (schedules.go:38-44), and the answer every mutation ends with.
async fn render_board(ctx: Arc<ScheduleContext>) -> Response {
    match on_board(ctx, |board| board.board()).await {
        Ok(board) => write_json(&board),
        Err(refusal) => refusal,
    }
}

async fn get_board(State(ctx): State<Arc<ScheduleContext>>) -> Response {
    render_board(ctx).await
}

/// Go `s.scheduleResult` (schedules.go:46-58): an empty trigger is the missing
/// field, never a store read.
async fn get_result(
    State(ctx): State<Arc<ScheduleContext>>,
    Query(query): Query<ResultQuery>,
) -> Response {
    if query.trigger.is_empty() {
        return refuse::missing_field("trigger");
    }
    match on_board(ctx, move |board| board.result(&query.trigger)).await {
        Ok(result) => write_json(&result),
        Err(refusal) => refusal,
    }
}

/// Go `s.previewSchedule` (schedules.go:60-72).
async fn preview_schedule(State(ctx): State<Arc<ScheduleContext>>, request: Request) -> Response {
    let draft: ScheduleDraft = match refuse::read_lenient_bounded(request, DRAFT_BODY_LIMIT).await {
        Ok(draft) => draft,
        Err(refusal) => return refusal,
    };
    match on_board(ctx, move |board| board.preview(&draft)).await {
        Ok(preview) => write_json(&preview),
        Err(refusal) => refusal,
    }
}

/// Go `s.createSchedule` (schedules.go:74-96): the grant gate ran in the
/// middleware table; an unstated confirmation is refused before the board is
/// opened; success answers the created schedule, not the board.
async fn create_schedule(State(ctx): State<Arc<ScheduleContext>>, request: Request) -> Response {
    let body: CreateBody = match refuse::read_lenient_bounded(request, DRAFT_BODY_LIMIT).await {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    if body.confirm.is_empty() {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                SCHEDULE_CONFIRMATION_REQUIRED,
                "a schedule is created only from a preview the person confirmed",
            ),
        );
    }
    let (draft, confirm) = body.into_draft();
    match on_board(ctx, move |board| board.create(&draft, &confirm)).await {
        Ok(view) => write_json(&view),
        Err(refusal) => refusal,
    }
}

/// Go `s.scheduleSwitch` (schedules.go:98-109): resume-all rides the grant
/// table, pause-all stays open to any reader, and both answer the board.
async fn set_all(ctx: Arc<ScheduleContext>, paused: bool) -> Response {
    match on_board(ctx.clone(), move |board| {
        board.set_paused_all(paused).map(|()| board)
    })
    .await
    {
        Ok(board) => match board.board() {
            Ok(view) => write_json(&view),
            Err(err) => refuse_schedule(&err),
        },
        Err(refusal) => refusal,
    }
}

async fn pause_all(State(ctx): State<Arc<ScheduleContext>>) -> Response {
    set_all(ctx, true).await
}

async fn resume_all(State(ctx): State<Arc<ScheduleContext>>) -> Response {
    set_all(ctx, false).await
}

/// Go `s.allowSchedules` inside `scheduleOne` for the verbs that widen
/// unattended spending. The path is parameterized, so the `host_grants` table
/// cannot name it and the check rides the handler.
fn allow_schedules(ctx: &ScheduleContext, request: &Request) -> Option<Response> {
    if ctx.grants.at(request).allows(GrantField::ProviderEdit) {
        return None;
    }
    Some(refuse_response(
        StatusCode::FORBIDDEN,
        &Reason::new(
            SCHEDULE_EDITING_DISABLED,
            "scheduled runs are not editable by this client",
        ),
    ))
}

/// Go `s.scheduleOne(verb)` (schedules.go:111-134): the verb runs, and the
/// answer is the re-rendered board.
async fn mutate_and_render<F>(ctx: Arc<ScheduleContext>, verb: F) -> Response
where
    F: FnOnce(&Schedules) -> Result<(), ScheduleError> + Send + 'static,
{
    match on_board(ctx.clone(), move |board| verb(&board).map(|()| board)).await {
        Ok(board) => match board.board() {
            Ok(view) => write_json(&view),
            Err(err) => refuse_schedule(&err),
        },
        Err(refusal) => refusal,
    }
}

async fn one_pause(
    State(ctx): State<Arc<ScheduleContext>>,
    PathArg(sp): PathArg<SchedulePath>,
) -> Response {
    mutate_and_render(ctx, move |board| board.pause(&sp.schedule)).await
}

async fn one_resume(
    State(ctx): State<Arc<ScheduleContext>>,
    PathArg(sp): PathArg<SchedulePath>,
    request: Request,
) -> Response {
    if let Some(refusal) = allow_schedules(&ctx, &request) {
        return refusal;
    }
    mutate_and_render(ctx, move |board| board.resume(&sp.schedule)).await
}

async fn one_renew(
    State(ctx): State<Arc<ScheduleContext>>,
    PathArg(sp): PathArg<SchedulePath>,
    request: Request,
) -> Response {
    if let Some(refusal) = allow_schedules(&ctx, &request) {
        return refusal;
    }
    mutate_and_render(ctx, move |board| board.renew(&sp.schedule)).await
}

async fn one_delete(
    State(ctx): State<Arc<ScheduleContext>>,
    PathArg(sp): PathArg<SchedulePath>,
) -> Response {
    mutate_and_render(ctx, move |board| board.delete(&sp.schedule)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn envelope(response: Response) -> serde_json::Value {
        let raw = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .expect("the refusal body reads");
        serde_json::from_slice(&raw).expect("refusals are JSON")
    }

    /// Every Go `refuseSchedule` arm keeps its own code, status, and sentence,
    /// including the arm the HTTP surface cannot reach: the folders listing
    /// stats every candidate, so a gone folder reads as unknown before the
    /// draft's own folder check.
    #[tokio::test]
    async fn every_refusal_cause_carries_its_own_identity() {
        let cases: Vec<(ScheduleError, &str, u16, &str)> = vec![
            (
                ScheduleError::Store(StoreError::NotFound),
                "schedule.not_found",
                404,
                "no such schedule or result",
            ),
            (
                ScheduleError::Store(StoreError::ResultNotFound),
                "schedule.not_found",
                404,
                "no such schedule or result",
            ),
            (
                ScheduleError::ConfirmMismatch,
                "schedule.digest_mismatch",
                409,
                "what is being created is not what was previewed",
            ),
            (
                ScheduleError::Store(StoreError::IntervalBelowFloor { detail: "x".into() }),
                "schedule.interval_too_short",
                400,
                "the interval is under the minimum",
            ),
            (
                ScheduleError::Store(StoreError::TooMany { limit: 8 }),
                "schedule.limit_reached",
                409,
                "the schedule limit is reached",
            ),
            (
                ScheduleError::Draft(DraftError::Trigger),
                "schedule.bad_trigger",
                400,
                "give exactly one of an interval and a time",
            ),
            (
                ScheduleError::Draft(DraftError::FolderUnknown),
                "schedule.workspace_unknown",
                400,
                "the folder is not a trusted project",
            ),
            (
                ScheduleError::Draft(DraftError::Workspace {
                    folder: "gone".into(),
                }),
                "schedule.no_folder",
                400,
                "the folder does not exist",
            ),
            (
                ScheduleError::Draft(DraftError::Model { reason: "x".into() }),
                "schedule.model_unconfigured",
                400,
                "the model is not configured",
            ),
            (
                ScheduleError::Store(StoreError::Invalid { detail: "x".into() }),
                "schedule.invalid",
                400,
                "the schedule is not valid",
            ),
            (
                ScheduleError::Store(StoreError::SchemaReadonly),
                "schedule.schema_readonly",
                409,
                "the schedules were written by a newer version and are read-only here",
            ),
            (
                ScheduleError::Store(StoreError::NotActive {
                    status: reasonix_state::schedule::Status::literal("active"),
                }),
                "schedule.not_active",
                409,
                "the schedule is not active",
            ),
            (
                ScheduleError::Store(StoreError::Expired),
                "schedule.not_active",
                409,
                "the schedule is not active",
            ),
        ];
        for (err, code, status, message) in cases {
            assert_eq!(err.wire_code(), code, "serve and the board agree");
            let response = refuse_schedule(&err);
            assert_eq!(response.status().as_u16(), status, "{code}");
            let body = envelope(response).await;
            assert_eq!(body["code"], code, "{code}");
            assert_eq!(body["error"], message, "{code}");
        }
    }

    /// Go's default arm is `saveFailed`: the cause rides both slots.
    #[tokio::test]
    async fn an_unlisted_store_failure_saves_failed_with_the_cause() {
        let response = refuse_schedule(&ScheduleError::Store(StoreError::Concurrency));
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = envelope(response).await;
        assert_eq!(body["code"], "schedule.save_failed", "{body}");
        assert_eq!(body["error"], body["params"]["detail"], "{body}");
    }

    /// The two refusals Go speaks outside `refuseSchedule`.
    #[test]
    fn the_grant_and_confirmation_sites_keep_their_go_wording() {
        assert_eq!(
            Reason::new(
                SCHEDULE_EDITING_DISABLED,
                "scheduled runs are not editable by this client",
            )
            .code,
            "schedule.editing_disabled"
        );
        assert_eq!(
            SCHEDULE_CONFIRMATION_REQUIRED,
            "schedule.confirmation_required"
        );
    }
}
