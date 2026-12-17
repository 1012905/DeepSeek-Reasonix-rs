//! The hub's session-tree flag seam: pin, viewed, archive, export, and the
//! pin sync a window replays. Every case is written through the real store over a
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

/// A transcript written by the store's own writer, so `LoadSession` — which
/// the export seam runs before it hands anything back — accepts it. `bound`
/// attaches the composition the archive swap reads.
fn saved_transcript(
    state_root: &Path,
    workspace: &Path,
    name: &str,
    body: &str,
    bound: bool,
) -> PathBuf {
    let dir = session_dir_for(state_root, &workspace.to_string_lossy());
    std::fs::create_dir_all(&dir).expect("session dir");
    let path = dir.join(name);
    let session = reasonix_state::sessionstore::session::Session::new(body);
    if bound {
        session.bind_composition(&reasonix_contract::agentcomposition::Binding::default());
    }
    session
        .save(&path.to_string_lossy())
        .expect("transcript saved");
    path
}

/// One file symlink, spelled the way each platform names it.
#[cfg(windows)]
fn link_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[cfg(not(windows))]
fn link_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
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
    assert_eq!(
        hub.export_session(&path.to_string_lossy()),
        Err(SessionTreeRefusal::OutsideWorkspace),
        "export must not reach an unlisted transcript"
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
        assert_eq!(
            hub.export_session(raw),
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
fn a_listed_transcript_exports_its_own_bytes_under_a_stemmed_name() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let path = saved_transcript(
        tmp.path(),
        &root,
        "20261117-120000.000000000-model.jsonl",
        "a saved turn",
        false,
    );

    let exported = hub
        .export_session(&path.to_string_lossy())
        .expect("a listed transcript exports");
    assert_eq!(exported.name, "20261117-120000.000000000-model");
    assert_eq!(
        exported.content,
        String::from_utf8_lossy(&std::fs::read(&path).expect("the transcript reads"))
    );
}

#[test]
fn a_composition_bound_transcript_exports_the_archive_instead_of_the_transcript() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let path = saved_transcript(
        tmp.path(),
        &root,
        "20261117-120000.000000001-bound.jsonl",
        "the stable prefix",
        true,
    );
    let raw = std::fs::read_to_string(&path).expect("the transcript reads");

    let exported = hub
        .export_session(&path.to_string_lossy())
        .expect("a bound transcript exports");
    assert_ne!(
        exported.content, raw,
        "a bound session must not export the transcript it holds"
    );
    let envelope: serde_json::Value =
        serde_json::from_str(&exported.content).expect("the archive is one JSON document");
    assert_eq!(envelope["format"], "reasonix-native-session");
    assert!(
        raw.contains("the stable prefix"),
        "the transcript the swap avoided is the one on disk"
    );
}

#[test]
fn a_link_standing_in_the_transcript_slot_is_not_exported() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let dir = session_dir_for(tmp.path(), &root.to_string_lossy());
    std::fs::create_dir_all(&dir).expect("session dir");
    let victim = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&victim).expect("victim root");
    let victim = saved_transcript(
        tmp.path(),
        &victim,
        "victim.jsonl",
        "not the listed one",
        false,
    );
    let slot = dir.join("20261117-120000.000000000-linked.jsonl");
    if link_file(&victim, &slot).is_err() {
        // Windows gates even a file link behind developer mode or elevation; a
        // host without it has no link to stand in the slot, so say so.
        eprintln!("no link privilege here, so the slot-link case cannot be shown");
        return;
    }

    assert_eq!(
        hub.export_session(&slot.to_string_lossy()),
        Err(SessionTreeRefusal::NotRegular),
        "a link is listed but is no regular transcript"
    );
    assert_eq!(
        hub.export_session(&victim.to_string_lossy()),
        Err(SessionTreeRefusal::NotRegular),
        "naming the target only ever yields the hub's own listed path, which is the link"
    );
}

#[test]
fn a_directory_in_a_known_session_dir_is_still_refused() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let dir = session_dir_for(tmp.path(), &root.to_string_lossy());
    std::fs::create_dir_all(&dir).expect("session dir");
    let slot = dir.join("20261117-120000.000000000-dir.jsonl");
    std::fs::create_dir(&slot).expect("directory in the slot");

    assert_eq!(
        hub.export_session(&slot.to_string_lossy()),
        Err(SessionTreeRefusal::OutsideWorkspace),
        "the listing never admits a directory, so it is not a session this kernel vouches for"
    );
}

