//! The paired-device gate (Go `device_gate.go` + `device_registry.go`): the
//! boundary a phone reaches the kernel through. It answers `/pair` itself,
//! gives a paired device its own two routes, marks everything else it forwards
//! as device reach, and refuses what is neither paired nor public.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE, HOST, SET_COOKIE, USER_AGENT};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Response;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use reasonix_session::model::Timestamp;

use crate::auth::token_bootstrap_public_path;
use crate::gate::{constant_time_eq, cookie_value};
use crate::page::{is_valid_page_name, percent_decode};
use crate::reach::{device_host_only, host_only_route, mark_device_reach};
use crate::refuse::{
    DEVICE_HOST_REJECTED, DEVICE_MISCONFIGURED, DEVICE_NOT_A_DEVICE, DEVICE_ORIGIN_REJECTED,
    DEVICE_PAIRING_INVALID, DEVICE_UNAUTHORIZED, Reason, bad_body, bad_content_type,
    refuse_response,
};

/// The device credential cookie (Go `DeviceCookie`).
pub const DEVICE_COOKIE: &str = "reasonix_device";
/// Where a device trades a pairing code for its credential (Go `PairPath`).
pub const PAIR_PATH: &str = "/pair";
/// Where a paired device asks what it is (Go `DevicePath`).
pub const DEVICE_PATH: &str = "/device";
/// Where a paired device unpairs itself (Go `DeviceLeavePath`).
pub const DEVICE_LEAVE_PATH: &str = "/device/leave";

/// How long a displayed code is worth anything (Go `pairingTTL`).
const PAIRING_TTL: Duration = Duration::from_secs(5 * 60);
/// The label cap a device is listed under (Go `deviceNameMax`).
const DEVICE_NAME_MAX: usize = 80;
/// The credential's lifetime, matching the token and session cookies.
const DEVICE_COOKIE_MAX_AGE: i64 = 30 * 24 * 60 * 60;
/// `POST /pair` bodies (Go `http.MaxBytesReader(w, r.Body, 8<<10)`).
const PAIR_BODY_LIMIT: usize = 8 << 10;

/// A paired device as the host lists it (Go `DeviceView`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    #[serde(rename = "pairedAt")]
    pub paired_at: Timestamp,
    #[serde(rename = "lastSeen")]
    pub last_seen: Timestamp,
    /// Whether the device holds an event stream open right now.
    pub online: bool,
}

/// A device's own answer about itself (Go `DeviceSelf`).
#[derive(Debug, Serialize, PartialEq)]
struct DeviceSelf {
    id: String,
    ordinal: i64,
    machine: String,
}

/// Every way a code can fail to pair: unknown, used, expired or superseded.
/// The caller learns nothing about which (Go `ErrPairingInvalid`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingInvalid;

/// One open event stream a device holds. Revoking the device marks every live
/// hold cancelled, so a stream learns at its next write that it is no longer
/// owed — a credential checked when the stream opened says nothing about an
/// hour into it.
#[derive(Debug)]
pub struct StreamHold {
    device: String,
    cancelled: AtomicBool,
}

impl StreamHold {
    pub fn device(&self) -> &str {
        &self.device
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
struct PairedDevice {
    id: String,
    name: String,
    digest: [u8; 32],
    paired: SystemTime,
    seen: SystemTime,
    streams: Vec<Weak<StreamHold>>,
}

impl PairedDevice {
    fn view(&self) -> DeviceView {
        DeviceView {
            id: self.id.clone(),
            name: self.name.clone(),
            paired_at: Timestamp::from_system_time(self.paired),
            last_seen: Timestamp::from_system_time(self.seen),
            online: self.streams.iter().any(|weak| weak.strong_count() > 0),
        }
    }
}

#[derive(Debug, Default)]
struct RegistryState {
    offer: Option<Offer>,
    devices: HashMap<String, PairedDevice>,
}

#[derive(Debug, Clone, Copy)]
struct Offer {
    digest: [u8; 32],
    expires: SystemTime,
}

/// Which devices may reach a kernel, and the one code that can add another.
/// Only digests are kept: a registry dumped from memory hands out no credential
/// (Go `DeviceRegistry`).
#[derive(Debug)]
pub struct DeviceRegistry {
    state: Mutex<RegistryState>,
    now: fn() -> SystemTime,
}

impl Default for DeviceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DeviceRegistry {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(RegistryState::default()),
            now: SystemTime::now,
        }
    }

