//! The hub's session-tree flag seam: pin, viewed, archive, and the pin sync
//! a window replays. Every case is written through the real store over a
//! disposable state root, so a refusal that only looked right in the guard
//! code still has to show up in the sidecar.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_session::controller::{BroadcasterHandle, Controller};
use reasonix_session::fanout::{Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId, SessionTreeRefusal};
use reasonix_session::paths::session_dir_for;
use reasonix_state::sessionstore::branch::{BranchMeta, load_branch_meta, update_branch_meta};
use reasonix_state::sessionstore::eventlog::record::CreatedAt;
use reasonix_state::sessionstore::session::canonical_session_path;
use reasonix_state::workspacelist;

/// A controller pinned to one transcript: the holder a pane would report.
struct Held {
    session_path: String,
}

impl Controller for Held {
    fn session_path(&self) -> String {
        self.session_path.clone()
    }
    fn session_dir(&self) -> String {
        self.session_path.clone()
    }
    fn workspace_root(&self) -> String {
        String::new()
    }
}

/// A hub whose remembered workspaces are exactly `roots`.
fn hub_over(state_root: &Path, roots: &[&Path]) -> Hub {
    remember(state_root, roots);
    Hub::new(HubPaths {
        state_root: state_root.to_path_buf(),
    })
}

/// The list the hub lists from: every `roots` entry, created on disk.
fn remember(state_root: &Path, roots: &[&Path]) {
    let listed: Vec<String> = roots
        .iter()
        .map(|root| {
            std::fs::create_dir_all(root).expect("workspace dir");
            root.to_string_lossy().into_owned()
        })
        .collect();
    let path = workspacelist::workspaces_file(state_root);
    workspacelist::update(&path, true, |list| {
        list.paths = listed;
        Ok::<(), std::io::Error>(())
    })
    .expect("workspaces saved");
}

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct NullBroadcaster;

impl BroadcasterHandle for NullBroadcaster {
    fn subscribe(&self, _mode: SubscriptionMode) -> Subscription {
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        Subscription::new(Box::new(rx), Box::new(|| {}))
    }
    fn watermark(&self) -> i64 {
        0
    }
    fn replay(&self, _after: i64) -> (Vec<bytes::Bytes>, bool) {
        (Vec::new(), true)
    }
}

struct NullKit;

impl RuntimeKitFactory for NullKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(NullBroadcaster),
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

/// A hub carrying the open machine, so a published runtime is the hub's own
/// construction — the shape whose turn group the archive release can read.
fn machine_hub(state_root: &Path, workspace: &Path) -> Hub {
    remember(state_root, &[workspace]);
    Hub::with_options(
        HubPaths {
            state_root: state_root.to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: workspace.to_string_lossy().into_owned(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(NullKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    )
}

/// A transcript the kernel would list, written into its workspace's session
/// directory.
fn transcript(state_root: &Path, workspace: &Path, name: &str) -> PathBuf {
    let dir = session_dir_for(state_root, &workspace.to_string_lossy());
    std::fs::create_dir_all(&dir).expect("session dir");
    let path = dir.join(name);
    std::fs::write(&path, b"").expect("transcript");
    path
}

fn meta(path: &Path) -> BranchMeta {
    load_branch_meta(path)
        .expect("sidecar read")
        .expect("sidecar written")
}

fn outside_case(hub: &Hub, path: &Path) {
    assert_eq!(
        hub.pin_session(&path.to_string_lossy(), true),
        Err(SessionTreeRefusal::OutsideWorkspace),
        "pin must not reach an unlisted transcript"
    );
    assert_eq!(
        hub.mark_session_viewed(&path.to_string_lossy()),
        Err(SessionTreeRefusal::OutsideWorkspace),
        "viewed must not reach an unlisted transcript"
    );
    assert_eq!(
        hub.archive_session(&path.to_string_lossy(), true),
        Err(SessionTreeRefusal::OutsideWorkspace),
        "archive must not reach an unlisted transcript"
    );
}

#[test]
fn an_unlisted_transcript_is_refused_before_the_store_is_touched() {
    let tmp = tempfile::tempdir().expect("state root");
    let listed_root = tmp.path().join("listed");
    let other_root = tmp.path().join("other");
    let hub = hub_over(tmp.path(), &[&listed_root]);

    let unlisted = transcript(tmp.path(), &other_root, "kept.jsonl");
    outside_case(&hub, &unlisted);
    assert!(
        load_branch_meta(&unlisted).expect("sidecar read").is_none(),
        "a refusal must leave no sidecar behind"
    );
    assert_eq!(hub.listed_session_paths().len(), 0);
}

#[test]
fn a_name_that_is_not_a_transcript_refuses_bad_path() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let sidecar = transcript(tmp.path(), &root, "turns.turns.jsonl");
    let notes = transcript(tmp.path(), &root, "notes.md");

    for raw in [
        "",
        "   ",
        &notes.to_string_lossy(),
        &sidecar.to_string_lossy(),
    ] {
        assert_eq!(
            hub.pin_session(raw, true),
            Err(SessionTreeRefusal::BadPath),
            "{raw:?} is not a session transcript"
        );
        assert_eq!(
            hub.archive_session(raw, true),
            Err(SessionTreeRefusal::BadPath),
            "{raw:?} is not a session transcript"
        );
    }
    assert_eq!(
        hub.mark_session_viewed(&notes.to_string_lossy()),
        Err(SessionTreeRefusal::BadPath)
    );
}

#[test]
fn a_pin_round_trips_through_the_store() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let path = transcript(tmp.path(), &root, "pinned.jsonl");

    assert_eq!(hub.listed_session_paths().len(), 1);
    hub.pin_session(&path.to_string_lossy(), true)
        .expect("pin listed transcript");
    assert!(meta(&path).pinned);
    hub.pin_session(&path.to_string_lossy(), false)
        .expect("unpin listed transcript");
    assert!(!meta(&path).pinned);

    // A spelling that is not the listed one still resolves to it. The dot
    // component is what the seam must collapse, so it is spelled with the
    // running platform's separator rather than a Windows-only literal.
    let messy = format!("{}{}.", path.to_string_lossy(), std::path::MAIN_SEPARATOR);
    hub.pin_session(&messy, true).expect("pin by spelling");
    assert!(meta(&path).pinned);
}

#[test]
fn viewed_clears_the_unread_stamp() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let path = transcript(tmp.path(), &root, "unread.jsonl");
    update_branch_meta(&path, false, |m| {
        m.finished_at = CreatedAt::now();
        Ok(())
    })
    .expect("unread stamp written");
    assert!(meta(&path).unread());

    hub.mark_session_viewed(&path.to_string_lossy())
        .expect("viewed listed transcript");
    assert!(!meta(&path).unread(), "viewed must clear the unread mark");
}

