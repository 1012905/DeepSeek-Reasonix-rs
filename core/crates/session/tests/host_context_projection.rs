//! The host-context projection at the provider boundary: what a previous run
//! left unfinished reaches the request bytes the model actually reads, and
//! only at the tail (Go: `host_context_test.go`'s reaches-the-request-once,
//! plus the prefix the cache keys on).
//!
//! PR #418 gave the journal its producers; this proves the other half — the
//! model is told. A barrier nobody wrote would render nothing, and a block
//! that never reached the wire would be invisible to every test below, so an
//! assertion here fails when either side regresses.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use reasonix_agent::approval::{ApprovalConfig, AskAnswer, mode};
use reasonix_agent::config::AgentConfig;
use reasonix_agent::seams::HostContext;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::adjudication::{adjudication_history, open_barrier};
use reasonix_session::controller::Controller;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::execjournal::{self, Opening};
use reasonix_tools::Registry;

const ADJUDICATION_OPEN: &str = "<interrupted-adjudication>";
const ADJUDICATION_CLOSE: &str = "</interrupted-adjudication>";
const EXECUTION_OPEN: &str = "<interrupted-execution>";
const EXECUTION_CLOSE: &str = "</interrupted-execution>";

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmphostctx")
        .tempdir_in(&base)
        .expect("create host-context test temp dir")
}

fn chunked_sse(frames: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in frames {
        let line = format!("data: {frame}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).into_bytes().as_slice());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

fn text_frame(t: &str) -> String {
    let escaped = t.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"{{"choices":[{{"delta":{{"content":"{escaped}"}}}}]}}"#)
}

fn tool_call_frame(index: usize, id: &str, name: &str, arguments: &str) -> String {
    let escaped = arguments.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":{index},"id":"{id}","function":{{"name":"{name}","arguments":"{escaped}"}}}}]}}}}]}}"#
    )
}

fn usage_frame(prompt: i64, completion: i64, finish: &str) -> String {
    format!(
        r#"{{"choices":[{{"delta":{{}},"finish_reason":"{finish}"}}],"usage":{{"prompt_tokens":{prompt},"completion_tokens":{completion},"total_tokens":{}}}}}"#,
        prompt + completion
    )
}

fn find_head_end(buf: &[u8]) -> usize {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| at + 4)
        .unwrap_or(buf.len())
}

/// Whether the bytes so far complete an HTTP upload: a chunked body ends at
/// its zero terminator, a sized body at its declared length.
fn upload_complete(all: &[u8]) -> bool {
    let head_end = find_head_end(all);
    let head = String::from_utf8_lossy(&all[..head_end]).into_owned();
    if head
        .lines()
        .any(|l| l.eq_ignore_ascii_case("transfer-encoding: chunked"))
    {
        return all.ends_with(b"0\r\n\r\n");
    }
    match head
        .lines()
        .find_map(|l| {
            let (name, value) = l.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0)
    {
        0 => true,
        len => all.len() >= head_end + len,
    }
}

fn decode_chunked(mut rest: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(line_end) = rest.windows(2).position(|w| w == b"\r\n") {
        let size = usize::from_str_radix(String::from_utf8_lossy(&rest[..line_end]).trim(), 16)
            .unwrap_or(0);
        rest = &rest[line_end + 2..];
        if size == 0 {
            break;
        }
        let take = size.min(rest.len());
        out.extend_from_slice(&rest[..take]);
        rest = &rest[take..];
        if rest.starts_with(b"\r\n") {
            rest = &rest[2..];
        }
    }
    out
}

/// One-shot server answering each connection with the next canned response,
/// recording each decoded request body. The block's bytes must be asserted on
/// the transport, not on a struct in this process: that is where the model
/// reads them.
async fn serve_capturing(responses: Vec<Vec<u8>>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    let bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = bodies.clone();
    tokio::spawn(async move {
        for response in responses {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = Vec::new();
            let mut chunk = vec![0u8; 65536];
            loop {
                let n = sock.read(&mut chunk).await.unwrap_or(0);
                if n > 0 {
                    buf.extend_from_slice(&chunk[..n]);
                }
                if n == 0 || upload_complete(&buf) {
                    break;
                }
            }
            let head_end = find_head_end(&buf);
            let head_text = String::from_utf8_lossy(&buf[..head_end]).into_owned();
            let chunked = head_text
                .lines()
                .any(|l| l.eq_ignore_ascii_case("transfer-encoding: chunked"));
            let raw = if chunked {
                decode_chunked(&buf[head_end..])
            } else {
                buf[head_end..].to_vec()
            };
            sink.lock()
                .expect("capture lock")
                .push(String::from_utf8_lossy(&raw).into_owned());
            sock.write_all(&response).await.ok();
            sock.shutdown().await.ok();
        }
    });
    (format!("http://{addr}"), bodies)
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
}

impl Recorder {
    fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn events_of(&self, name: &str) -> Vec<Event> {
        self.events
            .lock()
            .expect("recorder lock")
            .iter()
            .filter(|e| e.kind == name)
            .cloned()
            .collect()
    }
}

impl Sink for Recorder {
    fn emit(&self, e: Event) {
        self.events.lock().expect("recorder lock").push(e);
    }

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

fn registry() -> Arc<Registry> {
    let registry = Registry::new();
    registry.add(reasonix_tools::builtin::ask_tool());
    Arc::new(registry)
}

fn controller(
    base: &str,
    sink: Arc<dyn Sink>,
    session_dir: &str,
    timeout: Duration,
) -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", base, "m");
    cfg.api_key = "k".to_owned();
    let provider: Arc<dyn reasonix_provider::Provider> = Arc::new(build_client(&cfg).unwrap());
    TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "You are the test kernel.".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider,
        registry: registry(),
        sink,
        workspace_root: ".".to_owned(),
        session_dir: session_dir.to_owned(),
        label: "m".to_owned(),
        approval: Some(ApprovalConfig {
            mode: mode::ASK,
            timeout,
        }),
        policy: reasonix_agent::approval::Policy::default(),
        memory: None,
    })
}

