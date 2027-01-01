//! The boundary panes against the production router. `/plan-approval` is a
//! user-config write: the body is small, the file is the state, and the grant
//! decides who may move it. Each test names the Go line it ports.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_config::Config;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::reach::mark_device_reach;
#[cfg(windows)]
use reasonix_serve::refuse::SANDBOX_UNAVAILABLE;
use reasonix_serve::refuse::{
    BAD_BODY, CHANGED_FILES_SAVE_FAILED, DEFAULT_MODE_EDITING_DISABLED, DEFAULT_MODE_NO_CHOICE,
    FOLD_WORK_SAVE_FAILED, METHOD_NOT_ALLOWED, PLAN_APPROVAL_EDITING_DISABLED,
    PLAN_APPROVAL_NO_CHOICE, SANDBOX_EDITING_DISABLED, SANDBOX_REJECTED, SHELL_EDITING_DISABLED,
    SHELL_REBUILD_UNAVAILABLE, SHELL_REJECTED, SUBAGENT_CLAIMS_EDITING_DISABLED,
    SUBAGENT_CLAIMS_NO_CHOICE, TURN_NARRATION_SAVE_FAILED, WRITE_LEASE_BAD_WAIT,
    WRITE_LEASE_EDITING_DISABLED, WRITE_LEASE_NO_CHOICE,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "tkn";

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create boundary test temp dir")
}

/// A profile whose roots are the temp dir, so a write lands where the test can
/// read it back instead of in the developer's real user config.
fn binding(home: &Path) -> RootEnv {
    let mut vars = BTreeMap::new();
    #[cfg(windows)]
    {
        vars.insert(
            "USERPROFILE".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert(
            "APPDATA".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "LOCALAPPDATA".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    #[cfg(not(windows))]
    {
        vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        vars.insert(
            "XDG_CONFIG_HOME".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "XDG_CACHE_HOME".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    }
}

struct Surface {
    app: Router,
    config: PathBuf,
    _scratch: TempDir,
}

/// `seed` is the file's bytes before the route touches it; an empty seed leaves
/// no `[agent]` section, which is the default the pane reads.
fn surface(name: &str, seed: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(&config, seed).expect("seed the config");
    let app = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: scratch.path().join("state"),
        })),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config.clone()),
            grants,
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        config,
        _scratch: scratch,
    }
}

