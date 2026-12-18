//! The host-context seam at the request boundary, on both paths a request can
//! take (Go: `host_context_test.go`'s reaches-the-request-once over
//! `ContextWindow` 0 and 100_000 — the loop with and without the window
//! machine). The session crate's effect test proves the blocks come from the
//! durable journals; this proves the spine appends them exactly once, at the
//! tail, however the request was shaped.

mod support;

use std::sync::Arc;

use reasonix_agent::seams::HostContext;
use reasonix_agent::window::WindowConfig;
use reasonix_tools::Registry;
use support::{
    Fixture, chunked_sse, fixture, fixture_with_config, registry_with_readers, serve_capturing,
    text_frame, usage_frame,
};

/// A fixed host answer to what the request is owed.
struct Fixed {
    blocks: Vec<String>,
}

impl HostContext for Fixed {
    fn request_context_blocks(&self) -> Vec<String> {
        self.blocks.clone()
    }
}

const ADJUDICATION: &str = "<interrupted-adjudication>\na run stopped\n</interrupted-adjudication>";
const BLANK: &str = "   \n ";

fn one_turn() -> Vec<Vec<u8>> {
    vec![chunked_sse(&[
        &text_frame("ok"),
        &usage_frame(7, 2, "stop"),
        "[DONE]",
    ])]
}

fn contents_of(body: &str) -> Vec<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(body).expect("request body is JSON");
    v["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .map(|m| {
            (
                m["role"].as_str().unwrap_or_default().to_owned(),
                m["content"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

/// Runs one turn with the seam installed, and with the window machine when
/// asked. `window_first` covers the other installation order: either object
/// can be built first, and the tail must not depend on which.
async fn run(with_window: bool, window_first: bool) -> Vec<(String, String)> {
    let (base, bodies) = serve_capturing(one_turn()).await;
    let registry: Arc<Registry> = registry_with_readers();
    let Fixture { agent, session, .. } =
        fixture_with_config(&base, registry.clone(), Default::default()).await;
    let host = Arc::new(Fixed {
        blocks: vec![ADJUDICATION.to_owned(), BLANK.to_owned(), String::new()],
    });
    let make_window = || {
        Arc::new(reasonix_agent::Window::new(
            WindowConfig {
                context_window: 40_000,
                compact_ratio: 0.5,
                model_ref: "relay/m".to_owned(),
                system_prompt: "You are the test kernel.".to_owned(),
                ..WindowConfig::default()
            },
            session.clone(),
            registry.clone(),
            Arc::new(reasonix_agent::Discard),
        ))
    };
    if window_first {
        agent.set_window(make_window());
        agent.set_host_context(host);
    } else {
        agent.set_host_context(host);
        if with_window {
            agent.set_window(make_window());
        }
    }
    agent.run("continue").await.expect("turn");
    let captured = bodies.lock().expect("capture lock").clone();
    assert_eq!(captured.len(), 1, "one request for one turn");
    contents_of(&captured[0])
}

fn carried(contents: &[(String, String)]) -> usize {
    contents
        .iter()
        .filter(|(_, c)| c.contains("<interrupted-adjudication>"))
        .count()
}

#[tokio::test]
async fn the_host_block_reaches_the_request_once_without_the_window_machine() {
    let contents = run(false, false).await;
    assert_eq!(carried(&contents), 1, "the block reaches the wire once");
    // A blank block is no block: the seam owes nothing, not an empty message.
    assert!(
        !contents.iter().any(|(_, c)| c.trim().is_empty()),
        "a blank block never becomes a message: {contents:?}"
    );
    assert_eq!(contents[0].0, "system", "the prefix still leads");
    assert_eq!(
        contents.last().expect("tail").1,
        ADJUDICATION,
        "the host speaks last, after the transcript"
    );
}

#[tokio::test]
async fn the_host_block_reaches_the_request_once_with_the_window_machine() {
    for window_first in [false, true] {
        let contents = run(true, window_first).await;
        assert_eq!(
            carried(&contents),
            1,
            "the window must not append the tail a second time (window_first {window_first}): \
             {contents:?}"
        );
        assert_eq!(contents[0].0, "system", "the prefix still leads");
        assert_eq!(
            contents.last().expect("tail").1,
            ADJUDICATION,
            "the block is the tail (window_first {window_first})"
        );
    }
}

#[tokio::test]
async fn no_seam_leaves_the_request_as_the_transcript_alone() {
    let (base, bodies) = serve_capturing(one_turn()).await;
    let f = fixture(&base, registry_with_readers()).await;
    f.agent.run("continue").await.expect("turn");
    let captured = bodies.lock().expect("capture lock").clone();
    let contents = contents_of(&captured[0]);
    assert!(
        !contents
            .iter()
            .any(|(_, c)| c.contains("<interrupted-adjudication>")),
        "a nil seam is Go's nil posture: nothing is owed: {contents:?}"
    );
    assert_eq!(contents.len(), 2, "system + prompt");
}
