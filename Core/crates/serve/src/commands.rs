//! The turn-command routes of one runtime (Go serve.go's command endpoints
//! over `Server.routes()`, http.md §7): submit admits a turn against the
//! published runtime's controller, cancel aborts the in-flight one, and the
//! verbs whose machines are not in this build answer the typed refusal —
//! never a faked 204 (docs/contract.md §3's trim principle).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use reasonix_session::rewind::{RewindCommitRefusal, RewindPrepareRefusal};
use reasonix_session::turns::{ResumeTranscriptError, TurnController};
use reasonix_state::checkpoint::{ConflictResolution, RewindPlan, RewindScope};
use reasonix_state::sessionstore::eventlog::replay::ReplayError;
use reasonix_state::sessionstore::session::LoadError;

use crate::refuse::{Reason, refuse_response};

/// What the submit path reaches beyond the controller. The three rebuild verbs
/// Go intercepts at the HTTP handler (`settings_commands.go:14`) share their
/// writes with the mounted routes, so the mount carries the same handles those
/// routes read: the user config target and the extension reloader.
#[derive(Clone)]
pub(crate) struct SubmitTarget {
    pub(crate) ctrl: Option<Arc<TurnController>>,
    pub(crate) appearance: Arc<crate::appearance::AppearanceRuntime>,
    pub(crate) plugins: Arc<crate::plugin_store::PluginRuntime>,
}

impl axum::extract::FromRef<SubmitTarget> for Option<Arc<TurnController>> {
    fn from_ref(target: &SubmitTarget) -> Self {
        target.ctrl.clone()
    }
}

/// The per-runtime command verbs (Go routes.go:29, 46-47, 63, 71-72, 82),
/// mounted under a runtime's prefix by the hub router's dispatch. The
/// controller is `None` for a host-adopted runtime whose write side is the
/// host's own.
pub(crate) fn command_routes(target: SubmitTarget) -> axum::Router {
    axum::Router::new()
        .route(
            "/submit",
            axum::routing::post(runtime_submit).fallback(wrong_method),
        )
        .route(
            "/cancel",
            axum::routing::post(runtime_cancel).fallback(wrong_method),
        )
        .route(
            "/new",
            axum::routing::post(runtime_new).fallback(wrong_method),
        )
        .route(
            "/approve",
            axum::routing::post(runtime_approve).fallback(wrong_method),
        )
        .route(
            "/answer",
            axum::routing::post(runtime_answer).fallback(wrong_method),
        )
        .route(
            "/goal",
            axum::routing::post(runtime_goal).fallback(wrong_method),
        )
        .route(
            "/rewind/commit",
            axum::routing::post(runtime_rewind_commit).fallback(wrong_method),
        )
        .route(
            "/rewind/undo",
            axum::routing::get(runtime_rewind_available_undo)
                .post(runtime_rewind_undo)
                .fallback(wrong_method),
        )
        .route(
            "/rewind/prepare",
            axum::routing::post(runtime_rewind_prepare).fallback(wrong_method),
        )
        .route(
            "/resume",
            axum::routing::post(runtime_resume).fallback(wrong_method),
        )
        .route(
            "/rewind/file/prepare",
            axum::routing::post(runtime_file_revert_prepare).fallback(wrong_method),
        )
        .route(
            "/rewind/file/commit",
            axum::routing::post(runtime_file_revert_commit).fallback(wrong_method),
        )
        .with_state(target)
}

/// The target of the two verbs that copy this runtime's transcript into its own
/// folder (Go routes.go:65-66): the controller supplies the folder, label, model
/// and role the copy inherits, and the pane's bind lock is what Go holds as
/// `bindMu` across either one.
#[derive(Clone)]
pub(crate) struct ForkTarget {
    pub(crate) ctrl: Option<Arc<TurnController>>,
    pub(crate) worktrees: Arc<crate::workspace_prepare::Worktrees>,
    pub(crate) runtime: String,
}

/// The two transcript-copying verbs, mounted beside the other turn commands
/// because their state is the pane's, not just the controller's.
pub(crate) fn fork_routes(target: ForkTarget) -> axum::Router {
    axum::Router::new()
        .route(
            "/session/tail",
            axum::routing::post(runtime_session_tail).fallback(wrong_method),
        )
        .route(
            "/branch/at",
            axum::routing::post(runtime_branch_at).fallback(wrong_method),
        )
        .with_state(target)
}

async fn wrong_method() -> impl IntoResponse {
    crate::refuse::method_not_allowed()
}

/// POST /submit's body (serve.go:421): the composer line plus the
/// turn-shaping fields. Go decodes with a plain `json.Decoder` here —
/// unknown fields ride through (the strict 64KiB/unknown-fields decode is
/// per-route, and submit is not one of its callers) and any decode failure
/// answers `missing_field` with the empty-input case.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SubmitBody {
    input: String,
    /// The structured-output request for this turn (`""` or `json_object`).
    format: String,
    /// Skill chips: `"/name args"` entries carried beside the line.
    invocations: Vec<serde_json::Value>,
    /// Parsed for shape parity; the notice-instead-of-turn machine behind it
    /// is unported, and the field alone changes nothing here.
    #[serde(rename = "refuseUnknownSlash")]
    #[allow(dead_code)]
    refuse_unknown_slash: bool,
    /// Parsed for shape parity; `!` commands are refused at the transport
    /// boundary before this flag could matter (see `runtime_submit`).
    #[serde(rename = "localShell")]
    #[allow(dead_code)]
    local_shell: bool,
}

use reasonix_agent::approval::{AskAnswer, DecisionInput};

/// POST /approve's body (serve.go:507-520): the decision fields are the
/// typed input a gate prompt is answered with.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ApproveBody {
    id: String,
    allow: bool,
    session: bool,
    persist: bool,
}

/// POST /answer's body (serve.go `answer`): an id and the wire answers to
/// the questions an `ask_request` put to the frontend.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AnswerBody {
    id: String,
    answers: Vec<AskAnswer>,
}

/// POST /rewind/commit's body (serve `rewind.go:48`): the prepared plan id.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RewindCommitBody {
    #[serde(rename = "planId")]
    plan_id: String,
}

/// POST /rewind/undo's body (serve `rewind.go:73-75`): the transaction a
/// committed rewind returned.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RewindUndoBody {
    #[serde(rename = "transactionId")]
    transaction_id: String,
}

/// POST /rewind/prepare's body (serve `rewind.go:29-32`). `turn` is an `Option`
/// because Go's decoder reads a JSON null as the zero turn, which a bare
/// `i64` would refuse.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RewindPrepareBody {
    turn: Option<i64>,
    scope: String,
}

/// POST /resume's body (serve `resume.go:30`): the transcript to load.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ResumeBody {
    path: String,
}

/// POST /rewind/file/prepare's body (serve `rewind.go:96`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FileRevertPrepareBody {
    path: String,
}

/// POST /rewind/file/commit's body (serve `rewind.go:114-116`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FileRevertCommitBody {
    #[serde(rename = "planId")]
    plan_id: String,
    resolution: String,
}

/// Go `rewindScope` (rewind.go:18-26): an unknown or absent name means `both`,
/// the fold the single-shot endpoint has always made — never a refusal.
fn rewind_scope(name: &str) -> RewindScope {
    match name {
        "code" => RewindScope::Code,
        "conversation" => RewindScope::Conversation,
        _ => RewindScope::Both,
    }
}

/// The prepare envelope (Go `rewind.go:42-45`): the plan embedded, so its
/// fields stay at the top level, plus the one key the plan itself does not
/// carry. `/rewind/file/prepare` answers the bare plan and must not gain this.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RewindPrepareResponse {
    #[serde(flatten)]
    plan: RewindPlan,
    requires_confirmation: bool,
}