    /// A registry over a fixed clock, so the expiry edge is reachable in a test
    /// (Go `newDeviceRegistryAt`).
    pub fn at(now: fn() -> SystemTime) -> Self {
        Self {
            state: Mutex::new(RegistryState::default()),
            now,
        }
    }

    fn now(&self) -> SystemTime {
        (self.now)()
    }

    /// Go `Offer`: mints the code a new device pairs with, replacing any
    /// earlier one.
    pub fn offer(&self) -> (String, SystemTime) {
        let code = random_secret();
        let expires = self.now() + PAIRING_TTL;
        self.lock().offer = Some(Offer {
            digest: sha256(&code),
            expires,
        });
        (code, expires)
    }

    /// Go `Withdraw`: takes the code off offer without pairing anything.
    pub fn withdraw(&self) {
        self.lock().offer = None;
    }

    /// Go `OfferExpires`: when the code on offer lapses, if one is.
    pub fn offer_expires(&self) -> Option<SystemTime> {
        let state = self.lock();
        state
            .offer
            .filter(|offer| self.now() < offer.expires)
            .map(|offer| offer.expires)
    }

    /// Go `Redeem`: spends the code on offer for a device credential. A code
    /// pairs once — whoever presents it first is the device, and the offer is
    /// gone either way.
    pub fn redeem(&self, code: &str, name: &str) -> Result<(String, DeviceView), PairingInvalid> {
        let sum = sha256(code);
        let mut state = self.lock();
        let live = state.offer.filter(|offer| self.now() < offer.expires);
        if code.is_empty() || !live.is_some_and(|offer| constant_time_eq(&sum, &offer.digest)) {
            return Err(PairingInvalid);
        }
        state.offer = None;
        let credential = random_secret();
        let now = self.now();
        let device = PairedDevice {
            id: device_id(),
            name: device_label(name),
            digest: sha256(&credential),
            paired: now,
            seen: now,
            streams: Vec::new(),
        };
        let view = device.view();
        state.devices.insert(view.id.clone(), device);
        Ok((credential, view))
    }

    /// Go `Authenticate`: names the device a credential belongs to, and records
    /// that it was seen.
    pub fn authenticate(&self, credential: &str) -> Option<String> {
        if credential.is_empty() {
            return None;
        }
        let sum = sha256(credential);
        let now = self.now();
        let mut state = self.lock();
        for device in state.devices.values_mut() {
            if constant_time_eq(&sum, &device.digest) {
                device.seen = now;
                return Some(device.id.clone());
            }
        }
        None
    }

