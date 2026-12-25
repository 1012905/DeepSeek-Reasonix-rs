//! The machine's peer spool, resolved from the user's file (Go `boot.peersOptions`
//! beside `peer_tools.go`' registration set).
//!
//! Assembly owns this edge because the spool lives under the state root the config
//! resolves and the switches live in `[peers]`, neither of which the session crate
//! may name (ADR-0001). A runtime built without a host here carries no peer cards,
//! which is the answer a machine with no state root gives.

use std::sync::Arc;

use reasonix_serve as serve;
use reasonix_session::hub::RuntimeSpec;
use reasonix_session::peers::{PeerHost, PeerSwitches, SpoolError};
use serve::boot::reasonix_config::{RootEnv, RootId};

/// The spool every runtime of this host addresses itself on, with the switches the
/// user's file states (Go `peersOptions`): the state root's `peers` folder, and the
/// standby answer when the switch is off. `Ok(None)` is the host that resolves no
/// state root at all — there is no folder to file a spool in.
pub fn peers_host(
    config: &serve::boot::Config,
    roots: &RootEnv,
) -> Result<Option<Arc<PeerHost>>, SpoolError> {
    let roots = roots.clone().with_storage(&config.storage);
    let state = roots.dir(RootId::State);
    if state.as_os_str().is_empty() {
        return Ok(None);
    }
    let spool =
        reasonix_session::peers::open_spool(&reasonix_session::peers::PeerHub::root(&state))?;
    Ok(Some(Arc::new(PeerHost::new(spool, peer_switches(config)))))
}

/// Publishes the peer host onto a construction spec and answers with it, so the
/// same handle can tell a pane what this launch opened. `on_err` hears the spool's
/// own refusal; a caller with no log sink passes `None` and takes the tools' answer.
pub fn publish_peers(
    spec: &mut RuntimeSpec,
    config: &serve::boot::Config,
    roots: &RootEnv,
    on_err: Option<&dyn Fn(&SpoolError)>,
) -> Option<Arc<PeerHost>> {
    let host = match peers_host(config, roots) {
        Ok(host) => host,
        Err(error) => {
            if let Some(on_err) = on_err {
                on_err(&error);
            }
            None
        }
    };
    spec.peers = host.clone();
    host
}

/// Publishes the spool for a launch. Go's boot logs the spool's own refusal and
/// leaves the session unreachable rather than failing the launch, so the host
/// hears why its message cards are absent.
pub fn publish_peers_at_launch(
    spec: &mut RuntimeSpec,
    config: &serve::boot::Config,
    on_log: &(dyn Fn(&str) + Send + Sync),
) -> Option<Arc<PeerHost>> {
    publish_peers(
        spec,
        config,
        &RootEnv::process(),
        Some(&|error| {
            on_log(&format!("messages between sessions are off: {error}"));
        }),
    )
}

/// `[peers]` as the session side carries it. The two ceilings travel as the file
/// states them: a negative value is refused where it is saved, never clamped here.
fn peer_switches(config: &serve::boot::Config) -> PeerSwitches {
    let peers = &config.peers;
    PeerSwitches {
        enabled: peers.enabled,
        dispatch: peers.dispatch,
        release_projects: peers.release_projects.clone(),
        max_dispatch_depth: peers.max_dispatch_depth,
        max_dispatched_sessions: peers.max_dispatched_sessions,
        open_nested: peers.open_nested,
    }
}
