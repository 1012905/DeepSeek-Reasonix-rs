//! The wire log (Go `wirelog.go`): qualifying broadcast frames mirrored to the
//! session's log, so a reopened window rebuilds its trajectory pane row for
//! row. Past the cap frames are dropped, never truncated mid-file, and the
//! refusal is witnessed in a sidecar because nothing inside a prefix says it is
//! one.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;

use reasonix_contract::event::{DomainEvent, Kind, Payload};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::extension::ExtensionSurface;
use reasonix_contract::eventwire::vocab::extension_surface;
use reasonix_session::controller::{BroadcasterHandle, Controller};
use reasonix_session::fanout::SubscriptionMode;
use reasonix_session::turns::TurnController;

use crate::refuse::{Reason, SURFACE_REPLAY_UNREADABLE, TRAJECTORY_UNREADABLE, refuse_response};
use crate::router::write_json;

/// A runaway turn must not fill the disk (Go `wireLogMaxBytes`).
pub const WIRE_LOG_MAX_BYTES: u64 = 8 << 20;

/// Only the kinds the pane draws a row for (Go `wireLogKinds`). Streamed text
/// and reasoning arrive one frame per chunk and contribute nothing to read back.
pub const WIRE_LOG_KINDS: &[&str] = &[
    "turn_started",
    "turn_done",
    "message",
    "tool_dispatch",
    "tool_result",
    "usage",
    "stream_attempt",
    "guardian_assessment",
    "approval_request",
    "ask_request",
    "compaction_started",
    "compaction_done",
    "retrying",
    "steer",
    "context_maintenance",
    "completion_summary",
    "notice",
    "graph_delta",
    "todo_progress",
    "progress_watch",
    "workspace_lease",
    "extension_surface",
    "extension_status",
];

/// The kinds deliberately left out (Go `wireLogSkipped`), so every kind is
/// classified by one list or the other. A frame in neither is a decision nobody
/// made.
pub const WIRE_LOG_SKIPPED: &[&str] = &[
    "reasoning",
    "text",
    "phase",
    "tool_progress",
    "compaction_progress",
    "mcp_surface_ready",
    "workspace_changed",
    "turn_phase",
    "inbox_changed",
    "adjudications_changed",
    "rewind_changed",
    "browser_tabs_changed",
    "ask_engaged",
];

/// Whether a kind is kept. An unknown kind is not: a frame nothing classified
/// never reaches the log.
pub fn keeps_kind(kind: &str) -> bool {
    WIRE_LOG_KINDS.contains(&kind)
}

/// What the returned frames cover (Go `trajectoryAvailability`). The three
/// answers are kept apart because a reader that cannot tell them apart reads
/// absence as a quiet session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrajectoryAvailability {
    /// Every qualifying frame this session produced is in `events`; an empty
    /// list under this answer means the session produced none.
    Complete,
    /// `events` is a trustworthy prefix and nothing more.
    Truncated,
    /// Nothing recorded this session, so there is no prefix at all.
    NotRecorded,
}

/// The read model (Go `trajectoryView`): coverage travels with the frames,
/// because a caller cannot reconstruct it from them.
#[derive(Debug, Serialize)]
struct TrajectoryView {
    availability: TrajectoryAvailability,
    events: Vec<Box<RawValue>>,
}

/// What the log does not contain (Go `wireLogMeta`). One field, because the
/// boundary would be a seq and the broadcaster numbers frames per process.
#[derive(Debug, Default, Serialize, Deserialize)]
struct WireLogMeta {
    truncated: bool,
    #[serde(
        rename = "surfacesDropped",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    surfaces_dropped: bool,
}

/// The refusal this process has already witnessed (Go `wireLog`). Every frame
/// after the first refused one is refused too; keyed by path because `/resume`
/// and `/new` move the writer to another log.
#[derive(Debug, Default)]
struct Witness {
    log: PathBuf,
    surface: PathBuf,
}

/// Mirrors qualifying frames to the current session's wire log.
#[derive(Debug, Default)]
pub struct WireLog {
    state: Mutex<Witness>,
}

