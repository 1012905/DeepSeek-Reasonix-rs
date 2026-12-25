//! The supervised lifecycle against doubles, so the loop's points are asserted as an
//! ordered trace rather than counted after the fact: the first answer, the reconnect on
//! its attempt-indexed backoff, the arms that stop instead of looping, and where the
//! `forward::Set` is attached, detached and closed. Go drives the same loop against its
//! in-process server (`reconnect_test.go`); no test here opens a socket.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_remote::auth::AuthOptions;
use reasonix_remote::backoff::{BackoffPolicy, Jitter};
use reasonix_remote::bootstrap::{Clock, SleepFuture};
use reasonix_remote::dial::{
    CloseFuture, ConnectFuture, EstablishedSession, HopTransport, LostFuture, OpenStreamFuture,
};
use reasonix_remote::error::{
    AuthError, DialError, HostKeyError, HostKeyMismatch, KnownHostLocation, LifecycleExit,
};
use reasonix_remote::exec::Cancel;
use reasonix_remote::forward::{
    AcceptFuture, Direction, ForwardError, ListenFuture, RemoteListener, Set, Spec,
};
use reasonix_remote::host::ResolvedHost;
use reasonix_remote::keepalive::KeepalivePolicy;
use reasonix_remote::knownhosts::HostKeyPolicy;
use reasonix_remote::supervise::{Cause, Publisher, Status, StatusEvent, Supervisor};
use tokio::sync::watch;

const SECOND: Duration = Duration::from_secs(1);
/// Long enough that a probe tick answers at once and short enough that no wall-clock
/// timer is waited on: every backoff ceiling the rigs use is above it.
const PROBE: Duration = Duration::from_micros(500);
/// A backoff ceiling is at least the policy's initial second, so the clock answers a
/// probe tick at once and holds only a reconnect wait for the test to release.
const HOLD: Duration = SECOND;
const LABEL: &str = "me@127.0.0.1:2222";

/// A `-R` rule, because it is the direction that binds nothing locally: a `-L` forward
/// would need a socket, which no test in this file may open.
fn remote_rule() -> Spec {
    Spec {
        name: String::new(),
        direction: Direction::Remote,
        bind: "127.0.0.1:9090".to_string(),
        target: "localhost:8080".to_string(),
    }
}

fn host(name: &str) -> ResolvedHost {
    ResolvedHost {
        name: name.to_string(),
        host_name: "127.0.0.1".to_string(),
        port: 2222,
        user: "me".to_string(),
        ..ResolvedHost::default()
    }
}

/// What the loop did, in the order it did it.
#[derive(Clone, Default)]
struct Trace {
    steps: Arc<Mutex<Vec<String>>>,
}

impl Trace {
    fn push(&self, step: &str) {
        self.steps.lock().expect("trace").push(step.to_string());
    }

    fn got(&self) -> Vec<String> {
        self.steps.lock().expect("trace").clone()
    }
}

/// One established link, which the test can end and can make unable to carry a `-R`
/// listener. `Trace` ordering is what proves the loop's teardown points.
struct Link {
    trace: Trace,
    closes: Arc<AtomicUsize>,
    gone: watch::Sender<bool>,
    unbindable: bool,
}

impl Link {
    fn new(trace: Trace, unbindable: bool) -> Arc<Self> {
        let (gone, _) = watch::channel(false);
        Arc::new(Self {
            trace,
            closes: Arc::new(AtomicUsize::new(0)),
            gone,
            unbindable,
        })
    }

    /// The transport's own end, which is what a server restart looks like to Go's
    /// `cl.Wait()` (client.go:501).
    fn end(&self) {
        let _ = self.gone.send(true);
    }
}

impl EstablishedSession for Link {
    fn open_stream<'a>(&'a self, address: &'a str) -> OpenStreamFuture<'a> {
        Box::pin(async move {
            Err(DialError::Connect {
                host: address.to_string(),
                message: "this double opens no stream".to_string(),
            })
        })
    }

