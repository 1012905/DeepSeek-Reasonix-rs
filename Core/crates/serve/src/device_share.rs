//! The `/share` family's machine: a window's second door (Go `device_share.go`,
//! `device_share_port.go`, `device_share_state.go`, plus the refusal arms of
//! `device_share_routes.go`). It is a listener on a private address that paired
//! devices reach the hub through, behind the gate in `device.rs`, and it stays
//! shut until the person at the window opens it.
//!
//! Nothing here registers a route. `cargo xtask ports` fails a `Router`-returning
//! family the composition root never merges, and the mount is its own strictly
//! serial batch because it must add the `RouterState` field this module may not
//! reach. What lands here is the half that is behaviour rather than wiring: the
//! state machine, the address enumeration, and each verb's typed answer.
//!
//! A capability this kernel does not have stays a refusal. `device.rs`'s registry
//! is the only pairing store, and no cloud presence, account service, or QR
//! encoder is admitted here. `[serve]` has no rendering half in `reasonix-config`,
//! so the two config writes answer `share.not_persisted` instead of reporting a
//! success the next process never sees.

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use axum::Router;
use axum::http::StatusCode;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::task::JoinHandle;

use reasonix_config::mutator::MutatorError;
use reasonix_config::{Config, RootEnv, SaveError, ServeSection};
use reasonix_core::fileutil::atomic_write_file;
use reasonix_session::model::Timestamp;

use crate::device::{DeviceGateOptions, DeviceRegistry, DeviceView, device_gate};
use crate::refuse::{Reason, missing_field, refuse_response, save_refusal};

/// The lowest port a share may hold, read from the crate that bounds it.
pub const MIN_SHARE_PORT: i64 = ServeSection::MIN_SHARE_PORT;
/// The highest port a share may hold, read from the crate that bounds it.
pub const MAX_SHARE_PORT: i64 = ServeSection::MAX_SHARE_PORT;

/// Go's nine share codes, plus the one this kernel needs for an arm Go has a
/// library for and this build has no admitted crate for.
pub const ADDRESS_REJECTED: &str = "share.address_rejected";
pub const CLOSED: &str = "share.closed";
pub const CLOUD_UNAVAILABLE: &str = "share.cloud_unavailable";
pub const LISTEN_FAILED: &str = "share.listen_failed";
/// `[serve]` has no rendering half, so no write of it is a save (see `NotPersisted`).
pub const NOT_PERSISTED: &str = "share.not_persisted";
pub const OFFER_UNPORTED: &str = "share.offer_unported";
pub const PORT_IN_USE: &str = "share.port_in_use";
pub const PORT_OUT_OF_RANGE: &str = "share.port_out_of_range";
pub const PORT_SAVE_FAILED: &str = "share.port_save_failed";
pub const REMEMBER_SAVE_FAILED: &str = "share.remember_save_failed";
pub const DEVICE_UNKNOWN: &str = "share.device_unknown";