#[test]
fn an_undecodable_checkpoint_byte_exports_as_replacement_text() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let path = saved_transcript(
        tmp.path(),
        &root,
        "20261117-120000.000000002-text.jsonl",
        "a saved turn",
        false,
    );
    std::fs::write(
        &path,
        [
            b"{\"role\":\"user\",\"content\":\"".as_slice(),
            b"\xff bad",
            b"\"}\n",
        ]
        .concat(),
    )
    .expect("a transcript holding an undecodable byte");

    let exported = hub
        .export_session(&path.to_string_lossy())
        .expect("the event log owns the read, so Go's lossy string(content) applies");
    assert_eq!(
        exported.content,
        "{\"role\":\"user\",\"content\":\"\u{fffd} bad\"}\n"
    );
}

#[test]
fn each_refusal_carries_its_own_identity() {
    let refusals = [
        SessionTreeRefusal::BadPath,
        SessionTreeRefusal::OutsideWorkspace,
        SessionTreeRefusal::NotRegular,
        SessionTreeRefusal::Running {
            runtime: "r1".into(),
        },
        SessionTreeRefusal::InUseBy {
            pid: 4242,
            host: "other-box".into(),
        },
        SessionTreeRefusal::InUse,
        SessionTreeRefusal::Store("sidecar locked".into()),
    ];
    for (at, left) in refusals.iter().enumerate() {
        for right in &refusals[at + 1..] {
            assert_ne!(left, right, "one code per variant");
        }
    }
    // The store's words survive inside the variant that names the store.
    match refusals.last().cloned() {
        Some(SessionTreeRefusal::Store(detail)) => assert_eq!(detail, "sidecar locked"),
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

/// A transcript written by the store, carrying one user turn per entry of
/// `turns`, and — when `covered` names one — the branch sidecar that makes it a
/// recovery copy of that parent.
fn lineage_transcript(
    state_root: &Path,
    workspace: &Path,
    name: &str,
    turns: &[&str],
    covered: Option<&Path>,
) -> PathBuf {
    let dir = session_dir_for(state_root, &workspace.to_string_lossy());
    std::fs::create_dir_all(&dir).expect("session dir");
    let path = dir.join(name);
    let session = reasonix_state::sessionstore::session::Session::new("the stable prefix");
    for turn in turns {
        session.add(reasonix_contract::provider::Message {
            role: reasonix_contract::provider::Role::USER,
            content: (*turn).to_owned(),
            ..Default::default()
        });
    }
    session
        .save(&path.to_string_lossy())
        .expect("transcript saved");
    if let Some(parent) = covered {
        let digest =
            reasonix_state::sessionstore::session::digest_session_messages(&session.snapshot())
                .expect("the copy digests");
        reasonix_state::sessionstore::branch::save_branch_meta(
            &path,
            BranchMeta {
                id: reasonix_state::sessionstore::branch::branch_id(&path.to_string_lossy()),
                parent_id: reasonix_state::sessionstore::branch::branch_id(
                    &parent.to_string_lossy(),
                ),
                recovered: true,
                recovery_digest: reasonix_state::sessionstore::eventlog::writer_id::digest_string(
                    &digest,
                ),
                recovery_depth: 1,
                ..Default::default()
            },
        )
        .expect("branch meta saved");
    }
    path
}

#[test]
fn removal_erases_the_lead_and_the_copy_it_covers() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let lead = lineage_transcript(tmp.path(), &root, "lead.jsonl", &["first", "second"], None);
    let copy = lineage_transcript(tmp.path(), &root, "copy.jsonl", &["first"], Some(&lead));
    let other = lineage_transcript(tmp.path(), &root, "other.jsonl", &["another"], None);
    assert!(
        reasonix_state::sessionstore::recovery_gc::recovery_branch_covered_by_parent(
            &copy,
            lead.parent().expect("session dir"),
        ),
        "the fixture must be a copy the lead covers"
    );

    hub.remove_session(&lead.to_string_lossy())
        .expect("erase the lineage");

    assert!(
        !lead.exists(),
        "the conversation the request named survived"
    );
    assert!(
        !copy.exists(),
        "a covered copy took the lead's place instead"
    );
    assert!(
        other.exists(),
        "a conversation the lead does not cover was erased"
    );
    for artifact in [
        reasonix_state::store::naming::session_meta(&lead),
        reasonix_state::store::naming::session_event_log(&lead),
    ] {
        assert!(
            !artifact.exists(),
            "{} survived the erase",
            artifact.display()
        );
    }
    assert!(
        !reasonix_state::store::naming::session_cleanup_pending(&lead).exists(),
        "a completed erase left the conversation pending"
    );
}

#[test]
fn removal_takes_every_guard_before_it_erases_anything() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let lead = lineage_transcript(tmp.path(), &root, "lead.jsonl", &["first", "second"], None);
    let copy = lineage_transcript(tmp.path(), &root, "copy.jsonl", &["first"], Some(&lead));
    let held = reasonix_state::sessionstore::session_removal::try_acquire_session_removal_guard(
        &copy.to_string_lossy(),
    )
    .expect("hold the copy");
    let lead_before = std::fs::read_to_string(&lead).expect("lead readable");

    assert_eq!(
        hub.remove_session(&lead.to_string_lossy()),
        Err(SessionTreeRefusal::InUse),
        "a copy someone is writing to refuses the whole delete"
    );
    assert_eq!(
        std::fs::read_to_string(&lead).expect("lead readable"),
        lead_before,
        "the lead was erased while a copy was held"
    );
    assert!(copy.exists(), "the held copy was erased under its guard");
    for path in [&lead, &copy] {
        assert!(
            !reasonix_state::store::naming::session_cleanup_pending(path).exists(),
            "a refused delete marked {} for cleanup",
            path.display()
        );
    }
    drop(held);
    hub.remove_session(&lead.to_string_lossy())
        .expect("free now");
    assert!(
        !lead.exists() && !copy.exists(),
        "the same delete lands once released"
    );
}