    fn close<'a>(&'a self) -> CloseFuture<'a> {
        let trace = self.trace.clone();
        let closes = Arc::clone(&self.closes);
        Box::pin(async move {
            trace.push("session-close");
            closes.fetch_add(1, Ordering::SeqCst);
        })
    }

    fn listen_remote<'a>(&'a self, bind: &'a str) -> ListenFuture<'a> {
        let trace = self.trace.clone();
        let bind = bind.to_string();
        let unbindable = self.unbindable;
        Box::pin(async move {
            if unbindable {
                return Err(ForwardError::RemoteUnsupported { addr: bind });
            }
            trace.push("remote-listen");
            Ok(Arc::new(FakeListener { trace }) as Arc<dyn RemoteListener>)
        })
    }

    fn lost<'a>(&'a self) -> LostFuture<'a> {
        let mut gone = self.gone.subscribe();
        Box::pin(async move {
            let _ = gone.wait_for(|dropped| *dropped).await;
        })
    }
}

/// A far-side listener that answers what `Set` needs and never touches a socket: the
/// accept loop ends at once, so a detach cannot hang waiting on it.
struct FakeListener {
    trace: Trace,
}

impl RemoteListener for FakeListener {
    fn addr(&self) -> String {
        "127.0.0.1:9090".to_string()
    }

    fn accept(&self) -> AcceptFuture<'_> {
        Box::pin(async { None })
    }

    fn close(&self) -> CloseFuture<'_> {
        let trace = self.trace.clone();
        Box::pin(async move { trace.push("remote-close") })
    }
}

/// What the next dial answers with.
enum Outcome {
    Live,
    Refuse(DialError),
    /// A dial still in flight when the test moved on, i.e. the case Go's cancellable
    /// `dialSSH` does not have to answer and this transport must.
    Hangs,
}

/// The transport fake: a script of dial answers plus the counters the loop cannot fake.
struct Transport {
    trace: Trace,
    dials: Arc<AtomicUsize>,
    answers: Mutex<VecDeque<Outcome>>,
    links: Arc<Mutex<Vec<Arc<Link>>>>,
    release: watch::Sender<u64>,
    unbindable: bool,
}

impl Transport {
    fn answering(answers: Vec<Outcome>) -> Arc<Self> {
        Self::with_options(answers, false)
    }

    fn with_options(answers: Vec<Outcome>, unbindable: bool) -> Arc<Self> {
        let (release, _) = watch::channel(0u64);
        Arc::new(Self {
            trace: Trace::default(),
            dials: Arc::new(AtomicUsize::new(0)),
            answers: Mutex::new(answers.into()),
            links: Arc::new(Mutex::new(Vec::new())),
            release,
            unbindable,
        })
    }

    fn calls(&self) -> usize {
        self.dials.load(Ordering::SeqCst)
    }

    fn trace(&self) -> Trace {
        self.trace.clone()
    }

    /// The link the given dial produced, so a test can end it.
    fn link(&self, index: usize) -> Arc<Link> {
        Arc::clone(
            self.links
                .lock()
                .expect("links")
                .get(index)
                .unwrap_or_else(|| panic!("dial {index} produced no link")),
        )
    }
    /// Frees every dial left hanging.
    fn release(&self) {
        self.release.send_modify(|round| *round += 1);
    }
}

impl reasonix_remote::dial::Connector for Transport {
    fn connect<'a>(
        &'a self,
        _transport: HopTransport<'a>,
        _host: &'a ResolvedHost,
        _auth: &'a AuthOptions,
        _host_keys: &'a HostKeyPolicy,
        _timeout: Duration,
    ) -> ConnectFuture<'a> {
        let count = self.dials.fetch_add(1, Ordering::SeqCst);
        self.trace.push(&format!("dial-{count}"));
        let answer = self
            .answers
            .lock()
            .expect("answers")
            .pop_front()
            .unwrap_or(Outcome::Live);
        let trace = self.trace.clone();
        let mut released = self.release.subscribe();
        let links = Arc::clone(&self.links);
        let unbindable = self.unbindable;
        // Each produced link is recorded as it is handed over, which is how a test
        // ends one later without downcasting the trait object the loop holds.
        let established = {
            let trace = trace.clone();
            move || -> Arc<dyn EstablishedSession> {
                let link = Link::new(trace.clone(), unbindable);
                links.lock().expect("links").push(Arc::clone(&link));
                link
            }
        };
        Box::pin(async move {
            match answer {
                Outcome::Refuse(source) => Err(source),
                // `dial_ssh` wraps a jump hop's refusal in its own `Jump` identity, so
                // the double answers with what the connector would.
                Outcome::Hangs => {
                    let round = *released.borrow_and_update();
                    let _ = released.wait_for(|now| *now > round).await;
                    trace.push("dial-landed");
                    Ok(established())
                }
                Outcome::Live => Ok(established()),
            }
        })
    }
}

