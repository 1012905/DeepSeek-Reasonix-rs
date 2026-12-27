//! Messages between sessions on this machine (Go `internal/state/peermail` and
//! `internal/session/control/peer_mail*.go`): a shared spool under the state
//! root, one live record per running session, and one user's decision per
//! message that arrives.
//!
//! A peer message is data from another session, never a grant: it carries no
//! approval, no mode and no credential, the receiver's user decides whether its
//! text reaches that session's model, and every tool call it leads to passes
//! that session's own permission path.
//!
//! This module is the port of the mechanism. [`PeerHub::start_read`] is the
//! timer Go `startPeers` spawns, so the held list a panel reads is filled by the
//! launch rather than by a caller. What stays unwired is the queue an *approved*
//! message goes to: [`mail::DeliveryPort`] has no production implementor, so
//! [`PeerMail::resolve`] answers `Unwired` on its approve arm.

pub mod held;
pub mod mail;
pub mod spool;
pub mod threads;
pub mod views;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use reasonix_tools::abi::Tool;
use reasonix_tools::builtin::peer::{PeerDirectory, PeerLink};

pub use held::{HELD_CAP, HeldRegistry, PER_SENDER_CAP};
pub use mail::{
    BEAT_TTL, Consent, DeliveryPort, INGEST_EVERY, PeerDelivery, PeerMail, PeerMailInput,
    PeerResolveError, STALE_TEMP, THREAD_WINDOW, message_texts, peer_attribute,
};
pub use spool::{Spool, SpoolError};
pub use threads::{PeerThread, PeerThreadState, threads_from};
pub use views::{
    PeerHeldView, PeerProject, PeerReceiptView, PeerRow, PeerSwitches, PeersSettings, PeersState,
};

use crate::seams::PeerDirectoryPort;

/// One session's peer spool, held by the composition root and handed to the
/// runtime it opens: the tools reach the directory through [`PeerHub::link`], so
/// a registry built before the session exists still answers once it does.
pub struct PeerHub {
    mail: Arc<PeerMail>,
    link: Arc<PeerLink>,
    /// The link binds once per runtime; a second registration would add a
    /// duplicate tool under the same name.
    registered: Mutex<bool>,
    /// Go `peerMail.stop`: ends the spool read this runtime started.
    stop: Arc<AtomicBool>,
    /// The task `stop` belongs to, so a caller can tell a read that ended from one
    /// that never started.
    reading: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl std::fmt::Debug for PeerHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `PeerLink` deliberately hides its directory, so the hub states only
        // what a reader can act on.
        f.debug_struct("PeerHub")
            .field("bound", &self.link.directory().is_some())
            .finish_non_exhaustive()
    }
}

impl PeerHub {
    /// Takes this session's address on an already-opened spool. `standby` is the
    /// user's switch not yet applied: the session is reachable neither way until
    /// [`PeerMail::activate`].
    pub fn open(
        spool: Arc<Spool>,
        session_path: &str,
        title: &str,
        project: &str,
        switches: &PeerSwitches,
        standby: bool,
    ) -> Result<Arc<Self>, SpoolError> {
        let mail = PeerMail::open(PeerMailInput {
            spool,
            session_path: session_path.to_owned(),
            title: title.to_owned(),
            project: project.to_owned(),
            standby,
        });
        mail.set_dispatch(switches.enabled && switches.dispatch);
        if !standby && switches.enabled {
            mail.publish()?;
        }
        let link = mail.link();
        Ok(Arc::new(Self {
            mail,
            link,
            registered: Mutex::new(false),
            stop: Arc::new(AtomicBool::new(false)),
            reading: Mutex::new(None),
        }))
    }

    /// The state root's peer directory (Go `stateDir/peers`).
    pub fn root(state_dir: &Path) -> PathBuf {
        state_dir.join("peers")
    }

    pub fn mail(&self) -> &Arc<PeerMail> {
        &self.mail
    }

    /// The peer tools' late-bound directory (Go `tool.PeerLink`).
    pub fn link(&self) -> &Arc<PeerLink> {
        &self.link
    }

