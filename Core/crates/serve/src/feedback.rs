//! The `/feedback` family as the Studio shell drives it: a report the maintainers
//! triage, the receipt that follows it, and the thread under it (Go
//! `frontend/serve/feedback.go:60-77`).
//!
//! Go's shipped build retires the channel — `boot/feedback.go:11` sets
//! `feedbackRetired = true`, so the composition root builds no report client and
//! every service-backed arm answers `feedback.disabled`. What is ported here is
//! the mount itself: the body ceilings, the lenient-vs-strict decode each route
//! uses, the image validation that runs before the kernel is consulted, and the
//! refusal identity of every failure. The client is the residual (HOST-099).

use std::sync::Arc;

use axum::Router;
use axum::extract::Path as UrlPath;
use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::refuse::{self, Reason, bad_body, refuse_response};
use crate::router::{RouterState, method_not_allowed_response, write_json};

/// Go `uploadCeiling` (`feedback.go:17`): one submit or reply body, the image cap
/// in base64 plus the text. Over it is `feedback.too_large`, not a parse failure.
const UPLOAD_CEILING: usize = 16 << 20;
/// Go's bound on the promotion-ack body (`feedback_level_notice.go:38`).
const ACK_CEILING: usize = 1 << 10;

/// The surface a Studio report names (Go `feedback.SurfaceStudio`). Go derives it
/// from the hub's own surface (`feedback.go:48-57`); the Studio host has one.
pub const SURFACE_STUDIO: &str = "studio";

const CODE_INVALID: &str = "feedback.invalid";
const CODE_TOO_LARGE: &str = "feedback.too_large";
const CODE_RATE_LIMITED: &str = "feedback.rate_limited";
const CODE_BUSY: &str = "feedback.busy";
const CODE_IMAGE_METADATA: &str = "feedback.image_metadata";
const CODE_DISABLED: &str = "feedback.disabled";
const CODE_DUPLICATE: &str = "feedback.duplicate";
const CODE_BAD_TOKEN: &str = "feedback.bad_token";
const CODE_REPLY_LIMIT: &str = "feedback.reply_limit";
const CODE_NOT_REPLYABLE: &str = "feedback.not_replyable";
const CODE_NOT_WITHDRAWABLE: &str = "feedback.not_withdrawable";
const CODE_NOT_FOUND: &str = "feedback.not_found";
const CODE_CHALLENGE_REQUIRED: &str = "feedback.challenge_required";
const CODE_ACCOUNT_REQUIRED: &str = "feedback.account_required";
const CODE_LINK_CONFLICT: &str = "feedback.link_conflict";
const CODE_LINK_LIMIT: &str = "feedback.link_limit";
const CODE_NO_INSTALL: &str = "feedback.no_install";
const CODE_OFFLINE: &str = "feedback.offline";
const CODE_UNAVAILABLE: &str = "feedback.unavailable";
const CODE_INTERNAL: &str = "feedback.internal";

/// The ceilings this build enforces (Go `feedback.DefaultLimits`, `types.go:68`).
/// A frontend reads them from `/feedback/env` and holds no table of its own.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub body_bytes: usize,
    pub name_chars: usize,
    pub contact_chars: usize,
    pub images: usize,
    pub image_bytes: usize,
    pub upload_bytes: usize,
    pub reply_bytes: usize,
}

pub const DEFAULT_LIMITS: Limits = Limits {
    body_bytes: 8192,
    name_chars: 40,
    contact_chars: 120,
    images: 3,
    image_bytes: 2 << 20,
    upload_bytes: 10 << 20,
    reply_bytes: 4096,
};

/// One process's memory as a report carries it (Go `feedback.ProcessMemory`).
/// Nothing in it names a path, a process id or a user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessMemory {
    pub process: String,
    #[serde(rename = "workingSetKB")]
    pub working_set_kb: i64,
    #[serde(rename = "privateKB")]
    pub private_kb: i64,
}

/// What every report carries without a checkbox (Go `feedback.Env`). It holds no
/// key, no base URL and no path.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvInfo {
    pub version: String,
    pub commit: String,
    pub surface: String,
    pub os: String,
    pub os_version: String,
    pub arch: String,
    pub locale: String,
    pub channel: String,
    pub provider_kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory: Vec<ProcessMemory>,
}