/// The clock the loop measures on: a probe tick answers at once, and a backoff ceiling
/// is held until the test releases it, which is how the wait is asserted rather than
/// slept through.
struct Pacer {
    asked: Arc<Mutex<Vec<Duration>>>,
    armed: watch::Sender<usize>,
    released: watch::Sender<u64>,
    millis: Arc<AtomicUsize>,
}

impl Pacer {
    fn new() -> Arc<Self> {
        let (armed, _) = watch::channel(0usize);
        let (released, _) = watch::channel(0u64);
        Arc::new(Self {
            asked: Arc::new(Mutex::new(Vec::new())),
            armed,
            released,
            millis: Arc::new(AtomicUsize::new(1_700_000_000)),
        })
    }

    /// Waits until `count` backoff sleeps have been requested.
    async fn armed(&self, count: usize) {
        let mut watching = self.armed.subscribe();
        tokio::time::timeout(5 * SECOND, watching.wait_for(|n| *n >= count))
            .await
            .expect("the supervisor never consulted the backoff")
            .expect("the arm counter stays published");
    }

    /// Releases every held backoff sleep.
    fn release(&self) {
        self.released.send_modify(|round| *round += 1);
    }

    /// The ceilings the loop asked to sleep on, in order.
    fn held(&self) -> Vec<Duration> {
        self.asked
            .lock()
            .expect("asked")
            .iter()
            .copied()
            .filter(|for_how_long| *for_how_long >= HOLD)
            .collect()
    }
}

impl Clock for Pacer {
    fn unix_millis(&self) -> i64 {
        i64::try_from(self.millis.fetch_add(1, Ordering::SeqCst)).expect("a test millisecond")
    }

    fn sleep<'a>(&'a self, for_how_long: Duration) -> SleepFuture<'a> {
        let mut asked = self.asked.lock().expect("asked");
        asked.push(for_how_long);
        let count = asked.iter().filter(|held| **held >= HOLD).count();
        drop(asked);
        self.armed.send_replace(count);
        let mut released = self.released.subscribe();
        Box::pin(async move {
            if for_how_long < HOLD {
                return;
            }
            let round = *released.borrow_and_update();
            let _ = released.wait_for(|now| *now > round).await;
        })
    }
}

/// The status machine, collected as Go's hub collects it (`status.go:41`).
#[derive(Clone, Default)]
struct Seen {
    events: Arc<Mutex<Vec<StatusEvent>>>,
    count: watch::Sender<usize>,
}

impl Seen {
    fn new() -> Arc<Self> {
        let (count, _) = watch::channel(0usize);
        Arc::new(Self {
            events: Arc::new(Mutex::new(Vec::new())),
            count,
        })
    }

    fn publisher(self: &Arc<Self>) -> Publisher {
        let events = Arc::clone(&self.events);
        let count = self.count.clone();
        Arc::new(move |event: &StatusEvent| {
            events.lock().expect("events").push(event.clone());
            count.send_modify(|published| *published += 1);
        })
    }

    fn statuses(&self) -> Vec<Status> {
        self.events
            .lock()
            .expect("events")
            .iter()
            .map(|event| event.status)
            .collect()
    }

    fn causes(&self) -> Vec<Option<Cause>> {
        self.events
            .lock()
            .expect("events")
            .iter()
            .map(|event| event.cause.clone())
            .collect()
    }

    async fn waits_for(&self, count: usize) {
        let mut watching = self.count.subscribe();
        tokio::time::timeout(5 * SECOND, watching.wait_for(|n| *n >= count))
            .await
            .expect("the supervisor stopped publishing")
            .expect("the publish counter stays published");
    }
}

