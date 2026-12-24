//! The attach pool against the in-process server `reasonix-testkit` owns, so
//! reuse, the dead-connection re-dial, cancellation and teardown are proven on a
//! real transport. The doubles in `pool::tests` cover the single-flight and
//! linger boundaries a real handshake cannot be made to hit on schedule.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reasonix_remote::auth::AuthOptions;
use reasonix_remote::connector::RusshConnector;
use reasonix_remote::dial::Connector;
use reasonix_remote::error::{DialError, ExecError, PoolError};
use reasonix_remote::exec::{Cancel, ScriptRequest};
use reasonix_remote::host::ResolvedHost;
use reasonix_remote::knownhosts::{HostKeyPolicy, HostKeyPrompt, HostKeyQuestion};
use reasonix_remote::pool::{Lease, Pool};
use reasonix_testkit::sshtest::{Options, Server};
use tokio::net::TcpListener;

const SECRET: &str = "pw";
const OP: &str = "probe";

/// Trusts the key it is shown, so a reuse test is about the connection and not
/// about the trust path, which `ssh_handshake.rs` proves on its own.
struct Accept;

impl HostKeyPrompt for Accept {
    fn prompt(&self, _question: &HostKeyQuestion) -> Result<bool, String> {
        Ok(true)
    }
}

/// A policy that reads no developer file: the system list names a path that does
/// not exist and the managed append lands in the test's own directory.
fn policy(dir: &Path) -> HostKeyPolicy {
    HostKeyPolicy::new()
        .with_system_known_hosts(vec![dir.join("absent-known_hosts")])
        .with_managed_path(Some(dir.join("managed-known_hosts")))
        .with_prompt(Arc::new(Accept))
}

fn target(addr: SocketAddr) -> ResolvedHost {
    ResolvedHost {
        name: "test".to_string(),
        host_name: addr.ip().to_string(),
        port: addr.port(),
        user: "me".to_string(),
        identity_file_none: true,
        ..ResolvedHost::default()
    }
}

fn password() -> AuthOptions {
    AuthOptions::default()
        .with_disable_agent(true)
        .with_password(Arc::new(|| Ok(SECRET.to_string())))
}

fn attach_pool(dir: &Path) -> Pool {
    Pool::new(Arc::new(RusshConnector) as Arc<dyn Connector>, policy(dir))
}

/// Counts the authentications the far side answered, which is how these tests
/// read "one connection" without reaching into the pool's own table.
fn dials(server: &Server) -> usize {
    server.auth_log().len()
}

async fn attach(pool: &Pool, addr: SocketAddr, cancel: &Cancel) -> Lease {
    pool.acquire(&target(addr), &[], &password(), cancel)
        .await
        .expect("attach the test server")
}

/// Runs one script over a lease, so a reused connection is shown carrying
/// traffic and not merely handed back.
async fn run(lease: &Lease, body: &str, cancel: &Cancel) -> Result<String, ExecError> {
    let runner = lease.runner().expect("a russh session lends its handle");
    runner
        .run(ScriptRequest {
            op: OP,
            stdin: None,
            body,
            args: &[],
            cancel,
        })
        .await
        .map(|result| String::from_utf8_lossy(&result.stdout).into_owned())
}

/// What the test server's default script answers: the command line it was handed.
fn echoed(body: &str) -> String {
    format!("/bin/sh -c '{body}' sh")
}

