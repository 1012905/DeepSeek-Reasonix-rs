//! The one owner of a remote connection's lifecycle: dial, attach the forward
//! registry, watch the link, and re-dial on the reconnect backoff. Maps to Go's
//! `Client.Start`, `Client.Close` and `supervise` (client.go:364-592).
//!
//! The loop is the owner and everything else is a seam it drives: `dial_ssh` for the
//! chain, `forward::Set` for the rules, `keepalive::watch` for liveness, and
//! `backoff::sleep_backoff` for the wait between attempts. Its two answers stay apart by
//! variant — a refusal that ends the loop and a drop that re-dials — so no caller reads
//! a sentence to learn which happened.
//!
//! Release semantics are Go's, not the pool's: `close` stops the owner, joins it and
//! closes the registry on the spot (client.go:387-406), which is what `attach.dropLink`
//! calls at a link's last reference (`attach.go:432`). A connection nobody holds is
//! closed by `close`, never by a sweep.

use std::fmt;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::task::JoinHandle;

use crate::auth::AuthOptions;
use crate::backoff::{BackoffPolicy, Jitter, SystemJitter, sleep_backoff};
use crate::bootstrap::{Clock, SystemClock};
use crate::dial::{
    Connector, DEFAULT_DIAL_TIMEOUT, EstablishedChain, EstablishedSession, dial_ssh,
};
use crate::error::{DialError, HostKeyError, LifecycleExit};
use crate::exec::Cancel;
use crate::forward::{ForwardError, SessionConnection, Set};
use crate::host::ResolvedHost;
use crate::keepalive::{KeepalivePolicy, WatchEnd, watch};
use crate::knownhosts::HostKeyPolicy;
use tokio::sync::watch;

/// The supervised connection state, in Go's declaration order (remote.go:22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Built, never started.
    Idle,
    /// The first dial is in flight.
    Connecting,
    /// Authenticated with every forward attached.
    Connected,
    /// The link dropped; the owner is backing off before it re-dials.
    Reconnecting,
    /// Connected, but a forward failed to attach.
    Degraded,
    /// Terminal: closed, cancelled, or refused unrecoverably.
    Stopped,
}

impl Status {
    /// Go's `Status.String()` (remote.go:42), without its `unknown` arm: a Rust enum
    /// cannot hold a state it does not declare.
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Idle => "idle",
            Status::Connecting => "connecting",
            Status::Connected => "connected",
            Status::Reconnecting => "reconnecting",
            Status::Degraded => "degraded",
            Status::Stopped => "stopped",
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What one transition happened for. Go's field is a bare `error`; this carries the
/// producer's own class, so a subscriber never re-derives it from text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// The dial refused, with the connector's identity intact.
    Dial(DialError),
    /// Rules that did not bind on an attached link. Go's `Attach` reports one error
    /// because it stops at the first; this registry returns every refusal.
    Forwards(Vec<ForwardError>),
    /// The owner stopped. Go publishes `ctx.Err()` on these arms (:436, :477).
    Cancelled,
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Cause::Dial(error) => write!(f, "{error}"),
            Cause::Forwards(failures) => {
                let said: Vec<String> = failures.iter().map(|one| one.to_string()).collect();
                write!(f, "{}", said.join("; "))
            }
            Cause::Cancelled => f.write_str("remote: the caller stopped waiting"),
        }
    }
}

/// One lifecycle transition, as Go's `StatusEvent` (remote.go:106).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEvent {
    /// The configured host name, which is Go's `Host: c.opts.Host.Name` (:589).
    pub host: String,
    pub status: Status,
    /// Reconnect counter; 0 on the first connect.
    pub attempt: u64,
    /// Filled on the arms Go fills `Err` on, and nowhere else.
    pub cause: Option<Cause>,
    /// Whole milliseconds from the injected clock.
    pub at: i64,
}

/// Where a transition is delivered. Go fans one event out through a hub
/// (`status.go:20`); this owner calls one sink, and fan-out above it belongs to the
/// frontend that needs it.
pub type Publisher = Arc<dyn Fn(&StatusEvent) + Send + Sync>;

/// The owner's state, grouped because both fields live and die with one run.
struct Run {
    stop: Cancel,
    /// The first connect's answer, written once — Go's `firstDone` guard (:412).
    first: watch::Sender<Option<Result<(), LifecycleExit>>>,
}