/// Full jitter spans `[0, ceiling]`; the top of that range is the draw that makes a
/// reconnect wait exactly its attempt's ceiling, so the clock can hold it and the
/// assertion reads the attempt index rather than one random sample of it.
struct Ceiling;

impl Jitter for Ceiling {
    fn draw(&self, ceiling: u64) -> u64 {
        ceiling
    }
}

/// The loop under test: one transport, one registry, one status collector.
struct Rig {
    transport: Arc<Transport>,
    clock: Arc<Pacer>,
    seen: Arc<Seen>,
    supervisor: Arc<Supervisor>,
    caller: Cancel,
}

fn rig(answers: Vec<Outcome>) -> Rig {
    rig_with(answers, Vec::new(), Set::new(None), false)
}

fn rig_with(
    answers: Vec<Outcome>,
    jumps: Vec<ResolvedHost>,
    forwards: Set,
    unbindable: bool,
) -> Rig {
    let transport = Transport::with_options(answers, unbindable);
    let clock = Pacer::new();
    let seen = Seen::new();
    let supervisor = Arc::new(
        Supervisor::new(
            Arc::clone(&transport) as Arc<dyn reasonix_remote::dial::Connector>,
            host("lab"),
            jumps,
            AuthOptions::default(),
            HostKeyPolicy::new(),
            forwards,
        )
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>)
        .with_jitter(Arc::new(Ceiling))
        .with_publisher(seen.publisher())
        // Probing off: these lifecycle tests end a link through the transport's own
        // report, which is the arm `keepalive.rs` covers on its own.
        .with_keepalive(KeepalivePolicy {
            interval: Some(Duration::ZERO),
            max_misses: Some(1),
            timeout: Some(PROBE),
        })
        .with_backoff(BackoffPolicy {
            initial: SECOND,
            factor: 2.0,
            max: Duration::from_secs(8),
        }),
    );
    Rig {
        transport,
        clock,
        seen,
        supervisor,
        caller: Cancel::new(),
    }
}

/// A connect answers the caller, and the status machine says connecting then connected
/// — Go's `Start`/`supervise` pair at client.go:364 and :422-467.
#[tokio::test]
async fn a_live_link_answers_the_caller_and_publishes_connecting_then_connected() {
    let rig = rig(vec![Outcome::Live]);
    rig.supervisor
        .start(&rig.caller)
        .await
        .expect("the first connect answers");
    assert_eq!(
        rig.seen.statuses(),
        vec![Status::Connecting, Status::Connected]
    );
    assert_eq!(rig.transport.calls(), 1);
    assert_eq!(
        rig.supervisor.generation(),
        1,
        "Go's installConn bump (:563)"
    );
    assert!(rig.supervisor.session().is_some());
    rig.supervisor.close().await;
    assert!(rig.supervisor.session().is_none(), "the link is released");
}

/// The three points Go attaches, detaches and closes the registry at are three points
/// here, in that order (client.go:464, :473, :404), and a re-attach follows the teardown
/// rather than preceding it.
#[tokio::test]
async fn the_registry_is_attached_before_the_link_closes_and_detached_before_it() {
    let forwards = Set::new(None);
    forwards
        .add(remote_rule())
        .await
        .expect("registered unattached");
    let rig = rig_with(
        vec![Outcome::Live, Outcome::Live],
        Vec::new(),
        forwards,
        false,
    );
    rig.supervisor.start(&rig.caller).await.expect("connected");
    let trace = rig.transport.trace();
    assert_eq!(trace.got(), vec!["dial-0", "remote-listen"]);

    rig.transport.link(0).end();
    rig.clock.armed(1).await;
    rig.clock.release();
    rig.seen.waits_for(4).await;
    assert_eq!(
        trace.got(),
        vec![
            "dial-0",
            "remote-listen",
            "remote-close",
            "session-close",
            "dial-1",
            "remote-listen"
        ],
        "the forwards detach while the link is still open (:473 before :474)"
    );
    rig.supervisor.close().await;
    assert!(
        rig.supervisor.forwards().list().await.is_empty(),
        "Close releases the registry itself (:404)"
    );
}