/// The `GET /feedback/env` answer (Go `feedbackEnvView`, `feedback.go:88-92`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnvView {
    env: EnvInfo,
    display_name: String,
    limits: Limits,
}

/// The one query key Go reads off the env request (`r.URL.Query().Get("locale")`).
#[derive(Deserialize, Default)]
struct EnvQuery {
    #[serde(default)]
    locale: String,
}

/// One picked, pasted or dropped file, as the person supplied it.
#[derive(Debug, Clone)]
pub struct Image {
    pub name: String,
    pub data: Vec<u8>,
}

/// One report to send (Go `feedback.Draft`). An empty `idempotency_key` is minted
/// by the client, so a retry of the same content never files twice.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub idempotency_key: String,
    pub category: String,
    pub body: String,
    pub display_name: String,
    pub contact: String,
    pub locale: String,
    pub turnstile_token: String,
    pub images: Vec<Image>,
    pub memory: Vec<ProcessMemory>,
}

/// The service's acknowledgement (Go `feedback.Receipt`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub receipt: String,
    pub status: String,
    pub created_at: String,
    pub redacted: bool,
    pub under_review: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyReceipt {
    #[serde(rename = "replyId")]
    pub reply_id: i64,
    pub created_at: String,
}

/// One message of a report's thread. Plain text: no frontend may link, format or
/// execute it (Go `feedback.Reply`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub id: i64,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

/// One of the caller's own reports (Go `feedback.Item`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub receipt: String,
    pub category: String,
    pub title_snippet: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue_number: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub issue_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resolved_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub status_unavailable: bool,
    pub needs_input: bool,
    pub under_review: bool,
    pub replies: Vec<Reply>,
    pub unread_replies: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub other_install: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// What the service admits from this install right now (Go `feedback.EffectiveLimits`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveLimits {
    pub reports_per_hour: i64,
    pub reports_per_day: i64,
    pub replies_per_hour: i64,
}

/// The install's earned standing as the service last stated it (Go
/// `feedback.Profile`). The thresholds ride with it, so no frontend holds a table.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub level: i64,
    pub adopted_count: i64,
    pub current_threshold: i64,
    pub next_level: Option<i64>,
    pub next_threshold: Option<i64>,
    pub remaining: Option<i64>,
    pub trust_state: String,
    pub trust_expires_at: Option<String>,
    pub observed_at: String,
    pub effective_limits: EffectiveLimits,
}

/// A level the service now states that this machine has not told the person about.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Promotion {
    pub from: i64,
    pub to: i64,
}

/// The caller's reports (Go `feedback.Mine`). `offline` says the service was
/// unreachable, so `items` are the receipts this machine remembers and its
/// statuses may have moved since.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mine {
    pub items: Vec<Item>,
    pub offline: bool,
    pub unread: i64,
    pub has_new: bool,
    pub profile: Option<Profile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promotion: Option<Promotion>,
}

/// The limit window a refusal names (Go `feedback.LimitError`). A field the
/// service did not send stays absent, so a frontend never reads a zero as a time.
#[derive(Debug, Clone, Default)]
pub struct LimitWindow {
    pub limit: Option<String>,
    pub resets_at: Option<String>,
    pub retry_after_seconds: Option<i64>,
}

impl LimitWindow {
    fn params(&self, reason: Reason) -> Reason {
        let mut reason = reason;
        if let Some(limit) = &self.limit {
            reason = reason.with_param("limit", limit.clone());
        }
        if let Some(at) = &self.resets_at {
            reason = reason.with_param("resetsAt", at.clone());
        }
        if let Some(after) = self.retry_after_seconds {
            reason = reason.with_param("retryAfterSeconds", after);
        }
        reason
    }
}

/// Why a feedback call was refused. Each arm carries the identity the shell
/// already phrases (`GUI/desktop-tauri/src/port/feedback.ts:212-234`); the
/// sentence is never the classification.
#[derive(Debug, Clone)]
pub enum FeedbackError {
    Invalid { field: String, reason: String },
    TooLarge,
    RateLimited(LimitWindow),
    Busy(LimitWindow),
    ReplyLimit(LimitWindow),
    ImageMetadata,
    Disabled,
    Duplicate,
    BadToken,
    NotReplyable,
    NotWithdrawable,
    NotFound,
    ChallengeRequired,
    AccountRequired,
    LinkConflict,
    LinkLimit,
    NoInstall,
    Offline,
    Unavailable,
    Internal,
}