/// Everything about the live link that only the owner writes.
struct Shared {
    chain: Option<EstablishedChain>,
    generation: u64,
    status: Status,
    run: Option<Run>,
}

/// One host's connection lifecycle, owned by a single task.
pub struct Supervisor {
    connector: Arc<dyn Connector>,
    host: ResolvedHost,
    jumps: Vec<ResolvedHost>,
    auth: AuthOptions,
    host_keys: HostKeyPolicy,
    forwards: Set,
    clock: Arc<dyn Clock>,
    jitter: Arc<dyn Jitter>,
    publisher: Publisher,
    keepalive: KeepalivePolicy,
    backoff: BackoffPolicy,
    dial_timeout: Duration,
    closed: AtomicBool,
    shared: Mutex<Shared>,
    owner: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for Supervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shared = self.shared.lock().expect("supervisor state");
        f.debug_struct("Supervisor")
            .field("host", &self.host.name)
            .field("status", &shared.status)
            .field("generation", &shared.generation)
            .field("connected", &shared.chain.is_some())
            .finish_non_exhaustive()
    }
}

impl Supervisor {
    /// A supervisor over the crate's real seams. Every timing seam defaults to the
    /// production one, so a caller supplying only these six arguments dials and backs
    /// off on wall-clock time.
    pub fn new(
        connector: Arc<dyn Connector>,
        host: ResolvedHost,
        jumps: Vec<ResolvedHost>,
        auth: AuthOptions,
        host_keys: HostKeyPolicy,
        forwards: Set,
    ) -> Self {
        Self {
            connector,
            host,
            jumps,
            auth,
            host_keys,
            forwards,
            clock: Arc::new(SystemClock),
            jitter: Arc::new(SystemJitter),
            publisher: quiet(),
            keepalive: KeepalivePolicy::default(),
            backoff: BackoffPolicy::default(),
            dial_timeout: DEFAULT_DIAL_TIMEOUT,
            closed: AtomicBool::new(false),
            shared: Mutex::new(Shared {
                chain: None,
                generation: 0,
                status: Status::Idle,
                run: None,
            }),
            owner: tokio::sync::Mutex::new(None),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_jitter(mut self, jitter: Arc<dyn Jitter>) -> Self {
        self.jitter = jitter;
        self
    }

    pub fn with_publisher(mut self, publisher: Publisher) -> Self {
        self.publisher = publisher;
        self
    }

    pub fn with_keepalive(mut self, policy: KeepalivePolicy) -> Self {
        self.keepalive = policy;
        self
    }

    pub fn with_backoff(mut self, policy: BackoffPolicy) -> Self {
        self.backoff = policy;
        self
    }

    pub fn with_dial_timeout(mut self, timeout: Duration) -> Self {
        self.dial_timeout = timeout;
        self
    }

    /// The current state, which is Go's `Client.Status` field (remote.go:236).
    pub fn status(&self) -> Status {
        self.shared.lock().expect("supervisor state").status
    }

    /// Counts established links, so a caller can tell that a resource it holds came
    /// from a dead one — Go's `ErrDisconnected` rule (remote.go:84).
    pub fn generation(&self) -> u64 {
        self.shared.lock().expect("supervisor state").generation
    }

    /// The live link, if there is one.
    pub fn session(&self) -> Option<Arc<dyn EstablishedSession>> {
        self.shared
            .lock()
            .expect("supervisor state")
            .chain
            .as_ref()
            .map(|chain| Arc::clone(&chain.target))
    }

    /// The registry the owner attaches to and detaches from.
    pub fn forwards(&self) -> &Set {
        &self.forwards
    }

    /// Dials and waits for the first answer; the owner keeps running afterwards, so
    /// `close` is what stops it (Go's `Start`, client.go:364). A second caller joins
    /// the owner in flight instead of starting a second loop over one host, which is
    /// the invariant Go's single `cancel` field carries (:370).
    pub async fn start(self: &Arc<Self>, caller: &Cancel) -> Result<(), LifecycleExit> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(LifecycleExit::Closed);
        }
        let mut owner = self.owner.lock().await;
        // Read again under the owner lock: a close landing here must not leave an
        // owner that nobody will join.
        if self.closed.load(Ordering::SeqCst) {
            return Err(LifecycleExit::Closed);
        }
        if let Some(task) = owner.as_ref()
            && !task.is_finished()
        {
            let waiting = self.joinable();
            drop(owner);
            return match waiting {
                Some(first) => self.settle(first, caller).await,
                None => Err(LifecycleExit::Cancelled),
            };
        }
        let stop = Cancel::new();
        let (first, waiting) = watch::channel(None);
        {
            let mut shared = self.shared.lock().expect("supervisor state");
            shared.run = Some(Run {
                stop: stop.clone(),
                first,
            });
        }
        *owner = Some(tokio::spawn(Arc::clone(self).run(stop)));
        drop(owner);
        self.settle(waiting, caller).await
    }

