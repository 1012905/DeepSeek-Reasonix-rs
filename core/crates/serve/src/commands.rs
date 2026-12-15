//! The turn-command routes of one runtime (Go serve.go's command endpoints
//! over `Server.routes()`, http.md §7): submit admits a turn against the
//! published runtime's controller, cancel aborts the in-flight one, and the
//! verbs whose machines are not in this build answer the typed refusal —
//! never a faked 204 (docs/contract.md §3's trim principle).

use std::sync::Arc;

use serde::Deserialize;

use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use reasonix_session::rewind::RewindCommitRefusal;
use reasonix_session::turns::TurnController;

use crate::refuse::{Reason, refuse_response};

/// The per-runtime command verbs (Go routes.go:29, 46-47, 63), mounted under
/// a runtime's prefix by the hub router's dispatch. The controller is `None`
/// for a host-adopted runtime whose write side is the host's own.
pub(crate) fn command_routes(ctrl: Option<Arc<TurnController>>) -> axum::Router {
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
            "/rewind/commit",
            axum::routing::post(runtime_rewind_commit).fallback(wrong_method),
        )
        .with_state(ctrl)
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
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: axum::extract::Request<Body>,
) -> Response {
    let Some(ctrl) = ctrl else {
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
        // Go intercepts three settings verbs at this handler and hands the
        // rest to the controller's slash machine; neither is ported, and the
        // model must not read a management verb as a turn.
        return not_in_this_build("slash commands are not part of this build");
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
        Ok(result) => {
            let mut body = serde_json::to_vec(&result).unwrap_or_default();
            body.push(b'\n');
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/json; charset=utf-8"),
            );
            let mut response = Response::new(Body::from(body));
            *response.status_mut() = StatusCode::OK;
            *response.headers_mut() = headers;
            response
        }
        Err(refusal) => rewind_refusal(refusal),
    }
}

fn rewind_refusal(refusal: RewindCommitRefusal) -> Response {
    let (status, code, message) = match refusal {
        RewindCommitRefusal::UnknownOrExpiredPlan => (
            StatusCode::NOT_FOUND,
            crate::refuse::REWIND_UNKNOWN_PLAN,
            "the rewind plan is unknown or has expired",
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

    fn command_router(ctrl: Option<Arc<TurnController>>) -> axum::Router {
        axum::Router::new()
            .route("/submit", axum::routing::post(runtime_submit))
            .route("/cancel", axum::routing::post(runtime_cancel))
            .route("/new", axum::routing::post(runtime_new))
            .route("/approve", axum::routing::post(runtime_approve))
            .route("/answer", axum::routing::post(runtime_answer))
            .route("/rewind/commit", axum::routing::post(runtime_rewind_commit))
            .with_state(ctrl)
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
        assert_eq!(
            text_of(response).await,
            "slash commands are not part of this build\n"
        );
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
        ];
        for (refusal, want_status, want_code) in cases {
            let response = rewind_refusal(refusal);
            let (status, json) = envelope_of(response).await;
            assert_eq!(status, want_status);
            assert_eq!(json["code"], want_code);
        }
        // The opaque identity keeps the plain 500 text shape, no code.
        let response = rewind_refusal(RewindCommitRefusal::Other("boom".to_owned()));
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(text_of(response).await, "boom\n");
    }
}