/// Go's `ErrShareAddress`, `ErrShareClosed`, `ErrShareUnattached` and
/// `ErrSharePortInUse` are four answers with four things to do next, so they are
/// four variants. Nobody reads a sentence to tell them apart.
#[derive(Debug)]
pub enum ShareError {
    /// The address is not one this share offered (Go `ErrShareAddress`).
    Address { ip: String },
    /// An offer was asked of a share that is not listening (Go `ErrShareClosed`).
    Closed,
    /// The share was opened before the host named what it serves. Go folds this
    /// into `listen_failed` on the wire; the variant stays because only here is
    /// the distinction known (Go `ErrShareUnattached`).
    Unattached,
    /// The socket could not be held because something else already has it.
    PortInUse { ip: String, port: i64 },
    /// The bind failed for a reason that is this machine's, not the request's:
    /// a firewall, an address that went away mid-call.
    Listen { ip: String, message: String },
    /// `reasonix-config` refused the port; the range is the producer's numbers.
    PortOutOfRange { lo: i64, hi: i64 },
    /// The user config refused the write, so nothing changed (Go's `saveFailed`).
    PortSave(SaveError),
    /// The remember switch could not be written, so nothing changed.
    RememberSave(SaveError),
    /// The save returned `Ok` and the value is still absent from the file.
    NotPersisted { key: &'static str },
}

impl ShareError {
    /// Go's per-path `switch`: the status, the dotted code, and the params the
    /// shell's sentence interpolates. Go reads the in-use arm's port back out of
    /// `Status()`, which is the same field `open` reports, so the variant carries
    /// it and no caller has to pass a second copy of it.
    pub fn to_response(&self) -> Response {
        match self {
            Self::Address { ip } => refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(ADDRESS_REJECTED, NOT_PRIVATE_SENTENCE).with_param("ip", ip.clone()),
            ),
            Self::Closed => {
                refuse_response(StatusCode::CONFLICT, &Reason::new(CLOSED, SHUT_SENTENCE))
            }
            Self::Unattached => refuse_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &Reason::new(LISTEN_FAILED, UNATTACHED_SENTENCE),
            ),
            Self::PortInUse { ip, port } => refuse_response(
                StatusCode::CONFLICT,
                &Reason::new(PORT_IN_USE, PORT_HELD_SENTENCE)
                    .with_param("ip", ip.clone())
                    .with_param("port", Value::from(*port)),
            ),
            Self::Listen { ip, message } => refuse_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &Reason::new(LISTEN_FAILED, message.clone())
                    .with_param("ip", ip.clone())
                    .with_param("error", message.clone()),
            ),
            Self::PortOutOfRange { lo, hi } => refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(
                    PORT_OUT_OF_RANGE,
                    format!("use 0 or a port between {lo} and {hi}"),
                )
                .with_param("min", Value::from(*lo))
                .with_param("max", Value::from(*hi)),
            ),
            // Go sends both save failures through `saveFailed`, which keeps the
            // shared identity: an unparsable source is a conflict about the file,
            // not the family's own 500.
            Self::PortSave(error) => save_refusal(PORT_SAVE_FAILED, error),
            Self::RememberSave(error) => save_refusal(REMEMBER_SAVE_FAILED, error),
            Self::NotPersisted { key } => refuse_response(
                StatusCode::NOT_IMPLEMENTED,
                &Reason::new(
                    NOT_PERSISTED,
                    format!("{key} cannot be stored by this build"),
                )
                .with_param("key", (*key).to_owned()),
            ),
        }
    }
}

const NOT_PRIVATE_SENTENCE: &str = "that address is not a private address on this machine";
const SHUT_SENTENCE: &str = "sharing is off";
const UNATTACHED_SENTENCE: &str = "sharing has nothing to serve yet";
const PORT_HELD_SENTENCE: &str = "the share port is already in use";

/// What reaches an address, read from the interface itself (Go `AddressKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AddressKind {
    /// A broadcast-capable adapter with a hardware address: Wi-Fi or Ethernet.
    Lan,
    /// A Tailscale address: reachable across the tailnet, encrypted on the way.
    Tailnet,
    /// Anything else — a VPN or proxy tunnel, a VM switch. Never the default.
    Virtual,
}

impl AddressKind {
    /// Go's `addressRank`: the order the panel lists addresses in, best first.
    fn rank(self) -> u8 {
        match self {
            Self::Lan => 0,
            Self::Tailnet => 1,
            Self::Virtual => 2,
        }
    }
}

/// One address a share can listen on (Go `ShareAddress`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareAddress {
    pub interface: String,
    pub ip: String,
    pub kind: AddressKind,
}

/// This Studio's own reachability through the encrypted Internet relay
/// (Go `CloudRemoteStatus`). No relay is wired, so the hook stays `None` and the
/// panel reads the same zero value Go's nil `cloudStatus` answers.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudRemoteStatus {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub device_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub online: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// The whole state a window draws its sharing panel from (Go `ShareStatus`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareStatus {
    pub open: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub port: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub origin: String,
    pub addresses: Vec<ShareAddress>,
    pub devices: Vec<DeviceView>,
    pub cloud_devices: Vec<Value>,
    pub cloud_remote: CloudRemoteStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offer_expires: Option<Timestamp>,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

/// What a share remembers across a restart (Go `persistedShareState`): whether
/// the person had it open, and the address it listened on. The address is kept
/// because a paired phone's credential rides a cookie scoped to the origin it
/// paired with, so reopening somewhere else makes every phone scan again.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedShareState {
    pub open: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
}