impl FeedbackError {
    /// Go `refuseFeedback`'s status column, one per identity. Unreachable service
    /// and unexpected answer are separate codes because the next step differs:
    /// retry, versus change the request.
    fn status(&self) -> StatusCode {
        match self {
            FeedbackError::Invalid { .. } | FeedbackError::ImageMetadata => StatusCode::BAD_REQUEST,
            FeedbackError::NotFound => StatusCode::NOT_FOUND,
            FeedbackError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            FeedbackError::RateLimited(_) | FeedbackError::ReplyLimit(_) => {
                StatusCode::TOO_MANY_REQUESTS
            }
            FeedbackError::Disabled | FeedbackError::Busy(_) => StatusCode::SERVICE_UNAVAILABLE,
            FeedbackError::Offline | FeedbackError::Unavailable => StatusCode::BAD_GATEWAY,
            FeedbackError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            FeedbackError::Duplicate
            | FeedbackError::BadToken
            | FeedbackError::NotReplyable
            | FeedbackError::NotWithdrawable
            | FeedbackError::LinkConflict
            | FeedbackError::LinkLimit
            | FeedbackError::NoInstall => StatusCode::CONFLICT,
            FeedbackError::ChallengeRequired => StatusCode::FORBIDDEN,
            FeedbackError::AccountRequired => StatusCode::UNAUTHORIZED,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            FeedbackError::Invalid { .. } => CODE_INVALID,
            FeedbackError::TooLarge => CODE_TOO_LARGE,
            FeedbackError::RateLimited(_) => CODE_RATE_LIMITED,
            FeedbackError::Busy(_) => CODE_BUSY,
            FeedbackError::ReplyLimit(_) => CODE_REPLY_LIMIT,
            FeedbackError::ImageMetadata => CODE_IMAGE_METADATA,
            FeedbackError::Disabled => CODE_DISABLED,
            FeedbackError::Duplicate => CODE_DUPLICATE,
            FeedbackError::BadToken => CODE_BAD_TOKEN,
            FeedbackError::NotReplyable => CODE_NOT_REPLYABLE,
            FeedbackError::NotWithdrawable => CODE_NOT_WITHDRAWABLE,
            FeedbackError::NotFound => CODE_NOT_FOUND,
            FeedbackError::ChallengeRequired => CODE_CHALLENGE_REQUIRED,
            FeedbackError::AccountRequired => CODE_ACCOUNT_REQUIRED,
            FeedbackError::LinkConflict => CODE_LINK_CONFLICT,
            FeedbackError::LinkLimit => CODE_LINK_LIMIT,
            FeedbackError::NoInstall => CODE_NO_INSTALL,
            FeedbackError::Offline => CODE_OFFLINE,
            FeedbackError::Unavailable => CODE_UNAVAILABLE,
            FeedbackError::Internal => CODE_INTERNAL,
        }
    }

    /// Go `refuseFeedback`: the code, the message for a log, and only the params a
    /// caller has to act on.
    pub fn to_reason(&self) -> Reason {
        let reason = Reason::new(self.code(), self.to_string());
        match self {
            FeedbackError::Invalid { field, reason: why } => reason
                .with_param("field", field.clone())
                .with_param("reason", why.clone()),
            FeedbackError::RateLimited(window)
            | FeedbackError::Busy(window)
            | FeedbackError::ReplyLimit(window) => window.params(reason),
            _ => reason,
        }
    }

    pub fn to_response(&self) -> Response {
        refuse_response(self.status(), &self.to_reason())
    }
}

impl std::fmt::Display for FeedbackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            FeedbackError::Invalid { .. } => "invalid",
            FeedbackError::TooLarge => "too large",
            FeedbackError::RateLimited(_) => "rate limited",
            FeedbackError::Busy(_) => "service is at capacity",
            FeedbackError::ReplyLimit(_) => "reply limit reached",
            FeedbackError::ImageMetadata => "image carries metadata",
            FeedbackError::Disabled => "feedback is unavailable",
            FeedbackError::Duplicate => "duplicate",
            FeedbackError::BadToken => "install token rejected",
            FeedbackError::NotReplyable => "report takes no reply",
            FeedbackError::NotWithdrawable => "report can no longer be withdrawn",
            FeedbackError::NotFound => "no such report",
            FeedbackError::ChallengeRequired => "verification required",
            FeedbackError::AccountRequired => "account sign-in required",
            FeedbackError::LinkConflict => "install linked to another account",
            FeedbackError::LinkLimit => "account link limit reached",
            FeedbackError::NoInstall => "this install has not sent a report",
            FeedbackError::Offline => "service unreachable",
            FeedbackError::Unavailable => "service failed",
            FeedbackError::Internal => "feedback failed",
        };
        f.write_str(name)
    }
}

