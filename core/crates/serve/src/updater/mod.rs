//! Desktop auto-update: catalog read, artifact verification, staged swap, and
//! the install state machine behind the `/studio/versions` and `/update/*`
//! routes.
//!
//! Security boundaries, all enforced before the active copy is touched:
//! - The catalog is the fixed repository `latest.json`; artifact URLs are
//!   dialed only on the HTTPS host allow-list.
//! - Every artifact is checked against its catalog sha256 and its detached
//!   minisign signature against the embedded release key. No signature means
//!   no install; a mismatch means refusal.
//! - A downgrade is refused unless the call explicitly asks for a rollback.
//! - A failed apply rolls the backup copy back; an abandoned download leaves
//!   no half package in staging.

pub mod manifest;
pub mod pin;
pub mod routes;
pub mod store;
pub mod transport;
pub mod verify;

#[cfg(test)]
mod updater_tests;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::updater::manifest::{CATALOG_URL, Manifest, compare_versions, current_platform_key};
use crate::updater::store::InstallSystem;
use crate::updater::transport::Transport;

/// How long a cached catalog is trusted before a forced refresh.
const CATALOG_TTL: std::time::Duration = std::time::Duration::from_secs(600);

/// The updater's launch context.
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    /// The build this launch reports.
    pub current_version: String,
    /// Catalog address; tests may point this at a local mirror. Production
    /// leaves it at [`CATALOG_URL`].
    pub catalog_url: String,
    /// Test/drill only: permit plain http to a loopback mirror.
    pub allow_http_loopback: bool,
    /// Test/drill only: override the embedded release public key. Production
    /// leaves this `None` and verifies against the compiled-in key.
    pub public_key: Option<String>,
    /// Delay before the first background check, after startup.
    pub first_check_delay: Duration,
    /// Interval between background checks once the first one has run.
    pub check_interval: Duration,
    /// Master switch. When false the scheduler makes no background request.
    pub auto_update_enabled: bool,
}

impl UpdaterConfig {
    pub fn production(current_version: String) -> Self {
        Self {
            current_version,
            catalog_url: CATALOG_URL.to_owned(),
            allow_http_loopback: false,
            public_key: None,
            first_check_delay: Duration::from_secs(30),
            check_interval: Duration::from_secs(6 * 60 * 60),
            auto_update_enabled: true,
        }
    }
}

/// One install move's phase, projected to the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    Idle,
    Downloading,
    Verifying,
    Downloaded,
    Ready,
    Applying,
    Relaunching,
    Error,
    Cancelled,
}

/// Whether a phase owns the install slot and blocks a second move.
fn busy(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Downloading | Phase::Verifying | Phase::Downloaded | Phase::Applying | Phase::Ready
    )
}

/// A downgrade is refused unless the caller explicitly asks for a rollback.
pub fn downgrade_refused(target: &str, current: &str, rollback: bool) -> bool {
    !rollback && compare_versions(target, current) == std::cmp::Ordering::Less
}

/// The last recorded outcome, reported by `/update/health`.
#[derive(Debug, Clone, Serialize)]
pub struct LastResult {
    version: String,
    outcome: String,
    code: Option<String>,
    error: Option<String>,
    at: String,
}

#[derive(Default)]
struct Inner {
    cached_etag: Option<String>,
    cached_manifest: Option<Manifest>,
    cached_at: Option<Instant>,
    phase: Phase,
    version: String,
    received: u64,
    total: u64,
    code: Option<String>,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
    last: Option<LastResult>,
    /// The install task has been scheduled but has not moved the phase into a
    /// busy state yet. Held under the lock so two concurrent `/update/install`
    /// requests cannot both win the check-then-spawn race (B-04).
    starting: bool,
}

/// The shared updater state: one install move at a time, plus the catalog
/// cache the version panel reads.
pub struct Updater {
    config: UpdaterConfig,
    install: Arc<dyn InstallSystem>,
    transport: Transport,
    public_key: String,
    enabled: Arc<AtomicBool>,
    inner: Mutex<Inner>,
}

/// Result of starting an install; the handler maps each variant to its status.
#[derive(Debug)]
pub enum InstallStartError {
    Running,
    Rejected(String),
    NoPackage,
    CatalogUnreachable(String),
}

impl Updater {
    pub fn new(
        config: UpdaterConfig,
        install: Arc<dyn InstallSystem>,
    ) -> Result<Arc<Self>, transport::TransportError> {
        let transport = Transport::new(config.allow_http_loopback)?;
        let public_key = config
            .public_key
            .clone()
            .unwrap_or_else(|| verify::EMBEDDED_PUBLIC_KEY.to_owned());
        let enabled = Arc::new(AtomicBool::new(config.auto_update_enabled));
        Ok(Arc::new(Self {
            config,
            install,
            transport,
            public_key,
            enabled,
            inner: Mutex::new(Inner::default()),
        }))
    }