fn written(path: &Path) -> String {
    std::fs::read_to_string(path).expect("config reads")
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
    device: bool,
) -> (StatusCode, serde_json::Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    if device {
        mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// Go `planApprovalSettings` (plan_approval.go:8-10) answers the file's word and
/// the file itself: the pane shows where the flag lives.
#[tokio::test]
async fn the_read_answers_the_file_and_the_path_behind_the_flag() {
    let host = surface(
        "boundary-read",
        "[agent]\nplan_approval = \"auto\"\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::GET, "/plan-approval", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["auto"], true);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());

    let unconfigured = surface("boundary-read-default", "", HostGrants::NONE);
    let (_, json) = call(&unconfigured.app, Method::GET, "/plan-approval", "", false).await;
    assert_eq!(
        json["auto"], false,
        "a file that never named the flag is `ask`: {json}"
    );
}

/// The read stays open on an ungranted host: Go gates the write inside the save
/// handler only, so the pane can still show the current state.
#[tokio::test]
async fn an_ungranted_host_still_answers_the_read() {
    let host = surface(
        "boundary-read-ungated",
        "[agent]\nplan_approval = \"auto\"\n",
        HostGrants::default(),
    );
    let (status, json) = call(&host.app, Method::GET, "/plan-approval", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["auto"], true);
}

/// A granted write lands in the user file and the response is what the file now
/// says (plan_approval.go:31-34), so the pane never renders a value the next
/// read contradicts.
#[tokio::test]
async fn a_granted_write_lands_in_the_user_file_and_reads_back() {
    let host = surface("boundary-write", "", HostGrants::NONE.allow_provider_edit());

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/plan-approval",
        r#"{"auto":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["auto"], true);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
    assert!(
        written(&host.config).contains(r#"plan_approval = "auto""#),
        "the write did not reach the file: {}",
        written(&host.config)
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/plan-approval",
        r#"{"auto":false}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["auto"], false);
    // Back at the default, the key leaves the file rather than being written as
    // its own word: a render that names defaults would rewrite every file it touches.
    assert!(
        !written(&host.config).contains("plan_approval"),
        "the default is not a stored choice: {}",
        written(&host.config)
    );
    let (status, json) = call(&host.app, Method::GET, "/plan-approval", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["auto"], false);
}

/// An empty body is not "off": Go decodes a pointer and refuses when it is nil
/// (plan_approval.go:26-29), and the refusal carries no params.
#[tokio::test]
async fn a_body_that_named_nothing_is_refused_and_writes_nothing() {
    let host = surface(
        "boundary-no-choice",
        "[agent]\nplan_approval = \"auto\"\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);

    let (status, json) = call(&host.app, Method::POST, "/plan-approval", "{}", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], PLAN_APPROVAL_NO_CHOICE);
    assert_eq!(json["error"], "auto is required");
    assert!(
        json.get("params").is_none(),
        "Go sends no params at this site: {json}"
    );
    assert_eq!(
        written(&host.config),
        before,
        "a refused write moved the flag"
    );
}

/// Go decodes these bodies with a bare `json.NewDecoder`, which ignores a field
/// it does not know and bounds the stream at 4KiB (plan_approval.go:22). The
/// lenient half matters: a shell built against a wider body must not start
/// failing, and the cap half matters: a 5KiB body is a mistake, not a setting.
#[tokio::test]
async fn the_body_is_read_the_way_go_decodes_it() {
    let host = surface("boundary-body", "", HostGrants::NONE.allow_provider_edit());

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/plan-approval",
        r#"{"auto":true,"extra":[1,2]}"#,
        false,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an unknown field is ignored: {json}"
    );

    let oversized = format!(r#"{{"auto":true,"pad":"{}"}}"#, "x".repeat(4 << 10));
    let (status, json) = call(&host.app, Method::POST, "/plan-approval", &oversized, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);

    let (status, json) = call(&host.app, Method::POST, "/plan-approval", "not json", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);
}

/// A paired device holds none of the window's grant (plan_approval.go:15-18),
/// and the pane port's runtime-prefixed twin carries the same check.
#[tokio::test]
async fn a_paired_device_cannot_make_the_machine_auto_approve_plans() {
    let host = surface(
        "boundary-device",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/plan-approval",
        r#"{"auto":true}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], PLAN_APPROVAL_EDITING_DISABLED);
    assert!(
        json.get("params").is_none(),
        "Go sends no params at a grant site: {json}"
    );
    let (prefixed, _) = call(
        &host.app,
        Method::POST,
        "/rt/r1/plan-approval",
        r#"{"auto":true}"#,
        true,
    )
    .await;
    assert_eq!(prefixed, StatusCode::FORBIDDEN);
    assert_eq!(
        written(&host.config),
        before,
        "the refused save wrote the file"
    );
}

/// The route answers a verb Go never registered with the typed 405, not an axum
/// default the shell cannot phrase.
#[tokio::test]
async fn a_verb_the_pane_does_not_drive_answers_the_typed_method_refusal() {
    let host = surface(
        "boundary-method",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::DELETE, "/plan-approval", "", false).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED);
}

/// Go `defaultModeSettings` (default_mode_settings.go:8-10) answers the file's
/// word and the file: `[agent] default_mode = "plan"` is the only spelling that
/// reads as plan, and nothing else — not a project file — sets it.
#[tokio::test]
async fn the_default_mode_read_answers_the_file_behind_the_flag() {
    let host = surface(
        "default-mode-read",
        "[agent]\ndefault_mode = \"plan\"\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::GET, "/default-mode", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["plan"], true);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());

    let unconfigured = surface("default-mode-read-other", "[agent]\n", HostGrants::NONE);
    let (_, json) = call(&unconfigured.app, Method::GET, "/default-mode", "", false).await;
    assert_eq!(
        json["plan"], false,
        "a file that never named the mode starts normal: {json}"
    );
}

/// A granted write stores the word and the response is what the file now says
/// (default_mode_settings.go:31-35); back at `normal` the key leaves the file,
/// the same way the plan-approval default does.
#[tokio::test]
async fn a_default_mode_write_lands_in_the_user_file_and_reads_back() {
    let host = surface(
        "default-mode-write",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/default-mode",
        r#"{"plan":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["plan"], true);
    assert!(
        written(&host.config).contains(r#"default_mode = "plan""#),
        "the write did not reach the file: {}",
        written(&host.config)
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/default-mode",
        r#"{"plan":false}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["plan"], false);
    assert!(
        !written(&host.config).contains("default_mode ="),
        "the default is not a stored choice: {}",
        written(&host.config)
    );
    let (status, json) = call(&host.app, Method::GET, "/default-mode", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["plan"], false);
}

/// An absent `plan` is refused before the file is opened (Go's nil pointer at
/// default_mode_settings.go:27-30), and a paired device gets the grant refusal
/// with no params (:16-19), writing nothing either way.
#[tokio::test]
async fn a_default_mode_body_that_named_nothing_is_refused_and_writes_nothing() {
    let host = surface(
        "default-mode-no-choice",
        "[agent]\ndefault_mode = \"plan\"\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);

    let (status, json) = call(&host.app, Method::POST, "/default-mode", "{}", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], DEFAULT_MODE_NO_CHOICE);
    assert_eq!(json["error"], "plan is required");
    assert!(json.get("params").is_none(), "Go sends no params: {json}");

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/default-mode",
        r#"{"plan":false}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], DEFAULT_MODE_EDITING_DISABLED);
    assert!(
        json.get("params").is_none(),
        "Go sends no params at a grant site: {json}"
    );
    assert_eq!(
        written(&host.config),
        before,
        "a refused write moved the mode"
    );

    let (status, json) = call(&host.app, Method::DELETE, "/default-mode", "", false).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED);
}

/// Go `subagentClaimsSettings` (subagent_claims.go:14-17) answers the file's
/// word: only `optimistic` reads as optimistic, so a stored `strict` and an
/// unset key are both the fence.
#[tokio::test]
async fn the_subagent_claims_read_answers_the_word_in_the_file() {
    let host = surface(
        "claims-read",
        "[agent]\nsubagent_claims = \"optimistic\"\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::GET, "/subagent-claims", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["optimistic"], true);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());

    let strict = surface(
        "claims-read-strict",
        "[agent]\nsubagent_claims = \"strict\"\n",
        HostGrants::NONE,
    );
    let (_, json) = call(&strict.app, Method::GET, "/subagent-claims", "", false).await;
    assert_eq!(json["optimistic"], false, "{json}");

    let unconfigured = surface("claims-read-default", "", HostGrants::NONE);
    let (_, json) = call(
        &unconfigured.app,
        Method::GET,
        "/subagent-claims",
        "",
        false,
    )
    .await;
    assert_eq!(
        json["optimistic"], true,
        "the built-in is optimistic, not the setter's `strict`: {json}"
    );
}

/// A granted write stores its word and answers the file (boundary.go:230-234);
/// `strict` is a stored choice, not the default, so it stays in the file.
#[tokio::test]
async fn a_subagent_claims_write_lands_in_the_user_file_and_reads_back() {
    let host = surface("claims-write", "", HostGrants::NONE.allow_provider_edit());

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/subagent-claims",
        r#"{"optimistic":false}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["optimistic"], false);
    assert!(
        written(&host.config).contains(r#"subagent_claims = "strict""#),
        "the write did not reach the file: {}",
        written(&host.config)
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/subagent-claims",
        r#"{"optimistic":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["optimistic"], true);
    assert!(
        !written(&host.config).contains("subagent_claims"),
        "the default is not a stored choice: {}",
        written(&host.config)
    );
}

/// The two refusals Go has at this site (boundary.go:212, :223): an ungranted
/// caller, and a body that named nothing. Neither writes the file.
#[tokio::test]
async fn a_subagent_claims_write_refuses_an_ungranted_host_and_an_empty_body() {
    let host = surface(
        "claims-refuse",
        "[agent]\nsubagent_claims = \"strict\"\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);

    let (status, json) = call(&host.app, Method::POST, "/subagent-claims", "{}", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], SUBAGENT_CLAIMS_NO_CHOICE);
    assert_eq!(json["error"], "optimistic is required");

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/subagent-claims",
        r#"{"optimistic":true}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], SUBAGENT_CLAIMS_EDITING_DISABLED);
    assert!(
        json.get("params").is_none(),
        "Go sends no params at a grant site: {json}"
    );
    assert_eq!(written(&host.config), before, "a refused write moved it");
}

/// Go `writeLeaseSettings` (write_lease_settings.go:21-25) answers both values
/// at once: the claim word and the wait in whole minutes, where 0 means the
/// write waits as long as the turn lasts.
#[tokio::test]
async fn the_write_lease_read_answers_both_values_the_pane_edits() {
    let host = surface(
        "lease-read",
        "[agent]\nwrite_lease = \"strict\"\nwrite_lease_max_wait_minutes = 45\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::GET, "/write-lease", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["optimistic"], false);
    assert_eq!(json["maxWaitMinutes"], 45);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());

    let unconfigured = surface("lease-read-default", "", HostGrants::NONE);
    let (_, json) = call(&unconfigured.app, Method::GET, "/write-lease", "", false).await;
    assert_eq!(
        json["optimistic"], true,
        "the built-in is optimistic: {json}"
    );
    assert_eq!(json["maxWaitMinutes"], 0, "no stored limit: {json}");
}

/// One body, either field (boundary.go:251-271): the wait moves without the
/// word and leaves it as the file had it, and both values back at their
/// defaults leave the file rather than naming the defaults.
#[tokio::test]
async fn a_write_lease_body_may_name_either_value_or_both() {
    let host = surface(
        "lease-write",
        "[agent]\nwrite_lease = \"strict\"\n",
        HostGrants::NONE.allow_provider_edit(),
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/write-lease",
        r#"{"maxWaitMinutes":45}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["optimistic"], false, "the word was not named: {json}");
    assert_eq!(json["maxWaitMinutes"], 45);
    assert!(
        written(&host.config).contains("write_lease_max_wait_minutes = 45"),
        "the wait did not reach the file: {}",
        written(&host.config)
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/write-lease",
        r#"{"optimistic":true,"maxWaitMinutes":0}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["optimistic"], true);
    assert_eq!(json["maxWaitMinutes"], 0);
    let file = written(&host.config);
    assert!(
        !file.contains("write_lease"),
        "both values are back at their defaults: {file}"
    );
}

/// Go's two body refusals (:259-266): naming nothing is not a save, and a
/// negative wait is refused rather than clamped into the file. An ungranted
/// caller gets the grant code before either check runs.
#[tokio::test]
async fn a_write_lease_body_refuses_no_choice_and_a_negative_wait() {
    let host = surface(
        "lease-refuse",
        "[agent]\nwrite_lease_max_wait_minutes = 30\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);

    let (status, json) = call(&host.app, Method::POST, "/write-lease", "{}", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], WRITE_LEASE_NO_CHOICE);
    assert_eq!(json["error"], "optimistic or maxWaitMinutes is required");

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/write-lease",
        r#"{"maxWaitMinutes":-1}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], WRITE_LEASE_BAD_WAIT);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/write-lease",
        r#"{"optimistic":false}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], WRITE_LEASE_EDITING_DISABLED);
    assert_eq!(
        written(&host.config),
        before,
        "a refused write moved the lease"
    );
}

// ---------------------------------------------------------------------------
// The three display panes: the changed-files pill, the turn fold, the narration.
// ---------------------------------------------------------------------------

/// Go `ChangedFilesSettings` (changed_files_settings.go:13-16) answers the flag
/// and the user file that holds it, and the built-in is "shown".
#[tokio::test]
async fn the_changed_files_read_answers_the_file_behind_the_pill() {
    let host = surface(
        "cf-read",
        "[ui]\nshow_changed_files = false\n",
        HostGrants::NONE,
    );
    let (status, json) = call(&host.app, Method::GET, "/changed-files-settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["show"], false);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
    assert_eq!(
        json.as_object().expect("an object").len(),
        2,
        "Go sends exactly `show` and `path`: {json}"
    );

    let unconfigured = surface("cf-read-default", "", HostGrants::NONE);
    let (_, json) = call(
        &unconfigured.app,
        Method::GET,
        "/changed-files-settings",
        "",
        false,
    )
    .await;
    assert_eq!(json["show"], true, "the built-in draws the pill: {json}");
}

/// Go `FoldWorkSettings` (fold_work_settings.go:12-15) answers the fold flag,
/// whose built-in is off: every step stays drawn until the file says otherwise.
#[tokio::test]
async fn the_fold_work_read_answers_the_file_behind_the_fold() {
    let host = surface("fw-read", "[ui]\nfold_turn_work = true\n", HostGrants::NONE);
    let (status, json) = call(&host.app, Method::GET, "/fold-work-settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["fold"], true);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
    assert_eq!(
        json.as_object().expect("an object").len(),
        2,
        "Go sends exactly `fold` and `path`: {json}"
    );

    let unconfigured = surface("fw-read-default", "", HostGrants::NONE);
    let (_, json) = call(
        &unconfigured.app,
        Method::GET,
        "/fold-work-settings",
        "",
        false,
    )
    .await;
    assert_eq!(json["fold"], false, "the built-in draws every step: {json}");
}

/// Go reads the resolved accessor, not the stored string
/// (turn_narration_settings.go:21-24): an unset key and a hand-written stray word
/// both answer `brief`, and only that word reads as detailed.
#[tokio::test]
async fn the_turn_narration_read_answers_the_resolved_word() {
    for (seed, want) in [
        ("", "brief"),
        ("[agent]\nturn_narration = \"verbose\"\n", "brief"),
        ("[agent]\nturn_narration = \"DETAILED\"\n", "detailed"),
        ("[agent]\nturn_narration = \"detailed\"\n", "detailed"),
    ] {
        let host = surface("narr-read", seed, HostGrants::NONE);
        let (status, json) = call(
            &host.app,
            Method::GET,
            "/turn-narration-settings",
            "",
            false,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "seed {seed:?}: {json}");
        assert_eq!(json["level"], want, "seed {seed:?} read {json}");
        assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
        assert_eq!(
            json.as_object().expect("an object").len(),
            2,
            "Go sends exactly `level` and `path`: {json}"
        );
    }
}

/// The read is the bound user file and nothing else: a project-spelled
/// `reasonix.toml` beside it never moves the answer, because Go's three panes
/// read `UserConfigPath()` alone.
#[tokio::test]
async fn the_display_panes_read_the_bound_user_file_alone() {
    let host = surface(
        "pane-scope",
        "[ui]\nfold_turn_work = true\n",
        HostGrants::NONE,
    );
    std::fs::write(
        host.config.with_file_name("reasonix.toml"),
        "[ui]\nshow_changed_files = false\nfold_turn_work = false\n[agent]\nturn_narration = \"detailed\"\n",
    )
    .expect("seed the project-shaped file");

    let (_, json) = call(&host.app, Method::GET, "/fold-work-settings", "", false).await;
    assert_eq!(json["fold"], true, "a second file moved the fold: {json}");
    let (_, json) = call(&host.app, Method::GET, "/changed-files-settings", "", false).await;
    assert_eq!(json["show"], true, "a second file moved the pill: {json}");
    let (_, json) = call(
        &host.app,
        Method::GET,
        "/turn-narration-settings",
        "",
        false,
    )
    .await;
    assert_eq!(
        json["level"], "brief",
        "a second file moved the level: {json}"
    );
}

/// A write reaches the file, and back at the built-in the key leaves it rather
/// than being stored as its own default (changed_files_settings.go:19-25).
#[tokio::test]
async fn a_changed_files_write_lands_in_the_user_file_and_reads_back() {
    let host = surface("cf-write", "", HostGrants::NONE);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/changed-files-settings",
        r#"{"show":false}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["show"], false);
    assert!(
        written(&host.config).contains("show_changed_files = false"),
        "the write did not reach the file: {}",
        written(&host.config)
    );
    assert!(
        !Config::load_for_edit(&host.config).ui.show_changed_files,
        "the next read contradicts the write"
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/changed-files-settings",
        r#"{"show":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(
        !written(&host.config).contains("show_changed_files"),
        "the default is not a stored choice: {}",
        written(&host.config)
    );
}

/// The fold's built-in is off, so `true` is the stored choice and `false` the
/// value that leaves the file (fold_work_settings.go:18-24). The reload is the
/// render-gap pin: a field named in the struct but not in the renderer passes
/// every other assertion here and fails `Config::load_for_edit`.
#[tokio::test]
async fn a_fold_work_write_lands_in_the_user_file_and_survives_a_reload() {
    let host = surface("fw-write", "", HostGrants::NONE);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/fold-work-settings",
        r#"{"fold":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["fold"], true);
    let file = written(&host.config);
    assert!(
        file.contains("[ui]") && file.contains("fold_turn_work = true"),
        "the write did not reach the file: {file}"
    );
    assert!(
        Config::load_for_edit(&host.config).ui.fold_turn_work,
        "the next read contradicts the write: {file}"
    );

    let (status, _) = call(
        &host.app,
        Method::POST,
        "/fold-work-settings",
        r#"{"fold":false}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !written(&host.config).contains("fold_turn_work"),
        "the default is not a stored choice: {}",
        written(&host.config)
    );
    assert!(
        !Config::load_for_edit(&host.config).ui.fold_turn_work,
        "turning it back off did not reach the file"
    );
}

/// Go stores the normalized word, so `brief` is a written choice rather than the
/// empty key the file started with (turn_narration_settings.go:28-35 with
/// `NormalizeTurnNarration` at turn_narration.go:12-17).
#[tokio::test]
async fn a_turn_narration_write_lands_in_the_user_file_and_survives_a_reload() {
    let host = surface("narr-write", "", HostGrants::NONE);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/turn-narration-settings",
        r#"{"level":"detailed"}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["level"], "detailed");
    let file = written(&host.config);
    assert!(
        file.contains(r#"turn_narration = "detailed""#),
        "the write did not reach the file: {file}"
    );
    assert_eq!(
        Config::load_for_edit(&host.config).turn_narration(),
        "detailed",
        "the next read contradicts the write: {file}"
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/turn-narration-settings",
        r#"{"level":"brief"}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["level"], "brief");
    let file = written(&host.config);
    assert!(
        file.contains(r#"turn_narration = "brief""#),
        "Go writes the resolved word, not the empty key: {file}"
    );
    assert_eq!(
        Config::load_for_edit(&host.config).turn_narration(),
        "brief",
        "the reload contradicts the store: {file}"
    );
}

/// The two flag panes answer Go's shared bad body for a body that named nothing
/// (changed_files_settings.go:21, fold_work_settings.go:21) — not a family
/// `no_choice` code, which is what the `[agent]` panes spell.
#[tokio::test]
async fn the_flag_panes_refuse_a_body_that_named_nothing() {
    for (path, body) in [
        ("/changed-files-settings", "{}"),
        ("/fold-work-settings", "{}"),
        ("/changed-files-settings", "not json"),
        ("/fold-work-settings", "not json"),
    ] {
        let host = surface(
            "pane-no-choice",
            "[ui]\nshow_changed_files = false\nfold_turn_work = true\n",
            HostGrants::NONE,
        );
        let before = written(&host.config);

        let (status, json) = call(&host.app, Method::POST, path, body, false).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body:?}: {json}");
        assert_eq!(json["code"], BAD_BODY, "{path} {body:?}: {json}");
        assert_eq!(written(&host.config), before, "{path} wrote on a refusal");
    }
}

/// Go's level check (turn_narration_settings.go:25) runs before any write, so an
/// unknown word is the shared bad body and never the normalized `brief`.
#[tokio::test]
async fn the_turn_narration_pane_refuses_an_unknown_level_before_it_writes() {
    let host = surface(
        "narr-bad-level",
        "[agent]\nturn_narration = \"detailed\"\n",
        HostGrants::NONE,
    );
    let before = written(&host.config);

    for body in [
        "{}",
        r#"{"level":""}"#,
        r#"{"level":"verbose"}"#,
        r#"{"level":null}"#,
    ] {
        let (status, json) = call(
            &host.app,
            Method::POST,
            "/turn-narration-settings",
            body,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], BAD_BODY, "{body}: {json}");
    }
    assert_eq!(
        written(&host.config),
        before,
        "a refused level moved the file"
    );
}

/// Go caps each of the three bodies at 1KiB (changed_files_settings.go:21 and its
/// two siblings), tighter than the `[agent]` panes' 4KiB, and reads it leniently:
/// an unknown field is ignored, not rejected.
#[tokio::test]
async fn the_display_pane_bodies_are_bounded_where_go_bounds_them() {
    let host = surface("pane-body", "", HostGrants::NONE);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/fold-work-settings",
        r#"{"fold":true,"extra":[1,2]}"#,
        false,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an unknown field is ignored: {json}"
    );

    let just_under = format!(r#"{{"fold":true,"pad":"{}"}}"#, "x".repeat(900));
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/fold-work-settings",
        &just_under,
        false,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "900 bytes of pad is under the cap: {json}"
    );

    let oversized = format!(r#"{{"fold":true,"pad":"{}"}}"#, "x".repeat(1 << 10));
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/fold-work-settings",
        &oversized,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);
}

/// Go gates none of the three on `providerEdit`: the handlers read no `s.grants`,
/// unlike plan_approval.go:16, so a paired device may move the drawing flags of
/// the window it watches and no grant row exists for them.
#[tokio::test]
async fn a_paired_device_may_move_the_drawing_flags_it_watches() {
    let host = surface("pane-device", "", HostGrants::NONE);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/fold-work-settings",
        r#"{"fold":true}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "no grant gates this pane: {json}");
    assert!(
        written(&host.config).contains("fold_turn_work = true"),
        "the write did not reach the file: {}",
        written(&host.config)
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/changed-files-settings",
        r#"{"show":false}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/turn-narration-settings",
        r#"{"level":"detailed"}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["level"], "detailed");
}

/// A config the loader could not parse is the shared `config.unparsed` conflict,
/// never a 400 blaming a caller who sent a well-formed body
/// (Go's `saveFailed` → `refuseUnparsedConfig`, fail.go:139-141).
#[tokio::test]
async fn an_unparsable_user_config_refuses_the_write_as_the_file_it_is() {
    let host = surface(
        "pane-unparsed",
        "[ui\nfold_turn_work = true\n",
        HostGrants::NONE,
    );
    let before = written(&host.config);

    for (path, body) in [
        ("/changed-files-settings", r#"{"show":false}"#),
        ("/fold-work-settings", r#"{"fold":true}"#),
        ("/turn-narration-settings", r#"{"level":"detailed"}"#),
    ] {
        let (status, json) = call(&host.app, Method::POST, path, body, false).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {json}");
        assert_eq!(json["code"], "config.unparsed", "{path}: {json}");
        assert_eq!(
            json["params"]["path"].as_str().unwrap_or_default(),
            host.config.to_string_lossy(),
            "{path} must name the file to fix"
        );
    }
    assert_eq!(
        written(&host.config),
        before,
        "a refused save rewrote the file"
    );
}

/// A write the disk refused carries the family's own identity and the cause as
/// `params.detail` (the three `saveFailed` sites), so the shell tells the pill
/// pane's failure from the fold pane's without matching a sentence.
#[tokio::test]
async fn a_refused_display_write_names_the_family_that_failed() {
    for (path, body, code) in [
        (
            "/changed-files-settings",
            r#"{"show":false}"#,
            CHANGED_FILES_SAVE_FAILED,
        ),
        (
            "/fold-work-settings",
            r#"{"fold":true}"#,
            FOLD_WORK_SAVE_FAILED,
        ),
        (
            "/turn-narration-settings",
            r#"{"level":"detailed"}"#,
            TURN_NARRATION_SAVE_FAILED,
        ),
    ] {
        let host = surface("pane-save-failed", "", HostGrants::NONE);
        // A directory where the user config belongs: the save has nowhere to put
        // its temp file, and nothing about the request is wrong.
        std::fs::remove_file(&host.config).expect("clear the config file");
        std::fs::create_dir(&host.config).expect("a directory in its place");

        let (status, json) = call(&host.app, Method::POST, path, body, false).await;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {json} for a body the pane may send"
        );
        assert_eq!(json["code"], code, "{path}: {json}");
        assert!(
            !json["params"]["detail"]
                .as_str()
                .unwrap_or_default()
                .is_empty(),
            "{path} lost the cause: {json}"
        );
    }
}

/// Each pane answers a verb Go never registered with the typed 405, so the shell
/// gets one envelope for a wrong method across the whole family.
#[tokio::test]
async fn a_verb_the_display_panes_do_not_drive_answers_the_typed_method_refusal() {
    let host = surface("pane-method", "", HostGrants::NONE);
    for path in [
        "/changed-files-settings",
        "/fold-work-settings",
        "/turn-narration-settings",
    ] {
        for method in [Method::DELETE, Method::PUT] {
            let (status, json) = call(&host.app, method.clone(), path, "", false).await;
            assert_eq!(
                status,
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} {path}: {json}"
            );
            assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{method} {path}: {json}");
        }
    }
}

// ---------------------------------------------------------------------------
// /shell (Go frontend/serve/shell.go:10-11)
// ---------------------------------------------------------------------------

/// Go `shellSettings` (frontend/serve/shell.go:14-16) is the read half, and Go gates only the
/// write: an ungranted host still sees what the machine runs.
#[tokio::test]
async fn the_shell_read_answers_the_pin_and_the_resolved_interpreter() {
    let host = surface(
        "shell-read",
        "[tools.shell]\nprefer = \"bash\"\npath = \"/bin/bash\"\nargs = [\"-l\"]\n",
        HostGrants::NONE,
    );
    let (status, json) = call(&host.app, Method::GET, "/shell", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["prefer"], "bash", "{json}");
    assert_eq!(json["path"], "/bin/bash", "{json}");
    assert_eq!(json["args"], serde_json::json!(["-l"]), "{json}");
    for key in ["effective", "auto", "platform"] {
        assert!(json.get(key).is_some(), "/shell must carry {key}: {json}");
    }
    // A launcher line this machine cannot place binds nothing
    // (`shell_launcher.go:117`): Windows-only, absolute local path. The pane
    // echoes the stored declaration and keeps the detected interpreter.
    assert_eq!(json["effective"], json["auto"], "{json}");
    assert!(
        json["platform"].as_str().is_some_and(|p| !p.is_empty()),
        "the pane names the machine it read: {json}"
    );
    let options = json
        .get("options")
        .and_then(|v| v.as_array())
        .expect("options is a list");
    for option in options {
        for key in ["name", "path", "supportsAndAnd", "prefer"] {
            assert!(option.get(key).is_some(), "option missing {key}: {option}");
        }
    }
}

/// Go `ShellSettings()` (`session/control/shell.go:61-65`): `effective` is what a command is
/// handed to, and a declaration that resolves away from detection changes it.
/// The pinned file is this test binary — a real absolute local path no
/// detection can produce — so the pane cannot answer the detected row.
#[tokio::test]
async fn the_shell_read_reports_a_declared_pin_as_the_interpreter_in_force() {
    let exe = std::env::current_exe()
        .expect("the test binary is a real absolute local file")
        .to_string_lossy()
        .into_owned();
    let escaped = exe.replace('\\', "\\\\");
    let host = surface(
        "shell-read-pinned",
        &format!("[tools.shell]\nprefer = \"powershell\"\npath = \"{escaped}\"\n"),
        HostGrants::NONE,
    );
    let (status, json) = call(&host.app, Method::GET, "/shell", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["prefer"], "powershell", "{json}");
    assert_eq!(
        json["effective"]["path"], exe,
        "the declared pin is not what the pane calls in force: {json}"
    );
    assert_ne!(
        json["effective"], json["auto"],
        "a pin that resolves is not the detected interpreter: {json}"
    );
}

/// Go's default read (`session/control/shell.go:50-56`): an unset `prefer` answers
/// `"auto"`, and an absent pin is omitted rather than sent as the empty string.
#[tokio::test]
async fn the_shell_read_answers_auto_when_the_file_pins_nothing() {
    let host = surface("shell-read-default", "", HostGrants::NONE);
    let (status, json) = call(&host.app, Method::GET, "/shell", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["prefer"], "auto", "{json}");
    assert!(
        json.get("path").is_none(),
        "an unpinned file sends no path: {json}"
    );
    assert!(
        json.get("args").is_none(),
        "an unpinned file sends no args: {json}"
    );
    assert_eq!(
        json["effective"], json["auto"],
        "with nothing pinned the session runs what detection picked"
    );
}

/// Go `saveShellSettings` (frontend/serve/shell.go:33-46) persists the choice and rebuilds in
/// place, because boot binds the interpreter into the shell tool. This build has
/// no in-place rebuild: the write refuses with the code that names it, while the
/// read answers the file — what the next launch binds — so the running session
/// keeps its card. `/context/window` chose the same split for the same gap.
#[tokio::test]
async fn a_shell_write_lands_in_the_user_file_and_names_the_rebinding_it_cannot_do() {
    let exe = std::env::current_exe()
        .expect("the test binary is a real absolute local file")
        .to_string_lossy()
        .into_owned();
    let body = format!(
        r#"{{"prefer":"powershell","path":"{}"}}"#,
        exe.replace('\\', "\\\\")
    );
    let host = surface("shell-save", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(&host.app, Method::POST, "/shell", &body, false).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SHELL_REBUILD_UNAVAILABLE, "{json}");
    let on_disk = written(&host.config);
    assert!(
        on_disk.contains("powershell"),
        "the write reached no file: {on_disk}"
    );
    let (status, reread) = call(&host.app, Method::GET, "/shell", "", false).await;
    assert_eq!(status, StatusCode::OK, "{reread}");
    assert_eq!(reread["prefer"], "powershell", "{reread}");
    // The saved declaration is what a launch binds, so it answers as in force;
    // that the running session never rebound is the refusal's own fact.
    assert_eq!(reread["effective"]["path"], exe, "{reread}");
    assert_ne!(reread["effective"], reread["auto"], "{reread}");
}

/// Go's `prefer` table (`edit_shell.go:13-29`, mirrored by
/// `normalize_shell_prefer`) is the whole validation this build can do, and a
/// word outside it is the caller's mistake: 400 with the family's own code, and
/// the file untouched.
#[tokio::test]
async fn a_shell_body_naming_an_unknown_prefer_is_refused_and_writes_nothing() {
    let host = surface(
        "shell-bad-prefer",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/shell",
        r#"{"prefer":"cmd","path":""}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], SHELL_REJECTED, "{json}");
    assert_eq!(written(&host.config), before, "a refused save wrote");
}

/// Go `frontend/serve/shell.go:24-26` shares the provider-edit grant with every other route
/// that writes the machine's own config: a networked client must not pick which
/// program the agent's commands are handed to.
#[tokio::test]
async fn a_paired_device_cannot_pick_the_interpreter_the_machine_runs() {
    let host = surface("shell-grant", "", HostGrants::NONE.allow_provider_edit());
    let before = written(&host.config);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/shell",
        r#"{"prefer":"bash","path":""}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], SHELL_EDITING_DISABLED, "{json}");
    assert!(
        json.get("params").is_none(),
        "Go sends no params at a grant site (fail.go:18-30): {json}"
    );
    // The runtime-prefixed twin dispatches into the same handler, so a mount
    // that only gated the bare face is caught here.
    let (prefixed, _) = call(
        &host.app,
        Method::POST,
        "/rt/r1/shell",
        r#"{"prefer":"bash","path":""}"#,
        true,
    )
    .await;
    assert_eq!(
        prefixed,
        StatusCode::FORBIDDEN,
        "the runtime-prefixed twin answered anyway"
    );
    assert_eq!(written(&host.config), before, "a refused save wrote");
}

/// The same body from the window on a host that granted nothing is refused too:
/// fail-closed is not device-only.
#[tokio::test]
async fn an_ungranted_host_refuses_its_own_shell_write() {
    let host = surface("shell-ungranted-host", "", HostGrants::default());
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/shell",
        r#"{"prefer":"bash","path":""}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], SHELL_EDITING_DISABLED, "{json}");
}

/// Go registers two verbs for this pane; a third answers the family's typed 405.
#[tokio::test]
async fn the_shell_pane_refuses_a_verb_go_never_registered() {
    let host = surface("shell-method", "", HostGrants::NONE);
    for method in [Method::DELETE, Method::PUT] {
        let (status, json) = call(&host.app, method.clone(), "/shell", "", false).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} /shell: {json}"
        );
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{method} /shell: {json}");
    }
}

// ---------------------------------------------------------------------------
// /sandbox (Go boundary.go:23-24)
// ---------------------------------------------------------------------------

/// The GOOS spelling the read names the machine with.
fn goos() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

/// Go `sandboxSettings` (boundary.go:23) answers the file's jail beside what
/// this host can run: the declaration, the effective expansion, the platform
/// word, and the file itself. `shadowedBy` has no Rust counterpart, so the
/// answer never carries it.
#[tokio::test]
async fn the_sandbox_read_answers_the_config_and_the_host_it_runs_on() {
    let host = surface(
        "sandbox-read",
        "[sandbox]\nnetwork = true\nallow_write = [\"D:\\\\sandboxed\"]\n\n[tools]\nprotect_changed_files = false\n",
        HostGrants::NONE,
    );
    let (status, json) = call(&host.app, Method::GET, "/sandbox", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["network"], true, "{json}");
    assert_eq!(
        json["allowWrite"],
        serde_json::json!(["D:\\sandboxed"]),
        "{json}"
    );
    assert_eq!(json["protectChangedFiles"], false, "{json}");
    assert_eq!(json["platform"], goos(), "{json}");
    assert_eq!(
        json["path"],
        host.config.to_string_lossy().as_ref(),
        "{json}"
    );
    // An empty word is the platform default in force, not "off": Windows reads
    // the integrity flag (off until it is set), elsewhere unset enforces.
    let (bash, effective) = if cfg!(windows) {
        ("off", "off")
    } else {
        ("", "enforce")
    };
    assert_eq!(json["bash"], bash, "{json}");
    assert_eq!(json["effectiveBash"], effective, "{json}");
    assert!(
        json["effectiveWriteRoots"]
            .as_array()
            .expect("a list")
            .iter()
            .any(|root| root == "D:\\sandboxed"),
        "the confiner's roots carry the configured allow_write: {json}"
    );
    // Unavailable hosts say why, in code the reader can phrase.
    let available = json["available"].as_bool().expect("a boolean");
    assert_eq!(!available, json.get("whyCode").is_some(), "{json}");
    assert_eq!(!available, json.get("why").is_some(), "{json}");
    assert!(
        json.get("shadowedBy").is_none(),
        "no project-layer comparison exists in this build: {json}"
    );
}

/// Go `saveSandboxSettings` (boundary.go:126-161) persists the jail and answers
/// the fresh read; this build has no in-place rebuild, so the running session
/// keeps the boundary it was built with and the next launch binds this one.
#[tokio::test]
async fn a_sandbox_write_lands_in_the_user_file_and_answers_the_fresh_read() {
    let host = surface("sandbox-write", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/sandbox",
        r#"{"bash":"off","network":true,"workspaceRoot":"","allowWrite":[],"protectChangedFiles":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["bash"], "off", "{json}");
    assert_eq!(json["network"], true, "{json}");
    assert_eq!(json["protectChangedFiles"], true, "{json}");
    // bash and [tools] are the sandbox keys the user render carries today
    // (render_scope.rs); network=true is the built-in default, so the file
    // omits it and the fresh read answers the asked value either way.
    let file = written(&host.config);
    assert!(
        file.contains("bash = \"off\"") && file.contains("protect_changed_files = true"),
        "the write did not reach the file: {file}"
    );
    let (status, reread) = call(&host.app, Method::GET, "/sandbox", "", false).await;
    assert_eq!(status, StatusCode::OK, "{reread}");
    assert_eq!(reread["network"], true, "{reread}");
    assert_eq!(reread["protectChangedFiles"], true, "{reread}");
}

/// Go's word table (control/boundary.go:240-247) is the whole bash validation,
/// and a word outside it is the caller's mistake: 400 with the family's own
/// code, the file untouched.
#[tokio::test]
async fn a_sandbox_body_naming_an_unknown_bash_word_is_refused_and_writes_nothing() {
    let host = surface(
        "sandbox-bad-word",
        "[sandbox]\nnetwork = true\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);
    // Go trims and lowercases before the table (control/boundary.go:240), so
    // " ENFORCE " is the known word enforce, never a rejection.
    for word in ["jail", "Enforced", "unconfined"] {
        let (status, json) = call(
            &host.app,
            Method::POST,
            "/sandbox",
            &format!(r#"{{"bash":"{word}"}}"#),
            false,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{word:?}: {json}");
        assert_eq!(json["code"], SANDBOX_REJECTED, "{word:?}: {json}");
        assert_eq!(written(&host.config), before, "{word:?} wrote the file");
    }
}

/// Go's availability refusal (control/boundary.go:248-252) fires only where
/// nothing is on file: a host with no backend that is asked for enforce gets the
/// conflict, with the remediation behind the host's own code. This build offers
/// no Windows backend, so the arm is deterministic there; elsewhere it needs a
/// host that genuinely cannot confine.
#[cfg(windows)]
#[tokio::test]
async fn a_host_without_a_backend_refuses_a_new_enforce_word() {
    let host = surface(
        "sandbox-unavailable",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/sandbox",
        r#"{"bash":"enforce"}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SANDBOX_UNAVAILABLE, "{json}");
    assert!(
        json["error"]
            .as_str()
            .unwrap_or_default()
            .starts_with("bash sandbox requested but unavailable on this host"),
        "{json}"
    );
    assert_eq!(written(&host.config), "", "a refused save wrote the file");
}

/// A file already holding enforce keeps saving its other fields, and bash
/// itself stays refused at run time either way (control/boundary.go:248-252).
#[tokio::test]
async fn an_enforce_word_already_on_file_saves_without_the_availability_refusal() {
    let host = surface(
        "sandbox-enforce-saved",
        "[sandbox]\nbash = \"enforce\"\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/sandbox",
        r#"{"bash":"enforce","network":false,"protectChangedFiles":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    // The gate reads the word on file (control/boundary.go:248), so a saved
    // enforce saves without the availability refusal.
    let file = written(&host.config);
    assert!(
        file.contains("bash = \"enforce\"") && file.contains("protect_changed_files = true"),
        "{file}"
    );
    // windows_integrity cannot reach the user file yet: the user render's
    // [sandbox] section is bash-only, so on Windows the fresh mode reads off
    // until that render ports; elsewhere bash itself is the mode.
    let bash = if cfg!(windows) { "off" } else { "enforce" };
    assert_eq!(json["bash"], bash, "{json}");
}

/// A new absolute allow entry is a standing write grant, judged where Go judges
/// it (control/boundary.go:257-267): the home folder is too broad, and the
/// refusal carries Go's own code with the folder sentence.
#[tokio::test]
async fn a_sandbox_write_refuses_a_write_grant_on_the_home_folder() {
    let host = surface(
        "sandbox-too-broad",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let home = host
        ._scratch
        .path()
        .join("home")
        .to_string_lossy()
        .into_owned();
    let body = format!(r#"{{"allowWrite":["{}"]}}"#, home.replace('\\', "\\\\"));
    let (status, json) = call(&host.app, Method::POST, "/sandbox", &body, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "workspace_roots.too_broad", "{json}");
    assert_eq!(json["error"], "this folder cannot be granted write access");
    assert_eq!(written(&host.config), "", "a refused save wrote the file");
}

/// The same grant gate the other `[tools]` writes ride (boundary.go:141): a
/// paired device holds none of it, and the runtime-prefixed twin dispatches
/// into the same gate.
#[tokio::test]
async fn a_paired_device_cannot_widen_the_jail() {
    let host = surface("sandbox-grant", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/sandbox",
        r#"{"bash":"off"}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], SANDBOX_EDITING_DISABLED, "{json}");
    assert!(
        json.get("params").is_none(),
        "Go sends no params at a grant site: {json}"
    );
    let (prefixed, _) = call(
        &host.app,
        Method::POST,
        "/rt/r1/sandbox",
        r#"{"bash":"off"}"#,
        true,
    )
    .await;
    assert_eq!(prefixed, StatusCode::FORBIDDEN);
}

/// Fail-closed is not device-only: the same body from the window on a host that
/// granted nothing is refused too.
#[tokio::test]
async fn an_ungranted_host_refuses_its_own_sandbox_write() {
    let host = surface("sandbox-ungranted-host", "", HostGrants::default());
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/sandbox",
        r#"{"bash":"off"}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], SANDBOX_EDITING_DISABLED, "{json}");
}

/// Go caps this body at 32KiB (boundary.go:137): the whole jail in one write,
/// so a wider body is a mistake, not a setting.
#[tokio::test]
async fn the_sandbox_body_is_bounded_where_go_bounds_it() {
    let host = surface("sandbox-body", "", HostGrants::NONE.allow_provider_edit());
    let oversized = format!(r#"{{"bash":"off","pad":"{}"}}"#, "x".repeat(32 << 10));
    let (status, json) = call(&host.app, Method::POST, "/sandbox", &oversized, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);

    let just_under = format!(r#"{{"bash":"off","pad":"{}"}}"#, "x".repeat(1000));
    let (status, json) = call(&host.app, Method::POST, "/sandbox", &just_under, false).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "1KB of pad is under the cap: {json}"
    );
}

/// Go registers two verbs for this pane; a third answers the family's typed 405.
#[tokio::test]
async fn the_sandbox_pane_refuses_a_verb_go_never_registered() {
    let host = surface("sandbox-method", "", HostGrants::NONE);
    for method in [Method::DELETE, Method::PUT] {
        let (status, json) = call(&host.app, method.clone(), "/sandbox", "", false).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} /sandbox: {json}"
        );
        assert_eq!(
            json["code"], METHOD_NOT_ALLOWED,
            "{method} /sandbox: {json}"
        );
    }
}
