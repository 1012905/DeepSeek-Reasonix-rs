//! Desktop auto-update: catalog read, artifact verification, staged swap, and
//! the install state machine behind the `/studio/versions` and `/update/*`
//! routes.
//!
//! Security boundaries, all enforced before the active copy is touched:
//! - The catalog is the fixed repository `latest.json`; the rollback index is
//!   the fixed `studio-versions.json` beside it, and an entry only ever points
//!   at that release's own manifest. Artifact URLs are dialed on the HTTPS host
//!   allow-list.
//! - A release the index marks withdrawn is never `latest`, never offered, and
//!   never installed. The index is the only document that says a release was
//!   pulled — `latest.json` keeps naming it on purpose — so a read that did not
//!   answer is not a read that cleared it: an install is refused until it does.
//! - Every artifact is checked against its catalog sha256 and its detached
//!   minisign signature against the embedded release key. No signature means
//!   no install; a mismatch means refusal.
//! - A downgrade is refused unless the call explicitly asks for a rollback.
//! - A move carries the held release with it at the swap and puts the prior hold
//!   back when the swap fails, so no hold outlives the build it describes.
//! - A failed apply rolls the backup copy back; an abandoned download leaves
//!   no half package in staging.

pub mod index;
pub mod manifest;
pub(crate) mod mode;
pub mod pin;
pub mod routes;
pub mod store;
pub mod transport;
pub mod verify;

#[cfg(test)]
mod updater_tests;
#[cfg(test)]
mod withdrawal_tests;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::updater::index::{INDEX_URL, Index, WithdrawnRow};
use crate::updater::manifest::{
    CATALOG_URL, Manifest, compare_versions, current_platform_key, same_version,
};
use crate::updater::store::InstallSystem;
use crate::updater::transport::Transport;

/// Whether a release sits behind the one running — the direction that makes a
/// move a rollback rather than an update.
fn older_than(version: &str, current: &str) -> bool {
    compare_versions(version, current) == std::cmp::Ordering::Less
}

/// Whether a release sits ahead of the one running.
fn newer_than(version: &str, current: &str) -> bool {
    compare_versions(version, current) == std::cmp::Ordering::Greater
}

/// How long a cached catalog or index is trusted before a forced refresh. Both
/// documents answer the same panel, so one bound governs both reads.
const CATALOG_TTL: std::time::Duration = std::time::Duration::from_secs(600);

/// How long a held rollback index still counts as evidence about a withdrawal when
/// a fresh read fails. 900 s is [`CATALOG_TTL`]'s 600 s plus the 300 s
/// raw.githubusercontent edge cache a published write has to clear: a copy that age
/// is the oldest one a *healthy* read already hands back, so admitting it costs no
/// visibility the channel does not already give up, and past it a held copy is a
/// guess about a document nobody has re-read — not a basis for installing a build.
const INDEX_STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(900);

/// The updater's launch context.
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    /// The build this launch reports.
    pub current_version: String,
    /// Catalog address; tests may point this at a local mirror. Production
    /// leaves it at [`CATALOG_URL`].
    pub catalog_url: String,
    /// Rollback index address; tests may point this at a local mirror, or at a
    /// route that has no index. Production leaves it at [`INDEX_URL`].
    pub index_url: String,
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
            index_url: INDEX_URL.to_owned(),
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
    !rollback && older_than(target, current)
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
    /// The rollback index cache, held apart from the catalog's: one document can
    /// be unreadable while the other answers, and each has its own conditional
    /// header to revalidate with.
    cached_index_etag: Option<String>,
    cached_index: Option<Index>,
    cached_index_at: Option<Instant>,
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

/// A release the publisher pulled is not installable, however its channel
/// manifest reads. One identity for the route's refusal and the progress code.
pub const CODE_WITHDRAWN: &str = "update.withdrawn";

/// The index could not be consulted, so whether the release was pulled is open.
/// A different claim from [`CODE_WITHDRAWN`] — that one is the publisher having
/// withdrawn a release, this one is this machine failing to look — and the shell
/// must be able to tell them apart, because only one of them is a reason to stop
/// offering the build forever.
pub const CODE_WITHDRAWAL_UNCONFIRMED: &str = "update.withdrawal_unconfirmed";