impl WireLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `wireLog.write`: append one qualifying frame, or witness the refusal
    /// once the log is past its cap. A frame that fails to parse, or carries
    /// `nonPersistable`, is not kept at all.
    pub fn write(&self, session_path: &str, frame: &[u8]) {
        let path = session_wire_log(session_path);
        if path.as_os_str().is_empty() {
            return;
        }
        let Ok(head) = serde_json::from_slice::<FrameHead>(frame) else {
            return;
        };
        if !keeps_kind(&head.kind) || head.non_persistable {
            return;
        }
        let mut marker: Option<Vec<u8>> = None;
        let mut surface = false;
        if head.kind == "extension_surface" || head.kind == "extension_status" {
            let Some(replacement) = surface_marker(frame) else {
                return;
            };
            surface = true;
            marker = Some(replacement);
        }
        let frame: &[u8] = marker.as_deref().unwrap_or(frame);
        let mut state = self.lock();
        // Reopened per write rather than held: a retained handle blocks the
        // session file's directory from being removed on Windows.
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        // Go passes 0o600 to OpenFile: the log holds the session's frames.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let Ok(mut file) = options.open(&path) else {
            return;
        };
        let Ok(meta) = file.metadata() else {
            return;
        };
        // Drop rather than truncate, so what is on disk stays a prefix of what
        // happened — and the prefix is only honest if it says so.
        if meta.len() > WIRE_LOG_MAX_BYTES {
            Self::witness_locked(&mut state, session_path, surface);
            return;
        }
        let _ = file.write_all(frame).and_then(|_| file.write_all(b"\n"));
    }

    fn witness_locked(state: &mut Witness, session_path: &str, surface: bool) {
        let path = session_wire_log_meta(session_path);
        if path.as_os_str().is_empty() || (state.log == path && (!surface || state.surface == path))
        {
            return;
        }
        // Merged with what an earlier process wrote: a restarted writer must
        // not forget that a surface was already refused.
        let mut meta = read_wire_log_meta(&path).unwrap_or_default();
        meta.truncated = true;
        meta.surfaces_dropped |= surface;
        let Ok(body) = serde_json::to_vec(&meta) else {
            return;
        };
        if atomic_write(&path, &body).is_err() {
            return;
        }
        state.log = path.clone();
        if meta.surfaces_dropped {
            state.surface = path;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Witness> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The two fields the writer reads off a frame before deciding (Go's `head`).
#[derive(Deserialize)]
struct FrameHead {
    kind: String,
    #[serde(default, rename = "nonPersistable")]
    non_persistable: bool,
}

/// Go `surfaceMarker` (surface_history.go:18-27): a kept surface frame says
/// which surface existed, not what it was showing. A notification is dropped,
/// because replaying one would show the person a notice they already read.
fn surface_marker(raw: &[u8]) -> Option<Vec<u8>> {
    let frame: Event = serde_json::from_slice(raw).ok()?;
    let kind = Kind::from_wire_name(&frame.kind)?;
    let surface = frame.extension?;
    if surface.kind == extension_surface::NOTIFICATION {
        return None;
    }
    let expired = ExtensionSurface {
        code: extension_surface::EXPIRED.to_owned(),
        plugin_id: surface.plugin_id,
        surface_id: surface.surface_id,
        session_id: surface.session_id,
        generation: surface.generation,
        kind: surface.kind,
        ..ExtensionSurface::default()
    };
    let payload = match kind {
        Kind::ExtensionSurface => Payload::ExtensionSurface(Box::new(expired)),
        Kind::ExtensionStatus => Payload::ExtensionStatus(Box::new(expired)),
        _ => return None,
    };
    serde_json::to_vec(&DomainEvent::new(payload).into_wire()).ok()
}

/// The sidecar names belong to the store that defines the session's file layout
/// (Go `store.SessionWireLog`); this writer only converts to its own path type.
fn session_wire_log(session_path: &str) -> PathBuf {
    reasonix_state::store::naming::session_wire_log(Path::new(session_path))
}

fn session_wire_log_meta(session_path: &str) -> PathBuf {
    reasonix_state::store::naming::session_wire_log_meta(Path::new(session_path))
}

/// Go `readWireLogMeta`: missing is the ordinary answer and means no frame was
/// refused; anything else is an error the caller must not read as intact.
fn read_wire_log_meta(path: &Path) -> Result<WireLogMeta, std::io::Error> {
    match std::fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(WireLogMeta::default()),
        Err(err) => Err(err),
    }
}

/// Go `fileutil.AtomicWriteFile(path, body, 0o600)` — the same writer the state
/// store publishes with, since a plain rename does not replace on Windows.
fn atomic_write(path: &Path, body: &[u8]) -> std::io::Result<()> {
    reasonix_core::fileutil::atomic_write_file(path, body, 0o600)
}

/// Go `s.recordedSession`: the session whose frames are being recorded, and
/// empty when nothing records them. Both the writer and the reader ask it, so
/// what `/trajectory` reports about coverage is the writer's own precondition
/// rather than an inference from the filesystem.
fn recorded_session(ctrl: &Option<Arc<TurnController>>) -> String {
    ctrl.as_ref()
        .map(|ctrl| ctrl.session_path())
        .unwrap_or_default()
}

/// Go `attachWireLog`: mirrors qualifying broadcast frames to this runtime's
/// wire log. Subscribing the same way the SSE handler does means the log sees
/// exactly what a connected client would have. The session path is read per
/// frame, not cached: `/resume` and `/new` swap it underneath and the next row
/// belongs to the new one. The pump owns the subscription for the runtime's
/// life, the way the Go goroutine owns its channel; it ends when the hub
/// closes the broadcast handle.
pub fn attach_mirror(
    bc: Arc<dyn BroadcasterHandle>,
    ctrl: Option<Arc<dyn Controller>>,
    wire: Arc<WireLog>,
) {
    let subscription = bc.subscribe(SubscriptionMode::From(0));
    tokio::spawn(async move {
        let mut subscription = subscription;
        while let Some(frame) = subscription.recv().await {
            let session_path = ctrl
                .as_ref()
                .map(|controller| controller.session_path())
                .unwrap_or_default();
            wire.write(&session_path, &frame.data);
        }
    });
}

/// Go `s.trajectory`: the persisted frames and what they cover. A read that
/// fails is refused rather than answered: an empty array is a claim about the
/// session, and a log that could not be read supports no claim at all.
pub fn trajectory_view(wire: &WireLog, session_path: &str) -> Response {
    if session_path.is_empty() {
        return write_json(&TrajectoryView {
            availability: TrajectoryAvailability::NotRecorded,
            events: Vec::new(),
        });
    }
    let (data, meta) = {
        let _guard = wire.lock();
        (
            std::fs::read(session_wire_log(session_path)),
            read_wire_log_meta(&session_wire_log_meta(session_path)),
        )
    };
    let data = match data {
        Ok(data) => data,
        // No log file is the ordinary answer for a session that has produced no
        // qualifying frame yet.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return unreadable(&err.to_string()),
    };
    let meta = match meta {
        Ok(meta) => meta,
        Err(err) => return unreadable(&err.to_string()),
    };
    let witnessed = meta.truncated;
    let mut events: Vec<Box<RawValue>> = Vec::new();
    for line in String::from_utf8_lossy(&data).lines() {
        if line.trim().is_empty() {
            continue;
        }
        // The frames go out as the writer stored them: a replayed pane must
        // see the bytes that produced the original one. A line that is not
        // JSON is a log this handler cannot vouch for.
        let Ok(raw) = RawValue::from_string(line.to_owned()) else {
            return unreadable("the wire log holds a line that is not JSON");
        };
        events.push(raw);
    }
    // The witness is the only authority. Past the cap the next frame will be
    // refused, but until one is, nothing has been dropped.
    let availability = if witnessed {
        TrajectoryAvailability::Truncated
    } else {
        TrajectoryAvailability::Complete
    };
    write_json(&TrajectoryView {
        availability,
        events,
    })
}

fn unreadable(detail: &str) -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(TRAJECTORY_UNREADABLE, detail.to_owned()),
    )
}

