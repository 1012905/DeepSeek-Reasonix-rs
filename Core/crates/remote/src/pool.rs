//! The connection-reuse pool: one established chain per host identity, held by
//! every attach on that machine instead of dialled again by each. Go splits this
//! across `attach.Pool` (the table, the reference counts, the single-flight
//! gate) and `client.go` (the liveness half); here liveness is read at acquire
//! rather than on a supervisor task, because this crate owns neither a runtime
//! to hold such a task on nor the status hub it would publish to.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::watch;

use crate::auth::AuthOptions;
use crate::bootstrap::{Clock, SystemClock};
use crate::connector::HostKeyHandler;
use crate::dial::{Connector, EstablishedChain, EstablishedSession, dial_ssh};
use crate::error::{DialError, PoolError};
use crate::exec::{Cancel, SshRunner};
use crate::host::ResolvedHost;
use crate::knownhosts::HostKeyPolicy;

// Go: attach/attach.go:95 Pool.
/// How long a connection whose last holder left stays pooled. Go's `dropLink`
/// closes at the last reference, which makes every later pane pay a fresh dial;
/// the linger is what this pool exists to avoid.
pub const DEFAULT_IDLE: Duration = Duration::from_secs(300);

/// Joins the parts of one identity; no part can contain it.
const PART_SEP: char = '\u{1}';
/// Joins the fields of one hop's identity.
// Go: client.go:91 hopAuthKey, which separates on the same NUL.
const FIELD_SEP: char = '\u{0}';

/// Every connection this launch has established, keyed by what it took to
/// establish it. Share one behind an `Arc`; the pool is `Send + Sync`.
pub struct Pool {
    connector: Arc<dyn Connector>,
    host_keys: HostKeyPolicy,
    dial_timeout: Duration,
    idle: Duration,
    clock: Arc<dyn Clock>,
    closed: AtomicBool,
    entries: Mutex<HashMap<String, Arc<Slot>>>,
}

impl std::fmt::Debug for Pool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pool")
            .field("held", &self.len())
            .field("idle", &self.idle)
            .field("closed", &self.closed.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

/// One host's pooled connection. Its lock is per identity, so a slow dial never
/// holds up another machine.
struct Slot {
    host: String,
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
    /// Bumped whenever `state` moves, so a waiter re-reads instead of guessing.
    changes: watch::Sender<u64>,
}

#[derive(Default)]
struct State {
    chain: Option<EstablishedChain>,
    /// Bumps on every (re)connect, which is how a holder tells whether the
    /// channel it cached still belongs to the live connection.
    // Go: client.go:57 generation, raised by installConn at client.go:558.
    generation: u64,
    refs: usize,
    /// When the last holder let go, in the pool's clock; `None` while held.
    idle_at: Option<i64>,
    dialing: bool,
    /// A holder reported this connection dead; the next acquire replaces it.
    dead: bool,
    /// The dialer's own failure, read only by the callers that waited on it —
    /// the slot leaves the table so a later attach asks again.
    failed: Option<Arc<DialError>>,
}

impl Slot {
    fn new(host: &str, clock: Arc<dyn Clock>) -> Self {
        Self {
            host: host.to_string(),
            clock,
            state: Mutex::new(State::default()),
            changes: watch::channel(0u64).0,
        }
    }

    fn bump(&self) {
        let next = *self.changes.borrow() + 1;
        self.changes.send_replace(next);
    }
}

/// The dial obligation one caller holds. Its drop releases the flag, because a
/// caller cancelled mid-dial must not leave every other waiter blocked forever.
struct Dialing {
    slot: Arc<Slot>,
    owed: bool,
}

impl Dialing {
    fn new(slot: &Arc<Slot>) -> Self {
        Self {
            slot: Arc::clone(slot),
            owed: true,
        }
    }

    fn release(&mut self) {
        if !self.owed {
            return;
        }
        self.owed = false;
        self.slot.state.lock().expect("pool state").dialing = false;
        self.slot.bump();
    }
}

impl Drop for Dialing {
    fn drop(&mut self) {
        self.release();
    }
}

/// What a caller found when it tried to become this identity's dialer.
enum Claim {
    /// This caller dials, and closes `reaped` first if the pool held a corpse.
    Dial { reaped: Option<EstablishedChain> },
    /// Another caller is dialling; wait for the slot to move.
    Wait,
    /// The dialer's failure, handed on as Go's `gate` hands `err`.
    Failed(DialError),
    /// Someone else took the live connection between the look and the claim.
    Again,
}

/// One pooled connection, held until this handle drops.
pub struct Lease {
    slot: Arc<Slot>,
    session: Arc<dyn EstablishedSession>,
    generation: u64,
    hops: usize,
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lease")
            .field("host", &self.slot.host)
            .field("generation", &self.generation)
            .field("hops", &self.hops)
            .finish_non_exhaustive()
    }
}

