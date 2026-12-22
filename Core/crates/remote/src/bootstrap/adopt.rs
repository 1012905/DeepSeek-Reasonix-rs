//! Takes over a serve this connect did not start. A machine may already run one —
//! launched by hand, or by a client that wrote no record — and attaching to it is a
//! different move from racing it with a second serve on the same workspace.

use super::error::{BootstrapError, BootstrapResult, KernelTooOld};
use super::platform::{meets_min_version, parse_version};
use super::shell::RemoteOs;
use super::state::ServeState;
use super::{Broker, Conn, Options, StatePaths, write_broker};
use super::{lock, read_pid_file, read_state, read_token, write_atomic};
use crate::exec::Cancel;
use crate::volume::Files;

/// Finds a live serve that published this workspace's port and pid files without
/// leaving a record, and records it, so it is attached rather than raced. `None`
/// means nothing live is published. A live serve that cannot be driven from here is
/// an error: its files are not this connect's to clear.
// Go: bootstrap/adopt.go:17 adoptPublished.
pub async fn adopt_published(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    paths: &StatePaths,
    opts: &Options,
    workspace: &str,
    held: bool,
) -> BootstrapResult<Option<ServeState>> {
    let cancel = Cancel::new();
    let pid = match read_pid_file(fs, &paths.pid_file, &cancel).await {
        Some(pid) if super::pid_is_serve(conn, target, pid, paths, &cancel).await => pid,
        _ => return Ok(None),
    };
    if !held {
        let Ok(guard) = lock::acquire(fs, paths, opts, &cancel).await else {
            return Ok(None);
        };
        if let Ok(found) = read_state(fs, &paths.state_json, &cancel).await {
            if super::record_is_live(conn, target, paths, &found, &cancel).await {
                guard.release().await;
                return Ok(Some(found));
            }
        }
        guard.release().await;
    }
    let (data, _, _) = fs
        .read_file(&paths.port_file, 128, &cancel)
        .await
        .map_err(|_| not_attachable(pid, "published no usable address"))?;
    let addr = String::from_utf8_lossy(&data).trim().to_string();
    if !super::valid_serve_addr(&addr) {
        return Err(not_attachable(pid, "published no usable address"));
    }
    read_token(fs, &paths.token_file, &cancel)
        .await
        .map_err(|_| not_attachable(pid, "has no readable token file"))?;
    // Asked of the process itself, before the token goes anywhere near it: the
    // token is a bearer, and this serve was not started by this connect.
    let version = probe_serve_version(conn, target, pid, &cancel).await;
    if !meets_min_version(&version, &opts.min_version) {
        return Err(KernelTooOld::Bare {
            found: version,
            need: opts.min_version.clone(),
        }
        .into());
    }
    let st = ServeState {
        pid,
        addr,
        workspace: workspace.to_string(),
        version,
        token_file: paths.token_file.clone(),
        started_at: opts.clock().unix_millis() / 1000,
        ..Default::default()
    };
    let _ = write_atomic(
        fs,
        &paths.state_json,
        st.marshal().as_bytes(),
        0o600,
        &cancel,
    )
    .await;
    Ok(Some(st))
}

fn not_attachable(pid: i64, what: &str) -> BootstrapError {
    BootstrapError::ServeNotAttachable {
        reason: format!("pid {pid} {what}"),
    }
}

/// Removes the port and pid files a serve that no longer runs left behind, so the
/// next launch's port file is its own. A live holder is never cleared: whoever
/// started it published those files, and deleting them is how two serves came to
/// share one workspace.
// Go: bootstrap/adopt.go:60 clearDeadEndpoint.
pub async fn clear_dead_endpoint(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    paths: &StatePaths,
) -> BootstrapResult<()> {
    let cancel = Cancel::new();
    if let Some(pid) = read_pid_file(fs, &paths.pid_file, &cancel).await {
        if super::pid_is_serve(conn, target, pid, paths, &cancel).await {
            return Err(BootstrapError::ServeNotAttachable {
                reason: format!("pid {pid} is still running"),
            });
        }
    }
    let _ = fs.remove(&paths.port_file, false, &cancel).await;
    let _ = fs.remove(&paths.pid_file, false, &cancel).await;
    Ok(())
}

/// Points the recorded serve at `broker` under the serve lock, so it cannot
/// overwrite a record another client is replacing. `held` says the caller already
/// owns the lock; otherwise the record is re-read and this gives up if the pid moved.
// Go: bootstrap/bootstrap.go:439 rebind.
pub async fn rebind(
    fs: &dyn Files,
    paths: &StatePaths,
    mut st: ServeState,
    broker: &Broker,
    opts: &Options,
    held: bool,
    cancel: &Cancel,
) -> Option<ServeState> {
    if !held {
        let guard = lock::acquire(fs, paths, opts, cancel).await.ok()?;
        let now = read_state(fs, &paths.state_json, cancel).await.ok()?;
        if now.pid != st.pid {
            guard.release().await;
            return None;
        }
        st = now;
        guard.release().await;
    }
    if write_broker(fs, paths, broker, cancel).await.is_err() {
        return None;
    }
    if st.broker != broker.addr {
        st.broker = broker.addr.clone();
        let _ = write_atomic(
            fs,
            &paths.state_json,
            st.marshal().as_bytes(),
            0o600,
            cancel,
        )
        .await;
    }
    Some(st)
}

/// The version a running serve reports for itself, or empty when the binary cannot
/// be named or run — which `meets_min_version` reads as unknown rather than old.
// Go: bootstrap/adopt.go:75 probeServeVersion.
pub async fn probe_serve_version(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    pid: i64,
    cancel: &Cancel,
) -> String {
    conn.exec(&target.serve_version(pid), cancel)
        .await
        .ok()
        .and_then(|res| parse_version(&String::from_utf8_lossy(&res.stdout)))
        .unwrap_or_default()
}