/// A dropped link re-dials, and the wait it waits is the one its attempt index
/// specifies — Go's `:481` with `delay(attempt-1)` (`remote.go:187`).
#[tokio::test]
async fn a_dropped_link_re_dials_on_the_attempt_ceiling() {
    let rig = rig(vec![Outcome::Live, Outcome::Live]);
    rig.supervisor.start(&rig.caller).await.expect("connected");
    rig.transport.link(0).end();
    rig.clock.armed(1).await;
    assert_eq!(
        rig.clock.held(),
        vec![SECOND],
        "the first reconnect sleeps beneath delay(0)"
    );
    rig.clock.release();
    rig.seen.waits_for(4).await;
    assert_eq!(
        rig.seen.statuses(),
        vec![
            Status::Connecting,
            Status::Connected,
            Status::Reconnecting,
            Status::Connected
        ]
    );
    assert_eq!(rig.transport.calls(), 2);
    assert_eq!(rig.supervisor.generation(), 2);
    assert_eq!(
        rig.seen.causes()[2],
        None,
        "Go publishes Reconnecting with no error (:424)"
    );
    rig.supervisor.close().await;
}

/// The keepalive verdict is what ends the link here, not the transport's report: one
/// unanswered probe at a budget of one is Go's `watchConnLost` (client.go:523), and the
/// supervisor's answer to it is a redial.
#[tokio::test]
async fn a_probe_that_stops_answering_loops_the_link() {
    let transport = Transport::answering(vec![Outcome::Live, Outcome::Live]);
    let clock = Pacer::new();
    let seen = Seen::new();
    let supervisor = Arc::new(
        Supervisor::new(
            Arc::clone(&transport) as Arc<dyn reasonix_remote::dial::Connector>,
            host("lab"),
            Vec::new(),
            AuthOptions::default(),
            HostKeyPolicy::new(),
            Set::new(None),
        )
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>)
        .with_jitter(Arc::new(Ceiling))
        .with_publisher(seen.publisher())
        .with_keepalive(KeepalivePolicy {
            interval: Some(PROBE),
            max_misses: Some(1),
            timeout: Some(PROBE),
        })
        .with_backoff(BackoffPolicy {
            initial: SECOND,
            factor: 2.0,
            max: Duration::from_secs(8),
        }),
    );
    let caller = Cancel::new();
    supervisor.start(&caller).await.expect("connected");
    // The default seam answers a probe with `KeepaliveMiss::NoHandle`, which is a miss:
    // the link is alive, the session just lends nothing to ping.
    clock.armed(1).await;
    clock.release();
    seen.waits_for(4).await;
    assert!(
        seen.statuses().contains(&Status::Reconnecting),
        "{:?}",
        seen.statuses()
    );
    assert_eq!(transport.calls(), 2, "an unanswered probe re-dials");
    supervisor.close().await;
}

/// A first dial that fails on a transient error is reported and the owner returns: Go
/// stops rather than retrying in the background (client.go:447-453).
#[tokio::test]
async fn a_refused_first_dial_is_answered_to_the_caller_and_never_retried() {
    let rig = rig(vec![Outcome::Refuse(DialError::Timeout {
        host: LABEL.to_string(),
    })]);
    let error = rig
        .supervisor
        .start(&rig.caller)
        .await
        .expect_err("the first failure is the caller's answer");
    assert!(matches!(error, LifecycleExit::Failed { .. }), "{error:?}");
    assert_eq!(rig.transport.calls(), 1, "no silent background retry");
    assert_eq!(
        rig.seen.statuses(),
        vec![Status::Connecting, Status::Stopped]
    );
    assert_eq!(
        rig.seen.causes()[1],
        Some(Cause::Dial(DialError::Timeout {
            host: LABEL.to_string()
        })),
        "Stopped names the dial's own class"
    );
    assert_eq!(
        rig.clock.held(),
        Vec::new(),
        "a stopped loop never backs off"
    );
}