impl Lease {
    /// Which connect produced this connection. A cached channel from an older
    /// generation is a channel on a transport the pool has already replaced.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Intermediary hops standing between this machine and the target.
    pub fn hops(&self) -> usize {
        self.hops
    }

    /// The display form the connection was dialed as.
    pub fn host(&self) -> &str {
        &self.slot.host
    }

    /// The session itself, for the seams that need no handle: a jump's
    /// `open_stream`, a subsystem claim, a volume built over either.
    pub fn session(&self) -> &Arc<dyn EstablishedSession> {
        &self.session
    }

    /// The pooled connection's own runner, so a script or a file layer opens on
    /// the dial this pool already paid for. Borrowed from the lease, which is how
    /// long the connection is this caller's. Go's `Client.SSH` (client.go:168).
    pub fn runner(&self) -> Result<SshRunner<'_, HostKeyHandler>, PoolError> {
        match self.session.ssh() {
            Some(handle) => Ok(SshRunner::new(handle)),
            None => Err(PoolError::NoHandle {
                host: self.slot.host.clone(),
            }),
        }
    }

    /// Quarantines this connection so the next acquire re-dials. Whoever opened
    /// a channel is the only one who learns it would not open, which is why the
    /// pool cannot decide this on the holder's behalf.
    /// Go: client.go:472 watch returning `watchConnLost`, then teardownConn.
    pub fn mark_dead(&self) {
        let mut state = self.slot.state.lock().expect("pool state");
        // A lease from a superseded connection must not quarantine the one that
        // replaced it, or one lost socket would loop the pool forever.
        if state.generation == self.generation {
            state.dead = true;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.slot.state.lock().expect("pool state");
        // The same generation rule as `mark_dead`: a holder of a connection the
        // pool already replaced owes nothing to the one standing in its place.
        if state.generation != self.generation {
            return;
        }
        state.refs = state.refs.saturating_sub(1);
        if state.refs == 0 {
            state.idle_at = Some(self.slot.clock.unix_millis());
        }
    }
}

