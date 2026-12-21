//! The hub's idle-archive sweep (HOST-076): the gate that decides whether an
//! automatic pass may archive anything, and the keeps that decide what it may
//! not. Every case is pinned by which conversations ended up archived in the
//! sidecar on disk, because "the sweep returned without error" is the reading
//! that lets a sweep which never walked anything pass.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use reasonix_session::controller::Controller;
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_session::model::RuntimeId;
use reasonix_session::paths::session_dir_for;
use reasonix_state::sessionstore::branch::{ensure_branch_meta, load_branch_meta};
use reasonix_state::workspacelist;

const IDLE: Duration = Duration::from_secs(24 * 60 * 60);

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
    let listed: Vec<String> = roots
        .iter()
        .map(|root| {
            std::fs::create_dir_all(root).expect("workspace dir");
            root.to_string_lossy().into_owned()
        })
        .collect();
    workspacelist::update(&workspacelist::workspaces_file(state_root), true, |list| {
        list.paths = listed;
        Ok::<(), std::io::Error>(())
    })
    .expect("workspaces saved");
    Hub::new(HubPaths {
        state_root: state_root.to_path_buf(),
    })
}

/// A conversation the store lists and the sweep finds idle: one record and an
/// epoch mtime. The sidecar is ensured rather than written, so it takes the
/// reference's own stamp from that mtime — a hand-assigned zero is what
/// `save_branch_meta_after` rewrites to the current instant, which would leave
/// the transcript looking freshly used.
fn idle_transcript(state_root: &Path, workspace: &Path, name: &str) -> PathBuf {
    let dir = session_dir_for(state_root, &workspace.to_string_lossy());
    std::fs::create_dir_all(&dir).expect("session dir");
    let path = dir.join(name);
    std::fs::write(&path, b"{\"role\":\"user\",\"content\":\"ask\"}\n").expect("transcript");
    std::fs::set_times(
        &path,
        std::fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH),
    )
    .expect("age the transcript");
    ensure_branch_meta(&path).expect("sidecar written");
    path
}

fn archived(path: &Path) -> bool {
    load_branch_meta(path)
        .expect("sidecar read")
        .expect("sidecar written")
        .archived
}

#[test]
fn a_sweep_before_any_window_reported_its_pins_archives_nothing() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let idle = idle_transcript(tmp.path(), &root, "idle.jsonl");
    assert!(!hub.pins_synced(), "a fresh hub has heard no pin list");

    assert_eq!(hub.archive_inactive_sessions(IDLE), 0);
    assert!(
        !archived(&idle),
        "an unreported pin list must leave every conversation where it is"
    );
}

#[test]
fn the_pin_replay_arms_the_sweep_and_an_unpinned_idle_conversation_moves() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let idle = idle_transcript(tmp.path(), &root, "idle.jsonl");
    let kept = idle_transcript(tmp.path(), &root, "kept.jsonl");
    let spelled = kept.to_string_lossy().into_owned();

    assert_eq!(hub.sync_pins(std::slice::from_ref(&spelled)), 1);
    assert!(hub.pins_synced(), "the replay armed the sweep");

    assert_eq!(hub.archive_inactive_sessions(IDLE), 1);
    assert!(archived(&idle), "the idle conversation is archived");
    assert!(
        !archived(&kept),
        "the pin the store took is a keep the sweep honours"
    );
}

/// The arm and the keep are two different facts: a replay that pins the very
/// conversation the window would otherwise sweep earns the arm and still
/// archives nothing, because the user said to keep it.
#[test]
fn a_pin_the_store_took_is_a_keep_the_sweep_honours() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let idle = idle_transcript(tmp.path(), &root, "idle.jsonl");

    assert_eq!(hub.sync_pins(&[idle.to_string_lossy().into_owned()]), 1);
    assert!(hub.pins_synced(), "the replay armed the sweep");
    assert_eq!(hub.archive_inactive_sessions(IDLE), 0);
    assert!(!archived(&idle), "a pinned conversation stays where it is");
}

#[test]
fn the_conversation_an_open_runtime_holds_is_kept() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let held = idle_transcript(tmp.path(), &root, "held.jsonl");
    let idle = idle_transcript(tmp.path(), &root, "idle.jsonl");
    hub.adopt(
        RuntimeId("r1".into()),
        Arc::new(Held {
            session_path: held.to_string_lossy().into_owned(),
        }),
        None,
    );

    hub.sync_pins(&[]);
    assert_eq!(hub.archive_inactive_sessions(IDLE), 1);
    assert!(
        !archived(&held),
        "a conversation this hub is writing is never archived under it"
    );
    assert!(archived(&idle));
}

/// Off is off: no directory is walked, so a disabled setting cannot move a
/// conversation even once the sweep is armed.
#[test]
fn a_disabled_window_archives_nothing_even_with_the_pins_reported() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let idle = idle_transcript(tmp.path(), &root, "idle.jsonl");
    hub.sync_pins(&[]);

    assert_eq!(hub.archive_inactive_sessions(Duration::ZERO), 0);
    assert!(!archived(&idle));
}

/// Go arms on a sync that *ran*, not on one that pinned something: a window
/// whose list was entirely unlisted has still said "these are my pins", and the
/// kernel has nothing it believes the user wanted kept. The arm a refused
/// sidecar write withholds has no producer a test can reach without assigning
/// store state by hand, so it is pinned only by the code path above it.
#[test]
fn an_unlisted_pin_list_is_dropped_and_still_arms_the_sweep() {
    let tmp = tempfile::tempdir().expect("state root");
    let root = tmp.path().join("listed");
    let hub = hub_over(tmp.path(), &[&root]);
    let idle = idle_transcript(tmp.path(), &root, "idle.jsonl");

    assert_eq!(
        hub.sync_pins(&[root.join("nowhere.jsonl").to_string_lossy().into_owned()]),
        0,
        "an unlisted path is dropped, never pinned"
    );
    assert!(hub.pins_synced(), "a dropped list is still a reported list");
    assert_eq!(hub.archive_inactive_sessions(IDLE), 1);
    assert!(archived(&idle));
}