impl std::error::Error for FeedbackError {}

/// The install's report client (Go `control.Feedback`, the arms the shell drives).
/// A host that builds no client leaves `RouterConfig::feedback` empty, which is
/// what this kernel ships: the arms refuse by name instead of pretending to send.
pub trait FeedbackService: Send + Sync {
    fn display_name(&self) -> String;
    fn submit(&self, draft: Draft) -> Result<Receipt, FeedbackError>;
    fn list_mine(&self) -> Result<Mine, FeedbackError>;
    fn reply(
        &self,
        receipt: &str,
        body: &str,
        images: &[Image],
    ) -> Result<ReplyReceipt, FeedbackError>;
    fn mark_seen(&self, receipt: &str, up_to: i64) -> Result<(), FeedbackError>;
    fn ack_promotion(&self, level: i64) -> Result<(), FeedbackError>;
    fn withdraw(&self, receipt: &str) -> Result<(), FeedbackError>;
}

/// What assembly hands the router for this family (Go `control.FeedbackOptions`).
/// Go's serve frontend hardcodes the studio surface in the handler
/// (`feedback.go:82`, `:128`) rather than carrying one, so this states none.
#[derive(Clone, Default)]
pub struct FeedbackOptions {
    pub service: Option<Arc<dyn FeedbackService>>,
    /// The active provider as a report names it; empty reads as `other`.
    pub provider_kind: String,
}

impl std::fmt::Debug for FeedbackOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FeedbackOptions")
            .field("service", &self.service.is_some())
            .field("provider_kind", &self.provider_kind)
            .finish()
    }
}

pub(crate) fn feedback_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/feedback/env",
            get(read_env).fallback(method_not_allowed_response),
        )
        .route(
            "/feedback/mine",
            get(read_mine).fallback(method_not_allowed_response),
        )
        .route(
            "/feedback",
            post(submit_report).fallback(method_not_allowed_response),
        )
        .route(
            "/feedback/{receipt}/reply",
            post(reply_report).fallback(method_not_allowed_response),
        )
        .route(
            "/feedback/{receipt}/seen",
            post(read_seen).fallback(method_not_allowed_response),
        )
        .route(
            "/feedback/promotion/ack",
            post(ack_promotion).fallback(method_not_allowed_response),
        )
        .route(
            "/feedback/{receipt}/withdraw",
            post(withdraw_report).fallback(method_not_allowed_response),
        )
}

/// Go `feedbackEnv`: the env view always answers, because nothing in it needs the
/// service. The remembered name is the client's, so a build without one says "".
async fn read_env(State(state): State<RouterState>, Query(query): Query<EnvQuery>) -> Response {
    write_json(&EnvView {
        env: collect_env(SURFACE_STUDIO, &query.locale, &state.feedback.provider_kind),
        display_name: state
            .feedback
            .service
            .as_deref()
            .map_or_else(String::new, |s| s.display_name()),
        limits: DEFAULT_LIMITS,
    })
}

/// What this install is, for showing before a report is sent (Go
/// `feedback.CollectEnv`'s field clamps).
pub fn collect_env(surface: &str, locale: &str, provider_kind: &str) -> EnvInfo {
    let (os, arch) = os_and_arch();
    let raw = env!("CARGO_PKG_VERSION");
    EnvInfo {
        version: clamp(&display_version(raw), 40),
        // Go reads the build's `vcs.revision`; this kernel records no VCS identity
        // at compile time, so the field states nothing instead of guessing one.
        commit: String::new(),
        // Go asks the OS for its product name; `reasonix-platform` has no version
        // probe, only the OS/arch pair, so this stays empty.
        os_version: String::new(),
        surface: surface.to_owned(),
        os: clamp(&os, 40),
        arch: clamp(&arch, 20),
        locale: clamp(&locale_of(locale), 20),
        channel: channel_of(raw).to_owned(),
        provider_kind: provider_kind_of(provider_kind).to_owned(),
        // Go adds the kernel's own process row from `runtime.MemStats`; the kernel
        // has no self-process memory read, so the field is absent, not zeroed.
        memory: Vec::new(),
    }
}