/// Waits until the client has noticed its transport is over, which is what makes
/// the dead-connection assertions below deterministic rather than racy.
async fn wait_closed(lease: &Lease) {
    for _ in 0..400 {
        let closed = lease
            .session()
            .ssh()
            .and_then(|handle| handle.try_lock().ok())
            .is_some_and(|guard| guard.is_closed());
        if closed {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the client never learned the connection was gone");
}

#[tokio::test]
async fn a_second_attach_takes_the_connection_the_first_one_dialed() {
    let server = Server::start(Options::password(SECRET)).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let pool = attach_pool(dir.path());
    let cancel = Cancel::new();
    let first = attach(&pool, server.addr(), &cancel).await;
    let paid = dials(&server);
    assert!(paid > 0, "the first attach authenticated");
    assert_eq!(
        run(&first, "echo once", &cancel).await.expect("runs"),
        echoed("echo once")
    );

    let second = attach(&pool, server.addr(), &cancel).await;
    assert_eq!(dials(&server), paid, "the second attach never dialled");
    assert_eq!(second.generation(), first.generation());
    assert!(
        Arc::ptr_eq(second.session(), first.session()),
        "both hold one session"
    );
    assert_eq!(
        run(&second, "echo twice", &cancel).await.expect("runs"),
        echoed("echo twice")
    );
    assert_eq!(
        server.exec_log().len(),
        2,
        "two scripts, one connection between them"
    );
    assert_eq!(pool.len(), 1);
    drop(second);
    drop(first);
    pool.close().await;
    server.close().await;
}

#[tokio::test]
async fn a_dropped_socket_redials_and_its_failure_carries_a_typed_identity() {
    let server = Server::start(Options::password(SECRET)).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let pool = attach_pool(dir.path());
    let cancel = Cancel::new();
    let lease = attach(&pool, server.addr(), &cancel).await;
    let paid = dials(&server);

    server.drop_connections();
    wait_closed(&lease).await;
    // The holder is the only one who learns the channel would not open, and it
    // learns it as a variant, never as a sentence to match against.
    let error = run(&lease, "echo dead", &cancel)
        .await
        .expect_err("a closed transport cannot run a script");
    assert!(
        matches!(&error, ExecError::Transport { op, .. } if op == OP),
        "the class must travel: {error:?}"
    );

    // The pool reads the corpse itself at the next acquire, so a holder that
    // never reported anything still gets a working connection.
    drop(lease);
    let back = attach(&pool, server.addr(), &cancel).await;
    assert!(
        dials(&server) > paid,
        "the dead link was replaced by a dial"
    );
    assert_eq!(back.generation(), 2, "the connect is numbered");
    assert_eq!(pool.len(), 1);
    assert_eq!(
        run(&back, "echo again", &cancel).await.expect("runs"),
        echoed("echo again")
    );
    pool.close().await;
    server.close().await;
}

#[tokio::test]
async fn a_quarantined_entry_is_dialled_past_without_poisoning_the_replacement() {
    let server = Server::start(Options::password(SECRET)).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let pool = attach_pool(dir.path());
    let cancel = Cancel::new();
    let stale = attach(&pool, server.addr(), &cancel).await;
    let per_connection = dials(&server);
    assert!(per_connection > 0, "the first attach authenticated");
    // The holder gives up on a connection its own channel cannot use. The
    // teardown that follows writes to a transport the far side already left.
    stale.mark_dead();
    server.drop_connections();
    let live = attach(&pool, server.addr(), &cancel).await;
    assert_eq!(live.generation(), stale.generation() + 1);
    assert_eq!(
        dials(&server),
        per_connection * 2,
        "the quarantine cost exactly one dial"
    );
    assert_eq!(pool.len(), 1, "a failed teardown detaches what it replaced");
    // A late report from the superseded holder names an older generation, so it
    // must not quarantine the connection standing in its place.
    stale.mark_dead();
    assert_eq!(
        run(&live, "echo live", &cancel).await.expect("runs"),
        echoed("echo live")
    );
    drop(stale);
    assert_eq!(
        dials(&server),
        per_connection * 2,
        "a superseded holder's release dialled nothing new"
    );
    pool.close().await;
    server.close().await;
}

#[tokio::test]
async fn a_cancelled_attach_releases_the_identity_it_was_dialing() {
    // Accepting nothing: the TCP handshake completes out of the backlog and the
    // SSH version exchange never does, so a dial is still in flight on purpose.
    let stuck = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = stuck.local_addr().expect("bound address");
    let dir = tempfile::tempdir().expect("temp dir");
    let pool = Arc::new(
        attach_pool(dir.path())
            .with_dial_timeout(Duration::from_millis(400))
            .with_idle(Duration::from_secs(30)),
    );
    let dialer = {
        let pool = Arc::clone(&pool);
        let cancel = Cancel::new();
        tokio::spawn(async move {
            pool.acquire(&target(addr), &[], &AuthOptions::default(), &cancel)
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(80)).await;
    let waiter = Cancel::new();
    let stopping = {
        let waiter = waiter.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            waiter.cancel();
        })
    };
    let error = tokio::time::timeout(
        Duration::from_secs(3),
        pool.acquire(&target(addr), &[], &AuthOptions::default(), &waiter),
    )
    .await
    .expect("the waiter stops rather than riding the dial to its bound")
    .expect_err("stopping mid-attach is its own answer");
    assert!(
        matches!(&error, PoolError::Cancelled { host } if *host == target(addr).label()),
        "{error:?}"
    );
    stopping.await.expect("the canceller ran");
    // The abandoned dial must not leave the identity claimed by a caller that no
    // longer exists: the next acquire dials again and reaches the dial's bound.
    dialer.abort();
    let retry = tokio::time::timeout(
        Duration::from_secs(3),
        pool.acquire(&target(addr), &[], &AuthOptions::default(), &Cancel::new()),
    )
    .await
    .expect("the slot was released, not leaked")
    .expect_err("a host that never handshakes cannot be attached");
    assert!(
        matches!(&retry, PoolError::Dial { source, .. }
            if matches!(**source, DialError::Timeout { .. })),
        "the dial's own class must travel: {retry:?}"
    );
    assert!(pool.is_empty(), "a dial that never landed pools nothing");
    pool.close().await;
    drop(stuck);
}

#[tokio::test]
async fn an_idle_connection_lingers_for_the_window_and_closes_after_it() {
    let server = Server::start(Options::password(SECRET)).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let pool = attach_pool(dir.path()).with_idle(Duration::from_millis(120));
    let cancel = Cancel::new();
    let lease = attach(&pool, server.addr(), &cancel).await;
    let paid = dials(&server);
    drop(lease);
    assert_eq!(pool.flush().await, 0, "inside the window the link is kept");
    assert_eq!(pool.len(), 1);
    let reused = attach(&pool, server.addr(), &cancel).await;
    assert_eq!(
        dials(&server),
        paid,
        "a lingering link is reused, not re-dialled"
    );
    drop(reused);
    tokio::time::sleep(Duration::from_millis(160)).await;
    assert_eq!(pool.flush().await, 1, "past the window the link is closed");
    assert!(pool.is_empty());
    pool.close().await;
    server.close().await;
}