/// Reads the first JSON value out of the body, tolerating unknown fields and
/// trailing bytes exactly as Go's single `Decode` does. `None` is any decode
/// failure — the command routes fold every one into the missing-field shape.
fn parse_body<T: serde::de::DeserializeOwned>(raw: &[u8]) -> Option<T> {
    let mut de = serde_json::Deserializer::from_slice(raw);
    serde_ignored::deserialize(&mut de, |_| {}).ok()
}

/// The route exists, the machine does not, and a fake success would lie
/// about work nobody did. The catch-all `http.Error` shape is what the
/// sibling refusals (open, close) answer with.
fn not_in_this_build(message: &str) -> Response {
    crate::refuse::http_error(StatusCode::INTERNAL_SERVER_ERROR, message)
}

/// Go `s.submit` (serve.go:417-500): 202 Accepted — output arrives on the
/// event stream; a turn in flight answers 409 `busy.session_running`; a `!`
/// line off a socket answers 403 `shell.unavailable_over_http`. Admission is
/// synchronous and the turn is spawned, so the response never waits on the
/// model and a racing submit is refused by the controller's own swap.
pub(crate) async fn runtime_submit(
    State(target): State<SubmitTarget>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = target.ctrl.clone() else {
        return not_in_this_build("turn control is not part of this build");
    };
    // Go reads the first JSON value straight off the stream; the bounded
    // read stands in for that (the composer's lines are small — the strict
    // decode's cap bounds this route too).
    let in_process = crate::inprocess::from_in_process(&request);
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("input"),
    };
    let body: SubmitBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("input"),
    };
    if body.input.is_empty() && body.invocations.is_empty() {
        return crate::refuse::missing_field("input");
    }
    match body.format.trim() {
        "" => {}
        // The binding is the agent's response-format machine (Go
        // `WithResponseFormat`); unported here, and prose in place of the
        // JSON the client asked for is a faked success.
        "json_object" => {
            return not_in_this_build("structured output is not part of this build");
        }
        _ => return crate::refuse::bad_value("format", &["json_object"]),
    }
    if !body.invocations.is_empty() {
        // Go submits the chip line through the durable inbox so the chips
        // travel beside the text; neither machine is here, and dropping
        // chips silently is not an admission.
        return not_in_this_build("chip submission is not part of this build");
    }
    let trimmed = body.input.trim_start();
    if trimmed.starts_with('!') && !in_process {
        // A `!` command runs unconfined, which is a grant only a frontend in
        // the kernel's own process holds (Go `refuseNetworkShell`). The mark is
        // a transport extension, so localShell and every header a socket client
        // can send say nothing here.
        return refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(
                crate::refuse::SHELL_UNAVAILABLE,
                "shell commands are unavailable over HTTP",
            ),
        );
    }
    if trimmed.starts_with('!') {
        return not_in_this_build("shell execution is not part of this build");
    }
    if trimmed.starts_with('/') {
        return crate::management::submit(&target, trimmed).await;
    }
    if !ctrl.provider_configured() {
        // Go refuses at the turn boundary with 409 `provider.none_configured`;
        // admitting the turn would answer 202 for a request that cannot run.
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                reasonix_session::unconfigured::NO_PROVIDER_CODE,
                "no model source is configured for this runtime",
            ),
        );
    }
    if !ctrl.try_admit() {
        return crate::refuse::session_busy();
    }
    let input = body.input;
    tokio::spawn(async move {
        ctrl.run_admitted(&input).await;
    });
    StatusCode::ACCEPTED.into_response()
}

/// Go `s.cancel` (serve.go:502-505): 204, the in-flight turn aborts at its
/// next await point. Cancelling with no turn running is a no-op, as there.
pub(crate) async fn runtime_cancel(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    if let Some(ctrl) = ctrl {
        ctrl.cancel();
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Go `s.newSession` (serve.go:522-538): the controller's session machine
/// and the lease rebind are one entry point there; not ported, and a fake
/// 204 would claim a fresh transcript nothing wrote.
pub(crate) async fn runtime_new(State(_ctrl): State<Option<Arc<TurnController>>>) -> Response {
    not_in_this_build("session reset is not part of this build")
}

/// Go `s.approve` (serve.go:507-520): the body shape is checked first (a
/// decode failure or an empty id answers `missing_field`), then the decision
/// reaches the controller's pending prompt. Unknown or expired ids are
/// ignored there (Go: `Approve`), so the route still answers 204 — a client
/// that answers twice learns nothing from a second failure, and a faked
/// success here would lie about a decision nobody recorded.
pub(crate) async fn runtime_approve(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("id"),
    };
    let body: ApproveBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("id"),
    };
    if body.id.is_empty() {
        return crate::refuse::missing_field("id");
    }
    if let Some(ctrl) = ctrl {
        ctrl.approve(
            &body.id,
            DecisionInput {
                allow: body.allow,
                session: body.session,
                persist: body.persist,
            },
        );
        StatusCode::NO_CONTENT.into_response()
    } else {
        not_in_this_build("approval orchestration is not part of this build")
    }
}

/// Go `s.answer` (serve.go `answer`): answers a pending `ask_request` by id.
/// An unknown id is a 404 with a typed code (Go: `refuseSurfaceAnswer`);
/// here the controller reports whether it was pending.
pub(crate) async fn runtime_answer(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("id"),
    };
    let body: AnswerBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("id"),
    };
    if body.id.is_empty() {
        return crate::refuse::missing_field("id");
    }
    let Some(ctrl) = ctrl else {
        return not_in_this_build("ask orchestration is not part of this build");
    };
    if ctrl.answer(&body.id, body.answers) {
        StatusCode::NO_CONTENT.into_response()
    } else {
        crate::refuse::not_found("ask", &body.id)
    }
}

/// The goal pane's one write (Go serve.go:633-649): an empty field clears, a
/// set disables plan mode first the way the desktop does, and a set whose
/// sidecar write fails still answers 204.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct GoalBody {
    goal: String,
}

pub(crate) async fn runtime_goal(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::bad_body(),
    };
    let Some(body) = parse_body::<GoalBody>(&raw) else {
        return crate::refuse::bad_body();
    };
    let Some(ctrl) = ctrl else {
        return not_in_this_build("goal control is not part of this build");
    };
    let machine = ctrl.goal();
    let goal = body.goal.trim();
    if !goal.is_empty() {
        ctrl.set_plan_mode(false);
    }
    if let Some(state) = machine.set(goal, "") {
        // Go `persistGoalState` (goal.go:807-812) drops the write error: the
        // pane reads the machine through `/status`, never the sidecar's save.
        let _ = machine.write_state(&state);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Go `s.rewindCommit` (rewind.go:48-66): commits a prepared plan through the
/// controller's checkpoint handle. A missing plan id is a 400; each controller
/// refusal identity rides its own dotted code and status.
pub(crate) async fn runtime_rewind_commit(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return not_in_this_build("rewind orchestration is not part of this build");
    };
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("planId"),
    };
    let body: RewindCommitBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("planId"),
    };
    if body.plan_id.is_empty() {
        return crate::refuse::missing_field("planId");
    }
    match ctrl.rewind_commit(&body.plan_id) {
        // The payload rides the shared encoder: an encode that cannot finish
        // answers a typed 500 instead of a 200 with nothing in it, which the
        // window would read as a rewind that committed no result.
        Ok(result) => crate::router::write_json(&result),
        Err(refusal) => rewind_refusal(refusal),
    }
}

/// Go `s.rewindAvailableUndo` (`rewind_available.go`): the offer a committed
/// rewind left behind, read off the controller's checkpoint handle. No offer is
/// `null` inside a 200 — `port/sse.ts:541` types it `RewindUndo | null`.
pub(crate) async fn runtime_rewind_available_undo(
    State(ctrl): State<Option<Arc<TurnController>>>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return not_in_this_build("rewind orchestration is not part of this build");
    };
    crate::router::write_json(&ctrl.available_undo())
}