/// Go `replayDropped`: a surface frame was refused after the log reached its cap.
const REPLAY_DROPPED: &str = "dropped";

/// Go `surfaceReplay`: the surfaces the session had, and whether the replay
/// can say that is all of them.
#[derive(Debug, Serialize)]
struct SurfaceReplay {
    surfaces: Vec<ExtensionSurface>,
    #[serde(rename = "incomplete", skip_serializing_if = "String::is_empty")]
    incomplete: String,
}

/// Go `s.extensionSurfaces`: fold persisted ExtensionSurface frames into the
/// replay read model. A frame keeps identity only; its plugin content never
/// enters the log, so a replayed surface reads as expired. Live surfaces from
/// the controller (Go `ctl.ExtensionSurfaces()`) merge on top: for a shared
/// `plugin\x00surface` key the live entry wins over the persisted marker.
pub fn surface_replay(wire: &WireLog, session_path: &str, live: &[ExtensionSurface]) -> Response {
    if session_path.is_empty() {
        return write_json(&SurfaceReplay {
            surfaces: Vec::new(),
            incomplete: String::new(),
        });
    }
    let _guard = wire.lock();
    let data = match std::fs::read(session_wire_log(session_path)) {
        Ok(data) => data,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return surface_unreadable(&err.to_string()),
    };
    let meta = match read_wire_log_meta(&session_wire_log_meta(session_path)) {
        Ok(meta) => meta,
        Err(err) => return surface_unreadable(&err.to_string()),
    };
    let mut found: std::collections::BTreeMap<String, ExtensionSurface> =
        std::collections::BTreeMap::new();
    for line in String::from_utf8_lossy(&data).lines() {
        if line.trim().is_empty() {
            continue;
        }
        let ev: Event = match serde_json::from_str(line) {
            Ok(ev) => ev,
            Err(_) => return surface_unreadable("the wire log holds a line that is not JSON"),
        };
        let Some(surface) = ev.extension else {
            continue;
        };
        if surface.kind == extension_surface::NOTIFICATION {
            continue;
        }
        let key = format!("{}\x00{}", surface.plugin_id, surface.surface_id);
        found.insert(
            key,
            ExtensionSurface {
                code: extension_surface::EXPIRED.to_owned(),
                plugin_id: surface.plugin_id,
                surface_id: surface.surface_id,
                session_id: surface.session_id,
                generation: surface.generation,
                kind: surface.kind,
                ..Default::default()
            },
        );
    }
    // Live surfaces (Go `ctl.ExtensionSurfaces()`) merge on top of the
    // persisted fold, live winning for a shared `plugin\x00surface` key.
    for surface in live {
        let key = format!("{}\x00{}", surface.plugin_id, surface.surface_id);
        found.insert(key, surface.clone());
    }
    let incomplete = if meta.surfaces_dropped {
        REPLAY_DROPPED.to_owned()
    } else {
        String::new()
    };
    write_json(&SurfaceReplay {
        surfaces: found.into_values().collect(),
        incomplete,
    })
}