    /// Stops the owner, releases the link and closes the registry (Go's `Close`,
    /// client.go:387). Idempotent, and a supervisor that never started takes Go's
    /// `cancel == nil` arm: teardown, one `Stopped`, no dial.
    pub async fn close(self: &Arc<Self>) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let stopping = self.stopping();
        match stopping {
            Some(stop) => {
                stop.cancel();
                if let Some(task) = self.owner.lock().await.take() {
                    let _ = task.await;
                }
            }
            None => {
                self.teardown().await;
                self.publish(Status::Stopped, 0, None);
            }
        }
        self.forwards.close().await;
    }

    /// Waits for the owner's first answer, and stops the owner if the caller walks away
    /// first (client.go:376-382).
    async fn settle(
        &self,
        mut first: watch::Receiver<Option<Result<(), LifecycleExit>>>,
        caller: &Cancel,
    ) -> Result<(), LifecycleExit> {
        tokio::select! {
            _ = caller.wait() => {
                if let Some(stop) = self.stopping() {
                    stop.cancel();
                }
                Err(LifecycleExit::Cancelled)
            }
            settled = first.wait_for(|outcome| outcome.is_some()) => match settled {
                Ok(outcome) => outcome.clone().unwrap_or(Err(LifecycleExit::Cancelled)),
                Err(_) => Err(LifecycleExit::Cancelled),
            },
        }
    }

    /// The whole loop: dial, install, attach, watch, tear down, back off, again.
    /// Go's `supervise` (client.go:409), arm for arm.
    async fn run(self: Arc<Self>, stop: Cancel) {
        let mut attempt = 0u64;
        let mut answered = false;
        loop {
            let in_flight = if attempt == 0 {
                Status::Connecting
            } else {
                Status::Reconnecting
            };
            self.publish(in_flight, attempt, None);
            // `dial_ssh` takes no cancellation seam, so a stop that landed between
            // rounds is answered here rather than by dialling once more.
            let dialed = match stop.is_cancelled() {
                true => Dialed::Cancelled,
                false => match dial_ssh(
                    &*self.connector,
                    &self.host,
                    &self.jumps,
                    &self.auth,
                    &self.host_keys,
                    self.dial_timeout,
                )
                .await
                {
                    Ok(chain) => Dialed::Chain(chain),
                    Err(error) => Dialed::Refused(error),
                },
            };
            let session = match dialed {
                // Go's cancellation arm (:436): the stop owns the reason, so the
                // dial's own refusal is not what gets reported.
                Dialed::Cancelled => {
                    self.publish(Status::Stopped, attempt, Some(Cause::Cancelled));
                    self.answer(Err(LifecycleExit::Cancelled));
                    return;
                }
                Dialed::Refused(error) => {
                    // Go's two stop arms: an unrecoverable refusal (:441) and a first
                    // connect that failed transiently, which the caller hears about
                    // instead of watching retry in the background (:447).
                    if unrecoverable(&error) || !answered {
                        self.publish(Status::Stopped, attempt, Some(Cause::Dial(error.clone())));
                        self.answer(Err(LifecycleExit::Failed {
                            source: Box::new(error),
                        }));
                        return;
                    }
                    attempt += 1;
                    if !self.wait(attempt, &stop).await {
                        self.publish(Status::Stopped, attempt, Some(Cause::Cancelled));
                        return;
                    }
                    continue;
                }
                Dialed::Chain(chain) => self.install(chain),
            };
            let failures = self
                .forwards
                .attach(Arc::new(SessionConnection::new(Arc::clone(&session))))
                .await;
            if failures.is_empty() {
                self.publish(Status::Connected, attempt, None);
            } else {
                self.publish(Status::Degraded, attempt, Some(Cause::Forwards(failures)));
            }
            self.answer(Ok(()));
            answered = true;

            let end = watch(session.as_ref(), &self.keepalive, &*self.clock, &stop).await;
            self.forwards.detach().await;
            self.teardown().await;
            if end == WatchEnd::Stopped || stop.is_cancelled() {
                self.publish(Status::Stopped, attempt, Some(Cause::Cancelled));
                return;
            }
            attempt += 1;
            if !self.wait(attempt, &stop).await {
                self.publish(Status::Stopped, attempt, Some(Cause::Cancelled));
                return;
            }
        }
    }

    /// The reconnect wait, which is all the pacing this loop has (Go's `sleepBackoff`,
    /// client.go:547). `false` means the stop arrived first.
    async fn wait(&self, attempt: u64, stop: &Cancel) -> bool {
        sleep_backoff(&self.backoff, &*self.jitter, &*self.clock, attempt, stop).await
    }

    /// Publishes a link, counts the generation, and hands back the target so the loop
    /// needs no second read of its own state (Go's `installConn`, :558).
    fn install(&self, chain: EstablishedChain) -> Arc<dyn EstablishedSession> {
        let session = Arc::clone(&chain.target);
        let mut shared = self.shared.lock().expect("supervisor state");
        shared.chain = Some(chain);
        shared.generation += 1;
        session
    }

    /// Closes the target, then its hops in reverse order, and drops them (Go's
    /// `teardownConn`, :567).
    async fn teardown(&self) {
        let chain = self.shared.lock().expect("supervisor state").chain.take();
        if let Some(chain) = chain {
            chain.close().await;
        }
    }

    /// Records the state, then delivers outside the lock: Go's `publish` (:581) writes
    /// under its mutex and hands to the hub after unlocking (`status.go:41`).
    fn publish(&self, status: Status, attempt: u64, cause: Option<Cause>) {
        let at = self.clock.unix_millis();
        self.shared.lock().expect("supervisor state").status = status;
        (self.publisher)(&StatusEvent {
            host: self.host.name.clone(),
            status,
            attempt,
            cause,
            at,
        });
    }

    /// Settles the caller's wait, once. A later reconnect never re-answers a caller
    /// that already left, which is Go's `firstDone` guard (:412-417).
    fn answer(&self, outcome: Result<(), LifecycleExit>) {
        let shared = self.shared.lock().expect("supervisor state");
        if let Some(run) = shared.run.as_ref()
            && run.first.borrow().is_none()
        {
            let _ = run.first.send(Some(outcome));
        }
    }

    /// A receiver for an owner that is already in flight.
    fn joinable(&self) -> Option<watch::Receiver<Option<Result<(), LifecycleExit>>>> {
        self.shared
            .lock()
            .expect("supervisor state")
            .run
            .as_ref()
            .map(|run| run.first.subscribe())
    }

    fn stopping(&self) -> Option<Cancel> {
        self.shared
            .lock()
            .expect("supervisor state")
            .run
            .as_ref()
            .map(|run| run.stop.clone())
    }
}

/// What one round did with the dial, keeping Go's cancellation arm (:436) apart from
/// the two refusal arms (:441, :447) without a synthetic error for being stopped.
enum Dialed {
    Cancelled,
    Refused(DialError),
    Chain(EstablishedChain),
}

/// A sink for a supervisor nobody is watching yet.
fn quiet() -> Publisher {
    Arc::new(|event: &StatusEvent| {
        let _ = event;
    })
}

/// Go ends the loop for an authentication failure or a host-key refusal — its
/// `errors.Is` test against the three sentinels (client.go:441) — and treats anything
/// else as a transient network error worth a re-dial. Walking into a jump hop's
/// wrapped error is what `errors.Is` does there; the decision reads the variant, never
/// the message.
fn unrecoverable(error: &DialError) -> bool {
    match error {
        DialError::Auth { .. } => true,
        DialError::HostKey(
            HostKeyError::Mismatch(_) | HostKeyError::Rejected(_) | HostKeyError::Revoked { .. },
        ) => true,
        DialError::Jump { source, .. } => unrecoverable(source),
        _ => false,
    }
}
