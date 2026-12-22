//! The operating-system leases that say a run is alive.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use reasonix_core::filelock::{self, FileLockGuard};
use reasonix_core::fileutil::mkdir_all_mode;

use super::claim::REAP_GRACE;
use super::error::Error;
use super::result::result_name;
use super::store::Store;
use super::types::Run;

const LEASES_DIR: &str = "leases";
const DIR_MODE: u32 = 0o700;

impl Store {
    fn leases_dir(&self) -> PathBuf {
        self.dir().join(LEASES_DIR)
    }

    fn lease_path(&self, id: &str) -> PathBuf {
        stem_path(&self.leases_dir(), id, "lock")
    }

    fn supervision_path(&self, id: &str) -> PathBuf {
        stem_path(&self.leases_dir(), id, "sup")
    }

    /// Go `Store.HoldSupervision`: the lock a supervisor keeps from before it spawns
    /// the child until the run is settled, so the reaper never sees a gap between
    /// the child leaving and the supervisor recording what it did.
    pub fn hold_supervision(&self, id: &str) -> Result<FileLockGuard, Error> {
        self.hold(&self.supervision_path(id))
    }

    /// Go `Store.HoldRun`: the exclusive lock that says a run is alive. Of any
    /// number of executors started for one claim exactly one gets it; the lock dies
    /// with its holder, which is why the reaper reads the lock and no file content.
    pub fn hold_run(&self, id: &str) -> Result<FileLockGuard, Error> {
        self.hold(&self.lease_path(id))
    }

    fn hold(&self, path: &Path) -> Result<FileLockGuard, Error> {
        let dir = path.parent().unwrap_or(self.dir());
        self.ensure_dir(dir)?;
        match filelock::try_acquire(path) {
            Ok(guard) => Ok(guard),
            Err(reasonix_core::filelock::FileLockError::Held) => Err(Error::RunHeld),
            Err(source) => Err(Error::Lock {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    fn ensure_dir(&self, dir: &Path) -> Result<(), Error> {
        mkdir_all_mode(dir, DIR_MODE).map_err(|source| Error::Io {
            op: "leases dir",
            path: dir.to_path_buf(),
            source,
        })
    }

    /// Go `Store.RunHeld`: whether some executor holds the run's lease right now.
    /// A lease that cannot be probed counts as held, because a run is never reaped
    /// on a guess.
    pub fn run_held(&self, r: &Run) -> bool {
        self.lock_held(&self.lease_path(&r.trigger_id))
            || self.lock_held(&self.supervision_path(&r.trigger_id))
    }

    fn lock_held(&self, path: &Path) -> bool {
        let dir = path.parent().unwrap_or(self.dir());
        if self.ensure_dir(dir).is_err() {
            return true;
        }
        match filelock::try_acquire(path) {
            Ok(guard) => {
                drop(guard);
                false
            }
            Err(_) => true,
        }
    }

    /// Go `Store.ReapDead`: settles every in-flight run whose executor is gone from
    /// the operating-system lease alone, and drops lease files no record refers to.
    pub fn reap_dead(&self, p: &crate::schedule::policy::Policy) -> Result<Vec<String>, Error> {
        let reaped = self.reap(p, &|r| self.run_held(r))?;
        if let Ok((manifest, _)) = self.snapshot() {
            self.prune_leases(&manifest);
        }
        Ok(reaped)
    }

    fn prune_leases(&self, m: &super::types::Manifest) {
        let dir = self.leases_dir();
        let Ok(entries) = fs::read_dir(&dir) else {
            return;
        };
        let mut live: Vec<String> = Vec::new();
        for r in &m.runs {
            live.push(
                self.lease_path(&r.trigger_id)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
            live.push(
                self.supervision_path(&r.trigger_id)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
        }
        let cutoff = self.clock() - chrono::Duration::seconds(REAP_GRACE.as_secs() as i64);
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if live.iter().any(|l| *l == name) {
                continue;
            }
            let stale = entry
                .metadata()
                .and_then(|m| m.modified())
                .map(|at| system_time_to_utc(at) < cutoff)
                .unwrap_or(false);
            if stale {
                let _ = fs::remove_file(dir.join(&name));
            }
        }
    }
}

/// Go's `strings.TrimSuffix(resultName(id), ".json") + ext`.
fn stem_path(dir: &Path, trigger_id: &str, ext: &str) -> PathBuf {
    let name = result_name(trigger_id);
    let stem = name.trim_end_matches(".json");
    dir.join(format!("{stem}.{ext}"))
}

fn system_time_to_utc(at: SystemTime) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::<chrono::Utc>::from(at)
}
