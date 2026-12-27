//! The runtime-side peer drive: the hub a launch keeps, the spool read it starts,
//! and the stop that ends it (Go `startPeers`' `go c.peerLoop(c.peers.stop)` and
//! `peerMail.shutdown`'s `close(p.stop)`).
//!
//! These are the producer the peer panel was missing: `PeerMail::ingest` had no
//! caller outside this directory, so a served `GET /peers` could only ever answer
//! an empty held list while messages sat in the spool.

use std::path::PathBuf;
use std::time::Duration;

use reasonix_session::peers::spool::{Message, Party, now_rfc3339};
use reasonix_session::peers::{PeerHost, PeerSwitches};

fn fixture() -> tempfile::TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmppeersread")
        .tempdir_in(&base)
        .expect("peer read fixture directory")
}

fn party(session_id: &str) -> Party {
    Party {
        session_id: session_id.to_owned(),
        writer_id: String::new(),
        title: format!("title-{session_id}"),
        project: "proj".to_owned(),
    }
}

fn message(id: &str, from: &str, to: &str, body: &str) -> Message {
    Message {
        id: id.to_owned(),
        from: party(from),
        to: party(to),
        sent_at: now_rfc3339(),
        hops: 0,
        body: body.to_owned(),
        proof: String::new(),
        seq: 0,
    }
}

fn switches() -> PeerSwitches {
    PeerSwitches {
        enabled: true,
        dispatch: true,
        release_projects: Vec::new(),
        max_dispatch_depth: 1,
        max_dispatched_sessions: 8,
        open_nested: false,
    }
}

/// Waits out the ingest cadence (`INGEST_EVERY` is 2s) with room for a slow disk.
/// A driver task only runs while the test yields, so this sleeps on the runtime.
const SETTLE: Duration = Duration::from_secs(9);

async fn wait_until(mut probe: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + SETTLE;
    while tokio::time::Instant::now() < deadline {
        if probe() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// The drive, not a caller, is what puts a spool file in front of the user: with
/// only `start_read` between the send and the answer, the held row arrives on the
/// cadence Go's `peerLoop` runs on.
#[tokio::test]
async fn the_started_read_holds_what_the_spool_holds() {
    let tmp = fixture();
    let host = PeerHost::new(
        reasonix_session::peers::open_spool(&tmp.path().join("peers")).expect("spool"),
        switches(),
    );
    let hub = host
        .open_hub("/state/sessions/mine.jsonl", "mine", "proj-a")
        .expect("the hub takes its address");
    let key = hub.mail().key();
    let spool = host.spool().clone();
    spool
        .send(&message(
            "m-read-1",
            "s-them",
            &key,
            "arrived while unwatched",
        ))
        .expect("the message spools");

    assert!(
        hub.state().held.is_empty(),
        "an unread session reports nothing waiting"
    );
    hub.start_read();
    assert!(wait_until(|| !hub.state().held.is_empty()).await);
    assert_eq!(
        hub.state()
            .held
            .iter()
            .map(|h| h.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m-read-1"],
        "the launch's own read is the producer of the held list"
    );
    hub.stop_read();
}

/// `stop_read` ends the drive: once the task has finished, a file that lands is
/// never held, because nothing is left to look. This is the arm `close_runtime`
/// relies on so a retired runtime stops touching the machine's spool.
#[tokio::test]
async fn a_stopped_read_holds_nothing_more() {
    let tmp = fixture();
    let host = PeerHost::new(
        reasonix_session::peers::open_spool(&tmp.path().join("peers")).expect("spool"),
        switches(),
    );
    let hub = host
        .open_hub("/state/sessions/mine.jsonl", "mine", "proj-a")
        .expect("the hub takes its address");
    let key = hub.mail().key();
    let spool = host.spool().clone();
    spool
        .send(&message("m-read-2", "s-them", &key, "before the stop"))
        .expect("the message spools");

    hub.start_read();
    assert!(hub.reading(), "a started read is a running one");
    assert!(wait_until(|| hub.state().held.len() == 1).await);

    hub.stop_read();
    assert!(
        wait_until(|| !hub.reading()).await,
        "the flag ends the task rather than only its next answer"
    );
    spool
        .send(&message("m-read-3", "s-them", &key, "after the stop"))
        .expect("the second message spools");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        hub.state().held.len(),
        1,
        "a retired runtime stops reading the machine's spool"
    );
}

/// A switch the user left off withdraws the directory rather than leaving one that
/// only refuses (Go `peerTools`' `set`), and the read honours it: Go's `peerIngest`
/// returns at once for a session that is not on the spool.
#[test]
fn a_standin_switch_never_reads_the_spool() {
    let tmp = fixture();
    let mut off = switches();
    off.enabled = false;
    let spool = reasonix_session::peers::open_spool(&tmp.path().join("peers")).expect("spool");
    let host = PeerHost::new(spool.clone(), off);
    assert!(host.standby(), "a disabled switch is a standby launch");
    let hub = host
        .open_hub("/state/sessions/mine.jsonl", "mine", "proj-a")
        .expect("a standby hub still opens");
    let key = hub.mail().key();
    spool
        .send(&message(
            "m-read-4",
            "s-them",
            &key,
            "posted to a standby session",
        ))
        .expect("the message spools");

    assert!(hub.mail().ingest().is_empty());
    assert!(!hub.state().enabled, "Go `PeersEnabled` is the open flag");
    assert!(
        hub.state().held.is_empty(),
        "a standby session takes nothing in, read or not"
    );
    assert!(!hub.reading(), "a hub never started reports no read");
}
