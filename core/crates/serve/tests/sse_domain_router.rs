//! SSE-001 at the router boundary: producer-side domain events converted into
//! wire frames, streamed through the real `build_router` SSE transport, and
//! replayed with the same numbering and payloads. The runtime is the host
//! stub; the router, broadcaster, encoder and replay route are the real ones.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, Request, StatusCode};
use bytes::Bytes;
use reasonix_contract::event::{
    DomainEvent, Payload, TextDelta, ToolProgress, TurnDone, TurnStarted, UsageFrame,
};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::tool::Tool;
use reasonix_contract::eventwire::usage::Usage;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::controller::Controller;
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_session::model::RuntimeId;
use tower::ServiceExt as _;

struct HostRuntime;

impl Controller for HostRuntime {
    fn session_path(&self) -> String {
        String::new()
    }
    fn session_dir(&self) -> String {
        String::new()
    }
    fn workspace_root(&self) -> String {
        "C:\\host\\workspace".to_owned()
    }
}

fn tempdir() -> tempfile::TempDir {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpsse")
        .tempdir_in(&base)
        .expect("create serve test temp dir")
}

fn request_get(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .body(Body::empty())
        .expect("request builds")
}

async fn oneshot(router: Router, request: Request<Body>) -> axum::response::Response {
    router.oneshot(request).await.expect("router call")
}

/// Parses one SSE frame's `id:`/`data:` lines.
fn sse_frame(chunk: &[u8]) -> (Option<i64>, serde_json::Value) {
    let text = String::from_utf8_lossy(chunk);
    let mut seq = None;
    let mut data = None;
    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix("id: ") {
            seq = rest.trim().parse().ok();
        } else if let Some(rest) = line.strip_prefix("data: ") {
            data = Some(rest);
        }
    }
    let data = data.expect("an SSE frame carries a data line");
    let value: serde_json::Value = serde_json::from_str(data).expect("frame data is JSON");
    (seq, value)
}

/// The turn's events, built the way a producer builds them: a payload variant
/// through the internal switch, never a kind string.
fn turn() -> Vec<Event> {
    vec![
        DomainEvent::new(Payload::TurnStarted(TurnStarted {
            text: "hello".to_owned(),
            authored_turn: Some(1),
            model_ref: "vendor/model".to_owned(),
            ..TurnStarted::default()
        }))
        .into_wire(),
        DomainEvent::new(Payload::Text(TextDelta {
            text: "hel".to_owned(),
        }))
        .into_wire(),
        DomainEvent::new(Payload::Text(TextDelta {
            text: "lo".to_owned(),
        }))
        .into_wire(),
        DomainEvent::new(Payload::ToolResult(Box::new(Tool {
            id: "t1".to_owned(),
            name: "bash".to_owned(),
            output: "ok".to_owned(),
            ..Tool::default()
        })))
        .into_wire(),
        DomainEvent::new(Payload::Usage(UsageFrame {
            usage: Some(Box::new(Usage {
                prompt_tokens: 1200,
                completion_tokens: 300,
                total_tokens: 1500,
                ..Usage::default()
            })),
            model_ref: "vendor/model".to_owned(),
        }))
        .into_wire(),
        DomainEvent::new(Payload::ToolProgress(ToolProgress {
            id: "t2".to_owned(),
            channel: String::new(),
            output: "chunk".to_owned(),
        }))
        .into_wire(),
        DomainEvent::new(Payload::TurnDone(TurnDone {
            outcome: "no_progress".to_owned(),
            work_duration_ms: 9,
            ..TurnDone::default()
        }))
        .into_wire(),
    ]
}

#[tokio::test]
async fn domain_events_keep_replay_numbering_and_payload_at_the_router() {
    use tokio_stream::StreamExt as _;

    let tmp = tempdir();
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: tmp.path().to_path_buf(),
    }));
    let bc = Arc::new(Broadcaster::new());
    hub.adopt(
        RuntimeId("r1".to_owned()),
        Arc::new(HostRuntime),
        Some(bc.clone()),
    );
    let app = build_router(hub.clone(), RouterConfig::default());

    let response = oneshot(app.clone(), request_get("/rt/r1/events")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(CONTENT_TYPE),
        Some(&HeaderValue::from_static("text/event-stream"))
    );
    let mut stream = response.into_body().into_data_stream();
    let connected = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("connect frame timed out")
        .expect("stream ended early")
        .expect("frame bytes");
    assert_eq!(connected, Bytes::from_static(b": connected\n\n"));

    let sent = turn();
    for event in &sent {
        bc.emit(event.clone());
    }
    let want_kinds = [
        "turn_started",
        "text",
        "text",
        "tool_result",
        "usage",
        "tool_progress",
        "turn_done",
    ];
    let want_numbering = [Some(1), None, None, Some(2), Some(3), None, Some(4)];

    let mut seen = Vec::new();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .expect("frame timed out")
            .expect("stream ended early")
            .expect("frame bytes");
        let (seq, value) = sse_frame(&chunk);
        let event: Event = serde_json::from_value(value).expect("frame decodes under the contract");
        let done = event.kind == "turn_done";
        seen.push((seq, event));
        if done {
            break;
        }
    }
    let live: Vec<(Option<i64>, String)> = seen
        .iter()
        .map(|(seq, event)| (*seq, event.kind.clone()))
        .collect();
    assert_eq!(
        live.iter()
            .map(|(_, kind)| kind.as_str())
            .collect::<Vec<_>>(),
        want_kinds
    );
    assert_eq!(
        live.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
        want_numbering
    );

    // Every numbered frame carries the payload the producer wrote and the
    // sequence the transport assigned; droppable deltas keep none.
    for (index, (seq, event)) in seen.iter().enumerate() {
        let mut expected = sent[index].clone();
        expected.seq = seq.unwrap_or(0);
        assert_eq!(event, &expected, "frame {} payload identity", index);
    }
    let usage = seen[4].1.usage.as_ref().expect("usage frame");
    assert_eq!(usage.prompt_tokens, 1200);
    assert_eq!(usage.total_tokens, 1500);
    assert_eq!(seen[3].1.tool.as_ref().expect("tool frame").id, "t1");
    assert_eq!(
        seen[5].1.tool.as_ref().expect("progress frame").output,
        "chunk"
    );

    // Replay: the numbered log, same order, same payloads, same numbering. The
    // droppable delta frames are not held.
    let replay = oneshot(app, request_get("/rt/r1/events/replay?lastEventId=0")).await;
    let body = axum::body::to_bytes(replay.into_body(), 1 << 20)
        .await
        .expect("replay body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("replay JSON");
    assert_eq!(json["complete"], true);
    assert_eq!(json["watermark"], 4);
    let frames = json["frames"].as_array().expect("frames array");
    assert_eq!(frames.len(), 4);
    let want_replay = ["turn_started", "tool_result", "usage", "turn_done"];
    for (index, frame) in frames.iter().enumerate() {
        let event: Event = serde_json::from_value(frame.clone()).expect("replay frame decodes");
        assert_eq!(event.kind, want_replay[index]);
        assert_eq!(event.seq, index as i64 + 1);
    }
    let first: Event = serde_json::from_value(frames[0].clone()).expect("turn_started frame");
    assert_eq!(first.text, "hello");
    assert_eq!(first.authored_turn, Some(1));
}