/// Where the note rides beside the state root, so an isolated instance never
/// reopens the real one's share (Go `shareStatePath`).
pub fn share_state_path() -> PathBuf {
    reasonix_config::reasonix_home_dir()
        .join("state")
        .join("share-state.json")
}

/// Reads what the previous process had open. A missing, empty, or unreadable
/// file reads as closed, which is the shipping default (Go `loadShareState`).
pub fn load_share_state(path: &Path) -> PersistedShareState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Writes the note atomically, private to the user (Go `saveShareState`). A
/// failure is the caller's to log: the share already did what was asked.
pub fn save_share_state(path: &Path, state: &PersistedShareState) -> std::io::Result<()> {
    let raw = serde_json::to_vec(state).unwrap_or_default();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    atomic_write_file(path, &raw, 0o600)
}

/// Drops the note, treating an absent file as success (Go's `!os.IsNotExist`).
pub fn remove_share_state(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The handler a share serves, as a factory rather than a `Router`: axum
/// consumes a router into `serve`, and a door that closes and reopens has to
/// serve the hub again. Go reuses one `http.Handler` for the same reason.
pub type ShareHandler = dyn (Fn() -> Router) + Send + Sync;

/// A state note the host wants written, injected so a share with no resolved
/// home directory stays in memory (Go's nil `persistState`).
pub type PersistHook = dyn Fn(&PersistedShareState) -> std::io::Result<()> + Send + Sync;

/// How a share reaches what it does not own. Go keeps each of these as a
/// function field on `DeviceShare` for the same reason: a test builds a share
/// with no NIC, no config file, and no relay.
#[derive(Clone)]
pub struct ShareHooks {
    /// What may be bound; the first entry is the default (Go `addresses`).
    pub addresses: Arc<dyn Fn() -> Vec<ShareAddress> + Send + Sync>,
    /// Whether paired phones outlive the door that paired them (Go `remember`).
    pub remember: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The relay's own reachability, or `None` while no relay is wired.
    pub cloud_status: Option<Arc<dyn Fn() -> CloudRemoteStatus + Send + Sync>>,
    /// The relay's disconnect, or `None` while no relay is wired.
    pub cloud_disconnect: Option<DisconnectHook>,
    /// The cloud controllers to list, or `None` while no relay is wired.
    pub cloud_devices: Option<Arc<dyn Fn() -> Vec<Value> + Send + Sync>>,
}

impl Default for ShareHooks {
    /// An in-memory share: real interface enumeration, no remembering, no relay.
    fn default() -> Self {
        Self {
            addresses: Arc::new(private_addresses),
            remember: Arc::new(|| false),
            cloud_status: None,
            cloud_disconnect: None,
            cloud_devices: None,
        }
    }
}

struct Inner {
    handler: Option<Arc<ShareHandler>>,
    live: Option<Live>,
    port: i64,
    persist: Option<Arc<PersistHook>>,
}

struct Live {
    origin: String,
    stop: tokio::sync::watch::Sender<bool>,
    served: JoinHandle<()>,
}

/// A window's phone-access door (Go `DeviceShare`).
pub struct DeviceShare {
    registry: Arc<DeviceRegistry>,
    page_dir: Option<PathBuf>,
    machine: String,
    hooks: ShareHooks,
    /// Serialises `open` and `close`, so two opens cannot leave one listener
    /// running that nothing will ever stop (Go's `turn`).
    turn: tokio::sync::Mutex<()>,
    inner: Mutex<Inner>,
}

impl DeviceShare {
    /// A closed share over `registry`, serving `page_dir` to devices. `machine`
    /// is what a device is told it is driving.
    pub fn new(
        registry: Arc<DeviceRegistry>,
        page_dir: Option<PathBuf>,
        machine: String,
        hooks: ShareHooks,
    ) -> Self {
        let machine = if machine.trim().is_empty() {
            MACHINE_FALLBACK.to_owned()
        } else {
            machine
        };
        Self {
            registry,
            page_dir,
            machine,
            hooks,
            turn: tokio::sync::Mutex::new(()),
            inner: Mutex::new(Inner {
                handler: None,
                live: None,
                port: 0,
                persist: None,
            }),
        }
    }

    /// Names the handler devices reach. The hub is built after the share it is
    /// wired to, so this closes that loop before anything opens (Go `Attach`).
    pub fn attach(&self, handler: Arc<ShareHandler>) {
        self.inner().handler = Some(handler);
    }

    /// Sets the port from the user config at startup; out of range reads as
    /// unset, as `ServeSection::share_port` does (Go `RestorePort`).
    pub fn restore_port(&self, port: i64) {
        self.inner().port = if valid_share_port(port) { port } else { 0 };
    }

    /// Reads `serve.share_port` off the user config and adopts it.
    pub fn restore_port_from(&self, path: &Path) {
        let port = Config::load_for_edit(path).serve.share_port();
        self.restore_port(port);
    }

    /// Whether this install keeps paired phones across restarts. Go reads the
    /// setting rather than caching it, so the panel switch takes effect without a
    /// restart (Go `shareRememberGet`).
    pub fn remembers(&self) -> bool {
        (self.hooks.remember)()
    }

    /// The port a share holds; 0 means a system-picked one each time.
    pub fn port(&self) -> i64 {
        self.inner().port
    }

    /// Saves the port to the user config and uses it from the next `Open`; zero
    /// goes back to a system-picked port. Nothing changes when saving fails
    /// (Go `SetPort`).
    pub fn set_port(&self, port: i64, path: &Path, binding: &RootEnv) -> Result<(), ShareError> {
        let mut config = Config::load_for_edit(path);
        // The producer's class is projected here, never re-derived: an
        // out-of-range port is config's own judgement about its own bounds.
        if let Err(error) = config.set_share_port(port) {
            return Err(match error {
                MutatorError::SharePortOutOfRange { lo, hi } => {
                    ShareError::PortOutOfRange { lo, hi }
                }
                other => ShareError::Listen {
                    ip: String::new(),
                    message: other.to_string(),
                },
            });
        }
        if let Err(error) = config.save_to_in(binding, path) {
            return Err(ShareError::PortSave(error));
        }
        // A user save patches the rendered file, so `Ok` proves only that the
        // patch applied: `render_toml_for_scope` has no `[serve]` block, unlike
        // Go's `renderServeSection`, so these keys never reach disk.
        if Config::load_for_edit(path).serve.share_port() != port {
            return Err(ShareError::NotPersisted {
                key: "serve.share_port",
            });
        }
        self.restore_port(port);
        Ok(())
    }

    /// Saves the phone-access switch, and turning it off forgets on the spot:
    /// everything paired is revoked now and the state note goes with that write
    /// (Go `SetRemember`).
    pub fn set_remember(
        &self,
        on: bool,
        path: &Path,
        binding: &RootEnv,
        state_path: Option<&Path>,
    ) -> Result<(), ShareError> {
        let mut config = Config::load_for_edit(path);
        config.set_remember_paired_devices(on);
        config
            .save_to_in(binding, path)
            .map_err(ShareError::RememberSave)?;
        // Read back instead of trusted: a key the renderer omits saves as a no-op.
        if config.serve.remember_paired_devices
            != Config::load_for_edit(path).serve.remember_paired_devices
        {
            return Err(ShareError::NotPersisted {
                key: "serve.remember_paired_devices",
            });
        }
        if on {
            return Ok(());
        }
        self.registry.revoke_all();
        if let Some(state_path) = state_path
            && let Err(error) = remove_share_state(state_path)
        {
            return Err(ShareError::Listen {
                ip: String::new(),
                message: error.to_string(),
            });
        }
        Ok(())
    }

    /// Adopts what the previous process remembered and wires the hook that
    /// records every later change (Go `RestoreState`). Off forgets, and removing
    /// the note is what forgetting records.
    pub fn restore_state(&self, state_path: &Path, remembering: bool) -> PersistedShareState {
        let path = state_path.to_path_buf();
        let remember = Arc::clone(&self.hooks.remember);
        let path_for_hook = path.clone();
        self.inner().persist = Some(Arc::new(move |state: &PersistedShareState| {
            if remember() {
                save_share_state(&path_for_hook, state)
            } else {
                remove_share_state(&path_for_hook)
            }
        }));
        if remembering {
            load_share_state(&path)
        } else {
            PersistedShareState::default()
        }
    }

    /// Listens on `ip`, one of the addresses `status` lists, on the configured
    /// port or one the system picks. A share already open stops listening first;
    /// a door that remembers keeps its phones, and one that does not unpairs
    /// them, because opening it again is a fresh door (Go `Open`).
    pub async fn open(&self, ip: &str) -> Result<ShareStatus, ShareError> {
        if !(self.hooks.addresses)().iter().any(|a| a.ip == ip) {
            return Err(ShareError::Address { ip: ip.to_owned() });
        }
        let _turn = self.turn.lock().await;
        if self.remembers() {
            self.stop_listening().await;
        } else {
            self.close_now().await;
        }
        let handler = self.inner().handler.clone();
        let Some(handler) = handler else {
            return Err(ShareError::Unattached);
        };
        let port = self.port() as u16;
        let bound = match std::net::TcpListener::bind((ip, port)) {
            Ok(listener) => listener,
            Err(error) if addr_in_use(&error) => {
                return Err(ShareError::PortInUse {
                    ip: ip.to_owned(),
                    port: self.port(),
                });
            }
            Err(error) => {
                return Err(ShareError::Listen {
                    ip: ip.to_owned(),
                    message: error.to_string(),
                });
            }
        };
        let authority = bound.local_addr().unwrap_or_else(|_| {
            std::net::SocketAddr::new(
                ip.parse().unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
                port,
            )
        });
        let origin = format!("http://{authority}");
        let listener = crate::to_tokio_listener(bound).map_err(|error| ShareError::Listen {
            ip: ip.to_owned(),
            message: error.to_string(),
        })?;
        let gated = device_gate(
            handler(),
            DeviceGateOptions {
                registry: Arc::clone(&self.registry),
                origin: origin.clone(),
                page_dir: self.page_dir.clone(),
                machine: self.machine.clone(),
            },
        );
        let (stop, mut wake) = tokio::sync::watch::channel(false);
        let served = tokio::spawn(async move {
            let shutdown = async move {
                while wake.changed().await.is_ok() {
                    if *wake.borrow_and_update() {
                        break;
                    }
                }
            };
            if let Err(error) = crate::run_graceful_handler(shutdown, listener, gated).await {
                tracing::warn!("serve: device share stopped: {error}");
            }
        });
        self.inner().live = Some(Live {
            origin,
            stop,
            served,
        });
        // Recorded only after the listener is real: the next process should
        // reopen an address that worked, never one that failed to bind.
        self.record_state(true, ip);
        Ok(self.status())
    }

    /// Reopens the share where it last listened, falling back to the first
    /// address this machine now offers, because a share that cannot reopen where
    /// it was is still better off open than silently shut (Go `Reopen`).
    pub async fn reopen(&self, address: &str) -> Result<ShareStatus, ShareError> {
        if !address.trim().is_empty() && self.open(address).await.is_ok() {
            return Ok(self.status());
        }
        let Some(first) = (self.hooks.addresses)().first().cloned() else {
            return Err(ShareError::Address {
                ip: address.to_owned(),
            });
        };
        self.open(&first.ip).await
    }

    /// Stops listening and unpairs every device — the user closing the share.
    pub async fn close(&self) -> ShareStatus {
        let _turn = self.turn.lock().await;
        self.close_now().await;
        self.status()
    }

    /// Stops listening when the process is going away. An install that remembers
    /// keeps its phones so the next process adopts them instead of asking for a
    /// new code (Go `Shutdown`).
    pub async fn shutdown(&self) {
        let _turn = self.turn.lock().await;
        if self.remembers() {
            self.stop_listening().await;
        } else {
            self.close_now().await;
        }
    }

    async fn close_now(&self) {
        self.stop_listening().await;
        self.registry.revoke_all();
        self.record_state(false, "");
    }

    async fn stop_listening(&self) {
        let live = self.inner().live.take();
        let Some(Live { stop, served, .. }) = live else {
            return;
        };
        let _ = stop.send(true);
        // The drain budget lives inside `run_graceful_handler`, so waiting here
        // is bounded the way Go's `<-live.done` is.
        if served.await.is_err() {
            tracing::warn!("serve: device share ended before it drained");
        }
    }

    /// Mints a pairing code for the open share and returns the link that carries
    /// it. Go draws that link as a QR code beside it; this build admits no QR
    /// encoder, so a code that claimed to be an offer would be a success stub.
    /// The ported half stays real: `device.rs`'s `/pair` redeems this code.
    pub fn pairing_link(&self) -> Result<(String, SystemTime), ShareError> {
        let origin = self.live_origin().ok_or(ShareError::Closed)?;
        let (code, expires) = self.registry.offer();
        Ok((format!("{origin}/#pair={code}"), expires))
    }

    /// The typed answer `/share/offer` gives until a QR encoder is admitted.
    pub fn offer_refusal() -> Response {
        refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::new(
                OFFER_UNPORTED,
                "this build draws no QR code, so a share offer has no qr byte to send",
            ),
        )
    }

    /// Unpairs one LAN device, or disconnects one authenticated controller
    /// through the relay hook (Go `Revoke`). Both are host-only actions over the
    /// one device list.
    pub fn revoke(&self, id: &str) -> bool {
        if self.registry.revoke(id) {
            return true;
        }
        self.hooks
            .cloud_disconnect
            .as_ref()
            .is_some_and(|disconnect| disconnect(id))
    }

    /// The device-unknown arm, whose params carry the id Go's sentence names.
    pub fn unknown_device(id: &str) -> Response {
        refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new(DEVICE_UNKNOWN, "no device is paired under that id")
                .with_param("id", id.to_owned()),
        )
    }

    /// An unready relay's one answer (Go `CloudOffer` with no `cloudStatus`
    /// wired): a conflict, never an empty link.
    pub fn cloud_unavailable() -> Response {
        refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(CLOUD_UNAVAILABLE, "Internet remote access is not ready"),
        )
    }

    /// What is open, what could be, and who is paired (Go `Status`).
    pub fn status(&self) -> ShareStatus {
        let (origin, port) = {
            let inner = self.inner();
            (
                inner.live.as_ref().map(|live| live.origin.clone()),
                inner.port,
            )
        };
        ShareStatus {
            open: origin.is_some(),
            port,
            origin: origin.unwrap_or_default(),
            addresses: (self.hooks.addresses)(),
            devices: self.registry.devices(),
            cloud_devices: self
                .hooks
                .cloud_devices
                .as_ref()
                .map_or_else(Vec::new, |views| views()),
            cloud_remote: self
                .hooks
                .cloud_status
                .as_ref()
                .map_or_else(CloudRemoteStatus::default, |status| status()),
            offer_expires: self
                .registry
                .offer_expires()
                .map(Timestamp::from_system_time),
        }
    }

    fn live_origin(&self) -> Option<String> {
        self.inner().live.as_ref().map(|live| live.origin.clone())
    }

    /// Hands the state to the hook outside the lock, so a disk write never holds
    /// up a request (Go `recordState`).
    fn record_state(&self, open: bool, address: &str) {
        let persist = self.inner().persist.clone();
        let state = PersistedShareState {
            open,
            address: address.to_owned(),
        };
        if let Some(persist) = persist
            && let Err(error) = persist(&state)
        {
            tracing::warn!("serve: phone-access state was not recorded: {error}");
        }
    }

    /// One short-held read of the guard, never held across an await point.
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }
}