/// What one index read establishes about the channel. Two answers used to be
/// enough — a document, or nothing — and the nothing was read as "no release was
/// pulled", which made an unreadable index the one way to install a build the
/// publisher had taken back. Three answers, because the failure and the absence are
/// different facts and only one of them licenses an install.
pub(crate) enum IndexRead {
    /// A document was read: fetched now, or held from before [`INDEX_STALE_AFTER`]
    /// when the read failed. Its rows and its `withdrawn` list are the channel's
    /// answer for every release named here, and a release it does not name may
    /// still be the one the channel manifest published.
    Listed(Index),
    /// The channel publishes no index document at all — the origin answered 404.
    /// A channel that has never withdrawn a release is in this state, and an
    /// absent document is as much knowledge as an empty list.
    NotListed,
    /// The read failed, or the body was not an index, and no held copy within
    /// [`INDEX_STALE_AFTER`] answered for it. Whether the release was pulled is
    /// open; the account of the failed read rides along, because whoever loses the
    /// knowledge still owes the reason for losing it.
    Unknown(String),
}

impl IndexRead {
    /// The document the read produced, when it produced one.
    fn document(&self) -> Option<&Index> {
        match self {
            IndexRead::Listed(index) => Some(index),
            IndexRead::NotListed | IndexRead::Unknown(_) => None,
        }
    }

    /// Why the read failed, for the panel that has to say so.
    fn cause(&self) -> Option<&str> {
        match self {
            IndexRead::Unknown(why) => Some(why.as_str()),
            IndexRead::Listed(_) | IndexRead::NotListed => None,
        }
    }
}

/// Whether the index clears a named release to be installed.
#[derive(Debug, Clone)]
pub enum Withdrawal {
    /// The index does not name it as pulled.
    Clear,
    /// The publisher pulled it, with the reason given.
    Withdrawn(WithdrawnRow),
    /// Whether it was pulled could not be established.
    Unconfirmed(String),
}