    /// Go `Devices`: what is paired, earliest first.
    pub fn devices(&self) -> Vec<DeviceView> {
        let state = self.lock();
        let mut out: Vec<DeviceView> = state.devices.values().map(PairedDevice::view).collect();
        out.sort_by(|a, b| {
            a.paired_at
                .get()
                .cmp(&b.paired_at.get())
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Go `Revoke`: unpairs one device and cuts every stream it holds open.
    pub fn revoke(&self, id: &str) -> bool {
        let mut state = self.lock();
        let Some(device) = state.devices.remove(id) else {
            return false;
        };
        for hold in device.streams.iter().filter_map(Weak::upgrade) {
            hold.cancelled.store(true, Ordering::Release);
        }
        true
    }

    /// Go `RevokeAll`: unpairs everyone, cuts their streams, withdraws the code.
    pub fn revoke_all(&self) {
        let mut state = self.lock();
        for device in state.devices.values() {
            for hold in device.streams.iter().filter_map(Weak::upgrade) {
                hold.cancelled.store(true, Ordering::Release);
            }
        }
        state.devices.clear();
        state.offer = None;
    }

    /// Go `Self`: the device's view and the ordinal the host draws it at, so
    /// both name it the same.
    pub fn self_view(&self, id: &str) -> Option<(DeviceView, i64)> {
        self.devices()
            .into_iter()
            .enumerate()
            .find(|(_, view)| view.id == id)
            .map(|(index, view)| (view, (index + 1) as i64))
    }

    /// Go `holdStream`: registers one stream the device opened. A device already
    /// unpaired gets a hold that is born cancelled.
    pub fn hold_stream(&self, id: &str) -> Option<Arc<StreamHold>> {
        let mut state = self.lock();
        let paired = state.devices.contains_key(id);
        let hold = Arc::new(StreamHold {
            device: id.to_owned(),
            cancelled: AtomicBool::new(!paired),
        });
        if let Some(device) = state.devices.get_mut(id) {
            device.streams.retain(|weak| weak.strong_count() > 0);
            device.streams.push(Arc::downgrade(&hold));
        }
        Some(hold)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RegistryState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Go `deviceLabel`: display text only; nothing decides on it.
fn device_label(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(DEVICE_NAME_MAX)
        .collect()
}

/// Go `randomSecret`: 32 random bytes, base64url without padding. A CSPRNG
/// failure means no credential, which the caller then refuses rather than
/// minting a guessable one.
fn random_secret() -> String {
    crate::auth::generate_token().unwrap_or_default()
}

/// Go `deviceID`: six random bytes, hex.
fn device_id() -> String {
    let mut bytes = [0u8; 6];
    if getrandom::fill(&mut bytes).is_err() {
        return String::new();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256(text: &str) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(text.as_bytes());
    let out = digest.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&out);
    bytes
}

/// The gate's policy (Go `DeviceGateOptions`).
#[derive(Debug, Clone)]
pub struct DeviceGateOptions {
    pub registry: Arc<DeviceRegistry>,
    /// Scheme and authority only: `http://192.168.1.20:41234`.
    pub origin: String,
    /// The built page, whose files an unpaired device may load in order to
    /// pair from.
    pub page_dir: Option<PathBuf>,
    /// The machine name the device shows.
    pub machine: String,
}

/// Go `NewDeviceGate`: the kernel handler wrapped in the device boundary. A
/// gate built without an origin or a registry refuses everything, because there
/// is no boundary left for it to hold.
pub fn device_gate(router: Router, opts: DeviceGateOptions) -> Router {
    let Some((origin, authority, secure)) = device_origin(&opts.origin) else {
        return misconfigured_router();
    };
    let policy = Arc::new(GatePolicy {
        registry: opts.registry,
        origin,
        authority,
        secure,
        page: opts.page_dir,
        machine: opts.machine,
    });
    router.layer(middleware::from_fn_with_state(policy, gate_middleware))
}

#[derive(Debug)]
struct GatePolicy {
    registry: Arc<DeviceRegistry>,
    origin: String,
    authority: String,
    secure: bool,
    page: Option<PathBuf>,
    machine: String,
}

fn misconfigured_router() -> Router {
    Router::new().fallback(|| async {
        refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                DEVICE_MISCONFIGURED,
                "this gate was built without an origin and a registry",
            ),
        )
    })
}

/// Go `deviceOrigin`: http or https, an authority carrying a port, and nothing
/// after it. A LAN listener is plain HTTP, so `secure` follows the scheme.
fn device_origin(raw: &str) -> Option<(String, String, bool)> {
    let (scheme, rest) = raw.split_once("://")?;
    if scheme != "http" && scheme != "https" || rest.contains('@') {
        return None;
    }
    let (authority, tail) = rest.split_once('/').unwrap_or((rest, ""));
    if !tail.is_empty() && tail != "/" {
        return None;
    }
    let (host, port) = authority.rsplit_once(':')?;
    if host.is_empty() || port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((
        format!("{scheme}://{authority}"),
        authority.to_owned(),
        scheme == "https",
    ))
}

async fn gate_middleware(
    State(policy): State<Arc<GatePolicy>>,
    mut request: Request,
    next: Next,
) -> Response {
    let host = header(request.headers(), HOST).to_owned();
    if !host.eq_ignore_ascii_case(&policy.authority) {
        return refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(
                DEVICE_HOST_REJECTED,
                "this listener does not answer for that host",
            ),
        );
    }
    let method = request.method().clone();
    let read = method == Method::GET || method == Method::HEAD;
    let origin = header(request.headers(), axum::http::header::ORIGIN).to_owned();
    if (!origin.is_empty() && origin != policy.origin) || (!read && origin.is_empty()) {
        return refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(
                DEVICE_ORIGIN_REJECTED,
                "that origin may not reach this listener",
            ),
        );
    }
    let path = request_path(&request);
    if path == PAIR_PATH {
        return pair_device(request, &policy).await;
    }
    let credential = cookie_value(request.headers(), DEVICE_COOKIE).unwrap_or("");
    if let Some(id) = policy.registry.authenticate(credential) {
        return serve_device(request, &policy, &id, &path, next).await;
    }
    if read && device_public_path(&path, &policy).await {
        // Still device reach: the shell a stranger loads must not come back
        // holding anything the window's grants would add to it.
        mark_device_reach(&mut request, "", 0);
        return next.run(request).await;
    }
    refuse_response(
        StatusCode::UNAUTHORIZED,
        &Reason::new(DEVICE_UNAUTHORIZED, "this device is not paired"),
    )
}

fn header(headers: &HeaderMap, name: axum::http::HeaderName) -> &str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

/// The path Go's `r.URL.Path` matches on: percent-decoded, so an encoded
/// traversal cannot reach a route under a name the gate never judged.
fn request_path(request: &Request) -> String {
    let raw = request.uri().path();
    percent_decode(raw).unwrap_or_else(|| raw.to_owned())
}

/// Go `serveDevice`: the device's own two routes answered here, everything
/// else through `next` under device reach.
async fn serve_device(
    mut request: Request,
    policy: &GatePolicy,
    id: &str,
    path: &str,
    next: Next,
) -> Response {
    let method = request.method().clone();
    if path == DEVICE_PATH && method == Method::GET {
        let ordinal = policy.registry.self_view(id).map_or(0, |(_, n)| n);
        let mut response = crate::router::write_json(&DeviceSelf {
            id: id.to_owned(),
            ordinal,
            machine: policy.machine.clone(),
        });
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return response;
    }
    if path == DEVICE_LEAVE_PATH && method == Method::POST {
        policy.registry.revoke(id);
        let mut response = empty_response(StatusCode::NO_CONTENT);
        set_device_cookie(&mut response, "", -1, policy.secure);
        return response;
    }
    if host_only_route(&method, path) {
        return device_host_only();
    }
    let ordinal = policy.registry.self_view(id).map_or(0, |(_, n)| n);
    mark_device_reach(&mut request, id, ordinal);
    if method == Method::GET && event_stream_accept(request.headers()) {
        // The hold rides the request so the stream keeps it alive; dropping the
        // request ends the hold, and unpairing cuts it.
        if let Some(hold) = policy.registry.hold_stream(id) {
            request.extensions_mut().insert(hold);
        }
    }
    next.run(request).await
}

fn event_stream_accept(headers: &HeaderMap) -> bool {
    header(headers, ACCEPT).contains("text/event-stream")
}

/// Go `devicePublicPath`: what an unpaired device may load — the page's own
/// files and the shell entry points it routes itself. Nothing that answers from
/// the kernel's state.
async fn device_public_path(path: &str, policy: &GatePolicy) -> bool {
    if token_bootstrap_public_path(&Method::GET, path) {
        return true;
    }
    let Some(page) = &policy.page else {
        return false;
    };
    let name = path.trim_matches('/');
    if name.is_empty() || !is_valid_page_name(name) {
        return false;
    }
    tokio::fs::metadata(page.join(name))
        .await
        .is_ok_and(|meta| meta.is_file())
}

/// Go `pairDevice`: the code rides a JSON body rather than the URL, so it never
/// reaches a request line, a log or a referrer.
async fn pair_device(request: Request, policy: &GatePolicy) -> Response {
    let user_agent = header(request.headers(), USER_AGENT).to_owned();
    if request.method() != Method::POST {
        return with_no_store(crate::refuse::method_not_allowed());
    }
    if !content_type_is_json(request.headers()) {
        return with_no_store(bad_content_type());
    }
    let body = match axum::body::to_bytes(request.into_body(), PAIR_BODY_LIMIT).await {
        Ok(body) => body,
        Err(_) => return with_no_store(bad_body()),
    };
    #[derive(Deserialize)]
    struct PairBody {
        #[serde(default)]
        code: String,
    }
    let Some(parsed) = decode_one_value::<PairBody>(&body) else {
        return with_no_store(bad_body());
    };
    let Ok((credential, view)) = policy.registry.redeem(&parsed.code, &user_agent) else {
        return with_no_store(refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(
                DEVICE_PAIRING_INVALID,
                "that pairing code is not valid; show a new one and scan again",
            ),
        ));
    };
    let mut response = with_no_store(crate::router::write_json(&view));
    set_device_cookie(
        &mut response,
        &credential,
        DEVICE_COOKIE_MAX_AGE,
        policy.secure,
    );
    response
}