    pub fn current_version(&self) -> String {
        self.install.current_version()
    }

    /// Reads the catalog, serving the cached copy while it is fresh. On a
    /// network failure the last good catalog is still served rather than
    /// failing the panel; a first boot with no cache reports the error.
    async fn catalog(&self, force: bool) -> Result<Manifest, transport::TransportError> {
        let cached = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !force
                && inner.cached_manifest.is_some()
                && inner
                    .cached_at
                    .map(|at| at.elapsed() < CATALOG_TTL)
                    .unwrap_or(false)
            {
                inner.cached_manifest.clone()
            } else {
                None
            }
        };
        if let Some(manifest) = cached {
            return Ok(manifest);
        }
        let etag = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cached_etag
            .clone();
        match self
            .transport
            .get_catalog(&self.config.catalog_url, etag.as_deref())
            .await
        {
            Ok(transport::CatalogResponse::Changed { etag, body }) => {
                let manifest = manifest::parse(&body)?;
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.cached_etag = etag;
                inner.cached_manifest = Some(manifest.clone());
                inner.cached_at = Some(Instant::now());
                Ok(manifest)
            }
            Ok(transport::CatalogResponse::NotModified) => {
                let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.cached_manifest.clone().ok_or_else(|| {
                    transport::TransportError::CatalogUnreachable(
                        "catalog says not modified but no cache is held".to_owned(),
                    )
                })
            }
            Err(err) => {
                let cached = self
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .cached_manifest
                    .clone();
                match cached {
                    Some(manifest) => Ok(manifest),
                    None => Err(err),
                }
            }
        }
    }

    /// The version hub the panel renders: current build, the held release, the
    /// latest release, and the two rows the diff needs. A catalog failure still
    /// answers the running version with a structured reason, so the panel never
    /// degrades to an "uninstalled" state just because the network is down.
    pub async fn versions_hub(&self, pinned: &str) -> VersionHubBody {
        let current = self.install.current_version();
        // Judged before the read: whether this machine holds a build it is not
        // running is answerable without the network, and a person whose catalog
        // is unreachable still has to see the hold they set.
        let judged = pin::verdict(&current, pinned);
        match self.catalog(false).await {
            Ok(manifest) => {
                let newer =
                    compare_versions(&manifest.version, &current) == std::cmp::Ordering::Greater;
                let mut versions = Vec::new();
                versions.push(version_entry(&current, true, false, &manifest));
                if manifest.version != current {
                    let older =
                        compare_versions(&manifest.version, &current) == std::cmp::Ordering::Less;
                    versions.push(version_entry(&manifest.version, false, older, &manifest));
                }
                VersionHubBody {
                    current,
                    pinned: pinned.trim().to_owned(),
                    stale_pin: judged.stale,
                    latest: manifest.version,
                    newer,
                    versions,
                    withdrawn: None,
                    err: None,
                    err_code: None,
                }
            }
            Err(err) => VersionHubBody {
                current,
                pinned: pinned.trim().to_owned(),
                stale_pin: judged.stale,
                latest: String::new(),
                newer: false,
                versions: Vec::new(),
                withdrawn: None,
                err: Some(err.to_string()),
                err_code: Some(err.code()),
            },
        }
    }

    /// Reads one release's notes. A missing notes asset answers absent; a
    /// mirror that cannot be read answers unreachable.
    pub async fn read_notes(
        &self,
        version: &str,
        _retry: bool,
    ) -> Result<VersionNotesBody, NotesError> {
        let manifest = self
            .catalog(false)
            .await
            .map_err(|err| NotesError::Unreachable(err.to_string()))?;
        let matches = manifest.version == version;
        if !matches {
            return Err(NotesError::BadVersion);
        }
        if manifest.notes.is_empty() {
            return Err(NotesError::Absent);
        }
        let bytes = self
            .transport
            .get_bytes(&manifest.notes, 64 * 1024)
            .await
            .map_err(|err| NotesError::Unreachable(err.to_string()))?;
        let markdown = String::from_utf8_lossy(&bytes).into_owned();
        Ok(VersionNotesBody {
            version: version.to_owned(),
            markdown,
            cached: false,
        })
    }

    /// Starts the install move in the background; answers once it is under way.
    ///
    /// The `starting` flag is set under the same lock that checks the phase, so
    /// two concurrent requests cannot both pass the check before either spawns
    /// (B-04 single-flight: one target/version install at a time).
    pub fn start_install(
        self: &Arc<Self>,
        target: &str,
        rollback: bool,
    ) -> Result<(), InstallStartError> {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if busy(inner.phase) || inner.starting {
                return Err(InstallStartError::Running);
            }
            inner.starting = true;
        }
        let updater = self.clone();
        let target = target.to_owned();
        tokio::spawn(async move {
            updater.run_install(&target, rollback).await;
        });
        Ok(())
    }

    /// Stops the download named by `target` and discards its staging bytes.
    pub fn cancel_install(&self, target: &str) -> Result<(), CancelError> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.phase {
            Phase::Downloading | Phase::Verifying | Phase::Downloaded => {
                if !inner.version.is_empty() && inner.version != target {
                    return Err(CancelError::NothingToCancel);
                }
                inner.cancel.store(true, Ordering::Relaxed);
                Ok(())
            }
            _ => Err(CancelError::NothingToCancel),
        }
    }

    /// Commits the verified release: the successor process is started by the
    /// shell boundary. A relaunch the build cannot perform still answers that
    /// the verified copy is ready.
    pub fn commit_restart(&self, _target: &str, _force: bool) -> Result<(), RestartError> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.phase != Phase::Ready {
            return Err(RestartError::NothingReady);
        }
        drop(inner);
        match self.install.relaunch() {
            Ok(()) => Ok(()),
            Err(store::StoreError::NotSupported(_)) => Ok(()),
            Err(err) => Err(RestartError::InstallerFailed(err.to_string())),
        }
    }

    /// The current progress projection the poll reads.
    pub fn progress(&self) -> UpdateProgressBody {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        UpdateProgressBody {
            version: inner.version.clone(),
            phase: inner.phase,
            received: inner.received,
            total: inner.total,
            err: inner.error.clone(),
            code: inner.code.clone(),
            stalls: None,
            delta_skipped: None,
        }
    }

    /// The health report: running version and the last recorded outcome.
    pub fn health(&self) -> HealthBody {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        HealthBody {
            current: self.install.current_version(),
            last: inner.last.clone(),
        }
    }

    /// Whether background auto-update is enabled.
    pub fn auto_update_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Flip the master switch. When off the scheduler skips every check and
    /// makes no background request.
    pub fn set_auto_update(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    /// Spawn the background check loop: one check after the first delay, then
    /// one per interval. A disabled updater still owns the loop but issues no
    /// request while the switch is off.
    pub fn spawn_scheduler(self: Arc<Self>, stop: Arc<AtomicBool>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            tokio::time::sleep(self.config.first_check_delay).await;
            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                if self.enabled.load(Ordering::Relaxed) {
                    let _ = self.catalog(true).await;
                }
                tokio::time::sleep(self.config.check_interval).await;
            }
        })
    }

    // ------------------------------------------------------------------
    // Install pipeline (background task).
    // ------------------------------------------------------------------

    async fn run_install(self: &Arc<Self>, target: &str, rollback: bool) {
        let manifest = match self.catalog(false).await {
            Ok(manifest) => manifest,
            Err(err) => {
                self.clear_starting();
                self.record_failed(target.to_owned(), err.code(), &err.to_string());
                return;
            }
        };
        let platform = current_platform_key();
        let Some(asset) = manifest.platforms.get(platform).cloned() else {
            self.clear_starting();
            self.record_failed(
                target.to_owned(),
                "update.no_package",
                "no package for this platform",
            );
            return;
        };
        let current = self.install.current_version();
        if downgrade_refused(target, &current, rollback) {
            self.clear_starting();
            self.record_failed(
                target.to_owned(),
                "update.install_rejected",
                "downgrade is refused unless the user asks for a rollback",
            );
            return;
        }

        self.clear_starting();
        self.set_phase(Phase::Downloading, target, 0, asset.size);
        let staging = self.staging_path(target);
        let cancel = self.cancel_flag();
        let downloaded = self
            .transport
            .download_to_file(
                &asset.url,
                &staging,
                asset.size,
                &cancel,
                |received, total| {
                    self.set_progress(received, total);
                },
            )
            .await;
        let (received, sha) = match downloaded {
            Ok(pair) => pair,
            Err(transport::TransportError::Cancelled) => {
                self.mark_cancelled();
                let _ = self.install.clean_staging();
                return;
            }
            Err(err) => {
                self.record_failed(target.to_owned(), err.code(), &err.to_string());
                let _ = self.install.clean_staging();
                return;
            }
        };

        self.set_phase(Phase::Verifying, target, received, asset.size);
        let signature = match self.transport.get_bytes(&asset.signature, 16 * 1024).await {
            Ok(sig) => sig,
            Err(err) => {
                self.record_failed(target.to_owned(), err.code(), &err.to_string());
                let _ = self.install.clean_staging();
                return;
            }
        };
        let artifact = match std::fs::read(&staging) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.record_failed(
                    target.to_owned(),
                    "update.disk",
                    &format!("read staging: {err}"),
                );
                let _ = self.install.clean_staging();
                return;
            }
        };
        if !sha.eq_ignore_ascii_case(&asset.sha256) {
            self.record_failed(
                target.to_owned(),
                "update.signature_invalid",
                "artifact sha256 does not match the catalog",
            );
            let _ = self.install.clean_staging();
            return;
        }
        if let Err(err) = verify::verify_with(&self.public_key, &artifact, &signature) {
            self.record_failed(
                target.to_owned(),
                "update.signature_invalid",
                &err.to_string(),
            );
            let _ = self.install.clean_staging();
            return;
        }

        self.set_phase(Phase::Applying, target, received, asset.size);
        if let Err(err) = self.install.swap_in(&staging, &manifest.version) {
            let _ = self.install.rollback();
            self.record_failed(target.to_owned(), err.code(), &err.to_string());
            return;
        }
        self.set_ready(&manifest.version);
    }

    fn staging_path(&self, target: &str) -> std::path::PathBuf {
        let safe = target
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>();
        self.install.staging_dir().join(format!("{safe}.artifact"))
    }

    fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel
            .clone()
    }

    /// Drops the pre-spawn `starting` flag once the task owns a real phase or
    /// has refused to start; a later request may only queue after this releases.
    fn clear_starting(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.starting = false;
    }

    fn set_phase(&self, phase: Phase, version: &str, received: u64, total: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.phase = phase;
        inner.version = version.to_owned();
        inner.received = received;
        inner.total = total;
        inner.code = None;
        inner.error = None;
    }

    fn set_progress(&self, received: u64, total: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.received = received;
        inner.total = total;
    }

    fn mark_cancelled(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.phase = Phase::Cancelled;
        inner.code = Some("update.cancelled".to_owned());
        inner.error = None;
        inner.last = Some(LastResult {
            version: inner.version.clone(),
            outcome: "cancelled".to_owned(),
            code: inner.code.clone(),
            error: None,
            at: now_rfc3339(),
        });
    }

    fn record_failed(&self, version: String, code: &str, error: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.phase = Phase::Error;
        inner.code = Some(code.to_owned());
        inner.error = Some(error.to_owned());
        inner.last = Some(LastResult {
            version,
            outcome: "failed".to_owned(),
            code: Some(code.to_owned()),
            error: Some(error.to_owned()),
            at: now_rfc3339(),
        });
    }

    fn set_ready(&self, version: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.phase = Phase::Ready;
        inner.version = version.to_owned();
        inner.code = None;
        inner.error = None;
        inner.last = Some(LastResult {
            version: version.to_owned(),
            outcome: "success".to_owned(),
            code: None,
            error: None,
            at: now_rfc3339(),
        });
    }
}

