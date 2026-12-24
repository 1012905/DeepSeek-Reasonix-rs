//! The `/feedback` family against the production router (Go
//! `frontend/serve/feedback.go:60-77`): the shapes the Studio shell sends and
//! reads, the refusal identity of every failure, the pre-seam body validation,
//! and the device/host split.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use base64::Engine as _;
use reasonix_agent::sink::Sink;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::feedback::{
    DEFAULT_LIMITS, Draft, EffectiveLimits, FeedbackError, FeedbackOptions, FeedbackService, Image,
    Item, LimitWindow, Mine, ProcessMemory, Profile, Promotion, Receipt, Reply, ReplyReceipt,
};
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::reach::mark_device_reach;
use reasonix_serve::refuse::{BAD_BODY, DEVICE_HOST_ONLY, METHOD_NOT_ALLOWED};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "tkn";

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create feedback test temp dir")
}

/// Roots the temp home so the test never writes a developer's real config.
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

/// What the seam last received, so a test says the route forwarded the shape
/// rather than only that something answered.
#[derive(Debug, Default)]
struct Seen {
    calls: Vec<String>,
    draft: Option<Draft>,
    reply: Option<(String, String, usize)>,
    up_to: Option<i64>,
    level: Option<i64>,
}

#[derive(Clone, Default)]
struct Fake {
    seen: Arc<Mutex<Seen>>,
    outcome: Arc<Mutex<Option<FeedbackError>>>,
}

impl Fake {
    fn fail_with(&self, error: Option<FeedbackError>) {
        *self.outcome.lock().unwrap() = error;
    }

    fn note(&self, call: &str) -> Result<(), FeedbackError> {
        self.seen.lock().unwrap().calls.push(call.to_owned());
        match self.outcome.lock().unwrap().as_ref() {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

impl FeedbackService for Fake {
    fn display_name(&self) -> String {
        "Ann".to_owned()
    }

    fn submit(&self, draft: Draft) -> Result<Receipt, FeedbackError> {
        self.seen.lock().unwrap().draft = Some(draft);
        self.note("submit")?;
        Ok(Receipt {
            receipt: "r7".to_owned(),
            status: "received".to_owned(),
            created_at: "2026-01-02T03:04:05Z".to_owned(),
            redacted: true,
            under_review: true,
        })
    }

    fn list_mine(&self) -> Result<Mine, FeedbackError> {
        self.note("list_mine")?;
        Ok(Mine {
            items: vec![item()],
            offline: true,
            unread: 2,
            has_new: true,
            profile: Some(profile()),
            promotion: Some(Promotion { from: 1, to: 2 }),
        })
    }

    fn reply(
        &self,
        receipt: &str,
        body: &str,
        images: &[Image],
    ) -> Result<ReplyReceipt, FeedbackError> {
        self.seen.lock().unwrap().reply = Some((
            receipt.to_owned(),
            body.to_owned(),
            images.iter().map(|image| image.data.len()).sum(),
        ));
        self.note("reply")?;
        Ok(ReplyReceipt {
            reply_id: 11,
            created_at: "2026-01-02T03:04:06Z".to_owned(),
        })
    }

    fn mark_seen(&self, receipt: &str, up_to: i64) -> Result<(), FeedbackError> {
        self.seen.lock().unwrap().up_to = Some(up_to);
        self.note(&format!("seen:{receipt}"))
    }

    fn ack_promotion(&self, level: i64) -> Result<(), FeedbackError> {
        self.seen.lock().unwrap().level = Some(level);
        self.note("ack")
    }

    fn withdraw(&self, receipt: &str) -> Result<(), FeedbackError> {
        self.note(&format!("withdraw:{receipt}"))
    }
}

fn item() -> Item {
    Item {
        receipt: "r7".to_owned(),
        category: "bug".to_owned(),
        title_snippet: "the body cut to a snip".to_owned(),
        status: "needs_info".to_owned(),
        issue_number: Some(415),
        issue_url: String::new(),
        resolved_version: String::new(),
        duplicate_of: None,
        status_unavailable: false,
        needs_input: true,
        under_review: false,
        replies: vec![Reply {
            id: 7,
            author: "maintainer".to_owned(),
            body: "can you say which page".to_owned(),
            created_at: "2026-01-02T03:04:06Z".to_owned(),
        }],
        unread_replies: 1,
        other_install: false,
        created_at: "2026-01-02T03:04:05Z".to_owned(),
        updated_at: "2026-01-02T03:04:06Z".to_owned(),
    }
}

fn profile() -> Profile {
    Profile {
        level: 2,
        adopted_count: 5,
        current_threshold: 3,
        next_level: Some(3),
        next_threshold: Some(9),
        remaining: Some(4),
        trust_state: "active".to_owned(),
        trust_expires_at: Some("2026-06-01T00:00:00Z".to_owned()),
        observed_at: "2026-01-02T03:04:05Z".to_owned(),
        effective_limits: EffectiveLimits {
            reports_per_hour: 4,
            reports_per_day: 10,
            replies_per_hour: 20,
        },
    }
}

struct QuietSink;

impl Sink for QuietSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct QuietKit;

impl RuntimeKitFactory for QuietKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(Broadcaster::new()) as Arc<dyn BroadcasterHandle>,
            sink: Arc::new(QuietSink),
            approval: None,
        }
    }
}