/// The OS/arch spelling a report names, from the one mapping the prompt prefix
/// already uses.
fn os_and_arch() -> (String, String) {
    let joined = reasonix_platform::probe::default_os_name();
    let (os, arch) = joined.split_once('/').unwrap_or((joined.as_str(), ""));
    (os.to_owned(), arch.to_owned())
}

fn display_version(raw: &str) -> String {
    let v = raw.trim();
    if v.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return format!("v{v}");
    }
    v.to_owned()
}

/// `stable` only for a plain three-part version; a suffixed build is a preview.
fn channel_of(raw: &str) -> &'static str {
    let v = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    let mut parts = v.split('.');
    let (Some(major), Some(minor), Some(patch)) = (parts.next(), parts.next(), parts.next()) else {
        return "preview";
    };
    let plain = [major, minor, patch]
        .iter()
        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    if plain && parts.next().is_none() {
        "stable"
    } else {
        "preview"
    }
}

fn provider_kind_of(kind: &str) -> &'static str {
    match kind.trim().to_ascii_lowercase().as_str() {
        "deepseek" => "deepseek",
        "openai" => "openai",
        "anthropic" => "anthropic",
        _ => "other",
    }
}

fn locale_of(given: &str) -> String {
    if let Some(tag) = locale_tag(given) {
        return tag;
    }
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(tag) = std::env::var(key).ok().and_then(|v| locale_tag(&v)) {
            return tag;
        }
    }
    "en".to_owned()
}

fn locale_tag(raw: &str) -> Option<String> {
    let head = raw.trim().split('.').next().unwrap_or("").replace('_', "-");
    if head.is_empty() || head == "C" || head == "POSIX" {
        return None;
    }
    Some(head)
}