/// Go's `ValidateSharePort`: zero, or an unprivileged port.
pub fn valid_share_port(port: i64) -> bool {
    port == 0 || (MIN_SHARE_PORT..=MAX_SHARE_PORT).contains(&port)
}

/// Go's `addrInUse`, which needs two build-tagged files because Go's socket
/// layer leaves `syscall.EADDRINUSE` and Windows' hand-declared 10048 apart.
/// `std::io::ErrorKind` is already the folded identity on both, so one
/// comparison covers the two platforms and this module carries no `cfg`.
fn addr_in_use(error: &std::io::Error) -> bool {
    error.kind() == ErrorKind::AddrInUse
}

/// The CGNAT range Tailscale hands out (Go `tailnetPrefix`), whose traffic is
/// already encrypted, which makes it the one routed network worth offering.
fn in_tailnet(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

/// Whether plain HTTP to `ip` stays off the public internet (Go `OffInternet`):
/// loopback, a private range, or a tailnet. Only there may a credential ride an
/// unencrypted link.
pub fn off_internet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => off_internet(IpAddr::V4(v4)),
            None => v6.is_loopback() || v6.is_unique_local(),
        },
        // Go's `netip` folds these onto one address type; `std` splits the
        // family predicates, so each says the same thing for its own family.
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || in_tailnet(v4),
    }
}