fn surface_unreadable(detail: &str) -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(SURFACE_REPLAY_UNREADABLE, detail.to_owned()),
    )
}

/// `GET /extensions/surfaces` (extensions.go:15), one per runtime.
pub(crate) fn surface_routes(
    wire: Arc<WireLog>,
    ctrl: Option<Arc<TurnController>>,
) -> axum::Router {
    axum::Router::new()
        .route(
            "/extensions/surfaces",
            get(read_surfaces).fallback(wrong_method),
        )
        .with_state((wire, ctrl))
}

async fn read_surfaces(
    State((wire, ctrl)): State<(Arc<WireLog>, Option<Arc<TurnController>>)>,
) -> Response {
    let live = ctrl
        .as_ref()
        .map(|ctrl| ctrl.extension_surfaces())
        .unwrap_or_default();
    surface_replay(&wire, &recorded_session(&ctrl), &live)
}

/// `GET /trajectory` (routes.go:92), one per runtime, beside the event stream
/// it mirrors.
pub(crate) fn trajectory_routes(
    wire: Arc<WireLog>,
    ctrl: Option<Arc<TurnController>>,
) -> axum::Router {
    axum::Router::new()
        .route("/trajectory", get(read_trajectory).fallback(wrong_method))
        .with_state((wire, ctrl))
}