impl Pool {
    /// A pool dialing through `connector` and verifying keys with `host_keys`,
    /// on the dial default and the [`DEFAULT_IDLE`] linger.
    pub fn new(connector: Arc<dyn Connector>, host_keys: HostKeyPolicy) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        Self {
            connector,
            host_keys,
            dial_timeout: crate::dial::DEFAULT_DIAL_TIMEOUT,
            idle: DEFAULT_IDLE,
            clock,
            closed: AtomicBool::new(false),
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Overrides the per-dial bound. A dial already in flight is not
    /// interruptible by a caller, so this is what bounds the wait it causes.
    pub fn with_dial_timeout(mut self, timeout: Duration) -> Self {
        self.dial_timeout = timeout;
        self
    }

    /// Overrides how long an unheld connection lingers. Zero gives Go's
    /// `dropLink`: the next sweep closes it.
    pub fn with_idle(mut self, idle: Duration) -> Self {
        self.idle = idle;
        self
    }

    /// Substitutes the clock the linger is measured against, which is how the
    /// eviction boundary is tested instead of waited on.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// How many connections this pool holds, idle or in use. A slot whose caller
    /// stopped waiting before the dial landed is not one of them, so this counts
    /// transports rather than table rows.
    pub fn len(&self) -> usize {
        let Ok(table) = self.entries.lock() else {
            return 0;
        };
        table
            .values()
            .filter(|slot| {
                slot.state
                    .lock()
                    .map(|state| state.chain.is_some())
                    .unwrap_or(false)
            })
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Takes host's connection, dialling only when no holder already has one.
    /// `cancel` bounds this wait and never the connection it may produce: an
    /// established link belongs to the pool, not to the caller that dialed it.
    // Go: attach/attach.go:270 Pool.Attach, the link half.
    pub async fn acquire(
        &self,
        host: &ResolvedHost,
        jumps: &[ResolvedHost],
        auth: &AuthOptions,
        cancel: &Cancel,
    ) -> Result<Lease, PoolError> {
        let label = host.label();
        if self.is_closed() {
            return Err(PoolError::Closed { host: label });
        }
        self.flush().await;
        let key = identity(host, jumps, auth);
        let slot = self.slot_for(&key, &label);
        loop {
            if cancel.is_cancelled() {
                return Err(PoolError::Cancelled { host: label });
            }
            let mut notifier = slot.changes.subscribe();
            if let Some(lease) = hold(&slot) {
                return Ok(lease);
            }
            match claim(&slot) {
                Claim::Dial { reaped } => {
                    if let Some(chain) = reaped {
                        chain.close().await;
                    }
                    return self.dial(&key, &slot, host, jumps, auth).await;
                }
                Claim::Failed(source) => {
                    return Err(PoolError::Dial {
                        host: label,
                        source: Box::new(source),
                    });
                }
                Claim::Wait | Claim::Again => {}
            }
            tokio::select! {
                biased;
                () = cancel.wait() => return Err(PoolError::Cancelled { host: label }),
                _ = notifier.changed() => {}
            }
        }
    }

    /// Closes every connection whose holder count reached zero `idle` ago and
    /// every quarantined one nobody holds. Run ahead of each acquire, so an idle
    /// connection costs no timer task and no wake-up.
    pub async fn flush(&self) -> usize {
        let now = self.clock.unix_millis();
        let idle = i64::try_from(self.idle.as_millis()).unwrap_or(i64::MAX);
        let keys: Vec<String> = self
            .entries
            .lock()
            .map(|table| table.keys().cloned().collect())
            .unwrap_or_default();
        let mut reaped = Vec::new();
        for key in keys {
            let Some(slot) = self.lookup(&key) else {
                continue;
            };
            let chain = {
                let mut state = slot.state.lock().expect("pool state");
                let lingers = state.idle_at.is_none_or(|at| now - at < idle);
                if state.dialing
                    || state.refs > 0
                    || state.chain.is_none()
                    || (!state.dead && lingers)
                {
                    continue;
                }
                state.chain.take()
            };
            if let Some(chain) = chain {
                self.forget(&key, &slot);
                reaped.push(chain);
            }
        }
        let closed = reaped.len();
        for chain in reaped {
            chain.close().await;
        }
        closed
    }

    /// Tears every connection down and refuses the next acquire. Holders keep the
    /// session they took, and their channels end with the transport.
    // Go: attach/attach.go:307 Pool.Close.
    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let drained: Vec<Arc<Slot>> = self
            .entries
            .lock()
            .map(|mut table| table.drain().map(|(_, slot)| slot).collect())
            .unwrap_or_default();
        let mut chains = Vec::new();
        for slot in drained {
            if let Some(chain) = slot.state.lock().expect("pool state").chain.take() {
                chains.push(chain);
            }
        }
        for chain in chains {
            chain.close().await;
        }
    }

    /// The slot for one identity, created on first use, so callers asking at once
    /// find the same one and only the first of them dials.
    fn slot_for(&self, key: &str, label: &str) -> Arc<Slot> {
        if let Some(slot) = self.lookup(key) {
            return slot;
        }
        let created = Arc::new(Slot::new(label, Arc::clone(&self.clock)));
        match self.entries.lock() {
            Ok(mut table) => Arc::clone(table.entry(key.to_string()).or_insert(created)),
            // A poisoned table would otherwise be a pool that dials every time.
            Err(_) => created,
        }
    }

    fn lookup(&self, key: &str) -> Option<Arc<Slot>> {
        self.entries
            .lock()
            .ok()
            .and_then(|table| table.get(key).cloned())
    }

    /// Detaches a slot, which is what keeps a failure retryable.
    // Go: attach/attach.go:343 dial's `fail`, :415 forgetLink.
    fn forget(&self, key: &str, slot: &Arc<Slot>) {
        if let Ok(mut table) = self.entries.lock()
            && table.get(key).is_some_and(|held| Arc::ptr_eq(held, slot))
        {
            table.remove(key);
        }
    }

    /// Produces the connection every waiter on this slot is blocked for.
    async fn dial(
        &self,
        key: &str,
        slot: &Arc<Slot>,
        host: &ResolvedHost,
        jumps: &[ResolvedHost],
        auth: &AuthOptions,
    ) -> Result<Lease, PoolError> {
        let mut dialed = Dialing::new(slot);
        let outcome = dial_ssh(
            self.connector.as_ref(),
            host,
            jumps,
            auth,
            &self.host_keys,
            self.dial_timeout,
        )
        .await;
        let chain = match outcome {
            Ok(chain) => chain,
            Err(source) => {
                {
                    slot.state.lock().expect("pool state").failed = Some(Arc::new(source.clone()));
                }
                dialed.release();
                slot.bump();
                self.forget(key, slot);
                return Err(PoolError::Dial {
                    host: slot.host.clone(),
                    source: Box::new(source),
                });
            }
        };
        if self.is_closed() {
            chain.close().await;
            return Err(PoolError::Closed {
                host: slot.host.clone(),
            });
        }
        let held = {
            let mut state = slot.state.lock().expect("pool state");
            state.generation += 1;
            state.chain = Some(chain);
            state.dialing = false;
            state.dead = false;
            state.failed = None;
            state.refs = 1;
            state.idle_at = None;
            let chain = state.chain.as_ref().expect("chain was just installed");
            Lease {
                slot: Arc::clone(slot),
                session: chain.target.clone(),
                generation: state.generation,
                hops: chain.hops().len(),
            }
        };
        dialed.owed = false;
        slot.bump();
        Ok(held)
    }
}

/// One holder's claim on a live connection, or `None` when nothing is live.
fn hold(slot: &Arc<Slot>) -> Option<Lease> {
    let mut state = slot.state.lock().expect("pool state");
    if state.dead || state.dialing {
        return None;
    }
    let chain = state.chain.as_ref()?;
    let (target, hops) = (chain.target.clone(), chain.hops().len());
    if session_closed(&target) {
        return None;
    }
    state.refs += 1;
    state.idle_at = None;
    Some(Lease {
        slot: Arc::clone(slot),
        session: target,
        generation: state.generation,
        hops,
    })
}

/// Decides whether this caller must dial. A dead connection is taken by the same
/// claim, so the caller that reaps is the one that replaces it.
fn claim(slot: &Arc<Slot>) -> Claim {
    let mut state = slot.state.lock().expect("pool state");
    if let Some(source) = &state.failed {
        return Claim::Failed((**source).clone());
    }
    if state.dialing {
        return Claim::Wait;
    }
    let quarantined = match state.chain.as_ref() {
        None => {
            state.dialing = true;
            return Claim::Dial { reaped: None };
        }
        Some(chain) => state.dead || session_closed(&chain.target),
    };
    if !quarantined {
        // Someone else took the live connection between the look and the claim.
        return Claim::Again;
    }
    let reaped = state.chain.take();
    state.dialing = true;
    Claim::Dial { reaped }
}

/// Whether the transport behind a session is known to be over. A handle under
/// lock is carrying a channel right now, which proves the opposite well enough.
fn session_closed(session: &Arc<dyn EstablishedSession>) -> bool {
    match session.ssh() {
        Some(handle) => handle
            .try_lock()
            .map(|guard| guard.is_closed())
            .unwrap_or(false),
        None => false,
    }
}

/// What makes two attaches share a connection: the ordered hop identities, the
/// target's, and the credential selectors each was authenticated with. The book
/// name is absent on purpose — two rows naming one machine are one connection —
/// while two rows naming it with different identity files are two, because those
/// are two accounts on the far side.
fn identity(host: &ResolvedHost, jumps: &[ResolvedHost], auth: &AuthOptions) -> String {
    let mut parts: Vec<String> = jumps.iter().map(hop_identity).collect();
    parts.push(hop_identity(host));
    parts.push(if auth.disable_agent() {
        "no-agent".to_string()
    } else {
        "agent".to_string()
    });
    parts.join(&PART_SEP.to_string())
}

fn hop_identity(host: &ResolvedHost) -> String {
    let keys = match host.identity_files.is_empty() {
        true => host.identity_file.clone(),
        false => host.identity_files.join(","),
    };
    let identity = match (host.identity_file_none, host.identities_only) {
        (true, true) => "none+only",
        (true, false) => "none",
        (false, true) => "only",
        (false, false) => "default",
    };
    [
        host.user.as_str(),
        &host.addr(),
        &keys,
        &host.password_env,
        &host.passphrase_env,
        identity,
    ]
    .join(&FIELD_SEP.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap::SleepFuture;
    use crate::dial::{CloseFuture, ConnectFuture, HopTransport, OpenStreamFuture};
    use std::sync::atomic::{AtomicI64, AtomicUsize};

    /// A connector that counts its dials, can refuse the first few, and can hold
    /// a dial open long enough for a second caller to arrive during it.
    struct Doubles {
        dials: AtomicUsize,
        closes: Arc<AtomicUsize>,
        fail_first: usize,
        hang: Duration,
    }

    impl Doubles {
        fn working() -> Arc<Self> {
            Self::new(0, Duration::ZERO)
        }

        fn new(fail_first: usize, hang: Duration) -> Arc<Self> {
            Arc::new(Self {
                dials: AtomicUsize::new(0),
                closes: Arc::new(AtomicUsize::new(0)),
                fail_first,
                hang,
            })
        }

        fn calls(&self) -> usize {
            self.dials.load(Ordering::SeqCst)
        }

        fn closed(&self) -> usize {
            self.closes.load(Ordering::SeqCst)
        }
    }

    struct DoubleSession {
        closes: Arc<AtomicUsize>,
    }

    impl EstablishedSession for DoubleSession {
        fn open_stream<'a>(&'a self, _address: &'a str) -> OpenStreamFuture<'a> {
            Box::pin(async {
                Err(DialError::Connect {
                    host: String::new(),
                    message: "this double opens no stream".to_string(),
                })
            })
        }

        // No `ssh` override: a double has no russh handle to lend, so the
        // pool's liveness read stays on the branch a real server cannot reach.
        fn close<'a>(&'a self) -> CloseFuture<'a> {
            let closes = Arc::clone(&self.closes);
            Box::pin(async move {
                closes.fetch_add(1, Ordering::SeqCst);
            })
        }
    }