/// Go's `slices.SortStableFunc` over `addressRank`: best-reached first, and two
/// adapters of one rank keep the order the OS reported them in, so the first
/// entry is a stable default rather than a race between interfaces.
pub fn rank_addresses(mut list: Vec<ShareAddress>) -> Vec<ShareAddress> {
    list.sort_by_key(|address| address.kind.rank());
    list
}

/// Every private IPv4 address on an up, non-loopback interface, ranked so the
/// first entry is the one a phone is likeliest to reach (Go `PrivateAddresses`).
/// A failed enumeration lists none: a share with nothing to bind stays shut.
///
/// Divergence: Go reads `FlagBroadcast` and the hardware address off the
/// interface; this reads the IPv4 broadcast address and the `mac_addr` that
/// `if-addrs` reports from the same OS call. An adapter reporting neither is
/// listed as virtual, which is Go's answer for the same interface.
pub fn private_addresses() -> Vec<ShareAddress> {
    let interfaces = match if_addrs::get_if_addrs() {
        Ok(interfaces) => interfaces,
        Err(error) => {
            tracing::warn!("serve: address enumeration failed: {error}");
            return Vec::new();
        }
    };
    let mut found: Vec<ShareAddress> = Vec::new();
    for interface in interfaces {
        if !interface.is_oper_up() || interface.addr.is_loopback() {
            continue;
        }
        let if_addrs::IfAddr::V4(address) = &interface.addr else {
            continue;
        };
        let kind = if in_tailnet(address.ip) {
            AddressKind::Tailnet
        } else if !address.ip.is_private() {
            continue;
        } else if interface.mac_addr.is_some() && address.broadcast.is_some() {
            AddressKind::Lan
        } else {
            AddressKind::Virtual
        };
        found.push(ShareAddress {
            interface: interface.name,
            ip: address.ip.to_string(),
            kind,
        });
    }
    rank_addresses(found)
}