/// Go `s.rewindUndo` (rewind.go:71-90). The body is read first, as Go does, so a
/// client that sent no transaction id learns which field it owes regardless of
/// what runs the verb. The run itself is the controller's (Go `UndoRewind`): the
/// store validates the offer it was handed, and each refusal rides its own
/// identity rather than Go's plain-text 500.
pub(crate) async fn runtime_rewind_undo(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("transactionId"),
    };
    let body: RewindUndoBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("transactionId"),
    };
    if body.transaction_id.is_empty() {
        return crate::refuse::missing_field("transactionId");
    }
    let Some(ctrl) = ctrl else {
        return not_in_this_build("rewind orchestration is not part of this build");
    };
    match ctrl.rewind_undo(&body.transaction_id) {
        Ok(result) => crate::router::write_json(&result),
        Err(refusal) => rewind_refusal(refusal),
    }
}

/// Go `s.rewindPrepare` (rewind.go:28-46): the preview a rewind card shows
/// before it commits. A body that did not read or a negative turn share Go's
/// one refusal; each controller refusal carries its own code instead of the
/// plain-text 500 Go's `writeErr` produces.
pub(crate) async fn runtime_rewind_prepare(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return not_in_this_build("rewind orchestration is not part of this build");
    };
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("turn"),
    };
    let body: RewindPrepareBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("turn"),
    };
    let turn = body.turn.unwrap_or_default();
    if turn < 0 {
        return crate::refuse::missing_field("turn");
    }
    match ctrl.rewind_prepare(turn, rewind_scope(&body.scope)) {
        Ok(plan) => {
            let requires_confirmation = plan.requires_confirmation();
            crate::router::write_json(&RewindPrepareResponse {
                plan,
                requires_confirmation,
            })
        }
        Err(refusal) => rewind_prepare_refusal(refusal),
    }
}

/// Go `s.resume` + `sessionFileInDir` + `resumeInto` (routes.go:82,
/// resume.go:28-141): the transcript swap answering 204. Go's lease rebind,
/// branch settings, and model adoption have no counterpart in this build, and
/// the pin keeps the request's spelling (the save key folds spellings).
pub(crate) async fn runtime_resume(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return not_in_this_build("session resume is not part of this build");
    };
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("path"),
    };
    let body: ResumeBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("path"),
    };
    let path = body.path.trim();
    if path.is_empty() {
        return crate::refuse::missing_field("path");
    }
    let real = match session_file_in_dir(&ctrl, path) {
        Ok(real) => real,
        Err(refusal) => return refusal,
    };
    if reasonix_state::sessionstore::session::is_cleanup_pending(&real.to_string_lossy()) {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                crate::refuse::SESSION_PENDING_CLEANUP,
                "session is pending cleanup",
            ),
        );
    }
    // Go gates the swap inside the rotation claim; this build has no rotation
    // state, so the admission flag is read unheld and a racing admit is not
    // excluded — the same boundary the /new stub refuses to cross.
    if ctrl.running() {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                crate::refuse::SESSION_RUNNING,
                "this conversation is running; stop it first",
            ),
        );
    }
    // Go resume.go:105-109: save the outgoing transcript first; a failure
    // warns there and swaps anyway.
    let _ = ctrl.snapshot();
    match ctrl.resume_transcript(path) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => resume_load_refusal(err),
    }
}

/// POST /session/tail's body (session_tail.go:15-17): only the transcript to
/// read, and Go's plain decoder folds an absent one into the same answer.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TailBody {
    path: String,
}

/// POST /session/tail's answer (session_tail.go:34-38): the new transcript and
/// how many messages were left out of it.
#[derive(Serialize)]
struct TailView {
    path: String,
    dropped: usize,
}

/// Go `s.sessionTail` (routes.go:66, session_tail.go:13-40): the source is only
/// read, so nothing here touches the controller's own transcript; the fork is
/// blocking file work and rides the pane's bind lock exactly as Go's `bindMu`
/// does, so a concurrent switch cannot repoint the folder mid-copy.
pub(crate) async fn runtime_session_tail(
    State(target): State<ForkTarget>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = target.ctrl.clone() else {
        return not_in_this_build("session tail is not part of this build");
    };
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("path"),
    };
    let body: TailBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("path"),
    };
    let path = body.path.trim();
    if path.is_empty() {
        return crate::refuse::missing_field("path");
    }
    let real = match session_file_in_dir(&ctrl, path) {
        Ok(real) => real,
        Err(refusal) => return refusal,
    };
    let pane = Arc::clone(&target.worktrees.pane(&target.runtime));
    let forked = tokio::task::spawn_blocking(move || {
        let _bind = pane.bind.lock().unwrap_or_else(|err| err.into_inner());
        ctrl.fork_session_tail(&real)
    })
    .await;
    match forked {
        Ok(Ok((path, dropped))) => crate::router::write_json(&TailView { path, dropped }),
        Ok(Err(err)) => session_tail_refusal(err),
        Err(_) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                crate::refuse::SESSION_TAIL_FAILED,
                "the tail request stopped before it answered",
            ),
        ),
    }
}

/// Go session_tail.go:29-33: only an over-limit history is its own answer; every
/// other cause shares `session.tail_failed`, and neither carries a param because
/// the shell phrases both from the code alone.
fn session_tail_refusal(err: reasonix_session::session_tail::ForkSessionTailError) -> Response {
    if matches!(
        err,
        reasonix_session::session_tail::ForkSessionTailError::ReplayLimit(_)
    ) {
        return refuse_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            &Reason::new(
                crate::refuse::SESSION_REPLAY_LIMIT,
                "session cannot be read even in part",
            ),
        );
    }
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(crate::refuse::SESSION_TAIL_FAILED, err.to_string()),
    )
}

/// `POST /branch/at`'s body (Go `branch_at.go:19-22`): the turn whose end is the
/// cut and the title the branch carries. The turn is optional only so that an
/// absent one reads as the typed refusal, never as "cut at zero".
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct BranchAtBody {
    turn: Option<i64>,
    name: String,
}

/// `POST /branch/at`'s answer (Go `branch_at.go:34-36`): the new transcript's
/// path. This runtime keeps its own conversation; opening the branch is the
/// shell's next call, not this one's.
#[derive(Serialize)]
struct BranchAtView {
    path: String,
}

/// Go `s.branchAt` (routes.go:65, branch_at.go:18-37): the cut is blocking file
/// work inside this runtime's own folder, so it holds the pane's bind lock exactly
/// as the tail copy does and a concurrent switch cannot repoint the folder mid-copy.
pub(crate) async fn runtime_branch_at(
    State(target): State<ForkTarget>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = target.ctrl.clone() else {
        return not_in_this_build("branching at a turn is not part of this build");
    };
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("turn"),
    };
    let body: BranchAtBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("turn"),
    };
    // Go branch_at.go:23 folds a torn body, an absent turn and a negative one
    // into the one missing-field refusal.
    let Some(turn) = body.turn.filter(|turn| *turn >= 0) else {
        return crate::refuse::missing_field("turn");
    };
    let name = body.name;
    let pane = Arc::clone(&target.worktrees.pane(&target.runtime));
    let cut = tokio::task::spawn_blocking(move || {
        let _bind = pane.bind.lock().unwrap_or_else(|err| err.into_inner());
        ctrl.branch_at(turn, &name)
    })
    .await;
    match cut {
        Ok(Ok(path)) => crate::router::write_json(&BranchAtView { path }),
        Ok(Err(err)) => branch_at_refusal(err),
        Err(_) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                crate::refuse::CONVERSATION_BRANCH_FAILED,
                "the branch request stopped before it answered",
            ),
        ),
    }
}