    impl Connector for Doubles {
        fn connect<'a>(
            &'a self,
            _transport: HopTransport<'a>,
            _host: &'a ResolvedHost,
            _auth: &'a AuthOptions,
            _host_keys: &'a HostKeyPolicy,
            _timeout: Duration,
        ) -> ConnectFuture<'a> {
            let index = self.dials.fetch_add(1, Ordering::SeqCst);
            let refuses = index < self.fail_first;
            let closes = Arc::clone(&self.closes);
            let hang = self.hang;
            Box::pin(async move {
                if !hang.is_zero() {
                    tokio::time::sleep(hang).await;
                }
                if refuses {
                    return Err(DialError::Connect {
                        host: "double".to_string(),
                        message: "the double refuses this dial".to_string(),
                    });
                }
                Ok(Arc::new(DoubleSession { closes }) as Arc<dyn EstablishedSession>)
            })
        }
    }

    /// The clock the linger is judged against, so eviction is tested at its
    /// boundary rather than by waiting for it.
    struct FakeClock {
        now: AtomicI64,
    }

    impl FakeClock {
        fn at(millis: i64) -> Arc<Self> {
            Arc::new(Self {
                now: AtomicI64::new(millis),
            })
        }

        fn advance(&self, millis: i64) {
            self.now.fetch_add(millis, Ordering::SeqCst);
        }
    }

    impl Clock for FakeClock {
        fn unix_millis(&self) -> i64 {
            self.now.load(Ordering::SeqCst)
        }

        fn sleep<'a>(&'a self, _for_how_long: Duration) -> SleepFuture<'a> {
            Box::pin(async {})
        }
    }

    const IDLE: Duration = Duration::from_secs(60);
    const LABEL: &str = "me@127.0.0.1:2222";

    fn host(name: &str) -> ResolvedHost {
        ResolvedHost {
            name: name.to_string(),
            host_name: "127.0.0.1".to_string(),
            port: 2222,
            user: "me".to_string(),
            ..ResolvedHost::default()
        }
    }

    fn idle_pool(doubles: Arc<dyn Connector>, clock: Arc<FakeClock>) -> Pool {
        Pool::new(doubles, HostKeyPolicy::new())
            .with_idle(IDLE)
            .with_clock(clock)
    }

    #[tokio::test]
    async fn a_second_attach_takes_the_connection_the_first_dialed() {
        let doubles = Doubles::working();
        let pool = Pool::new(
            Arc::clone(&doubles) as Arc<dyn Connector>,
            HostKeyPolicy::new(),
        );
        let cancel = Cancel::new();
        let first = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("first attach");
        let second = pool
            .acquire(&host("alias"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("second attach");
        assert_eq!(doubles.calls(), 1, "the second attach reused the dial");
        assert_eq!(pool.len(), 1, "one machine is one pooled connection");
        assert_eq!(first.generation(), second.generation());
        assert!(
            Arc::ptr_eq(first.session(), second.session()),
            "both leases stand on one session"
        );
        pool.close().await;
        assert_eq!(doubles.closed(), 1, "the pool closed it once");
    }

    #[tokio::test]
    async fn callers_asking_while_a_dial_is_in_flight_share_its_result() {
        let doubles = Doubles::new(0, Duration::from_millis(50));
        let pool = Arc::new(Pool::new(
            Arc::clone(&doubles) as Arc<dyn Connector>,
            HostKeyPolicy::new(),
        ));
        let cancel = Cancel::new();
        let target = host("lab");
        let auth = AuthOptions::default();
        let (first, second) = tokio::join!(
            pool.acquire(&target, &[], &auth, &cancel),
            pool.acquire(&target, &[], &auth, &cancel)
        );
        let first = first.expect("the dialer attached");
        let second = second.expect("the waiter took the same connection");
        assert_eq!(doubles.calls(), 1, "one dial served two callers");
        assert!(Arc::ptr_eq(first.session(), second.session()));
        pool.close().await;
    }

    #[tokio::test]
    async fn a_different_credential_is_a_different_connection() {
        // Two accounts on one sshd are not one connection, however alike the
        // addresses look; the credential selectors are in the identity for that.
        let doubles = Doubles::working();
        let pool = Pool::new(
            Arc::clone(&doubles) as Arc<dyn Connector>,
            HostKeyPolicy::new(),
        );
        let cancel = Cancel::new();
        let keyed = ResolvedHost {
            identity_file: "/home/me/.ssh/id_deploy".to_string(),
            ..host("lab")
        };
        pool.acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("plain attach");
        pool.acquire(&keyed, &[], &AuthOptions::default(), &cancel)
            .await
            .expect("keyed attach");
        assert_eq!(doubles.calls(), 2, "distinct identities dial separately");
        assert_eq!(pool.len(), 2);
        pool.close().await;
    }

    #[tokio::test]
    async fn a_failed_dial_answers_the_waiters_and_is_not_cached() {
        let doubles = Doubles::new(1, Duration::from_millis(50));
        let pool = Arc::new(Pool::new(
            Arc::clone(&doubles) as Arc<dyn Connector>,
            HostKeyPolicy::new(),
        ));
        let cancel = Cancel::new();
        let target = host("lab");
        let auth = AuthOptions::default();
        let (first, second) = tokio::join!(
            pool.acquire(&target, &[], &auth, &cancel),
            pool.acquire(&target, &[], &auth, &cancel)
        );
        for answer in [first, second] {
            let error = answer.expect_err("a refused dial reaches both callers");
            assert!(
                matches!(&error, PoolError::Dial { source, .. }
                    if matches!(**source, DialError::Connect { .. })),
                "the dial's own class must travel: {error:?}"
            );
        }
        assert_eq!(doubles.calls(), 1, "one dial answered both waits");
        assert!(pool.is_empty(), "a failed link leaves the table to retry");
        let retry = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("the next attach asks again");
        assert_eq!(doubles.calls(), 2);
        assert_eq!(pool.len(), 1);
        drop(retry);
        pool.close().await;
    }

    #[tokio::test]
    async fn a_cancelled_waiter_never_forces_a_second_dial() {
        let doubles = Doubles::new(0, Duration::from_millis(60));
        let pool = Arc::new(Pool::new(
            Arc::clone(&doubles) as Arc<dyn Connector>,
            HostKeyPolicy::new(),
        ));
        let dialer = {
            let pool = Arc::clone(&pool);
            let cancel = Cancel::new();
            tokio::spawn(async move {
                pool.acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(doubles.calls(), 1, "the dial is in flight");
        let waiter = Cancel::new();
        waiter.cancel();
        let waiting = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &waiter)
            .await
            .expect_err("a cancelled attach says so");
        assert!(
            matches!(&waiting, PoolError::Cancelled { host } if host.as_str() == LABEL),
            "{waiting:?}"
        );
        dialer
            .await
            .expect("the dialer ran")
            .expect("the caller that dialed keeps what it produced");
        assert_eq!(doubles.calls(), 1, "the abandoned wait did not re-dial");
        pool.close().await;
    }

    #[tokio::test]
    async fn an_unheld_connection_closes_at_the_linger_boundary() {
        let doubles = Doubles::working();
        let clock = FakeClock::at(1_000);
        let pool = idle_pool(
            Arc::clone(&doubles) as Arc<dyn Connector>,
            Arc::clone(&clock),
        );
        let cancel = Cancel::new();
        let lease = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("attach");
        drop(lease);
        // Held by nobody but inside the window: the connection stays pooled.
        clock.advance(59_000);
        assert_eq!(pool.flush().await, 0, "the linger has not elapsed");
        assert_eq!(pool.len(), 1);
        let reused = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("reuse inside the window");
        assert_eq!(doubles.calls(), 1, "a lingering connection is reused");
        drop(reused);
        clock.advance(IDLE.as_millis() as i64);
        assert_eq!(pool.flush().await, 1, "the elapsed linger closes it");
        assert_eq!(doubles.closed(), 1);
        assert!(pool.is_empty());
        pool.close().await;
    }

    #[tokio::test]
    async fn a_quarantined_entry_is_replaced_and_a_stale_lease_does_not_loop() {
        let doubles = Doubles::working();
        let pool = Pool::new(
            Arc::clone(&doubles) as Arc<dyn Connector>,
            HostKeyPolicy::new(),
        );
        let cancel = Cancel::new();
        let stale = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("first attach");
        stale.mark_dead();
        let replaced = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("the next acquire re-dials");
        assert_eq!(doubles.calls(), 2, "a dead connection is never handed out");
        assert_eq!(doubles.closed(), 1, "the corpse was torn down, not dropped");
        assert_eq!(replaced.generation(), stale.generation() + 1);
        // A second report from the superseded holder names an older generation,
        // so it cannot quarantine the connection that replaced it.
        stale.mark_dead();
        let again = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("the live connection still answers");
        assert_eq!(doubles.calls(), 2, "a stale lease does not loop the pool");
        assert_eq!(again.generation(), replaced.generation());
        pool.close().await;
    }

    #[tokio::test]
    async fn a_superseded_holder_leaves_the_live_connection_held() {
        let doubles = Doubles::working();
        let clock = FakeClock::at(1_000);
        let pool = idle_pool(
            Arc::clone(&doubles) as Arc<dyn Connector>,
            Arc::clone(&clock),
        );
        let cancel = Cancel::new();
        let stale = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("first attach");
        stale.mark_dead();
        let live = pool
            .acquire(&host("lab"), &[], &AuthOptions::default(), &cancel)
            .await
            .expect("the quarantine is replaced");
        drop(stale);
        clock.advance(IDLE.as_millis() as i64);
        assert_eq!(
            pool.flush().await,
            0,
            "the older holder owes nothing to the newer one"
        );
        assert_eq!(pool.len(), 1);
        drop(live);
        pool.close().await;
    }
}