// ---------------------------------------------------------------------------
// Wire bodies (mirror the frontend's version/progress types).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionEntryBody {
    version: String,
    tag: String,
    published_at: String,
    has_notes: bool,
    current: bool,
    older: bool,
}

fn version_entry(
    version: &str,
    current: bool,
    older: bool,
    manifest: &Manifest,
) -> VersionEntryBody {
    VersionEntryBody {
        version: version.to_owned(),
        tag: format!("studio-v{version}"),
        published_at: manifest.pub_date.clone(),
        has_notes: !manifest.notes.is_empty(),
        current,
        older,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionHubBody {
    current: String,
    pinned: String,
    stale_pin: bool,
    latest: String,
    newer: bool,
    versions: Vec<VersionEntryBody>,
    withdrawn: Option<serde_json::Value>,
    err: Option<String>,
    err_code: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VersionNotesBody {
    version: String,
    markdown: String,
    cached: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateProgressBody {
    version: String,
    phase: Phase,
    received: u64,
    total: u64,
    err: Option<String>,
    code: Option<String>,
    stalls: Option<u64>,
    delta_skipped: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HealthBody {
    current: String,
    last: Option<LastResult>,
}

/// Notes read failure, classified for the notes route.
#[derive(Debug)]
pub enum NotesError {
    BadVersion,
    Absent,
    Unreachable(String),
}

#[derive(Debug)]
pub enum CancelError {
    NothingToCancel,
}

#[derive(Debug)]
pub enum RestartError {
    NothingReady,
    InstallerFailed(String),
}

fn now_rfc3339() -> String {
    use chrono::Utc;
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}
