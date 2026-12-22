//! Serializes the short launch section across CLI processes, desktop windows and
//! reconnect generations. The expensive locate/install phase stays outside the
//! lock, and a crashed owner's directory is reclaimed only after a minute: the
//! guarded section itself is bounded well under that, so a live owner cannot
//! legitimately age past the threshold.

use std::time::Duration;

use super::error::{BootstrapError, BootstrapResult};
use super::{Clock, Options, generate_token};
use crate::exec::Cancel;
use crate::volume::{FileMode, Files};

const POLL: Duration = Duration::from_millis(100);
const STALE_AFTER_MS: i64 = 60_000;
const OWNER_LIMIT: i64 = 512;
/// A release is best effort: an owner that cannot be told is left in place for
/// the next client to reclaim as stale.
const RELEASE_LIMIT: Duration = Duration::from_secs(2);

/// Held for as long as one launch section runs.
pub struct Guard<'a> {
    fs: &'a dyn Files,
    paths: &'a super::StatePaths,
    owner: String,
}

/// Takes the serve lock, waiting out any other client that holds it.
// Go: bootstrap/lock.go:29 acquireServeLock.
pub async fn acquire<'a>(
    fs: &'a dyn Files,
    paths: &'a super::StatePaths,
    opts: &Options,
    cancel: &'a Cancel,
) -> BootstrapResult<Guard<'a>> {
    fs.mkdir_all(&paths.dir, cancel)
        .await
        .map_err(BootstrapError::Transport)?;
    let owner = format!("{}:{}", opts.clock().unix_millis() / 1000, generate_token()?);
    loop {
        let mkdir_error = fs.mkdir_exclusive(&paths.lock_dir, cancel).await.err();
        if mkdir_error.is_none() {
            let body = format!("{owner}\n");
            if fs
                .write_file_atomic(
                    &paths.lock_owner,
                    body.as_bytes(),
                    FileMode::from_bits(0o600),
                    cancel,
                )
                .await
                .is_err()
            {
                let _ = fs.remove(&paths.lock_dir, true, cancel).await;
                return Err(BootstrapError::Transport(
                    crate::error::ExecError::Transport {
                        op: "write serve lock owner".to_string(),
                        message: "the remote could not record the lock owner".to_string(),
                    },
                ));
            }
            return Ok(Guard {
                fs,
                paths,
                owner,
            });
        }

        // The lock can vanish between the failed mkdir and this stat: its owner
        // released it. That is contention, not a failure.
        if let Ok(info) = fs.stat(&paths.lock_dir, cancel).await {
            if !info.mode.is_dir() {
                return Err(BootstrapError::Transport(
                    crate::error::ExecError::Transport {
                        op: "create serve lock".to_string(),
                        message: "the lock path is not a directory".to_string(),
                    },
                ));
            }
            let observed = read_owner(fs, &paths.lock_owner, cancel).await;
            let reclaimable = match &observed {
                Some(text) => aged(text, opts.clock(), STALE_AFTER_MS),
                None => opts.clock().unix_millis() - info.mod_time * 1000 > STALE_AFTER_MS,
            };
            if reclaimable {
                // Compare the owner again immediately before removal. A new owner
                // never inherits the old random token, so a replacement lock is
                // never deleted here.
                let current = read_owner(fs, &paths.lock_owner, cancel).await;
                if current == observed {
                    let _ = fs.remove(&paths.lock_dir, true, cancel).await;
                    continue;
                }
            }
        }
        if cancel.is_cancelled() {
            return Err(BootstrapError::Cancelled {
                op: "wait for the serve lock".to_string(),
            });
        }
        opts.clock().sleep(POLL).await;
    }
}

fn read_owner<'a>(
    fs: &'a dyn Files,
    path: &'a str,
    cancel: &'a Cancel,
) -> impl std::future::Future<Output = Option<String>> + Send + 'a {
    async move {
        let (data, _, _) = fs.read_file(path, OWNER_LIMIT, cancel).await.ok()?;
        Some(String::from_utf8_lossy(&data).trim().to_string())
    }
}

/// Whether an `<unix seconds>:<token>` owner stamp is older than the budget.
fn aged(observed: &str, clock: &dyn Clock, stale_after_ms: i64) -> bool {
    let Some((created, token)) = observed.split_once(':') else {
        return false;
    };
    if token.is_empty() {
        return false;
    }
    let Ok(created) = created.parse::<i64>() else {
        return false;
    };
    clock.unix_millis() - created * 1000 > stale_after_ms
}

impl<'a> Guard<'a> {
    /// Removes the lock only if this client still owns it. A release is best
    /// effort: an owner that cannot be read is left for the next client to
    /// reclaim as stale.
    // Go: bootstrap/lock.go:89 release.
    pub async fn release(self) {
        let Guard { fs, paths, owner } = self;
        let cancel = Cancel::new();
        let bounded = async {
            let found = read_owner(fs, &paths.lock_owner, &cancel).await;
            if found.as_deref() == Some(owner.as_str()) {
                let _ = fs.remove(&paths.lock_dir, true, &cancel).await;
            }
        };
        let _ = tokio::time::timeout(RELEASE_LIMIT, bounded).await;
    }
}