#[test]
fn sync_pins_keeps_listed_entries_and_drops_the_rest() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let other_root = tmp.path().join("other");
    let hub = hub_over(tmp.path(), &[&root]);
    let kept = transcript(tmp.path(), &root, "kept.jsonl");
    let dropped = transcript(tmp.path(), &other_root, "dropped.jsonl");
    let raws = vec![
        kept.to_string_lossy().into_owned(),
        dropped.to_string_lossy().into_owned(),
        "   ".to_string(),
    ];

    assert_eq!(hub.sync_pins(&raws), 1, "only the listed pin was applied");
    assert!(meta(&kept).pinned);
    assert!(
        load_branch_meta(&dropped).expect("sidecar read").is_none(),
        "an unlisted pin must not be written"
    );
    assert_eq!(hub.sync_pins(&[]), 0);
}

#[test]
fn archive_refuses_a_held_session_and_succeeds_once_it_is_free() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let path = transcript(tmp.path(), &root, "held.jsonl");
    let spelled = path.to_string_lossy().into_owned();
    assert_eq!(
        hub.find_session(&canonical_session_path(&spelled)),
        None,
        "the fixture starts with no holder"
    );

    hub.adopt(
        RuntimeId("r1".into()),
        Arc::new(Held {
            session_path: spelled.clone(),
        }),
        None,
    );
    assert_eq!(
        hub.archive_session(&spelled, true),
        Err(SessionTreeRefusal::Running {
            runtime: "r1".to_string()
        }),
        "a holder whose turn state the hub cannot read is never archived over"
    );
    assert!(
        load_branch_meta(&path).expect("sidecar read").is_none(),
        "a refused archive must leave the lineage untouched"
    );

    hub.close_runtime("r1").expect("runtime closed");
    hub.archive_session(&spelled, true)
        .expect("archive a free transcript");
    assert!(meta(&path).archived);
    hub.archive_session(&spelled, false)
        .expect("restore a free transcript");
    assert!(!meta(&path).archived);
}

#[test]
fn archive_releases_the_idle_runtime_the_hub_built() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = machine_hub(tmp.path(), &root);
    let path = transcript(tmp.path(), &root, "idle-holder.jsonl");
    let spelled = path.to_string_lossy().into_owned();

    hub.open_runtime(OpenRuntimeRequest {
        root: root.to_string_lossy().into_owned(),
        session_path: spelled.clone(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened on the transcript");
    let holder = hub.find_session(&spelled).expect("the runtime holds it");
    assert!(
        hub.turn_controller(holder.clone()).is_some(),
        "a runtime the hub built carries the turn group the release reads"
    );

    hub.archive_session(&spelled, true)
        .expect("an idle holder is released, not refused");
    assert_eq!(
        hub.find_session(&spelled),
        None,
        "the release retired the runtime that held it"
    );
    assert!(meta(&path).archived, "and the lineage was archived");
}

#[test]
fn each_refusal_carries_its_own_identity() {
    let refusals = [
        SessionTreeRefusal::BadPath,
        SessionTreeRefusal::OutsideWorkspace,
        SessionTreeRefusal::Running {
            runtime: "r1".into(),
        },
        SessionTreeRefusal::Store("sidecar locked".into()),
    ];
    for (left, right) in refusals.iter().zip(refusals.iter().skip(1)) {
        assert_ne!(left, right, "one code per variant");
    }
    // The store's words survive inside the variant that names the store.
    match refusals[3].clone() {
        SessionTreeRefusal::Store(detail) => assert_eq!(detail, "sidecar locked"),
        other => panic!("wrong variant: {other:?}"),
    }
    assert_eq!(
        SessionTreeRefusal::Running {
            runtime: "r7".into()
        },
        SessionTreeRefusal::Running {
            runtime: "r7".into()
        }
    );
}