/// Go `refuseBranchAt` (branch_at.go:39-48): the variant decides the answer, never
/// the sentence. The two 409s stay apart because the frontend has to phrase a
/// blocked turn differently from a point the conversation cannot stand behind.
fn branch_at_refusal(err: reasonix_session::branch_at::BranchAtError) -> Response {
    use reasonix_session::branch_at::BranchAtError;
    let (status, code) = match err {
        BranchAtError::TurnRunning => (
            StatusCode::CONFLICT,
            crate::refuse::CONVERSATION_BRANCH_TURN_RUNNING,
        ),
        BranchAtError::Unavailable { .. } => (
            StatusCode::CONFLICT,
            crate::refuse::CONVERSATION_BRANCH_UNAVAILABLE,
        ),
        BranchAtError::Save(_) | BranchAtError::Persist(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            crate::refuse::CONVERSATION_BRANCH_FAILED,
        ),
    };
    refuse_response(status, &Reason::new(code, err.to_string()))
}

/// Go `sessionFileInDir` (resume.go:45-83): the transcript `path` names, resolved
/// inside this runtime's own session directory, or the refusal its failure
/// deserves. `POST /resume` and `POST /session/tail` share one ladder so the two
/// cannot disagree about which transcripts this runtime may read.
#[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
pub(crate) fn session_file_in_dir(
    ctrl: &TurnController,
    path: &str,
) -> Result<std::path::PathBuf, Response> {
    // Go resume.go:47-49 answers `session.disabled` for an empty dir; no
    // hub-opened runtime reaches one here, so the nearest owned identity says.
    let dir = ctrl
        .session_dir_cell()
        .lock()
        .expect("session dir lock")
        .clone();
    if dir.is_empty() {
        return Err(refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                crate::refuse::SESSION_BAD_PATH,
                "this runtime has no session directory",
            ),
        ));
    }
    let abs = match std::path::absolute(std::path::Path::new(path)) {
        Ok(abs) => abs,
        Err(_) => return Err(bad_session_path()),
    };
    if !abs
        .file_name()
        .is_some_and(reasonix_state::store::naming::is_session_transcript_name)
    {
        return Err(bad_session_path());
    }
    let real = match std::fs::canonicalize(&abs) {
        Ok(real) => real,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(refuse_response(
                StatusCode::NOT_FOUND,
                &Reason::new(
                    crate::refuse::SESSION_UNKNOWN,
                    "the transcript the list offered is no longer on disk",
                ),
            ));
        }
        Err(err) => return Err(path_unreadable(&err)),
    };
    // Go resume.go:73-84: the session dir being gone reads as an escape, and
    // a target equal to it is one too.
    let real_dir = match std::fs::canonicalize(std::path::Path::new(&dir)) {
        Ok(real) => real,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(outside_session_dir()),
        Err(err) => return Err(path_unreadable(&err)),
    };
    if real == real_dir || !real.starts_with(&real_dir) {
        return Err(outside_session_dir());
    }
    Ok(real)
}

/// Go resume.go:53-56 (the transcript-name gate) and its abs failure.
fn bad_session_path() -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(crate::refuse::SESSION_BAD_PATH, "invalid session path"),
    )
}

/// Go resume.go:82-84: the confinement answer carries no target detail.
fn outside_session_dir() -> Response {
    refuse_response(
        StatusCode::FORBIDDEN,
        &Reason::new(crate::refuse::SESSION_OUTSIDE, "path outside session dir"),
    )
}

/// Go `pathUnresolved` (resume.go:184-190), the arm that is not "gone": the
/// store's own account names the failed syscall, so it rides the params.
fn path_unreadable(err: &std::io::Error) -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(
            crate::refuse::SESSION_PATH_UNREADABLE,
            "could not resolve the transcript path",
        )
        .with_param("detail", err.to_string()),
    )
}

/// Go resume.go:123-126: an over-limit replay is its own 413; any other load
/// failure shares the open side's `session.open_failed` projection (the
/// `{path, detail}` params the pane renders).
fn resume_load_refusal(err: ResumeTranscriptError) -> Response {
    let ResumeTranscriptError::Load { path, source } = &err;
    if matches!(source, LoadError::Replay(ReplayError::Limit(_))) {
        return refuse_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            &Reason::new(
                crate::refuse::SESSION_REPLAY_LIMIT,
                "the transcript cannot be replayed whole",
            )
            .with_param("path", path.clone()),
        );
    }
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(
            crate::refuse::SESSION_OPEN_FAILED,
            "could not resume transcript",
        )
        .with_param("path", path.clone())
        .with_param("detail", source.to_string()),
    )
}

/// Go `s.fileRevertPrepare` (routes.go:71, rewind.go:94-107): the bare plan.
/// The `requiresConfirmation` key belongs to the turn-scoped envelope, so no
/// wrapper rides here.
pub(crate) async fn runtime_file_revert_prepare(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return not_in_this_build("rewind orchestration is not part of this build");
    };
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("path"),
    };
    let body: FileRevertPrepareBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("path"),
    };
    let path = body.path.trim();
    if path.is_empty() {
        return crate::refuse::missing_field("path");
    }
    // Go has no running gate here and no identity for the missing store (its
    // writeErr is plain-text 500); the preview's typed arm says the same fact.
    match ctrl.prepare_file_revert(path) {
        Some(plan) => crate::router::write_json(&plan),
        None => rewind_prepare_refusal(RewindPrepareRefusal::CheckpointsUnavailable),
    }
}

/// Go `s.fileRevertCommit` (routes.go:72, rewind.go:112-134). Go's store
/// errors reach a plain-text 500; each refusal this build names rides the
/// typed plan ladder shared with `/rewind/commit`.
pub(crate) async fn runtime_file_revert_commit(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = ctrl else {
        return not_in_this_build("rewind orchestration is not part of this build");
    };
    let raw = match axum::body::to_bytes(request.into_body(), crate::refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return crate::refuse::missing_field("planId"),
    };
    let body: FileRevertCommitBody = match parse_body(&raw) {
        Some(body) => body,
        None => return crate::refuse::missing_field("planId"),
    };
    if body.plan_id.trim().is_empty() {
        return crate::refuse::missing_field("planId");
    }
    // Go rewind.go:122-125: the two names are the whole accepted set, and an
    // absent resolution is the store's default rather than a refusal.
    let resolution = match body.resolution.trim() {
        "" => ConflictResolution::default(),
        "keep_current" => ConflictResolution::KeepCurrent,
        "overwrite_checkpoint" => ConflictResolution::OverwriteCheckpoint,
        _ => {
            return crate::refuse::bad_value(
                "resolution",
                &["keep_current", "overwrite_checkpoint"],
            );
        }
    };
    match ctrl.commit_file_revert(body.plan_id.trim(), resolution) {
        Ok(result) => crate::router::write_json(&result),
        Err(refusal) => rewind_refusal(refusal),
    }
}

/// Go has no identity for either arm (`rewindFail`'s `fmt.Errorf` reaches
/// `writeErr`, i.e. a plain-text 500). A busy session is the condition the
/// shell already phrases as `busy.session_running`, so it reuses that code
/// rather than minting one the frontend can only render generically.
fn rewind_prepare_refusal(refusal: RewindPrepareRefusal) -> Response {
    match refusal {
        RewindPrepareRefusal::TurnRunning => crate::refuse::session_busy(),
        RewindPrepareRefusal::CheckpointsUnavailable => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                crate::refuse::REWIND_CHECKPOINTS_UNAVAILABLE,
                "this session has no checkpoint store to rewind",
            ),
        ),
    }
}