async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

async fn read_trajectory(
    State((wire, ctrl)): State<(Arc<WireLog>, Option<Arc<TurnController>>)>,
) -> Response {
    trajectory_view(&wire, &recorded_session(&ctrl))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_contract::eventwire::extension::{ExtensionCard, ExtensionForm};
    use serde_json::{Value, json};

    #[test]
    fn the_two_lists_partition_the_kind_taxonomy() {
        // Go's claim is that every emitted kind is classified by one list or
        // the other; the taxonomy is the wire manifest, so a new kind fails
        // here rather than going unrecorded.
        let manifest: Value =
            serde_json::from_str(reasonix_contract::eventwire::MANIFEST).expect("manifest parses");
        let kinds: Vec<&str> = manifest["kinds"]
            .as_array()
            .expect("the manifest lists its kinds")
            .iter()
            .map(|kind| kind.as_str().expect("each manifest entry is its wire name"))
            .collect();
        assert!(kinds.len() >= 36, "manifest listed {}", kinds.len());
        for kind in &kinds {
            assert!(
                WIRE_LOG_KINDS.contains(kind) || WIRE_LOG_SKIPPED.contains(kind),
                "{kind} is in neither wire log list"
            );
        }
        for kind in WIRE_LOG_KINDS {
            assert!(!WIRE_LOG_SKIPPED.contains(kind), "{kind} is in both lists");
            assert!(kinds.contains(kind), "{kind} is not a kernel kind");
        }
        for kind in WIRE_LOG_SKIPPED {
            assert!(kinds.contains(kind), "{kind} is not a kernel kind");
        }
        // The two synthetic transport kinds belong to neither list: the
        // broadcaster makes them per stream, and the log mirrors what the
        // kernel emitted.
        assert!(!keeps_kind("stream_watermark"));
        assert!(!keeps_kind("stream_gap"));
    }

    fn frame(kind: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"kind": kind, "text": "x"})).unwrap()
    }

    fn temp_session(dir: &std::path::Path, id: &str) -> String {
        dir.join(format!("{id}.jsonl"))
            .to_string_lossy()
            .into_owned()
    }

    /// A controller pinned to a fixed transcript path, for the mirror test.
    struct FixedRecorder {
        session_path: String,
    }

    impl Controller for FixedRecorder {
        fn session_path(&self) -> String {
            self.session_path.clone()
        }
        fn session_dir(&self) -> String {
            String::new()
        }
        fn workspace_root(&self) -> String {
            String::new()
        }
    }

    #[tokio::test]
    async fn the_mirror_subscriber_records_kept_frames_to_the_wire_log() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s-mirror");
        let bc = Arc::new(crate::broadcaster::Broadcaster::new());
        let wire = Arc::new(WireLog::new());
        let recorder = Arc::new(FixedRecorder {
            session_path: session.clone(),
        });
        attach_mirror(bc.clone(), Some(recorder), wire.clone());

        bc.emit(Event {
            kind: "message".to_owned(),
            text: "mirrored".to_owned(),
            ..Event::default()
        });

        let path = session_wire_log(&session);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if let Ok(data) = std::fs::read_to_string(&path)
                && data.contains("\"message\"")
            {
                break;
            }
            if std::time::Instant::now() > deadline {
                panic!("the mirror subscriber never recorded the frame");
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let data = std::fs::read_to_string(&path).unwrap();
        assert!(data.contains("\"message\""));
        assert!(data.contains("mirrored"));
    }

    #[test]
    fn only_kept_kinds_are_written_and_nonpersistable_frames_never_are() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s1");
        let wire = WireLog::new();
        wire.write(&session, &frame("message"));
        wire.write(&session, &frame("text"));
        wire.write(&session, &frame("turn_done"));
        wire.write(
            &session,
            serde_json::to_vec(&json!({"kind": "ask_request", "nonPersistable": true}))
                .unwrap()
                .as_slice(),
        );
        let kept = std::fs::read_to_string(session_wire_log(&session)).unwrap();
        let lines: Vec<&str> = kept.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines.len(), 2, "text and the URL ask are not kept");
        assert!(lines[0].contains("\"message\""));
        assert!(lines[1].contains("\"turn_done\""));
        // An unparseable frame and an unknown session write nothing.
        wire.write(&session, b"not json");
        wire.write("", b"{\"kind\":\"message\"}");
        assert_eq!(
            std::fs::read_to_string(session_wire_log(&session)).unwrap(),
            kept
        );
    }

    #[test]
    fn a_surface_frame_is_kept_as_its_marker_and_a_notification_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s2");
        let wire = WireLog::new();
        let surface = serde_json::to_vec(&json!({
            "kind": "extension_surface",
            "extension": {
                "pluginId": "p", "surfaceId": "s", "sessionId": "ss",
                "generation": 3, "kind": "card",
                "card": {"title": "shown once"}
            }
        }))
        .unwrap();
        wire.write(&session, &surface);
        let notification = serde_json::to_vec(&json!({
            "kind": "extension_status",
            "extension": {"pluginId": "p", "surfaceId": "n", "kind": "notification"}
        }))
        .unwrap();
        wire.write(&session, &notification);
        let kept = std::fs::read_to_string(session_wire_log(&session)).unwrap();
        assert_eq!(kept.lines().count(), 1);
        let value: Value = serde_json::from_str(kept.lines().next().unwrap()).unwrap();
        assert_eq!(value["kind"], "extension_surface");
        assert_eq!(value["extension"]["code"], "surface.expired");
        assert_eq!(value["extension"]["generation"], 3);
        assert!(
            value["extension"].get("card").is_none(),
            "the payload is gone"
        );
    }

    #[test]
    fn past_the_cap_frames_drop_and_the_witness_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s3");
        let wire = WireLog::new();
        // Fill past the cap in one write, then let the next frame be refused.
        let big = format!(
            "{}\n",
            serde_json::to_string(
                &json!({"kind": "message", "text": "t".repeat(WIRE_LOG_MAX_BYTES as usize + 1)})
            )
            .unwrap()
        );
        std::fs::write(session_wire_log(&session), &big).unwrap();
        wire.write(&session, &frame("tool_result"));
        assert_eq!(
            std::fs::read_to_string(session_wire_log(&session)).unwrap(),
            big,
            "a frame past the cap is dropped, never appended"
        );
        let meta = std::fs::read_to_string(session_wire_log_meta(&session)).unwrap();
        assert_eq!(meta, "{\"truncated\":true}");
        // The witness, not the file size, is what /trajectory reads.
        let response = trajectory_view(&wire, &session);
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn availability_is_the_witness_answer_and_never_a_size_guess() {
        let dir = tempfile::tempdir().unwrap();
        let wire = WireLog::new();
        // A large log with no witness is a session that grew large, not one
        // that lost frames.
        let session = temp_session(dir.path(), "s4");
        std::fs::write(
            session_wire_log(&session),
            format!(
                "{}\n",
                serde_json::to_string(&json!({"kind": "message"})).unwrap()
            ),
        )
        .unwrap();
        let response = trajectory_view(&wire, &session);
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["availability"], "complete");
        assert_eq!(body["events"].as_array().unwrap().len(), 1);
        // With the witness written, the same frames are a prefix.
        std::fs::write(session_wire_log_meta(&session), "{\"truncated\":true}").unwrap();
        let (_, body) = read(trajectory_view(&wire, &session)).await;
        assert_eq!(body["availability"], "truncated");
        // Nothing records this session: the writer's own precondition, not a
        // missing file.
        let (_, body) = read(trajectory_view(&wire, "")).await;
        assert_eq!(body["availability"], "not_recorded");
        assert_eq!(body["events"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn an_unreadable_witness_is_refused_rather_than_reported_intact() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s5");
        std::fs::write(session_wire_log(&session), "{\"kind\":\"message\"}\n").unwrap();
        std::fs::write(session_wire_log_meta(&session), b"not json").unwrap();
        let response = trajectory_view(&WireLog::new(), &session);
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["code"], TRAJECTORY_UNREADABLE);
    }

    #[tokio::test]
    async fn a_missing_log_is_an_empty_complete_answer() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s6");
        let (status, body) = read(trajectory_view(&WireLog::new(), &session)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["availability"], "complete");
        assert_eq!(body["events"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn an_unrecorded_session_names_no_sidecar() {
        // The stem rule is the store's to own (core/crates/state/src/store/naming.rs);
        // what this writer depends on is that an empty session yields no path at
        // all, so a frame with nothing to record is dropped before any open.
        assert!(session_wire_log("").as_os_str().is_empty());
        assert!(session_wire_log_meta("").as_os_str().is_empty());
        let wire = WireLog::new();
        wire.write("", &frame("message"));
    }

    #[tokio::test]
    async fn the_mounted_route_answers_the_read_model() {
        // A runtime with no write side records nothing, and the route says so
        // rather than answering an empty array that reads as a quiet session.
        use tower::ServiceExt as _;
        let router = trajectory_routes(Arc::new(WireLog::new()), None);
        let response = router
            .oneshot(
                axum::extract::Request::builder()
                    .method(axum::http::Method::GET)
                    .uri("/trajectory")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .expect("router call");
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["availability"], "not_recorded");
        assert_eq!(body["events"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_post_to_the_route_is_a_typed_method_refusal() {
        use tower::ServiceExt as _;
        let router = trajectory_routes(Arc::new(WireLog::new()), None);
        let response = router
            .oneshot(
                axum::extract::Request::builder()
                    .method(axum::http::Method::POST)
                    .uri("/trajectory")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .expect("router call");
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(body["code"], crate::refuse::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn persisted_surfaces_fold_to_expired_identity_and_sort_keys() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s7");
        let wire = WireLog::new();
        let view = serde_json::to_vec(&json!({
            "kind": "extension_surface",
            "extension": {"pluginId": "alpha", "surfaceId": "view", "sessionId": "ss", "generation": 3, "kind": "view", "view": {"body": [{"kind": "text", "value": "PRIVATE"}]}}
        }))
        .unwrap();
        let form = serde_json::to_vec(&json!({
            "kind": "extension_surface",
            "extension": {"pluginId": "beta", "surfaceId": "form", "kind": "form", "form": {"fields": [{"key": "secret", "default": "SECRET"}]}}
        }))
        .unwrap();
        let notification = serde_json::to_vec(&json!({
            "kind": "extension_status",
            "extension": {"pluginId": "beta", "surfaceId": "toast", "kind": "notification"}
        }))
        .unwrap();
        wire.write(&session, &view);
        wire.write(&session, &form);
        wire.write(&session, &notification);

        let response = surface_replay(&wire, &session, &[]);
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::OK);
        let surfaces = body["surfaces"].as_array().unwrap();
        assert_eq!(surfaces.len(), 2);
        assert_eq!(surfaces[0]["pluginId"], "alpha");
        assert_eq!(surfaces[0]["surfaceId"], "view");
        assert_eq!(surfaces[0]["code"], "surface.expired");
        assert!(surfaces[0].get("view").is_none(), "the payload is gone");
        assert_eq!(surfaces[1]["pluginId"], "beta");
        assert_eq!(surfaces[1]["surfaceId"], "form");
        assert!(surfaces[1].get("form").is_none());
        assert_eq!(body["incomplete"], Value::Null);
    }

    #[tokio::test]
    async fn a_live_surface_replaces_the_persisted_expired_marker() {
        // Go surface_history.go:78-80: `ctl.ExtensionSurfaces()` folds over the
        // persisted map, live winning for a shared `plugin\x00surface` key.
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s12");
        let wire = WireLog::new();
        let persisted = serde_json::to_vec(&json!({
            "kind": "extension_surface",
            "extension": {"pluginId": "p", "surfaceId": "view", "sessionId": "ss", "generation": 3, "kind": "view", "view": {"body": [{"kind": "text", "value": "PRIVATE"}]}}
        }))
        .unwrap();
        wire.write(&session, &persisted);

        let live = vec![ExtensionSurface {
            plugin_id: "p".into(),
            surface_id: "view".into(),
            session_id: "ss".into(),
            generation: 3,
            kind: "card".into(),
            card: Some(ExtensionCard {
                title: "still here".into(),
                ..Default::default()
            }),
            ..Default::default()
        }];
        let (status, body) = read(surface_replay(&wire, &session, &live)).await;
        assert_eq!(status, StatusCode::OK);
        let surfaces = body["surfaces"].as_array().unwrap();
        assert_eq!(surfaces.len(), 1);
        assert_ne!(
            surfaces[0]["code"], "surface.expired",
            "the live entry wins over the persisted marker"
        );
        assert_eq!(surfaces[0]["card"]["title"], "still here");
        assert!(surfaces[0].get("view").is_none());
    }

    #[tokio::test]
    async fn live_surfaces_join_persisted_surfaces_by_sorted_key() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s13");
        let wire = WireLog::new();
        wire.write(
            &session,
            &serde_json::to_vec(&json!({
                "kind": "extension_surface",
                "extension": {"pluginId": "alpha", "surfaceId": "view", "kind": "view"}
            }))
            .unwrap(),
        );
        let live = vec![ExtensionSurface {
            plugin_id: "beta".into(),
            surface_id: "form".into(),
            kind: "form".into(),
            form: Some(ExtensionForm {
                title: "live".into(),
                ..Default::default()
            }),
            ..Default::default()
        }];
        let (_, body) = read(surface_replay(&wire, &session, &live)).await;
        let surfaces = body["surfaces"].as_array().unwrap();
        assert_eq!(surfaces.len(), 2);
        assert_eq!(surfaces[0]["pluginId"], "alpha");
        assert_eq!(surfaces[1]["pluginId"], "beta");
        assert_eq!(surfaces[1]["form"]["title"], "live");
    }

    #[tokio::test]
    async fn incomplete_is_dropped_only_when_a_surface_frame_was_refused() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s8");
        let wire = WireLog::new();
        wire.write(
            &session,
            serde_json::to_vec(&json!({"kind": "message"}))
                .unwrap()
                .as_slice(),
        );
        // A plain truncation witness says only the log was cut; no surface was
        // refused, so the replay must not warn about surfaces.
        std::fs::write(session_wire_log_meta(&session), "{\"truncated\":true}").unwrap();
        let (_, body) = read(surface_replay(&wire, &session, &[])).await;
        assert_eq!(body["incomplete"], Value::Null);

        // A surface frame among the refusals marks the replay incomplete.
        std::fs::write(
            session_wire_log_meta(&session),
            "{\"truncated\":true,\"surfacesDropped\":true}",
        )
        .unwrap();
        let (_, body) = read(surface_replay(&wire, &session, &[])).await;
        assert_eq!(body["incomplete"], "dropped");
    }

    #[tokio::test]
    async fn an_unreadable_surface_history_is_a_typed_error() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s9");
        std::fs::write(session_wire_log(&session), "{not json}\n").unwrap();
        let response = surface_replay(&WireLog::new(), &session, &[]);
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["code"], SURFACE_REPLAY_UNREADABLE);

        let session2 = temp_session(dir.path(), "s10");
        std::fs::write(session_wire_log_meta(&session2), "{not json").unwrap();
        let response2 = surface_replay(&WireLog::new(), &session2, &[]);
        let (status2, body2) = read(response2).await;
        assert_eq!(status2, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body2["code"], SURFACE_REPLAY_UNREADABLE);
    }

    #[tokio::test]
    async fn a_missing_log_is_an_empty_replay() {
        let dir = tempfile::tempdir().unwrap();
        let session = temp_session(dir.path(), "s11");
        let response = surface_replay(&WireLog::new(), &session, &[]);
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["surfaces"].as_array().unwrap().is_empty());
        assert_eq!(body["incomplete"], Value::Null);
    }

    #[tokio::test]
    async fn the_mounted_surface_route_answers_the_read_model() {
        use tower::ServiceExt as _;
        let router = surface_routes(Arc::new(WireLog::new()), None);
        let response = router
            .oneshot(
                axum::extract::Request::builder()
                    .method(axum::http::Method::GET)
                    .uri("/extensions/surfaces")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .expect("router call");
        let (status, body) = read(response).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["surfaces"].as_array().unwrap().is_empty());
    }

    async fn read(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }
}