#[test]
fn removal_names_the_process_holding_a_lineage_copy() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let lead = lineage_transcript(tmp.path(), &root, "lead.jsonl", &["first", "second"], None);
    let copy = lineage_transcript(tmp.path(), &root, "copy.jsonl", &["first"], Some(&lead));
    let spelled = copy.to_string_lossy().into_owned();
    // The guard reads the holder from the sidecar, never from the lock, so a
    // foreign process is a lease whose recorded pid is not this one's.
    let lease = reasonix_state::sessionstore::session_lease::try_acquire_session_lease(&spelled)
        .expect("a lease to hold the copy");
    let mut info = reasonix_state::sessionstore::session_lease::load_session_lease_info(&spelled)
        .expect("the lease wrote its holder");
    info.pid = 4242;
    info.hostname = "other-box".to_owned();
    reasonix_state::sessionstore::session_lease::save_session_lease_info(&spelled, &info)
        .expect("the holder is stamped");

    assert_eq!(
        hub.remove_session(&lead.to_string_lossy()),
        Err(SessionTreeRefusal::InUseBy {
            pid: 4242,
            host: "other-box".to_owned(),
        }),
        "a holder this process cannot reach has to be named, not just refused"
    );
    assert!(lead.exists() && copy.exists(), "the refusal erased anyway");
    lease.release();
}

#[test]
fn removal_releases_the_idle_pane_showing_the_conversation() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = machine_hub(tmp.path(), &root);
    let lead = lineage_transcript(tmp.path(), &root, "shown.jsonl", &["first"], None);
    let spelled = lead.to_string_lossy().into_owned();
    hub.open_runtime(OpenRuntimeRequest {
        root: root.to_string_lossy().into_owned(),
        session_path: spelled.clone(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened on the transcript");

    hub.remove_session(&spelled)
        .expect("an idle pane is closed, not refused");
    assert_eq!(
        hub.find_session(&spelled),
        None,
        "a pane was left running on a deleted conversation"
    );
    assert!(
        !lead.exists(),
        "the transcript outlived the pane showing it"
    );
}