/// Keeps a field within the service's schema, on a character boundary.
fn clamp(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageBody {
    #[serde(default)]
    name: String,
    #[serde(default)]
    data_base64: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmitBody {
    #[serde(default)]
    idempotency_key: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    contact: String,
    #[serde(default)]
    locale: String,
    #[serde(default)]
    turnstile_token: String,
    #[serde(default)]
    images: Vec<ImageBody>,
    #[serde(default)]
    memory: Vec<ProcessMemory>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplyBody {
    #[serde(default)]
    body: String,
    #[serde(default)]
    images: Vec<ImageBody>,
}

/// One receipt off the route. A named struct, not `Path<String>`: the hub's
/// `/rt/{id}/{*rest}` dispatch leaves its own params in the map axum appends ours
/// to, and a scalar target counts every one of them.
#[derive(Debug, Deserialize)]
struct ReceiptPath {
    receipt: String,
}

/// Go reads the images of a submit or reply body before the kernel is asked, so an
/// undecodable one is refused even by a build with no client.
#[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
fn decode_images(incoming: &[ImageBody]) -> Result<Vec<Image>, Response> {
    let mut out = Vec::with_capacity(incoming.len());
    for image in incoming {
        let Ok(data) = base64::engine::general_purpose::STANDARD.decode(&image.data_base64) else {
            return Err(FeedbackError::Invalid {
                field: "images".to_owned(),
                reason: "undecodable".to_owned(),
            }
            .to_response());
        };
        out.push(Image {
            name: image.name.clone(),
            data,
        });
    }
    Ok(out)
}

/// Go's `MaxBytesReader(uploadCeiling)` plus a plain `Decode`: over the ceiling is
/// `feedback.too_large` and a body that will not parse is `request.bad_body`.
/// Unknown fields stay tolerated, as they are on the Go side.
#[allow(clippy::result_large_err)]
async fn read_upload<T: serde::de::DeserializeOwned>(request: Request) -> Result<T, Response> {
    let Ok(raw) = axum::body::to_bytes(request.into_body(), UPLOAD_CEILING).await else {
        return Err(FeedbackError::TooLarge.to_response());
    };
    let mut de = serde_json::Deserializer::from_slice(&raw);
    serde_ignored::deserialize(&mut de, |_| {}).map_err(|_| bad_body())
}

async fn submit_report(State(state): State<RouterState>, request: Request) -> Response {
    let body = match read_upload::<SubmitBody>(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let images = match decode_images(&body.images) {
        Ok(images) => images,
        Err(response) => return response,
    };
    let Some(service) = state.feedback.service.as_deref() else {
        return FeedbackError::Disabled.to_response();
    };
    let draft = Draft {
        idempotency_key: body.idempotency_key.trim().to_owned(),
        category: body.category,
        body: body.body,
        display_name: body.display_name,
        contact: body.contact,
        locale: body.locale,
        turnstile_token: body.turnstile_token.trim().to_owned(),
        images,
        // Go filters the shell's rows to the fixed process types inside the
        // service; the client that owns that filter is the unported part.
        memory: body.memory,
    };
    match service.submit(draft) {
        Ok(receipt) => write_json(&receipt),
        Err(error) => error.to_response(),
    }
}

async fn read_mine(State(state): State<RouterState>) -> Response {
    let Some(service) = state.feedback.service.as_deref() else {
        return FeedbackError::Disabled.to_response();
    };
    match service.list_mine() {
        Ok(mine) => write_json(&mine),
        Err(error) => error.to_response(),
    }
}

async fn reply_report(
    State(state): State<RouterState>,
    UrlPath(path): UrlPath<ReceiptPath>,
    request: Request,
) -> Response {
    let body = match read_upload::<ReplyBody>(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let images = match decode_images(&body.images) {
        Ok(images) => images,
        Err(response) => return response,
    };
    let Some(service) = state.feedback.service.as_deref() else {
        return FeedbackError::Disabled.to_response();
    };
    match service.reply(&path.receipt, &body.body, &images) {
        Ok(receipt) => write_json(&receipt),
        Err(error) => error.to_response(),
    }
}

/// Go's `feedback.ReplyID` (`types.go:142-149`): a numeric string reads the same as
/// a number, so a change of the service's spelling cannot blank the mark, and
/// anything else fails the decode rather than quietly becoming zero.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReplyId(i64);

impl<'de> Deserialize<'de> for ReplyId {
    fn deserialize<D: serde::de::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(de)?;
        reply_id(&value)
            .map(ReplyId)
            .ok_or_else(|| serde::de::Error::custom("not a reply id"))
    }
}

fn reply_id(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// An absent `upTo` stays the zero value because Go never calls the unmarshaler for
/// it; an explicit null is not absent and fails.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeenBody {
    #[serde(default)]
    up_to: ReplyId,
}

async fn read_seen(
    State(state): State<RouterState>,
    UrlPath(path): UrlPath<ReceiptPath>,
    request: Request,
) -> Response {
    // Go's `decodeBody` writes the same `request.bad_body` for every failure arm,
    // so the typed boundary error has nothing this caller must tell apart.
    let body = match refuse::decode_body::<SeenBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return bad_body(),
    };
    let Some(service) = state.feedback.service.as_deref() else {
        return FeedbackError::Disabled.to_response();
    };
    match service.mark_seen(&path.receipt, body.up_to.0) {
        Ok(()) => no_content(),
        Err(error) => error.to_response(),
    }
}

#[derive(Debug, Deserialize)]
struct AckBody {
    level: Option<i64>,
}

/// Go bounds this body at 1KiB and refuses a level that is absent, fractional or
/// negative before the client is asked (`feedback_level_notice.go:34-41`): only
/// the person dismissing the note reaches it.
async fn ack_promotion(State(state): State<RouterState>, request: Request) -> Response {
    let body = match refuse::read_lenient_bounded::<AckBody>(request, ACK_CEILING).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(level) = body.level else {
        return bad_body();
    };
    if level < 0 {
        return bad_body();
    }
    let Some(service) = state.feedback.service.as_deref() else {
        return FeedbackError::Disabled.to_response();
    };
    match service.ack_promotion(level) {
        Ok(()) => no_content(),
        Err(error) => error.to_response(),
    }
}

async fn withdraw_report(
    State(state): State<RouterState>,
    UrlPath(path): UrlPath<ReceiptPath>,
) -> Response {
    let Some(service) = state.feedback.service.as_deref() else {
        return FeedbackError::Disabled.to_response();
    };
    match service.withdraw(&path.receipt) {
        Ok(()) => no_content(),
        Err(error) => error.to_response(),
    }
}

fn no_content() -> Response {
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .body(axum::body::Body::empty())
        .unwrap_or_else(|_| Response::new(axum::body::Body::empty()))
}

#[cfg(test)]
#[path = "feedback_tests.rs"]
mod tests;
