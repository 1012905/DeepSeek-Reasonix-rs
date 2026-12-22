//! The store: one manifest file, one transaction lock, no in-memory state.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
use reasonix_core::filelock;
use reasonix_core::fileutil::{atomic_write_file_strict, mkdir_all_mode};

use super::error::Error;
use super::types::{MAX_MANIFEST_BYTES, Manifest, SCHEMA_VERSION};
use super::wire::PauseReason;

pub(super) const MANIFEST_NAME: &str = "schedules.json";
pub(super) const LOCK_NAME: &str = "transaction.lock";
pub(super) const QUARANTINE_NAME: &str = "quarantine";

const TRANSACTION_LOCK_WAIT: Duration = Duration::from_secs(5);
const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// Go `schedule.Store`. It keeps no mutable state: every operation re-reads the
/// file under the transaction lock, so any number of stores, in any number of
/// processes, agree.
pub struct Store {
    dir: PathBuf,
    now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

/// The outcome of one capped read, so a caller tells an absent file from an
/// oversize one from a failed one without matching text.
pub(super) enum ReadCapped {
    Bytes(Vec<u8>),
    Missing,
    Oversize,
    Failed(std::io::Error),
}

impl Store {
    /// Go `schedule.Open`: prepares `dir` as a private store directory. `dir`
    /// must come from the user-level state root, never from a project; the
    /// wiring that supplies it asserts that.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        Self::open_with_clock(dir, Arc::new(Utc::now))
    }

    /// Go `Store.WithClock`: a view of the same store reading time from `now`,
    /// for a test that has to see a run age past the reap grace.
    pub fn open_with_clock(
        dir: impl Into<PathBuf>,
        now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    ) -> Result<Self, Error> {
        let store = Self {
            dir: dir.into(),
            now,
        };
        store.prepare_dir()?;
        Ok(store)
    }

    /// The store's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The store's clock: UTC, cut to the whole second Go writes at.
    pub(super) fn clock(&self) -> DateTime<Utc> {
        (self.now)().with_nanosecond(0).unwrap_or_else(Utc::now)
    }

    pub(super) fn manifest_path(&self) -> PathBuf {
        self.dir.join(MANIFEST_NAME)
    }

    pub(super) fn dir_path(&self, name: &str) -> Result<PathBuf, Error> {
        let path = self.dir.join(name);
        mkdir_all_mode(&path, DIR_MODE).map_err(|source| Error::Io {
            op: "create store subdirectory",
            path: path.clone(),
            source,
        })?;
        Ok(path)
    }

    /// Go `Store.Snapshot`: the manifest plus whether it is read-only (written
    /// by a newer schema). A corrupt manifest is quarantined and replaced by an
    /// empty one with every schedule paused.
    pub fn snapshot(&self) -> Result<(Manifest, bool), Error> {
        self.locked(Store::load_locked)
    }