/// Go `jsonContentType`.
fn content_type_is_json(headers: &HeaderMap) -> bool {
    header(headers, CONTENT_TYPE)
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .eq_ignore_ascii_case("application/json")
}

/// Go's decoder contract on `/pair`: a plain decoder, so unknown fields pass,
/// and exactly one value — a second one is a bad body.
fn decode_one_value<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Option<T> {
    let mut de = serde_json::Deserializer::from_slice(body);
    let value: T = serde_ignored::deserialize(&mut de, |_| {}).ok()?;
    de.end().ok()?;
    Some(value)
}

fn with_no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn empty_response(status: StatusCode) -> Response {
    Response::builder()
        .status(status)
        .body(Body::empty())
        .expect("static response cannot fail to build")
}

/// Go's `http.SetCookie` for the device credential: attributes in Go's order
/// (Path, Max-Age, HttpOnly, Secure, SameSite), and `Secure` follows the
/// origin's scheme because a LAN listener is plain HTTP.
fn set_device_cookie(response: &mut Response, value: &str, max_age: i64, secure: bool) {
    let max_age_attr = if max_age < 0 {
        "Max-Age=0".to_owned()
    } else {
        format!("Max-Age={max_age}")
    };
    let secure_attr = if secure { "; Secure" } else { "" };
    let rendered = format!(
        "{DEVICE_COOKIE}={value}; Path=/; {max_age_attr}; HttpOnly{secure_attr}; SameSite=Strict"
    );
    if let Ok(header) = HeaderValue::from_str(&rendered) {
        response.headers_mut().append(SET_COOKIE, header);
    }
}

/// Go `notADevice`: the device routes answered for whoever reached the kernel
/// through the host's own boundary — the window, or a browser on a networked
/// serve. A page reads the 404 as "this is not a paired device".
pub fn not_a_device() -> Response {
    refuse_response(
        StatusCode::NOT_FOUND,
        &Reason::new(DEVICE_NOT_A_DEVICE, "this client is not a paired device"),
    )
}

#[cfg(test)]
#[path = "device_tests.rs"]
mod tests;