/// Why a named release resolves to nothing installable, told apart because each
/// asks for a different next move: report it to the publisher, pick another
/// release, or read the index again once the network is back.
#[derive(Debug, thiserror::Error)]
pub enum TargetError {
    #[error("{0} was withdrawn by the publisher")]
    Withdrawn(String),
    #[error("{asked} could not be checked against the published index: {cause}")]
    WithdrawalUnconfirmed { asked: String, cause: String },
    #[error("{0} is not in the published index")]
    Unpublished(String),
    #[error("{asked} resolves to the manifest of {found}")]
    Mismatch { asked: String, found: String },
    #[error(transparent)]
    Transport(#[from] transport::TransportError),
}

impl TargetError {
    /// The wire-stable code the failure carries.
    pub fn code(&self) -> &'static str {
        match self {
            TargetError::Withdrawn(_) => CODE_WITHDRAWN,
            TargetError::WithdrawalUnconfirmed { .. } => CODE_WITHDRAWAL_UNCONFIRMED,
            TargetError::Unpublished(_) => "update.not_published",
            TargetError::Mismatch { .. } => "update.manifest_mismatch",
            TargetError::Transport(err) => err.code(),
        }
    }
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
            // A manifest the channel does not carry is a catalog that cannot be
            // read, which is what the fetch error used to say. The held copy still
            // answers the panel; nothing here learns that the release moved.
            Ok(transport::CatalogResponse::Absent) => self.held_catalog().ok_or_else(|| {
                transport::TransportError::CatalogUnreachable(
                    "catalog answered HTTP 404 Not Found".to_owned(),
                )
            }),
            Err(err) => match self.held_catalog() {
                Some(manifest) => Ok(manifest),
                None => Err(err),
            },
        }
    }

    /// The last good catalog this launch holds.
    fn held_catalog(&self) -> Option<Manifest> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cached_manifest
            .clone()
    }

    /// The published rollback index, stated as what the read established rather
    /// than as an `Option`. The index is the only document that records a
    /// withdrawal — the channel manifest keeps naming a pulled build on purpose —
    /// so the one answer that must not be confused with the others is "we did not
    /// get it": a fetch that failed, a body that is not an index, and a channel
    /// that publishes no index document at all are three facts with three
    /// different consequences. A held copy within [`INDEX_STALE_AFTER`] answers for
    /// a failed read, and a copy older than that is not revived: it cannot carry a
    /// withdrawal the publisher committed after it was read, and holding on to it
    /// is how a pulled release keeps being offered.
    async fn index(&self) -> IndexRead {
        let (fresh, etag) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let fresh = match (&inner.cached_index, inner.cached_index_at) {
                (Some(index), Some(at)) if at.elapsed() < CATALOG_TTL => Some(index.clone()),
                _ => None,
            };
            (fresh, inner.cached_index_etag.clone())
        };
        if let Some(index) = fresh {
            return IndexRead::Listed(index);
        }
        match self
            .transport
            .get_catalog(&self.config.index_url, etag.as_deref())
            .await
        {
            Ok(transport::CatalogResponse::Changed { etag, body }) => {
                match index::parse(&body) {
                    Ok(read) => {
                        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner.cached_index_etag = etag;
                        inner.cached_index = Some(read.clone());
                        inner.cached_index_at = Some(Instant::now());
                        IndexRead::Listed(read)
                    }
                    // A body that is not an index says nothing about any release. The
                    // ETag of the last document that did parse is kept, so the next
                    // read is still conditional on real bytes.
                    Err(err) => self.held_index(&err.to_string()),
                }
            }
            Ok(transport::CatalogResponse::NotModified) => {
                // The origin confirmed the document has not moved, so the held copy
                // is current however old the stamp on it is. Nothing was held to be
                // confirmed, though, and that is not an all-clear.
                self.held_index_unbounded(
                    "the index answered not modified and this launch holds no copy of it",
                )
            }
            Ok(transport::CatalogResponse::Absent) => IndexRead::NotListed,
            Err(err) => self.held_index(&err.to_string()),
        }
    }

    /// The held index, when it is inside [`INDEX_STALE_AFTER`]; otherwise the
    /// account of the read that just failed, which is what makes the answer
    /// `Unknown` rather than `NotListed`.
    fn held_index(&self, cause: &str) -> IndexRead {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match (&inner.cached_index, inner.cached_index_at) {
            (Some(index), Some(at)) if at.elapsed() < INDEX_STALE_AFTER => {
                IndexRead::Listed(index.clone())
            }
            _ => IndexRead::Unknown(cause.to_owned()),
        }
    }

    /// The held index without an age bound: for a read the origin answered by
    /// confirming the copy in hand is still the published one.
    fn held_index_unbounded(&self, cause: &str) -> IndexRead {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match inner.cached_index.clone() {
            Some(index) => IndexRead::Listed(index),
            None => IndexRead::Unknown(cause.to_owned()),
        }
    }

    /// Test seam: moves the stamp on the held index back by `by`, so a case can
    /// stand at a stated distance from the read that last confirmed it. The age is
    /// what the withdrawal decision turns on, and no test may wait it out.
    #[cfg(test)]
    fn age_index_cache(&self, by: Duration) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(older) = inner.cached_index_at.and_then(|at| at.checked_sub(by)) {
            inner.cached_index_at = Some(older);
        }
    }

    /// The version hub the panel renders: current build, the held release, the
    /// latest release, and the history the rollback index publishes. A catalog
    /// failure still answers the running version with a structured reason, so the
    /// panel never degrades to an "uninstalled" state just because the network is
    /// down. An index that could not be read is reported the same way rather than
    /// folded into the channel manifest's rows as if it had cleared them: the rows
    /// stay, because what this machine holds is still true, and the panel says the
    /// withdrawal list is unconfirmed.
    pub async fn versions_hub(&self, pinned: &str) -> VersionHubBody {
        let current = self.install.current_version();
        // Judged before the read: whether this machine holds a build it is not
        // running is answerable without the network, and a person whose catalog
        // is unreachable still has to see the hold they set.
        let judged = pin::verdict(&current, pinned);
        let read = self.index().await;
        // The running build being pulled is news about this machine, not about the
        // catalog read, so it survives an unreachable channel.
        let withdrawn = read
            .document()
            .and_then(|index| index.is_withdrawn(&current))
            .map(WithdrawnBody::of);
        let unconfirmed = read.cause().map(str::to_owned);
        match self.catalog(false).await {
            Ok(manifest) => {
                let (latest, versions) = match read.document() {
                    Some(index) => (newest_listed(index), version_rows(&current, index)),
                    None => (manifest.version.clone(), channel_rows(&current, &manifest)),
                };
                let newer = newer_than(&latest, &current);
                let (err, err_code) = match unconfirmed {
                    Some(cause) => (
                        Some(format!(
                            "the published withdrawal index could not be read: {cause}"
                        )),
                        Some(CODE_WITHDRAWAL_UNCONFIRMED),
                    ),
                    None => (None, None),
                };
                VersionHubBody {
                    current,
                    pinned: pinned.trim().to_owned(),
                    stale_pin: judged.stale,
                    latest,
                    newer,
                    versions,
                    withdrawn,
                    err,
                    err_code,
                }
            }
            Err(err) => VersionHubBody {
                current,
                pinned: pinned.trim().to_owned(),
                stale_pin: judged.stale,
                latest: String::new(),
                newer: false,
                versions: Vec::new(),
                withdrawn,
                err: Some(err.to_string()),
                err_code: Some(err.code()),
            },
        }
    }

    /// Reads one release's notes. The index names each release's own notes
    /// asset, so a history row reads the notes it published; with no index the
    /// channel manifest answers, and only for the build it published. A missing
    /// notes asset answers absent; a mirror that cannot be read answers
    /// unreachable.
    pub async fn read_notes(
        &self,
        version: &str,
        _retry: bool,
    ) -> Result<VersionNotesBody, NotesError> {
        let read = self.index().await;
        let url = match read.document().and_then(|index| index.entry(version)) {
            Some(row) => row.notes.clone(),
            None => {
                let manifest = self
                    .catalog(false)
                    .await
                    .map_err(|err| NotesError::Unreachable(err.to_string()))?;
                if !same_version(&manifest.version, version) {
                    return Err(NotesError::BadVersion);
                }
                manifest.notes
            }
        };
        if url.trim().is_empty() {
            return Err(NotesError::Absent);
        }
        let bytes = self
            .transport
            .get_bytes(&url, 64 * 1024)
            .await
            .map_err(|err| NotesError::Unreachable(err.to_string()))?;
        let markdown = String::from_utf8_lossy(&bytes).into_owned();
        Ok(VersionNotesBody {
            version: version.to_owned(),
            markdown,
            cached: false,
        })
    }

    /// Whether the publisher pulled `target`, with the reason it gave, or the
    /// account of the read that could not say. Answered at the request so a
    /// withdrawn release never starts a download, and again by
    /// [`Updater::manifest_for`] so the pipeline cannot be raced past it. A caller
    /// that treats `Unconfirmed` as `Clear` reopens the hole this closes.
    pub async fn withdrawal_gate(&self, target: &str) -> Withdrawal {
        match self.index().await {
            IndexRead::Listed(index) => match index.is_withdrawn(target) {
                Some(gone) => Withdrawal::Withdrawn(gone.clone()),
                None => Withdrawal::Clear,
            },
            IndexRead::NotListed => Withdrawal::Clear,
            IndexRead::Unknown(cause) => Withdrawal::Unconfirmed(cause),
        }
    }

    /// Resolves a named release to its own immutable manifest (Go
    /// `ManifestFor`). The index is the way in: an entry names that release's
    /// `<tag>/latest.json`, which never moves, so a rollback resolves exactly as
    /// the newest release does and earns every digest and signature check the
    /// forward path does. Only the build the channel manifest published answers
    /// without an index row, and only when the index was read: the channel keeps
    /// naming a withdrawn release, so falling back to it on a failed read would
    /// install the very build the index exists to refuse.
    pub async fn manifest_for(&self, target: &str) -> Result<Manifest, TargetError> {
        let read = self.index().await;
        if let IndexRead::Unknown(cause) = &read {
            // Which identity the refusal carries is decided by what else the
            // channel answered, because the two failures are one condition when
            // both happen: a manifest that also cannot be read means the channel
            // is unreachable, and the advice for that is not "check again later".
            // The install is refused either way — this read chooses the account,
            // not the outcome.
            if let Err(err) = self.catalog(false).await {
                return Err(TargetError::Transport(err));
            }
            return Err(TargetError::WithdrawalUnconfirmed {
                asked: target.to_owned(),
                cause: cause.clone(),
            });
        }
        if let Some(index) = read.document() {
            if let Some(gone) = index.is_withdrawn(target) {
                return Err(TargetError::Withdrawn(gone.entry.version.clone()));
            }
            if let Some(row) = index.entry(target) {
                let manifest = self.fetch_manifest(&row.manifest).await?;
                // The index says this tag holds that release; the manifest under it
                // has to agree, or a mis-published row installs a build nobody chose.
                if !same_version(&manifest.version, target) {
                    return Err(TargetError::Mismatch {
                        asked: target.to_owned(),
                        found: manifest.version,
                    });
                }
                return Ok(manifest);
            }
        }
        let channel = self.catalog(false).await.map_err(TargetError::Transport)?;
        if same_version(&channel.version, target) {
            return Ok(channel);
        }
        Err(TargetError::Unpublished(target.to_owned()))
    }

    /// Fetches one release's own manifest, over the same bound and host list as
    /// the channel catalog.
    async fn fetch_manifest(&self, url: &str) -> Result<Manifest, TargetError> {
        match self.transport.get_catalog(url, None).await {
            Ok(transport::CatalogResponse::Changed { body, .. }) => {
                manifest::parse(&body).map_err(|err| TargetError::Transport(err.into()))
            }
            Ok(transport::CatalogResponse::NotModified) => Err(TargetError::Transport(
                transport::TransportError::CatalogUnreachable(
                    "a manifest read answered not modified though nothing was conditional"
                        .to_owned(),
                ),
            )),
            Ok(transport::CatalogResponse::Absent) => Err(TargetError::Transport(
                transport::TransportError::CatalogUnreachable(
                    "catalog answered HTTP 404 Not Found".to_owned(),
                ),
            )),
            Err(err) => Err(TargetError::Transport(err)),
        }
    }

    /// Starts the install move in the background; answers once it is under way.
    ///
    /// The `starting` flag is set under the same lock that checks the phase, so
    /// two concurrent requests cannot both pass the check before either spawns
    /// (B-04 single-flight: one target/version install at a time).
    ///
    /// `holds` is the writer the move shifts the release hold with, handed over by
    /// the request that starts it: the pipeline owns no second path to the config.
    pub fn start_install(
        self: &Arc<Self>,
        target: &str,
        rollback: bool,
        holds: Arc<dyn pin::VersionHold>,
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
            updater.run_install(&target, rollback, holds).await;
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
    /// the verified copy is ready. `running_work` is the caller's census of what
    /// this process would end; `force` skips that guard and no other check.
    pub fn commit_restart(
        &self,
        _target: &str,
        force: bool,
        running_work: usize,
    ) -> Result<(), RestartError> {
        if !force && running_work > 0 {
            return Err(RestartError::Busy(running_work));
        }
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

    async fn run_install(
        self: &Arc<Self>,
        target: &str,
        rollback: bool,
        holds: Arc<dyn pin::VersionHold>,
    ) {
        let manifest = match self.manifest_for(target).await {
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
        let attested = match asset.artifact_name() {
            Some(name) => name,
            None => {
                self.record_failed(
                    target.to_owned(),
                    "update.signature_invalid",
                    "the catalog URL names no artifact to bind the signature to",
                );
                let _ = self.install.clean_staging();
                return;
            }
        };
        if let Err(err) =
            verify::verify_with_file(&self.public_key, &artifact, &signature, &attested)
        {
            self.record_failed(
                target.to_owned(),
                "update.signature_invalid",
                &err.to_string(),
            );
            let _ = self.install.clean_staging();
            return;
        }

        self.set_phase(Phase::Applying, target, received, asset.size);
        // The commit: the swap below is what makes the move real, so the hold
        // moves here and never before. A hold the config refuses stops the move
        // rather than landing a build no one chose to boot.
        let undo_hold = match pin::hold_for_move(&holds, target, &current) {
            Ok(undo) => undo,
            Err(err) => {
                let _ = self.install.clean_staging();
                self.record_failed(target.to_owned(), pin::CODE_HOLD_REFUSED, &err.to_string());
                return;
            }
        };
        // The release the caller named, not the one the channel happens to point
        // at: `manifest_for` has already proved this manifest is that release's.
        if let Err(err) = self.install.swap_in(&staging, target) {
            undo_hold.undo();
            let _ = self.install.rollback();
            self.record_failed(target.to_owned(), err.code(), &err.to_string());
            return;
        }
        self.set_ready(target);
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

/// One channel-manifest row. The manifest describes the build it published, so a
/// row for any other build claims neither its date nor its notes.
fn version_entry(
    version: &str,
    current: bool,
    older: bool,
    manifest: &Manifest,
) -> VersionEntryBody {
    let published = same_version(&manifest.version, version);
    VersionEntryBody {
        version: version.to_owned(),
        tag: format!("studio-v{version}"),
        published_at: if published {
            manifest.pub_date.clone()
        } else {
            String::new()
        },
        has_notes: published && !manifest.notes.trim().is_empty(),
        current,
        older,
    }
}

/// The rows a channel manifest alone can state: the running build, and the build
/// the channel points at when that is another one.
fn channel_rows(current: &str, manifest: &Manifest) -> Vec<VersionEntryBody> {
    let mut rows = vec![version_entry(current, true, false, manifest)];
    if !same_version(&manifest.version, current) {
        rows.push(version_entry(
            &manifest.version,
            false,
            older_than(&manifest.version, current),
            manifest,
        ));
    }
    rows
}

/// The panel's list, from the published history: every release the index keeps,
/// the running one flagged rather than repeated, and the running build appended
/// when nothing lists it (a local build, a release still publishing). Newest
/// first, stably — the row order is what a person reads the history in.
fn version_rows(current: &str, index: &Index) -> Vec<VersionEntryBody> {
    let mut rows: Vec<VersionEntryBody> = index
        .versions
        .iter()
        .map(|row| {
            let is_current = same_version(&row.version, current);
            VersionEntryBody {
                version: row.version.clone(),
                tag: row.tag.clone(),
                published_at: row.published_at.clone(),
                has_notes: !row.notes.trim().is_empty(),
                current: is_current,
                older: !is_current && older_than(&row.version, current),
            }
        })
        .collect();
    if !rows.iter().any(|row| row.current) && !current.trim().is_empty() {
        rows.push(VersionEntryBody {
            version: current.trim().to_owned(),
            tag: String::new(),
            published_at: String::new(),
            has_notes: false,
            current: true,
            older: false,
        });
    }
    rows.sort_by(|a, b| compare_versions(&b.version, &a.version));
    rows
}

/// The newest release the index lists. Nothing is offered that the index does not
/// carry, so a release the publisher withdrew, or has not yet recorded, is never
/// `latest` however its channel manifest reads.
fn newest_listed(index: &Index) -> String {
    index
        .versions
        .iter()
        .max_by(|a, b| compare_versions(&a.version, &b.version))
        .map(|row| row.version.clone())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawnBody {
    version: String,
    reason: String,
}

impl WithdrawnBody {
    /// The publisher's own version string and reason. What a withdrawal row
    /// otherwise carries — its tag, its manifest, when it was pulled — is the
    /// record of the act, not news for the panel.
    fn of(row: &WithdrawnRow) -> Self {
        Self {
            version: row.entry.version.clone(),
            reason: row.reason.clone(),
        }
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
    withdrawn: Option<WithdrawnBody>,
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
    /// Work this process would end with the restart. The count travels with the
    /// identity because the shell asks the person to confirm that many.
    Busy(usize),
    NothingReady,
    InstallerFailed(String),
}

fn now_rfc3339() -> String {
    use chrono::Utc;
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}