    /// Binds the directory and answers with the tools to register, once.
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.mail.start();
        let mut bound = self.registered.lock().unwrap_or_else(|e| e.into_inner());
        if *bound {
            return Vec::new();
        }
        *bound = true;
        reasonix_tools::builtin::peer::peer_tools(&self.link)
    }

    /// Reads this session's spool on the ingest cadence until stopped (Go
    /// `startPeers`' `go c.peerLoop(c.peers.stop)`): the held list a pane answers
    /// from is what this read put there. Outside a tokio runtime, no read starts.
    pub fn start_read(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut reading = self.reading.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_reading(&reading) {
            return;
        }
        let mail = self.mail.clone();
        let stop = self.stop.clone();
        *reading = Some(handle.spawn(async move {
            let mut tick = tokio::time::interval(INGEST_EVERY);
            while !stop.load(Ordering::Relaxed) {
                tick.tick().await;
                mail.ingest();
            }
        }));
    }

    /// Ends the spool read (Go `peerMail.shutdown`'s `close(p.stop)`).
    pub fn stop_read(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Whether this runtime's spool read is still running: what a panel's answer
    /// owes its held list to.
    pub fn reading(&self) -> bool {
        let reading = self.reading.lock().unwrap_or_else(|e| e.into_inner());
        self.is_reading(&reading)
    }

    fn is_reading(&self, reading: &Option<tokio::task::JoinHandle<()>>) -> bool {
        reading.as_ref().is_some_and(|task| !task.is_finished())
    }

    /// The controller-side port a frontend reads this session's spool through.
    pub fn port(&self) -> PeerDirectoryPort {
        let directory: Arc<dyn PeerDirectory> = self.mail.clone();
        PeerDirectoryPort::new(directory)
    }

    /// Who is listening, what waits, and where each conversation stands.
    pub fn state(&self) -> PeersState {
        PeersState {
            enabled: self.mail.enabled(),
            peers: self.mail.peers_view().iter().map(PeerRow::from).collect(),
            held: self.mail.held(),
            threads: self.mail.threads(),
        }
    }

    /// The settings row for one user file, with this session's state in it.
    pub fn settings(&self, switches: &PeerSwitches, path: &str) -> PeersSettings {
        self.mail.settings(switches, path)
    }
}

/// A spool root that cannot be opened is the session's answer, not a panic.
pub fn open_spool(root: &Path) -> Result<Arc<Spool>, SpoolError> {
    Spool::open(root).map(Arc::new)
}

/// What the composition root resolves once for the machine: the spool every
/// runtime addresses itself on and the switches the user's file states (Go
/// `boot.PeersOptions`).
pub struct PeerHost {
    spool: Arc<Spool>,
    switches: PeerSwitches,
    standby: bool,
}

impl std::fmt::Debug for PeerHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerHost")
            .field("root", &self.spool.root())
            .field("standby", &self.standby)
            .finish_non_exhaustive()
    }
}

impl PeerHost {
    /// A switch the user left off keeps the spool location: the session can be
    /// taken on between turns without rebuilding its registry (Go's standby).
    pub fn new(spool: Arc<Spool>, switches: PeerSwitches) -> Self {
        let standby = !switches.enabled;
        Self {
            spool,
            switches,
            standby,
        }
    }

    pub fn switches(&self) -> &PeerSwitches {
        &self.switches
    }

    /// Whether every session of this host is on standby (Go `PeersOptions`'
    /// `Standby`): the cards stay out of the block until the switch is taken up.
    pub fn standby(&self) -> bool {
        self.standby
    }

    pub fn spool(&self) -> &Arc<Spool> {
        &self.spool
    }

    /// One runtime's address on the shared spool (Go `newPeerMail` then `open`).
    pub fn open_hub(
        &self,
        session_path: &str,
        title: &str,
        project: &str,
    ) -> Result<Arc<PeerHub>, SpoolError> {
        PeerHub::open(
            self.spool.clone(),
            session_path,
            title,
            project,
            &self.switches,
            self.standby,
        )
    }
}