    /// Go `Store.locked`.
    pub(super) fn locked<T>(
        &self,
        fn_: impl FnOnce(&Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.prepare_dir()?;
        let path = self.dir.join(LOCK_NAME);
        let guard = filelock::acquire(&path, TRANSACTION_LOCK_WAIT)
            .map_err(|source| Error::Lock { path, source })?;
        let out = fn_(self);
        drop(guard);
        out
    }

    /// Go `Store.update`: runs `fn_` against a fresh read and commits the
    /// result atomically. An error from `fn_` writes nothing.
    pub(super) fn update(
        &self,
        fn_: impl FnOnce(&mut Manifest) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.update_with(|m| {
            fn_(m)?;
            Ok(())
        })
    }

    /// Go `Store.update` for a caller that also carries a value out of the
    /// transaction, which is how a refusal that still records state returns.
    pub(super) fn update_with<T>(
        &self,
        fn_: impl FnOnce(&mut Manifest) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.locked(|store| {
            let (mut manifest, readonly) = store.load_locked()?;
            if readonly {
                return Err(Error::SchemaReadonly);
            }
            let out = fn_(&mut manifest)?;
            manifest.schema_version = SCHEMA_VERSION;
            manifest.revision += 1;
            store.write_locked(&manifest)?;
            Ok(out)
        })
    }

    pub(super) fn write_locked(&self, manifest: &Manifest) -> Result<(), Error> {
        let path = self.manifest_path();
        let data =
            reasonix_contract::gojson::marshal(manifest).map_err(|source| Error::Encode {
                path: path.clone(),
                source,
            })?;
        if data.len() > MAX_MANIFEST_BYTES {
            return Err(Error::Invalid {
                detail: format!("manifest exceeds {MAX_MANIFEST_BYTES} bytes"),
            });
        }
        atomic_write_file_strict(&path, data.as_bytes(), FILE_MODE).map_err(|source| Error::Io {
            op: "write manifest",
            path,
            source,
        })
    }

    pub(super) fn load_locked(&self) -> Result<(Manifest, bool), Error> {
        let path = self.manifest_path();
        let data = match read_capped(&path) {
            ReadCapped::Missing => return Ok((absent_manifest(), false)),
            ReadCapped::Oversize => return self.quarantine_locked(),
            ReadCapped::Failed(source) => {
                return Err(Error::Io {
                    op: "read manifest",
                    path,
                    source,
                });
            }
            ReadCapped::Bytes(data) => data,
        };
        if let Ok(manifest) = serde_json::from_slice::<Manifest>(&data) {
            let version = manifest.schema_version;
            if version >= 1 {
                return Ok((manifest, version > SCHEMA_VERSION));
            }
        }
        self.quarantine_locked()
    }

    /// Go `Store.quarantineLocked`: the unreadable file is kept aside and the
    /// machine-wide pause is written in its place.
    fn quarantine_locked(&self) -> Result<(Manifest, bool), Error> {
        let qdir = self.dir_path(QUARANTINE_NAME)?;
        let stamp = (self.now)().timestamp_nanos_opt().unwrap_or_default();
        let dst = qdir.join(format!("{MANIFEST_NAME}.{stamp}"));
        let src = self.manifest_path();
        fs::rename(&src, &dst).map_err(|source| Error::Io {
            op: "quarantine corrupt manifest",
            path: src,
            source,
        })?;
        let manifest = quarantined_manifest();
        self.write_locked(&manifest)?;
        Ok((manifest, false))
    }

    fn prepare_dir(&self) -> Result<(), Error> {
        mkdir_all_mode(&self.dir, DIR_MODE).map_err(|source| Error::Io {
            op: "create store dir",
            path: self.dir.clone(),
            source,
        })
    }
}

/// The manifest Go returns when the file has never been written.
pub(super) fn absent_manifest() -> Manifest {
    Manifest {
        schema_version: SCHEMA_VERSION,
        ..Manifest::default()
    }
}

/// The manifest a corrupt file is replaced with: revision 1 and every schedule
/// paused for corruption.
pub(super) fn quarantined_manifest() -> Manifest {
    Manifest {
        schema_version: SCHEMA_VERSION,
        revision: 1,
        paused_all: true,
        paused_reason: PauseReason::CORRUPT.clone(),
        schedules: Vec::new(),
        runs: Vec::new(),
    }
}

/// Go `schedule.readCapped`: reads at most the manifest cap plus one byte, so
/// an over-long file is recognized rather than absorbed.
pub(super) fn read_capped(path: &Path) -> ReadCapped {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            return ReadCapped::Missing;
        }
        Err(source) => return ReadCapped::Failed(source),
    };
    let limit = (MAX_MANIFEST_BYTES + 1) as u64;
    let mut buf = Vec::new();
    if file.by_ref().take(limit).read_to_end(&mut buf).is_err() {
        return ReadCapped::Failed(std::io::Error::last_os_error());
    }
    if buf.len() > MAX_MANIFEST_BYTES {
        return ReadCapped::Oversize;
    }
    ReadCapped::Bytes(buf)
}