fn rewind_refusal(refusal: RewindCommitRefusal) -> Response {
    let (status, code, message) = match refusal {
        RewindCommitRefusal::UnknownOrExpiredPlan => (
            StatusCode::NOT_FOUND,
            crate::refuse::REWIND_UNKNOWN_PLAN,
            "the rewind plan is unknown or has expired",
        ),
        // A turn owns the session, so no boundary is stable to restore to — the
        // condition the shell already phrases, per the reuse rule above.
        RewindCommitRefusal::TurnRunning => return crate::refuse::session_busy(),
        // The offer named by this id is gone (consumed, invalidated by a newer
        // turn or transcript swap). Go's `AvailableUndo` gate means its HTTP layer
        // never reaches this; here it is the stale-card case, and a request for a
        // thing that could exist and does not is a 404.
        RewindCommitRefusal::UndoNotAvailable { transaction_id } => {
            return crate::refuse::not_found("rewind undo", &transaction_id);
        }
        RewindCommitRefusal::UndoRecoveryPending => (
            StatusCode::CONFLICT,
            crate::refuse::REWIND_UNDO_RECOVERY_PENDING,
            "an unfinished rewind undo is awaiting recovery",
        ),
        RewindCommitRefusal::SessionRevisionMismatch => (
            StatusCode::CONFLICT,
            crate::refuse::REWIND_REVISION_MISMATCH,
            "the conversation changed after the plan was previewed",
        ),
        RewindCommitRefusal::BarrierBusy => (
            StatusCode::CONFLICT,
            crate::refuse::REWIND_BARRIER_BUSY,
            "the workspace mutation barrier is busy",
        ),
        RewindCommitRefusal::ActiveWriters => (
            StatusCode::CONFLICT,
            crate::refuse::REWIND_ACTIVE_WRITERS,
            "an active background writer blocks the rewind",
        ),
        RewindCommitRefusal::WorkspaceTokenMismatch => (
            StatusCode::CONFLICT,
            crate::refuse::REWIND_WORKSPACE_TOKEN_MISMATCH,
            "the workspace changed after the plan was previewed",
        ),
        RewindCommitRefusal::FileConflicts => (
            StatusCode::CONFLICT,
            crate::refuse::REWIND_FILE_CONFLICTS,
            "the revert found file conflicts",
        ),
        RewindCommitRefusal::PlanDisabled => (
            StatusCode::CONFLICT,
            crate::refuse::REWIND_PLAN_DISABLED,
            "the rewind plan is disabled for this scope",
        ),
        RewindCommitRefusal::Other(message) => {
            return crate::refuse::http_error(StatusCode::INTERNAL_SERVER_ERROR, &message);
        }
    };
    refuse_response(status, &Reason::new(code, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_agent::config::AgentConfig;
    use reasonix_agent::sink::Sink;
    use reasonix_contract::eventwire::event::Event;
    use reasonix_contract::memory_recall::MemoryRecallAudit;
    use reasonix_provider::config::{ClientConfig, build_client};
    use reasonix_session::turns::TurnControllerParts;
    use reasonix_tools::Registry;
    use std::path::Path;

    /// A controller over a client pointed at a closed port: admission and
    /// the shape refusals never reach a provider, and a spawned turn fails
    /// fast and harmlessly.
    fn dead_controller() -> Arc<TurnController> {
        TurnController::new(TurnControllerParts {
            config: AgentConfig::default(),
            provider: std::sync::Arc::new(
                build_client(&ClientConfig::new("t", "http://127.0.0.1:1", "m"))
                    .expect("client builds"),
            ),
            registry: Arc::new(Registry::new()),
            sink: Arc::new(BlackHole),
            workspace_root: ".".to_owned(),
            session_dir: String::new(),
            label: "t".to_owned(),
            approval: None,
            policy: reasonix_agent::approval::Policy::default(),
            memory: None,
        })
    }

    struct BlackHole;

    impl Sink for BlackHole {
        fn emit(&self, _e: Event) {}

        fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
    }

    /// The submit mount's two extra handles over a disposable home: a unit test
    /// that drives another verb never reaches the config or the reloader.
    fn submit_target(ctrl: Option<Arc<TurnController>>) -> SubmitTarget {
        submit_target_at(ctrl, std::path::Path::new(""))
    }

    fn submit_target_at(ctrl: Option<Arc<TurnController>>, home: &Path) -> SubmitTarget {
        let binding = reasonix_config::RootEnv::for_home(&home.to_string_lossy());
        SubmitTarget {
            ctrl,
            appearance: Arc::new(crate::appearance::AppearanceRuntime::new(
                binding.user_config_path(),
                binding,
                home.join("appearance"),
                Arc::new(crate::appearance::KernelLanguage::new(
                    "",
                    Arc::new(|preference: &str| preference.to_owned()),
                )),
            )),
            plugins: Arc::new(crate::plugin_store::PluginRuntime::new(
                home.to_path_buf(),
                None,
            )),
        }
    }

    fn command_router(ctrl: Option<Arc<TurnController>>) -> axum::Router {
        axum::Router::new()
            .route("/submit", axum::routing::post(runtime_submit))
            .route("/cancel", axum::routing::post(runtime_cancel))
            .route("/new", axum::routing::post(runtime_new))
            .route("/approve", axum::routing::post(runtime_approve))
            .route("/answer", axum::routing::post(runtime_answer))
            .route("/goal", axum::routing::post(runtime_goal))
            .route("/rewind/commit", axum::routing::post(runtime_rewind_commit))
            .with_state(submit_target(ctrl))
    }

    async fn drive(ctrl: Option<Arc<TurnController>>, path: &str, raw: &[u8]) -> Response {
        let request = axum::extract::Request::builder()
            .method(axum::http::Method::POST)
            .uri(path)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(raw.to_vec()))
            .unwrap();
        use tower::ServiceExt as _;
        command_router(ctrl)
            .oneshot(request)
            .await
            .expect("router call")
    }

    async fn envelope_of(response: Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let json = serde_json::from_slice(&body)
            .unwrap_or_else(|e| panic!("non-JSON body for status {status}: {e}; body {body:?}"));
        (status, json)
    }

    async fn text_of(response: Response) -> String {
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        String::from_utf8_lossy(&body).into_owned()
    }

    #[tokio::test]
    async fn management_slash_refusals_are_typed_and_do_not_start_a_turn() {
        let ctrl = dead_controller();
        for (input, status, code) in [
            (
                "/migrate --from",
                StatusCode::BAD_REQUEST,
                crate::refuse::MISSING_FIELD,
            ),
            (
                "/migration --wrong",
                StatusCode::BAD_REQUEST,
                crate::refuse::BAD_VALUE,
            ),
            (
                "/not-a-command",
                StatusCode::NOT_FOUND,
                crate::refuse::NOT_FOUND,
            ),
            (
                "/memory",
                StatusCode::INTERNAL_SERVER_ERROR,
                crate::refuse::INTERNAL_FAILED,
            ),
        ] {
            let raw = serde_json::json!({"input": input}).to_string();
            let (actual, json) = envelope_of(
                drive_mounted(
                    Some(ctrl.clone()),
                    axum::http::Method::POST,
                    "/submit",
                    raw.as_bytes(),
                )
                .await,
            )
            .await;
            assert_eq!(actual, status, "{input}");
            assert_eq!(json["code"], code, "{input}");
            assert!(!ctrl.running());
        }
    }

    #[tokio::test]
    async fn management_migration_summary_branches_reach_the_submit_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let dest = temp.path().join("destination");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        let notices = Arc::new(Notices::default());
        let ctrl = controller_with_sink(temp.path(), &dest, notices.clone());
        let raw = serde_json::json!({"input": format!("/migration --from '{}'", source.display())})
            .to_string();
        let submit = || {
            drive_mounted(
                Some(ctrl.clone()),
                axum::http::Method::POST,
                "/submit",
                raw.as_bytes(),
            )
        };
        let response = submit().await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert!(text_of(response).await.is_empty());
        assert_eq!(
            notices.0.lock().unwrap().last().unwrap(),
            &reasonix_state::rescue::RescueSummary::default().summary()
        );
        let transcript = "{\"role\":\"user\",\"content\":\"old\"}\n";
        std::fs::write(source.join("chat.jsonl"), transcript).unwrap();
        assert_eq!(submit().await.status(), StatusCode::ACCEPTED);
        assert_eq!(
            notices.0.lock().unwrap().last().unwrap(),
            "migration rescue complete: imported 1 past session(s)"
        );
        assert_eq!(
            std::fs::read_to_string(dest.join("chat.jsonl")).unwrap(),
            transcript
        );
        std::fs::write(source.join("broken.jsonl"), "broken").unwrap();
        assert_eq!(submit().await.status(), StatusCode::ACCEPTED);
        assert!(
            notices
                .0
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .starts_with("migration rescue completed with")
        );
        assert_eq!(
            std::fs::read_to_string(source.join("chat.jsonl")).unwrap(),
            transcript
        );
        assert!(!ctrl.running());
    }

    #[tokio::test]
    async fn management_slash_busy_and_method_are_transport_refusals() {
        let ctrl = dead_controller();
        assert!(ctrl.try_admit());
        let (status, json) = envelope_of(
            drive_mounted(
                Some(ctrl.clone()),
                axum::http::Method::POST,
                "/submit",
                br#"{"input":"/migrate --from nowhere"}"#,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(json["code"], crate::refuse::SESSION_BUSY);
        ctrl.run_admitted("release").await;
        let (status, json) =
            envelope_of(drive_mounted(Some(ctrl), axum::http::Method::GET, "/submit", b"").await)
                .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn submit_answers_202_and_carries_no_body() {
        let response = drive(Some(dead_controller()), "/submit", br#"{"input":"hello"}"#).await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert!(
            text_of(response).await.trim().is_empty(),
            "202 carries no body"
        );
    }

    #[tokio::test]
    async fn submit_refusals_match_the_go_shapes() {
        let ctrl = dead_controller();
        // Empty input and no chips: 400 missing input.
        let (status, json) =
            envelope_of(drive(Some(ctrl.clone()), "/submit", br#"{}"#).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::MISSING_FIELD);
        assert_eq!(json["params"]["field"], "input");
        // A decode failure folds into the same shape (Go: one check).
        let (status, _) =
            envelope_of(drive(Some(ctrl.clone()), "/submit", b"not json").await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // Unknown format value: 400 request.bad_value naming the allowed one.
        let (status, json) = envelope_of(
            drive(
                Some(ctrl.clone()),
                "/submit",
                br#"{"input":"x","format":"yaml"}"#,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::BAD_VALUE);
        assert_eq!(json["params"]["field"], "format");
        // The structured-output binding is unported; prose instead of the
        // requested JSON would fake the success.
        let response = drive(
            Some(ctrl.clone()),
            "/submit",
            br#"{"input":"x","format":"json_object"}"#,
        )
        .await;
        assert_eq!(
            text_of(response).await,
            "structured output is not part of this build\n"
        );
        // Chips: the inbox machine is unported — typed refusal, not a 202.
        let response = drive(
            Some(ctrl.clone()),
            "/submit",
            br#"{"input":"x","invocations":[{"name":"s"}]}"#,
        )
        .await;
        assert_eq!(
            text_of(response).await,
            "chip submission is not part of this build\n"
        );
        // A `!` line off a socket: 403, the frozen Go code.
        let (status, json) =
            envelope_of(drive(Some(ctrl.clone()), "/submit", br#"{"input":"!ls"}"#).await).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(json["code"], crate::refuse::SHELL_UNAVAILABLE);
        // A slash line: the dispatch machine is unported — typed refusal.
        let response = drive(Some(ctrl.clone()), "/submit", br#"{"input":"/new"}"#).await;
        let (status, json) = envelope_of(response).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["code"], crate::refuse::NOT_FOUND);
        // Unknown fields ride through, as Go's plain Decode does here.
        let response = drive(
            Some(ctrl.clone()),
            "/submit",
            br#"{"input":"x","refuseUnknownSlash":true}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
    }

    #[tokio::test]
    async fn a_shell_line_from_the_in_process_transport_is_not_a_network_refusal() {
        // The grant belongs to the transport, not to the body or a header: the
        // same line off a socket is the 403, and through the in-process client
        // it reaches the shell machine (unported) instead of refusing.
        let client =
            crate::inprocess::InProcessClient::new(command_router(Some(dead_controller())));
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/json"),
        );
        let response = client
            .request(
                axum::http::Method::POST,
                "/submit",
                headers,
                Body::from(br#"{"input":"!ls"}"#.to_vec()),
            )
            .await;
        assert_ne!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            text_of(response).await,
            "shell execution is not part of this build\n"
        );
    }

    #[tokio::test]
    async fn a_second_submit_while_admission_holds_answers_409() {
        let ctrl = dead_controller();
        // The route does the same swap; holding it here is what a turn in
        // flight looks like to the next submit.
        assert!(ctrl.try_admit(), "first admission holds");
        let (status, json) =
            envelope_of(drive(Some(ctrl.clone()), "/submit", br#"{"input":"second"}"#).await).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(json["code"], crate::refuse::SESSION_BUSY);
        // Release through the turn body itself: the provider fails fast on
        // the closed port and running clears (the completion lands nowhere).
        ctrl.run_admitted("release").await;
    }

    #[tokio::test]
    async fn cancel_answers_204_and_new_and_approve_refuse_typed() {
        let ctrl = dead_controller();
        let response = drive(Some(ctrl.clone()), "/cancel", b"").await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let response = drive(Some(ctrl.clone()), "/new", b"").await;
        assert_eq!(
            text_of(response).await,
            "session reset is not part of this build\n"
        );
        // An approve without an id is a 400 before the decision is applied.
        let (status, json) =
            envelope_of(drive(Some(ctrl.clone()), "/approve", br#"{"allow":true}"#).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["params"]["field"], "id");
        // With a controller that has no interactive approval, an id nobody
        // owns is ignored; the route still answers 204 so a client cannot
        // distinguish a late duplicate from a first answer (Go: `Approve`).
        let response = drive(
            Some(ctrl.clone()),
            "/approve",
            br#"{"id":"a1","allow":true}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        // An answer to an ask nobody is waiting on is a typed 404.
        let (status, json) = envelope_of(
            drive(
                Some(ctrl.clone()),
                "/answer",
                br#"{"id":"a1","answers":[]}"#,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["code"], crate::refuse::NOT_FOUND);
    }

    /// The shell sentence for `request.not_found` is "No {kind} called {name}",
    /// so a 404 that carries neither renders the braces instead of the ask.
    #[tokio::test]
    async fn answer_refusal_names_the_kind_and_the_missing_id() {
        let (status, json) = envelope_of(
            drive(
                Some(dead_controller()),
                "/answer",
                br#"{"id":"a7","answers":[]}"#,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["code"], crate::refuse::NOT_FOUND);
        assert_eq!(json["params"]["kind"], "ask");
        assert_eq!(json["params"]["name"], "a7");
    }

    #[tokio::test]
    async fn without_a_controller_the_write_side_refuses_typed() {
        // A host-adopted runtime carries no write side here; the refusal is
        // typed, and cancel keeps its 204 (a no-op there).
        let response = drive(None, "/submit", br#"{"input":"x"}"#).await;
        assert_eq!(
            text_of(response).await,
            "turn control is not part of this build\n"
        );
        let response = drive(None, "/cancel", b"").await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn rewind_commit_missing_plan_id_is_400() {
        let ctrl = dead_controller();
        let (status, json) =
            envelope_of(drive(Some(ctrl.clone()), "/rewind/commit", br#"{}"#).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::MISSING_FIELD);
        assert_eq!(json["params"]["field"], "planId");
    }

    #[tokio::test]
    async fn rewind_commit_unknown_plan_answers_404() {
        let ctrl = dead_controller();
        let (status, json) =
            envelope_of(drive(Some(ctrl), "/rewind/commit", br#"{"planId":"nope"}"#).await).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["code"], crate::refuse::REWIND_UNKNOWN_PLAN);
    }

    /// `/rewind/commit` writes its payload through `router::write_json`, the
    /// crate's only encoder-failure arm: a value the serializer refuses answers
    /// a typed 500 with a body, not the 200-with-nothing the route's own
    /// `unwrap_or_default` encode produced after the rewind had committed.
    #[tokio::test]
    async fn an_unencodable_payload_answers_a_typed_failure_not_an_empty_body() {
        struct Unencodable;

        impl Serialize for Unencodable {
            fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("the payload cannot be written"))
            }
        }

        let (status, json) = envelope_of(crate::router::write_json(&Unencodable)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(json["code"], crate::refuse::INTERNAL_FAILED);
        assert!(
            json["error"]
                .as_str()
                .is_some_and(|error| !error.is_empty()),
            "the failure carries the sentence the shell renders: {json}"
        );
    }

    #[tokio::test]
    async fn rewind_refusal_maps_each_identity_to_its_code() {
        let cases: Vec<(RewindCommitRefusal, StatusCode, &str)> = vec![
            (
                RewindCommitRefusal::UnknownOrExpiredPlan,
                StatusCode::NOT_FOUND,
                crate::refuse::REWIND_UNKNOWN_PLAN,
            ),
            (
                RewindCommitRefusal::SessionRevisionMismatch,
                StatusCode::CONFLICT,
                crate::refuse::REWIND_REVISION_MISMATCH,
            ),
            (
                RewindCommitRefusal::BarrierBusy,
                StatusCode::CONFLICT,
                crate::refuse::REWIND_BARRIER_BUSY,
            ),
            (
                RewindCommitRefusal::ActiveWriters,
                StatusCode::CONFLICT,
                crate::refuse::REWIND_ACTIVE_WRITERS,
            ),
            (
                RewindCommitRefusal::WorkspaceTokenMismatch,
                StatusCode::CONFLICT,
                crate::refuse::REWIND_WORKSPACE_TOKEN_MISMATCH,
            ),
            (
                RewindCommitRefusal::FileConflicts,
                StatusCode::CONFLICT,
                crate::refuse::REWIND_FILE_CONFLICTS,
            ),
            (
                RewindCommitRefusal::PlanDisabled,
                StatusCode::CONFLICT,
                crate::refuse::REWIND_PLAN_DISABLED,
            ),
            (
                RewindCommitRefusal::TurnRunning,
                StatusCode::CONFLICT,
                crate::refuse::SESSION_BUSY,
            ),
            (
                RewindCommitRefusal::UndoRecoveryPending,
                StatusCode::CONFLICT,
                crate::refuse::REWIND_UNDO_RECOVERY_PENDING,
            ),
            (
                RewindCommitRefusal::UndoNotAvailable {
                    transaction_id: "tx-gone".to_owned(),
                },
                StatusCode::NOT_FOUND,
                crate::refuse::NOT_FOUND,
            ),
        ];
        for (refusal, want_status, want_code) in cases {
            let response = rewind_refusal(refusal);
            let (status, json) = envelope_of(response).await;
            assert_eq!(status, want_status);
            assert_eq!(json["code"], want_code);
        }
        // A stale card is the undo's own case: the sentence names the offer the
        // store refused, so the shell can say which one it just lost.
        let (_, json) = envelope_of(rewind_refusal(RewindCommitRefusal::UndoNotAvailable {
            transaction_id: "tx-gone".to_owned(),
        }))
        .await;
        assert_eq!(json["params"]["kind"], "rewind undo");
        assert_eq!(json["params"]["name"], "tx-gone");
        // The opaque identity keeps the plain 500 text shape, no code.
        let response = rewind_refusal(RewindCommitRefusal::Other("boom".to_owned()));
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(text_of(response).await, "boom\n");
    }

    /// The cut's three identities (Go `refuseBranchAt`'s switch): projected by
    /// variant, so a reworded producer sentence cannot move a frontend's branch.
    #[tokio::test]
    async fn branch_at_refusal_maps_each_identity_to_its_code() {
        use reasonix_session::branch_at::BranchAtError;
        use reasonix_session::session_tail::BranchUnavailable;
        let cases: Vec<(BranchAtError, StatusCode, &str)> = vec![
            (
                BranchAtError::TurnRunning,
                StatusCode::CONFLICT,
                crate::refuse::CONVERSATION_BRANCH_TURN_RUNNING,
            ),
            (
                BranchAtError::Unavailable {
                    turn: 4,
                    reason: BranchUnavailable::Stale,
                },
                StatusCode::CONFLICT,
                crate::refuse::CONVERSATION_BRANCH_UNAVAILABLE,
            ),
            (
                BranchAtError::Unavailable {
                    turn: 4,
                    reason: BranchUnavailable::NoLiveBoundary,
                },
                StatusCode::CONFLICT,
                crate::refuse::CONVERSATION_BRANCH_UNAVAILABLE,
            ),
            (
                BranchAtError::Save(Box::new(
                    reasonix_state::sessionstore::branch_save::BranchSaveError::Exists,
                )),
                StatusCode::INTERNAL_SERVER_ERROR,
                crate::refuse::CONVERSATION_BRANCH_FAILED,
            ),
        ];
        for (err, want_status, want_code) in cases {
            let sentence = err.to_string();
            let response = branch_at_refusal(err);
            let (status, json) = envelope_of(response).await;
            assert_eq!(status, want_status, "{want_code}");
            assert_eq!(json["code"], want_code);
            assert_eq!(json["error"], sentence, "the producer's own sentence");
        }
    }

    /// Drives the production `command_routes` mount rather than the local
    /// helper, so passing here proves the registration exists.
    async fn drive_mounted(
        ctrl: Option<Arc<TurnController>>,
        method: axum::http::Method,
        path: &str,
        raw: &[u8],
    ) -> Response {
        let request = axum::extract::Request::builder()
            .method(method)
            .uri(path)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(raw.to_vec()))
            .unwrap();
        use tower::ServiceExt as _;
        command_routes(submit_target(ctrl))
            .oneshot(request)
            .await
            .expect("router call")
    }

    fn live_mode() -> u32 {
        #[cfg(windows)]
        {
            0o666
        }
        #[cfg(not(windows))]
        {
            0o644
        }
    }

    fn controller_over(root: &Path, session_dir: &Path) -> Arc<TurnController> {
        controller_with_sink(root, session_dir, Arc::new(BlackHole))
    }

    #[derive(Default)]
    struct Notices(std::sync::Mutex<Vec<String>>);

    impl Sink for Notices {
        fn emit(&self, event: Event) {
            if event.kind == "notice" {
                self.0.lock().unwrap().push(event.text);
            }
        }
        fn record_memory_recall(&self, _: MemoryRecallAudit) {}
    }

    fn controller_with_sink(
        root: &Path,
        session_dir: &Path,
        sink: Arc<dyn Sink>,
    ) -> Arc<TurnController> {
        TurnController::new(TurnControllerParts {
            config: AgentConfig::default(),
            provider: Arc::new(
                build_client(&ClientConfig::new("t", "http://127.0.0.1:1", "m")).expect("client"),
            ),
            registry: Arc::new(Registry::new()),
            sink,
            workspace_root: root.to_string_lossy().into_owned(),
            session_dir: session_dir.to_string_lossy().into_owned(),
            label: "t".to_owned(),
            approval: None,
            policy: reasonix_agent::approval::Policy::default(),
            memory: None,
        })
    }

    /// A runtime whose checkpoint store was loaded from disk with one
    /// partial-coverage turn over a file that has not moved since capture, so
    /// the plan is restorable and still reports a gap.
    fn partial_coverage_runtime() -> (tempfile::TempDir, Arc<TurnController>) {
        use reasonix_state::checkpoint::{
            Checkpoint, Coverage, CoverageGap, FileSnap, GAP_BASH_SIDE_EFFECT, SCHEMA_V2, digest,
        };
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path().join("work");
        let session = temp.path().join("sess");
        let ckpt = session.join("session.ckpt");
        std::fs::create_dir_all(&ckpt).expect("checkpoint dir");
        std::fs::create_dir_all(&root).expect("workspace root");
        std::fs::write(root.join("a.txt"), "after").expect("seed file");
        let captured = Checkpoint {
            schema_version: SCHEMA_V2,
            turn: 0,
            msg_index: 4,
            coverage: Coverage::Partial,
            coverage_gaps: vec![CoverageGap::new(GAP_BASH_SIDE_EFFECT, "untracked write")],
            files: vec![FileSnap {
                path: "a.txt".to_owned(),
                content: Some("before".to_owned()),
                mode: live_mode(),
                sha256: digest(b"before"),
                after_sha256: digest(b"after"),
                after_existed: Some(true),
                after_mode: live_mode(),
                ..Default::default()
            }],
            ..Default::default()
        };
        std::fs::write(
            ckpt.join("turn-0.json"),
            serde_json::to_vec(&captured).expect("encode checkpoint"),
        )
        .expect("write checkpoint");
        let ctrl = controller_over(&root, &session);
        assert!(
            ctrl.checkpoint_store()
                .is_some_and(|store| !store.bounds().is_empty()),
            "the seeded checkpoint did not load"
        );
        (temp, ctrl)
    }

    #[tokio::test]
    async fn rewind_prepare_answers_the_flattened_plan_plus_the_confirmation_key() {
        let (_temp, ctrl) = partial_coverage_runtime();
        let (status, json) = envelope_of(
            drive_mounted(
                Some(ctrl),
                axum::http::Method::POST,
                "/rewind/prepare",
                br#"{"turn":0,"scope":"code"}"#,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            json.get("plan").is_none(),
            "Go embeds the plan; its fields stay at the top level"
        );
        for key in [
            "planId",
            "turn",
            "scope",
            "coverage",
            "canFiles",
            "canConversation",
            "fileCount",
            "files",
            "coverageGaps",
            "sessionRevision",
            "hasBoundary",
            "boundaryIndex",
            "workspaceToken",
            "createdAt",
            "requiresConfirmation",
        ] {
            assert!(json.get(key).is_some(), "envelope is missing {key}");
        }
        assert_eq!(json["turn"], 0);
        assert_eq!(json["fileCount"], 1);
        assert_eq!(json["coverage"], "partial");
        assert_eq!(json["canFiles"], true);
        assert_eq!(json["hasBoundary"], true);
        assert_eq!(json["boundaryIndex"], 4);
        assert_eq!(
            json["requiresConfirmation"], true,
            "a restorable plan with partial coverage is the case the flag names"
        );
    }

    #[tokio::test]
    async fn rewind_confirmation_flag_is_absent_from_the_plan_only_route() {
        // `/rewind/file/prepare` is not mounted here; the envelope key belongs to
        // this route alone, so the predicate must not have leaked onto the type.
        let value = serde_json::to_value(reasonix_state::checkpoint::RewindPlan::default())
            .expect("plan encodes");
        assert!(
            value.get("requiresConfirmation").is_none(),
            "the flag is an envelope field, never a plan field"
        );
    }

    #[tokio::test]
    async fn rewind_prepare_folds_an_unknown_scope_to_both_and_downgrades_it() {
        let ctrl = dead_controller();
        let (status, json) = envelope_of(
            drive_mounted(
                Some(ctrl),
                axum::http::Method::POST,
                "/rewind/prepare",
                br#"{"turn":4,"scope":"everything"}"#,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            json["scope"], 2,
            "unrecognised names mean both, never a refusal"
        );
        assert_eq!(json["canConversation"], false);
        assert_eq!(
            json["canFiles"], false,
            "the controller's both-scope downgrade clears file restore"
        );
        assert_eq!(json["disabledReason"], "conversation boundary unavailable");
        assert_eq!(json["requiresConfirmation"], false);
    }

    #[tokio::test]
    async fn rewind_prepare_shares_one_refusal_between_a_bad_body_and_a_negative_turn() {
        for raw in [br#"{"turn":-1}"#.as_slice(), br#"not json"#.as_slice()] {
            let (status, json) = envelope_of(
                drive_mounted(
                    Some(dead_controller()),
                    axum::http::Method::POST,
                    "/rewind/prepare",
                    raw,
                )
                .await,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "body {raw:?}");
            assert_eq!(json["code"], crate::refuse::MISSING_FIELD);
            assert_eq!(json["params"]["field"], "turn");
        }
        // Go's decoder leaves an absent turn at zero, so this is a plan, not a 400.
        let (status, json) = envelope_of(
            drive_mounted(
                Some(dead_controller()),
                axum::http::Method::POST,
                "/rewind/prepare",
                br#"{"scope":"conversation"}"#,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["turn"], 0);
        assert_eq!(json["scope"], 1);
    }

    #[tokio::test]
    async fn rewind_prepare_refuses_a_method_the_shell_never_drives() {
        let (status, json) = envelope_of(
            drive_mounted(
                Some(dead_controller()),
                axum::http::Method::GET,
                "/rewind/prepare",
                b"",
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn rewind_prepare_without_a_controller_refuses_exactly_like_commit() {
        let prepare = drive_mounted(None, axum::http::Method::POST, "/rewind/prepare", b"{}").await;
        let commit = drive_mounted(None, axum::http::Method::POST, "/rewind/commit", b"{}").await;
        assert_eq!(prepare.status(), commit.status());
        assert_eq!(text_of(prepare).await, text_of(commit).await);
    }

    #[tokio::test]
    async fn rewind_prepare_refusal_maps_each_identity_to_its_code() {
        let response = rewind_prepare_refusal(RewindPrepareRefusal::TurnRunning);
        let (status, json) = envelope_of(response).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(json["code"], crate::refuse::SESSION_BUSY);

        let response = rewind_prepare_refusal(RewindPrepareRefusal::CheckpointsUnavailable);
        let (status, json) = envelope_of(response).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(json["code"], crate::refuse::REWIND_CHECKPOINTS_UNAVAILABLE);
    }

    #[test]
    fn rewind_scope_names_fold_the_way_go_folds_them() {
        use reasonix_state::checkpoint::RewindScope;
        assert_eq!(rewind_scope("code"), RewindScope::Code);
        assert_eq!(rewind_scope("conversation"), RewindScope::Conversation);
        assert_eq!(rewind_scope("both"), RewindScope::Both);
        assert_eq!(rewind_scope(""), RewindScope::Both);
        assert_eq!(rewind_scope("Code"), RewindScope::Both);
    }

    #[tokio::test]
    async fn a_goal_set_runs_the_machine_and_disables_plan_mode() {
        let ctrl = dead_controller();
        ctrl.set_plan_mode(true);
        assert!(ctrl.plan_mode());
        let response = drive(
            Some(ctrl.clone()),
            "/goal",
            br#"{"goal":"ship the parser"}"#,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let machine = ctrl.goal();
        assert!(machine.active());
        assert_eq!(machine.snapshot().0, "ship the parser");
        assert!(!ctrl.plan_mode());
    }

    #[tokio::test]
    async fn an_empty_goal_field_clears_the_machine() {
        let ctrl = dead_controller();
        let first = drive(
            Some(ctrl.clone()),
            "/goal",
            br#"{"goal":"ship the parser"}"#,
        )
        .await;
        assert_eq!(first.status(), StatusCode::NO_CONTENT);
        let second = drive(Some(ctrl.clone()), "/goal", br#"{"goal":"  "}"#).await;
        assert_eq!(second.status(), StatusCode::NO_CONTENT);
        let machine = ctrl.goal();
        assert!(!machine.active());
        assert_eq!(machine.snapshot().0, "");
        assert_eq!(
            machine.status_for_display(),
            reasonix_session::goal::GOAL_STATUS_STOPPED
        );
    }

    #[tokio::test]
    async fn a_goal_body_that_does_not_decode_is_the_typed_bad_request() {
        let response = drive(None, "/goal", b"not json").await;
        let (status, json) = envelope_of(response).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], crate::refuse::BAD_BODY);
    }

    #[tokio::test]
    async fn a_goal_set_without_a_controller_refuses_like_the_sibling_verbs() {
        let response = drive(None, "/goal", br#"{"goal":"ship the parser"}"#).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(text_of(response).await.contains("goal control"));
    }
}