/// One assembled surface: the production router over a real hub, with the feedback
/// options a host would state.
fn surface(name: &str, feedback: FeedbackOptions) -> (Router, TempDir) {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(&config, "").expect("seed the config");
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().join("state"),
        },
        HubOptions {
            spec: Default::default(),
            kit: Arc::new(QuietKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let app = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config),
            feedback,
            ..RouterConfig::default()
        },
    );
    (app, scratch)
}

fn options(service: Option<Arc<dyn FeedbackService>>) -> FeedbackOptions {
    FeedbackOptions {
        service,
        provider_kind: "deepseek".to_owned(),
    }
}

async fn raw(
    app: &Router,
    method: Method,
    path: &str,
    body: Body,
    device: bool,
) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .expect("static request");
    if device {
        mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 22)
        .await
        .expect("body reads");
    (status, bytes.to_vec())
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
    device: bool,
) -> (StatusCode, serde_json::Value) {
    let (status, bytes) = raw(app, method, path, Body::from(body.to_owned()), device).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// Go's `feedbackEnv` answers with no client at all: the surface, the build, the
/// provider the host stated, and the enforced limits block.
#[tokio::test]
async fn the_env_read_answers_without_a_report_client() {
    let (app, _scratch) = surface("fb-env", options(None));
    let (status, bytes) = raw(
        &app,
        Method::GET,
        "/feedback/env?locale=pt_BR",
        Body::empty(),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(bytes.ends_with(b"\n"), "Go's encoder appends a newline");
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["env"]["surface"], "studio");
    assert_eq!(json["env"]["providerKind"], "deepseek");
    assert_eq!(json["env"]["locale"], "pt-BR");
    assert_eq!(json["env"]["channel"], "preview");
    assert!(
        json["env"]["version"]
            .as_str()
            .unwrap()
            .strip_prefix('v')
            .is_some(),
        "{json}"
    );
    assert!(!json["env"]["os"].as_str().unwrap().is_empty());
    assert!(!json["env"]["arch"].as_str().unwrap().is_empty());
    assert_eq!(json["env"]["osVersion"], "");
    assert_eq!(json["env"]["commit"], "");
    assert!(
        json["env"].get("memory").is_none(),
        "no self-process read lands, so the field is absent"
    );
    for key in ["path", "token", "baseUrl", "workingDir"] {
        assert!(json["env"].get(key).is_none(), "a report names {key}");
    }
    assert_eq!(json["displayName"], "");
    for (key, value) in [
        ("bodyBytes", DEFAULT_LIMITS.body_bytes),
        ("nameChars", DEFAULT_LIMITS.name_chars),
        ("contactChars", DEFAULT_LIMITS.contact_chars),
        ("images", DEFAULT_LIMITS.images),
        ("imageBytes", DEFAULT_LIMITS.image_bytes),
        ("uploadBytes", DEFAULT_LIMITS.upload_bytes),
        ("replyBytes", DEFAULT_LIMITS.reply_bytes),
    ] {
        assert_eq!(json["limits"][key], value as u64, "{key}");
    }
}

/// A host that builds no report client leaves the six service-backed arms refusing
/// by name — Go's shipped state — and none of them pretends a report was sent.
#[tokio::test]
async fn a_surface_with_no_client_refuses_the_six_service_arms_by_name() {
    let (app, _scratch) = surface("fb-disabled", options(None));
    for (method, path, body) in [
        (
            Method::POST,
            "/feedback",
            r#"{"category":"bug","body":"x"}"#,
        ),
        (Method::GET, "/feedback/mine", ""),
        (
            Method::POST,
            "/feedback/r7/reply",
            r#"{"body":"more detail"}"#,
        ),
        (Method::POST, "/feedback/r7/seen", r#"{"upTo":"7"}"#),
        (Method::POST, "/feedback/promotion/ack", r#"{"level":2}"#),
        (Method::POST, "/feedback/r7/withdraw", ""),
    ] {
        let (status, json) = call(&app, method.clone(), path, body, false).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{method} {path}: {json}"
        );
        assert_eq!(json["code"], "feedback.disabled", "{method} {path}");
    }
}

/// Go reads a body and its images before the kernel is asked, so an undecodable
/// image is refused even by a surface that has no client: the validation and the
/// missing seam are two different answers.
#[tokio::test]
async fn an_undecodable_image_refuses_before_the_missing_client_does() {
    let (app, _scratch) = surface("fb-image", options(None));
    let body = r#"{"category":"bug","body":"x","images":[{"name":"a.png","dataBase64":"!!!!"}]}"#;
    let (status, json) = call(&app, Method::POST, "/feedback", body, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "feedback.invalid");
    assert_eq!(json["params"]["field"], "images");
    assert_eq!(json["params"]["reason"], "undecodable");

    let reply = r#"{"body":"y","images":[{"name":"a.png","dataBase64":"@"}]}"#;
    let (status, json) = call(&app, Method::POST, "/feedback/r7/reply", reply, false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "feedback.invalid");
    assert_eq!(json["params"]["reason"], "undecodable");
}

/// Go bounds an upload at 16MiB and answers over it with the family's own code,
/// never a parse failure: too much sent is not the same as a malformed body.
#[tokio::test]
async fn an_oversized_upload_is_too_large_not_a_bad_body() {
    let (app, _scratch) = surface("fb-large", options(None));
    let pad = "a".repeat(17 << 20);
    let (status, json) = call(
        &app,
        Method::POST,
        "/feedback",
        &format!(r#"{{"category":"bug","body":"{pad}"}}"#),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{json}");
    assert_eq!(json["code"], "feedback.too_large");
}

/// The decode split Go keeps: a submit body tolerates a field this build does not
/// have (`json.NewDecoder.Decode`), the seen body is Go's `decodeBody`, which
/// refuses one. A mount reading both alike would silently accept a client that is
/// saying something else.
#[tokio::test]
async fn a_submit_tolerates_an_unknown_field_and_the_seen_body_does_not() {
    let fake = Fake::default();
    let (app, _scratch) = surface("fb-decode", options(Some(Arc::new(fake.clone()))));
    let (status, json) = call(
        &app,
        Method::POST,
        "/feedback",
        r#"{"category":"bug","body":"x","someFutureField":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["receipt"], "r7");
    assert_eq!(json["status"], "received");
    assert_eq!(json["redacted"], true);
    assert_eq!(json["underReview"], true);
    assert_eq!(json["createdAt"], "2026-01-02T03:04:05Z");
    assert!(json.get("id").is_none(), "a receipt is not an item");

    let (status, json) = call(
        &app,
        Method::POST,
        "/feedback/r7/seen",
        r#"{"upTo":3,"else":1}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);
    assert_eq!(
        fake.seen.lock().unwrap().up_to,
        None,
        "the seam was not asked"
    );
}

/// A reply id of unknown spelling is read the way Go's `ReplyID` reads one, so a
/// change of the service's notation cannot blank the mark; anything not a number
/// is a bad body rather than a silent zero.
#[tokio::test]
async fn the_seen_mark_survives_a_change_of_numeric_spelling() {
    let fake = Fake::default();
    let (app, _scratch) = surface("fb-seen", options(Some(Arc::new(fake.clone()))));
    for (body, want) in [(r#"{"upTo":7}"#, 7), (r#"{"upTo":"7"}"#, 7), ("{}", 0)] {
        let (status, json) = call(&app, Method::POST, "/feedback/r7/seen", body, false).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}: {json}");
        assert_eq!(fake.seen.lock().unwrap().up_to, Some(want), "{body}");
    }
    for body in [r#"{"upTo":"x"}"#, r#"{"upTo":null}"#, r#"{"upTo":2.5}"#] {
        let (status, json) = call(&app, Method::POST, "/feedback/r7/seen", body, false).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], BAD_BODY, "{body}");
    }
}

/// The draft the seam receives is the shape the shell sends: trimmed keys, decoded
/// image bytes, and the shell's own process rows.
#[tokio::test]
async fn the_submit_forwards_the_shape_the_shell_sends() {
    let fake = Fake::default();
    let (app, _scratch) = surface("fb-draft", options(Some(Arc::new(fake.clone()))));
    let png = base64::engine::general_purpose::STANDARD.encode(b"png-bytes");
    let body = format!(
        r#"{{"idempotencyKey":"  k1  ","category":"idea","body":"more","displayName":"Ann","contact":"a@b.c","locale":"fr","turnstileToken":" t ","images":[{{"name":"s.png","dataBase64":"{png}"}}],"memory":[{{"process":"renderer","workingSetKB":120,"privateKB":90}}]}}"#
    );
    let (status, json) = call(&app, Method::POST, "/feedback", &body, false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let seen = fake.seen.lock().unwrap();
    let draft = seen.draft.as_ref().expect("the seam saw the draft");
    assert_eq!(draft.idempotency_key, "k1");
    assert_eq!(draft.turnstile_token, "t");
    assert_eq!(draft.category, "idea");
    assert_eq!(draft.display_name, "Ann");
    assert_eq!(draft.contact, "a@b.c");
    assert_eq!(draft.locale, "fr");
    assert_eq!(draft.images.len(), 1);
    assert_eq!(draft.images[0].name, "s.png");
    assert_eq!(draft.images[0].data, b"png-bytes");
    assert_eq!(
        draft.memory,
        vec![ProcessMemory {
            process: "renderer".to_owned(),
            working_set_kb: 120,
            private_kb: 90,
        }]
    );
}

/// Every identity in the family keeps its own status and code across the wire,
/// with only the limit window a caller has to act on.
#[tokio::test]
async fn each_refusal_identity_crosses_the_wire() {
    let fake = Fake::default();
    let (app, _scratch) = surface("fb-codes", options(Some(Arc::new(fake.clone()))));
    let cases: &[(FeedbackError, u16, &str)] = &[
        (FeedbackError::Disabled, 503, "feedback.disabled"),
        (FeedbackError::TooLarge, 413, "feedback.too_large"),
        (FeedbackError::Duplicate, 409, "feedback.duplicate"),
        (FeedbackError::BadToken, 409, "feedback.bad_token"),
        (FeedbackError::NotReplyable, 409, "feedback.not_replyable"),
        (
            FeedbackError::NotWithdrawable,
            409,
            "feedback.not_withdrawable",
        ),
        (FeedbackError::ImageMetadata, 400, "feedback.image_metadata"),
        (
            FeedbackError::ChallengeRequired,
            403,
            "feedback.challenge_required",
        ),
        (
            FeedbackError::AccountRequired,
            401,
            "feedback.account_required",
        ),
        (FeedbackError::LinkConflict, 409, "feedback.link_conflict"),
        (FeedbackError::LinkLimit, 409, "feedback.link_limit"),
        (FeedbackError::NoInstall, 409, "feedback.no_install"),
        (FeedbackError::Offline, 502, "feedback.offline"),
        (FeedbackError::Unavailable, 502, "feedback.unavailable"),
        (FeedbackError::Internal, 500, "feedback.internal"),
        (
            FeedbackError::RateLimited(LimitWindow {
                limit: Some("install_hourly".to_owned()),
                resets_at: Some("2026-01-02T04:00:00Z".to_owned()),
                retry_after_seconds: Some(120),
            }),
            429,
            "feedback.rate_limited",
        ),
        (
            FeedbackError::ReplyLimit(LimitWindow {
                limit: Some("reply_item".to_owned()),
                resets_at: None,
                retry_after_seconds: None,
            }),
            429,
            "feedback.reply_limit",
        ),
        (
            FeedbackError::Invalid {
                field: "body".to_owned(),
                reason: "empty".to_owned(),
            },
            400,
            "feedback.invalid",
        ),
        (
            FeedbackError::Busy(LimitWindow {
                limit: Some("global".to_owned()),
                resets_at: None,
                retry_after_seconds: Some(30),
            }),
            503,
            "feedback.busy",
        ),
        (FeedbackError::NotFound, 404, "feedback.not_found"),
    ];
    for (error, status, code) in cases {
        fake.fail_with(Some(error.clone()));
        let (got, json) = call(&app, Method::GET, "/feedback/mine", "", false).await;
        assert_eq!(got.as_u16(), *status, "{code}: {json}");
        assert_eq!(json["code"], *code, "{json}");
        assert!(!json["error"].as_str().unwrap_or("").is_empty());
        match *code {
            "feedback.rate_limited" => {
                assert_eq!(json["params"]["limit"], "install_hourly");
                assert_eq!(json["params"]["resetsAt"], "2026-01-02T04:00:00Z");
                assert_eq!(json["params"]["retryAfterSeconds"], 120);
            }
            "feedback.reply_limit" => {
                assert_eq!(json["params"]["limit"], "reply_item");
                assert!(
                    json["params"].get("resetsAt").is_none(),
                    "a window the service did not send stays absent"
                );
            }
            "feedback.busy" => {
                assert_eq!(json["params"]["limit"], "global");
                assert_eq!(json["params"]["retryAfterSeconds"], 30);
                assert!(json["params"].get("resetsAt").is_none());
            }
            "feedback.invalid" => {
                assert_eq!(json["params"]["field"], "body");
                assert_eq!(json["params"]["reason"], "empty");
            }
            _ => assert_eq!(
                json["params"].as_object().map(|p| p.len()),
                None,
                "{code} sends params no caller needs"
            ),
        }
    }
    fake.fail_with(None);
    let (status, json) = call(&app, Method::GET, "/feedback/mine", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
}

/// Go's `writeJSON` of `feedback.Mine`: the list, the offline flag the shell
/// renders as "statuses may have moved", and the standing block with its
/// thresholds riding along.
#[tokio::test]
async fn the_list_carries_the_item_and_standing_shapes_the_shell_reads() {
    let (app, _scratch) = surface("fb-mine", options(Some(Arc::new(Fake::default()))));
    let (status, json) = call(&app, Method::GET, "/feedback/mine", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["offline"], true);
    assert_eq!(json["unread"], 2);
    assert_eq!(json["hasNew"], true);
    assert_eq!(json["promotion"]["from"], 1);
    assert_eq!(json["promotion"]["to"], 2);
    assert_eq!(json["profile"]["level"], 2);
    assert_eq!(json["profile"]["trustState"], "active");
    assert_eq!(json["profile"]["effectiveLimits"]["reportsPerDay"], 10);
    let item = &json["items"][0];
    assert_eq!(item["receipt"], "r7");
    assert_eq!(item["titleSnippet"], "the body cut to a snip");
    assert_eq!(item["status"], "needs_info");
    assert_eq!(item["needsInput"], true);
    assert_eq!(item["underReview"], false);
    assert_eq!(item["unreadReplies"], 1);
    assert_eq!(item["issueNumber"], 415);
    assert_eq!(item["replies"][0]["author"], "maintainer");
    for key in ["issueUrl", "resolvedVersion", "duplicateOf", "otherInstall"] {
        assert!(item.get(key).is_none(), "{key} is omitempty and unset");
    }
}

/// The promotion ack's own ceiling and level check (Go
/// `feedback_level_notice.go:34-41`): absent, negative or fractional is the shared
/// bad body, and only a stated level reaches the seam.
#[tokio::test]
async fn the_promotion_ack_bounds_its_own_body_and_validates_the_level() {
    let fake = Fake::default();
    let (app, _scratch) = surface("fb-ack", options(Some(Arc::new(fake.clone()))));
    let oversized = format!(r#"{{"level":1,"pad":"{}"}}"#, "a".repeat(1 << 10));
    for body in [
        "{}",
        r#"{"level":-1}"#,
        r#"{"level":"high"}"#,
        r#"{"level":2.5}"#,
        &oversized,
    ] {
        let (status, json) = call(&app, Method::POST, "/feedback/promotion/ack", body, false).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], BAD_BODY, "{body}");
    }
    assert_eq!(
        fake.seen.lock().unwrap().level,
        None,
        "no bad body reached the seam"
    );
    let (status, json) = call(
        &app,
        Method::POST,
        "/feedback/promotion/ack",
        r#"{"level":3,"pad":"tolerated"}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert_eq!(fake.seen.lock().unwrap().level, Some(3));
}

/// A reply goes as the shell sends it and comes back as the service's receipt.
#[tokio::test]
async fn a_reply_forwards_its_body_and_images_and_answers_the_receipt() {
    let fake = Fake::default();
    let (app, _scratch) = surface("fb-reply", options(Some(Arc::new(fake.clone()))));
    let png = base64::engine::general_purpose::STANDARD.encode(b"xx");
    let body =
        format!(r#"{{"body":"still broken","images":[{{"name":"a","dataBase64":"{png}"}}]}}"#);
    let (status, json) = call(&app, Method::POST, "/feedback/r7/reply", &body, false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["replyId"], 11);
    assert_eq!(json["createdAt"], "2026-01-02T03:04:06Z");
    let seen = fake.seen.lock().unwrap();
    let (receipt, text, bytes) = seen.reply.as_ref().expect("the seam saw the reply");
    assert_eq!(receipt, "r7");
    assert_eq!(text, "still broken");
    assert_eq!(*bytes, 2);
}

/// Go's `feedbackWithdraw` reads no body, so the answer is the seam's verdict and
/// the receipt off the route is what it acted on.
#[tokio::test]
async fn a_withdraw_needs_no_body_and_reports_the_seam_verdict() {
    let fake = Fake::default();
    let (app, _scratch) = surface("fb-wd", options(Some(Arc::new(fake.clone()))));
    let (status, json) = call(&app, Method::POST, "/feedback/r7/withdraw", "", false).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert_eq!(
        fake.seen.lock().unwrap().calls,
        vec!["withdraw:r7".to_owned()]
    );
    fake.fail_with(Some(FeedbackError::NotWithdrawable));
    let (status, json) = call(&app, Method::POST, "/feedback/r9/withdraw", "", false).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], "feedback.not_withdrawable");
}

/// Every mounted arm answers a wrong method with the typed 405 envelope, so a
/// client that guesses the verb is told the verb rather than that the path is
/// unknown.
#[tokio::test]
async fn the_wrong_method_answers_the_typed_envelope_on_every_arm() {
    let (app, _scratch) = surface("fb-405", options(None));
    for (method, path) in [
        (Method::GET, "/feedback"),
        (Method::POST, "/feedback/env"),
        (Method::POST, "/feedback/mine"),
        (Method::GET, "/feedback/r7/reply"),
        (Method::GET, "/feedback/r7/seen"),
        (Method::GET, "/feedback/promotion/ack"),
        (Method::DELETE, "/feedback/r7/withdraw"),
    ] {
        let (status, json) = call(&app, method.clone(), path, "", false).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}: {json}"
        );
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{method} {path}");
    }
}

/// Go lists only the three board arms host-only (`host_routes.go:20-22`), so the
/// seven the shell drives answer a paired device exactly as they answer the
/// window: the refusal is the family's, never the reach guard's.
#[tokio::test]
async fn a_paired_device_reaches_the_family_the_window_does() {
    let (app, _scratch) = surface("fb-reach", options(None));
    for (method, path, body) in [
        (Method::GET, "/feedback/env", ""),
        (Method::GET, "/feedback/mine", ""),
        (
            Method::POST,
            "/feedback",
            r#"{"category":"bug","body":"x"}"#,
        ),
        (Method::POST, "/feedback/r7/reply", r#"{"body":"y"}"#),
        (Method::POST, "/feedback/r7/seen", "{}"),
        (Method::POST, "/feedback/promotion/ack", r#"{"level":0}"#),
        (Method::POST, "/feedback/r7/withdraw", ""),
    ] {
        let device = call(&app, method.clone(), path, body, true).await;
        let host = call(&app, method.clone(), path, body, false).await;
        assert_ne!(device.1["code"], DEVICE_HOST_ONLY, "{method} {path}");
        assert_eq!(device.0, host.0, "{method} {path} split from the host");
        assert_eq!(device.1, host.1, "{method} {path} body split from the host");
        if path != "/feedback/env" {
            assert_eq!(device.1["code"], "feedback.disabled", "{method} {path}");
        }
    }
}

/// The board, link and name arms stay unmounted with this slice, so nothing reads
/// as a mount the kernel does not have: they never answer the family's refusal.
#[tokio::test]
async fn the_unmounted_board_and_link_arms_do_not_answer_as_the_family() {
    let (app, _scratch) = surface("fb-unmounted", options(None));
    for (method, path) in [
        (Method::GET, "/feedback/board"),
        (Method::GET, "/feedback/links"),
        (Method::POST, "/feedback/name"),
    ] {
        let (status, json) = call(&app, method.clone(), path, "{}", false).await;
        assert_ne!(json["code"], "feedback.disabled", "{method} {path}");
        assert_ne!(status, StatusCode::NO_CONTENT, "{method} {path}");
    }
}

/// Two routers over one config answer the family identically, so nothing in this
/// slice is memoised per launch. What it does not prove is a restart from disk:
/// the receipts, seen marks and remembered name live in the store the report
/// client lands with, which is this row's named residual.
#[tokio::test]
async fn two_routers_over_one_config_answer_the_same() {
    let opts = options(Some(Arc::new(Fake::default())));
    let (first, _s1) = surface("fb-a", opts.clone());
    let (second, _s2) = surface("fb-b", opts);
    for (method, path, body) in [
        (Method::GET, "/feedback/env", ""),
        (Method::GET, "/feedback/mine", ""),
        (Method::POST, "/feedback/r7/withdraw", ""),
        (Method::POST, "/feedback/r7/seen", r#"{"upTo":4}"#),
    ] {
        let a = call(&first, method.clone(), path, body, false).await;
        let b = call(&second, method.clone(), path, body, false).await;
        assert_eq!(a.0, b.0, "{method} {path}");
        assert_eq!(a.1, b.1, "{method} {path}");
    }
}