/// Auth failures stop wherever they happen in the loop, which is Go's unrecoverable arm
/// (client.go:441) and the reason a reconnect never re-prompts.
#[tokio::test]
async fn an_authentication_refusal_stops_rather_than_backing_off() {
    let refused = DialError::Auth {
        host: LABEL.to_string(),
        source: AuthError::AllRejected {
            host: LABEL.to_string(),
            remaining: vec!["password".to_string()],
        },
    };
    let rig = rig(vec![Outcome::Live, Outcome::Refuse(refused.clone())]);
    rig.supervisor.start(&rig.caller).await.expect("connected");
    rig.transport.link(0).end();
    rig.clock.armed(1).await;
    rig.clock.release();
    rig.seen.waits_for(4).await;
    assert_eq!(rig.transport.calls(), 2, "the refusal is not retried again");
    assert_eq!(rig.seen.statuses().last(), Some(&Status::Stopped));
    assert_eq!(
        rig.seen.causes().last().expect("stopped").as_ref(),
        Some(&Cause::Dial(refused)),
        "the dial's own class travels"
    );
    assert_eq!(rig.clock.held(), vec![SECOND], "one wait, then the stop");
}

/// A host-key failure two hops away is still a host-key failure: Go's `errors.Is` sees
/// through the jump wrap, so the decision is structural, never a wording match.
#[tokio::test]
async fn a_host_key_refusal_behind_a_jump_hop_still_stops_the_loop() {
    let refused = DialError::HostKey(HostKeyError::Mismatch(HostKeyMismatch {
        host: LABEL.to_string(),
        presented_fingerprint: "SHA256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
        locations: vec![KnownHostLocation {
            filename: "/home/me/.ssh/known_hosts".to_string(),
            line: 12,
        }],
    }));
    let rig = rig_with(
        vec![Outcome::Refuse(refused)],
        vec![host("jump1")],
        Set::new(None),
        false,
    );
    let error = rig
        .supervisor
        .start(&rig.caller)
        .await
        .expect_err("an unverifiable key is terminal");
    let LifecycleExit::Failed { source } = error else {
        panic!("a host-key refusal is a failure: {error:?}");
    };
    assert!(
        matches!(*source, DialError::Jump { index: 1, .. }),
        "the hop's identity is what the caller keeps: {source:?}"
    );
    assert_eq!(
        rig.transport.calls(),
        1,
        "no retry re-prompts a trust decision"
    );
    assert!(
        rig.clock.held().is_empty(),
        "an unrecoverable refusal costs no backoff"
    );
}

/// A revoked key is the one refusal this port stops on that the reference would retry
/// forever: Go's arm names only mismatch and rejected (client.go:441), and a redial
/// cannot answer a recorded revocation differently.
#[tokio::test]
async fn a_revoked_host_key_stops_here_although_the_reference_would_retry_it() {
    let rig = rig(vec![Outcome::Refuse(DialError::HostKey(
        HostKeyError::Revoked {
            host: LABEL.to_string(),
            locations: Vec::new(),
        },
    ))]);
    let error = rig
        .supervisor
        .start(&rig.caller)
        .await
        .expect_err("a revoked key is terminal");
    assert!(matches!(error, LifecycleExit::Failed { .. }), "{error:?}");
    assert_eq!(rig.transport.calls(), 1);
}

/// A forward that cannot bind degrades the link and leaves it up: Go publishes Degraded
/// with the attach error and still answers `Start` with nil (:464-469).
#[tokio::test]
async fn a_forward_that_cannot_bind_degrades_the_link_without_ending_it() {
    let forwards = Set::new(None);
    forwards
        .add(remote_rule())
        .await
        .expect("registered unattached");
    let rig = rig_with(vec![Outcome::Live], Vec::new(), forwards, true);
    rig.supervisor
        .start(&rig.caller)
        .await
        .expect("the link is usable even with the forward down");
    assert_eq!(
        rig.seen.statuses(),
        vec![Status::Connecting, Status::Degraded]
    );
    let cause = rig.seen.causes()[1]
        .clone()
        .expect("degraded names its cause");
    let Cause::Forwards(failures) = cause else {
        panic!("the attach failure is the cause: {cause:?}");
    };
    assert_eq!(
        failures,
        vec![ForwardError::RemoteUnsupported {
            addr: "127.0.0.1:9090".to_string()
        }],
        "the registry's own error, not a restatement of it"
    );
    assert!(
        !rig.supervisor.forwards().list().await[0].up,
        "the failed rule stays registered and down"
    );
    rig.supervisor.close().await;
}