/// Go's `machineName` fallback. `std` has no hostname call and no crate is
/// admitted for one, so the host supplies the name to `DeviceShare::new`.
pub const MACHINE_FALLBACK: &str = "this computer";

/// Go's four share body shapes, with the field gates its handlers write before
/// they ask anything of the share. A body that will not parse is the mount's
/// `missing_field` arm in Go and the tree's `bad_body` here; the handoff says so.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OpenBody {
    pub ip: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PortBody {
    pub port: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RememberBody {
    pub remember: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RevokeBody {
    pub id: String,
}

/// The relay's own answer to dropping one address (Go `CloudPresence.Disconnect`).
type DisconnectHook = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Go `shareOpen`: an absent or empty `ip` answers 400 `request.missing_field`.
#[allow(clippy::result_large_err)] // the refusal is a finished response
pub fn gate_ip(body: OpenBody) -> Result<String, Response> {
    if body.ip.is_empty() {
        return Err(missing_field("ip"));
    }
    Ok(body.ip)
}

/// Go `shareSetPort`: `port` is a pointer there, so an explicit zero is a value
/// and an absent one is the missing field.
#[allow(clippy::result_large_err)] // the refusal is a finished response
pub fn gate_port(body: PortBody) -> Result<i64, Response> {
    body.port.ok_or_else(|| missing_field("port"))
}

/// Go `shareRememberSave`, same absent-is-refused rule as the port.
#[allow(clippy::result_large_err)] // the refusal is a finished response
pub fn gate_remember(body: RememberBody) -> Result<bool, Response> {
    body.remember.ok_or_else(|| missing_field("remember"))
}

/// Go `shareRevoke`: an empty id is the missing field, not an unknown device.
#[allow(clippy::result_large_err)] // the refusal is a finished response
pub fn gate_id(body: RevokeBody) -> Result<String, Response> {
    if body.id.is_empty() {
        return Err(missing_field("id"));
    }
    Ok(body.id)
}

#[cfg(test)]
#[path = "device_share_tests.rs"]
mod tests;