fn transcript_of(ctrl: &TurnController) -> PathBuf {
    let raw = ctrl.session_path();
    assert!(!raw.is_empty(), "the turn pinned a transcript path");
    PathBuf::from(raw)
}

/// The request's message list as JSON, so an assertion can name a position
/// rather than only a substring.
fn messages_of(body: &str) -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(body).expect("request body is JSON");
    v.get("messages")
        .expect("messages array")
        .as_array()
        .expect("array")
        .clone()
}

/// The message contents as the transport sent them. The wire escapes `<` as
/// `\u003c`, so a block is matched here and never against the raw body.
fn contents_of(body: &str) -> Vec<String> {
    messages_of(body)
        .iter()
        .map(|m| m["content"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn one_text_turn(text: &str) -> Vec<Vec<u8>> {
    vec![chunked_sse(&[
        &text_frame(text),
        &usage_frame(10, 4, "stop"),
        "[DONE]",
    ])]
}

/// Seeds one barrier the journal left open — the dead run's whole residue —
/// and one delegation it never settled.
fn seed_interrupted(transcript: &Path) {
    open_barrier(transcript, "ask-dead", "ask", "which library")
        .expect("seed the adjudication journal");
    execjournal::open(
        transcript,
        &Opening {
            id: "exec-dead".to_owned(),
            name: "docs sweep".to_owned(),
            grant: "read:workspace".to_owned(),
            ..Default::default()
        },
    )
    .expect("seed the execution journal");
    // The claim is this process's, and an interruption is only an
    // interruption once nobody owns it: this is what a restart leaves.
    execjournal::disown(transcript);
    assert_eq!(execjournal::interrupted(transcript).len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupted_run_reaches_the_provider_request_bytes() {
    let (base, bodies) = serve_capturing(one_text_turn("carried on")).await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        Duration::from_secs(5),
    );
    ctrl.ensure_session_path();
    seed_interrupted(&transcript_of(&ctrl));

    let receipt = ctrl.submit("continue").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");

    let captured = bodies.lock().expect("capture lock").clone();
    assert_eq!(captured.len(), 1, "one request for one turn");
    let contents = contents_of(&captured[0]);
    let carried = |needle: &str| contents.iter().filter(|c| c.contains(needle)).count();
    assert_eq!(carried(ADJUDICATION_OPEN), 1, "both halves reach the wire");
    assert_eq!(
        carried(EXECUTION_OPEN),
        1,
        "the delegation half reaches the wire"
    );
    // Once each: a block the request carried twice would read as two runs.
    assert_eq!(carried(ADJUDICATION_CLOSE), 1);
    assert_eq!(carried(EXECUTION_CLOSE), 1);
    let joined = contents.join("\n");
    assert!(joined.contains("which library"), "the barrier is named");
    assert!(
        joined.contains("exec-dead") && joined.contains("docs sweep"),
        "the delegation is named, not just counted"
    );

    // The tail, in Go's order: provenance about the interrupted barriers,
    // then the interrupted delegations, and nothing after them.
    let msgs = messages_of(&captured[0]);
    let startswith = |open: &str| {
        msgs.iter()
            .position(|m| m["content"].as_str().is_some_and(|c| c.starts_with(open)))
    };
    let adj = startswith(ADJUDICATION_OPEN).expect("the adjudication block is its own message");
    let exec = startswith(EXECUTION_OPEN).expect("the execution block is its own message");
    assert_eq!(adj + 1, exec, "one block per message, barriers first");
    assert_eq!(exec, msgs.len() - 1, "the host blocks are the tail");
    assert_eq!(msgs[adj]["role"], "user");
    assert_eq!(msgs[exec]["role"], "user");
    // The prompt the user actually typed precedes them: the host speaks last.
    let prompt = msgs
        .iter()
        .position(|m| m["content"].as_str() == Some("continue"))
        .expect("the prompt reaches the request");
    assert!(prompt < adj, "the host tail follows the turn's prompt");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cache_stable_prefix_is_the_same_bytes_across_turns() {
    let (base, bodies) = serve_capturing(vec![
        chunked_sse(&[&text_frame("one"), &usage_frame(10, 3, "stop"), "[DONE]"]),
        chunked_sse(&[&text_frame("two"), &usage_frame(10, 3, "stop"), "[DONE]"]),
    ])
    .await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        Duration::from_secs(5),
    );
    ctrl.ensure_session_path();
    let transcript = transcript_of(&ctrl);
    // Only the execution half survives a committed turn: a completed turn
    // clears its in-flight marker, and that is what stops an inherited
    // barrier from following every later request. The delegation journal
    // holds no such marker, so the block is present on both turns and the
    // two requests differ only in what the tail is appended to.
    execjournal::open(
        &transcript,
        &Opening {
            id: "exec-dead".to_owned(),
            name: "docs sweep".to_owned(),
            ..Default::default()
        },
    )
    .expect("seed the execution journal");
    execjournal::disown(&transcript);

    for prompt in ["first", "second"] {
        let receipt = ctrl.submit(prompt).await.expect("admitted");
        assert!(receipt.error.is_none(), "{receipt:?}");
    }

    let captured = bodies.lock().expect("capture lock").clone();
    assert_eq!(captured.len(), 2);
    // Each message as (transport bytes, decoded content): the cache keys on
    // the former, the block is identified in the latter, because the wire
    // escapes `<` and a substring test on the bytes would find nothing.
    let pairs = |body: &str| -> Vec<(String, String)> {
        messages_of(body)
            .iter()
            .map(|m| {
                (
                    serde_json::to_string(m).expect("canonical message"),
                    m["content"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    };
    let one = pairs(&captured[0]);
    let two = pairs(&captured[1]);
    let block = |msg: &(String, String)| msg.1.starts_with(EXECUTION_OPEN);
    assert_eq!(one.iter().filter(|m| block(m)).count(), 1, "turn one");
    assert_eq!(two.iter().filter(|m| block(m)).count(), 1, "turn two");
    let transcript_only = |msgs: &[(String, String)]| -> Vec<String> {
        msgs.iter()
            .filter(|m| !block(m))
            .map(|m| m.0.clone())
            .collect()
    };
    let (one_body, two_body) = (transcript_only(&one), transcript_only(&two));
    assert_eq!(one_body.len(), 2, "system + prompt, block removed");
    assert!(
        two_body.len() == one_body.len() + 2 && two_body[..one_body.len()] == one_body[..],
        "the cacheable region must extend verbatim\none: {one_body:?}\ntwo: {two_body:?}"
    );
    // The tool contract is the other half of the prefix.
    let tools_of = |body: &str| -> String {
        let v: serde_json::Value = serde_json::from_str(body).expect("JSON");
        serde_json::to_string(&v["tools"]).expect("canonical tools")
    };
    assert_eq!(
        tools_of(&captured[0]),
        tools_of(&captured[1]),
        "the tool contract is part of the cache-stable prefix"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_interrupted_owes_the_request_no_block() {
    let (base, bodies) = serve_capturing(one_text_turn("clean")).await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        Duration::from_secs(5),
    );
    let receipt = ctrl.submit("hello").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");

    let captured = bodies.lock().expect("capture lock").clone();
    assert_eq!(captured.len(), 1);
    let contents = contents_of(&captured[0]);
    assert!(
        !contents.iter().any(|c| c.contains(ADJUDICATION_OPEN))
            && !contents.iter().any(|c| c.contains(EXECUTION_OPEN)),
        "an unbroken run adds no block: {contents:?}"
    );
    assert_eq!(contents.len(), 2, "system + prompt, and nothing derived");
    assert!(ctrl.request_context_blocks().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_barrier_with_a_live_owner_is_not_an_interruption() {
    let ask_args = r#"{"questions":[{"header":"Library","question":"which library","options":[{"label":"A"},{"label":"B"}]}]}"#;
    let (base, bodies) = serve_capturing(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_ask", "ask", ask_args),
            &usage_frame(10, 8, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[
            &text_frame("Picked A."),
            &usage_frame(20, 5, "stop"),
            "[DONE]",
        ]),
    ])
    .await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        Duration::from_secs(5),
    );
    let submit_ctrl = ctrl.clone();
    let submission = tokio::spawn(async move { submit_ctrl.submit("ask me").await });

    let poll = rec.clone();
    let live_id = tokio::time::timeout(Duration::from_secs(10), async move {
        loop {
            if let Some(a) = poll
                .events_of("ask_request")
                .first()
                .and_then(|e| e.ask.as_ref())
            {
                break a.id.clone();
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("an ask_request reached the recorder");

    // A second barrier the journal left open with nobody behind it is the
    // only one the projection names. The journal cannot tell the two apart —
    // both are open records with no terminal line — so only live ownership
    // does, and rendering the pending one as an interruption would tell the
    // model to re-ask what the user is being asked right now.
    open_barrier(&transcript_of(&ctrl), "ask-dead", "ask", "a lost question")
        .expect("seed the journal");
    let open: Vec<String> = adjudication_history(&transcript_of(&ctrl))
        .into_iter()
        .filter(|entry| entry.open())
        .map(|entry| entry.id)
        .collect();
    assert_eq!(
        open.len(),
        2,
        "the journal holds both the live card and the dead one: {open:?}"
    );
    let blocks = ctrl.request_context_blocks();
    assert_eq!(
        blocks.len(),
        1,
        "one block, the adjudication half: {blocks:?}"
    );
    assert!(
        blocks[0].contains("a lost question"),
        "the unowned barrier is named: {}",
        blocks[0]
    );
    assert!(
        !blocks[0].contains("which library"),
        "the pending barrier {live_id} is a question being asked, never an interruption: {}",
        blocks[0]
    );
    assert!(!blocks[0].contains(EXECUTION_OPEN));

    assert!(ctrl.answer(
        &live_id,
        vec![AskAnswer {
            id: "q1".to_owned(),
            selected: vec!["A".to_owned()],
        }]
    ));
    let receipt = submission.await.expect("turn task").expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");

    // The live card never appears on the wire. The dead one does, from the
    // round after it was seeded: it is open with nobody left to answer it,
    // which is exactly what the other round's card is not.
    let captured = bodies.lock().expect("capture lock").clone();
    assert_eq!(captured.len(), 2);
    let first = contents_of(&captured[0]);
    assert!(
        !first.iter().any(|c| c.contains(ADJUDICATION_OPEN)),
        "nothing was interrupted before the first round: {first:?}"
    );
    for body in &captured {
        let contents = contents_of(body);
        let blocks: Vec<&String> = contents
            .iter()
            .filter(|c| c.contains(ADJUDICATION_OPEN))
            .collect();
        assert!(
            blocks.iter().all(|b| !b.contains("which library")),
            "a question the user is being asked now is never an interruption: {blocks:?}"
        );
    }
    let second = contents_of(&captured[1]);
    assert!(
        second.iter().any(|c| c.contains("a lost question")),
        "the unowned barrier is named on the round after it was seeded: {second:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_projection_recomputes_rather_than_repeating_a_closed_barrier() {
    let (base, bodies) = serve_capturing(vec![
        chunked_sse(&[&text_frame("one"), &usage_frame(10, 3, "stop"), "[DONE]"]),
        chunked_sse(&[&text_frame("two"), &usage_frame(10, 3, "stop"), "[DONE]"]),
    ])
    .await;
    let dir = tempdir();
    let rec = Recorder::shared();
    let ctrl = controller(
        &base,
        rec.clone(),
        &dir.path().to_string_lossy(),
        Duration::from_secs(5),
    );
    ctrl.ensure_session_path();
    open_barrier(&transcript_of(&ctrl), "ask-dead", "ask", "which library")
        .expect("seed the journal");

    let receipt = ctrl.submit("first").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    let after_turn_one = ctrl.request_context_blocks();
    assert!(
        after_turn_one.is_empty(),
        "the committed turn cleared its marker, so the handover is over: {after_turn_one:?}"
    );

    let receipt = ctrl.submit("second").await.expect("admitted");
    assert!(receipt.error.is_none(), "{receipt:?}");
    let captured = bodies.lock().expect("capture lock").clone();
    assert_eq!(captured.len(), 2);
    let carried = |body: &str| {
        contents_of(body)
            .iter()
            .any(|c| c.contains(ADJUDICATION_OPEN))
    };
    assert!(
        carried(&captured[0]),
        "the turn that took the barrier over was told"
    );
    assert!(
        !carried(&captured[1]),
        "and the next one is not: {:?}",
        contents_of(&captured[1])
    );
}