/// `Close` is the release point, and it is synchronous: Go's `Client.Close` cancels,
/// joins the owner and closes the registry (client.go:387-406), and `attach.Pool` calls
/// it at the last reference (`attach.go:432`). Nothing here lingers for a sweep.
#[tokio::test]
async fn close_releases_the_link_on_the_spot_and_joins_the_owner() {
    let rig = rig(vec![Outcome::Live]);
    rig.supervisor.start(&rig.caller).await.expect("connected");
    let link = rig.transport.link(0);
    rig.supervisor.close().await;
    assert_eq!(
        link.closes.load(Ordering::SeqCst),
        1,
        "closed once, at Close"
    );
    assert_eq!(
        rig.seen.statuses(),
        vec![Status::Connecting, Status::Connected, Status::Stopped]
    );
    assert_eq!(
        rig.seen.causes()[2],
        Some(Cause::Cancelled),
        "Go's Stopped carries ctx.Err() (:477)"
    );
    assert_eq!(
        rig.clock.held(),
        Vec::new(),
        "no backoff on a deliberate stop"
    );
    assert_eq!(
        rig.transport.calls(),
        1,
        "the owner ended rather than re-dialling"
    );
    // Go's second Close answers nil without touching anything again (:389).
    rig.supervisor.close().await;
    assert_eq!(link.closes.load(Ordering::SeqCst), 1);
    assert_eq!(rig.seen.statuses().len(), 3);
}

/// `Start` on a closed supervisor is the error Go returns before it spawns anything
/// (client.go:366-369), and a close that never had an owner takes its `cancel == nil`
/// arm: teardown and a Stopped publication, no dial.
#[tokio::test]
async fn a_closed_supervisor_answers_the_next_start_without_dialling() {
    let rig = rig(vec![Outcome::Live]);
    rig.supervisor.close().await;
    assert_eq!(
        rig.seen.statuses(),
        vec![Status::Stopped],
        "Go publishes Stopped from the same arm (:402)"
    );
    let error = rig
        .supervisor
        .start(&rig.caller)
        .await
        .expect_err("a closed supervisor does not reconnect");
    assert_eq!(error, LifecycleExit::Closed);
    assert_eq!(rig.transport.calls(), 0, "nothing was dialled");
    assert!(rig.supervisor.session().is_none());
}

/// A dial that lands after the caller gave up is installed and then torn down, which is
/// what Go's cancelled ctx does to an in-flight `dialSSH` at :462-474.
#[tokio::test]
async fn a_dial_that_lands_after_the_caller_gave_up_is_still_torn_down() {
    let rig = rig(vec![Outcome::Hangs]);
    let waiting = {
        let supervisor = Arc::clone(&rig.supervisor);
        let caller = rig.caller.clone();
        tokio::spawn(async move { supervisor.start(&caller).await })
    };
    rig.seen.waits_for(1).await;
    rig.caller.cancel();
    let error = waiting
        .await
        .expect("the waiter ran")
        .expect_err("the waiter gave up");
    assert_eq!(error, LifecycleExit::Cancelled);
    assert_eq!(rig.transport.calls(), 1);
    rig.transport.release();
    rig.seen.waits_for(3).await;
    let trace = rig.transport.trace();
    assert!(
        trace.got().contains(&"session-close".to_string()),
        "the abandoned dial's link is closed, not leaked: {:?}",
        trace.got()
    );
    assert!(rig.supervisor.session().is_none());
    rig.supervisor.close().await;
    assert_eq!(
        rig.transport.calls(),
        1,
        "a stopped owner never dials again after the caller left"
    );
}

/// Two callers share one owner instead of racing two loops over one host, which is the
/// invariant Go's single `c.cancel` field carries (:370-371).
#[tokio::test]
async fn a_second_owner_never_starts_behind_the_first() {
    let rig = rig(vec![Outcome::Live]);
    rig.supervisor.start(&rig.caller).await.expect("connected");
    let other = Cancel::new();
    rig.supervisor.start(&other).await.expect("the same answer");
    assert_eq!(
        rig.transport.calls(),
        1,
        "the second caller did not re-dial"
    );
    assert_eq!(rig.seen.statuses().len(), 2, "one lifecycle published once");
    rig.supervisor.close().await;
}
