//! S1 协议层验收：用脚本化 fake agent 跑通握手、会话、回合、反向请求与超时

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use acp2rsjp::acp::{Connection, Error, Incoming, SpawnSpec, answer, init, session, update};
use agent_client_protocol_schema::v1::SessionId;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn spawn(script: &str) -> (Connection, Receiver<Incoming>) {
    let spec = SpawnSpec {
        command: env!("CARGO_BIN_EXE_fake-acp-agent").to_owned(),
        args: vec![fixture(script).to_string_lossy().into_owned()],
        cwd: Some(std::env::temp_dir()),
        env: Vec::new(),
    };
    Connection::connect(&spec).expect("spawn fake agent")
}

fn cwd() -> PathBuf {
    std::env::temp_dir()
}

#[test]
fn handshake_and_session() {
    let (conn, _incoming) = spawn("basic.jsonl");
    let response = init::initialize(&conn, "test", "0.1.0").expect("initialize");
    assert_eq!(response.protocol_version.as_u16(), 1);
    assert_eq!(
        response.agent_info.as_ref().map(|info| info.name.as_str()),
        Some("fake")
    );

    let created = session::new_session(&conn, &cwd(), Vec::new()).expect("session/new");
    assert_eq!(created.session_id.to_string(), "a-1");
}

#[test]
fn prompt_streams_updates() {
    let (conn, incoming) = spawn("basic.jsonl");
    init::initialize(&conn, "test", "0.1.0").expect("initialize");
    let created = session::new_session(&conn, &cwd(), Vec::new()).expect("session/new");

    let (response, updates) = run_turn(&conn, &incoming, &created.session_id, "hi", false);

    assert_eq!(
        serde_json::to_value(response.stop_reason).unwrap(),
        serde_json::json!("end_turn")
    );
    let kinds: Vec<update::UpdateKind> = updates.iter().map(|item| item.kind).collect();
    assert!(kinds.contains(&update::UpdateKind::AgentThought));
    assert!(kinds.contains(&update::UpdateKind::AgentMessage));
    assert!(updates.iter().all(|item| item.session.to_string() == "a-1"));
}

#[test]
fn permission_round_trip() {
    let (conn, incoming) = spawn("permission.jsonl");
    init::initialize(&conn, "test", "0.1.0").expect("initialize");
    let created = session::new_session(&conn, &cwd(), Vec::new()).expect("session/new");

    let (response, updates) = run_turn(&conn, &incoming, &created.session_id, "run", true);

    assert_eq!(
        serde_json::to_value(response.stop_reason).unwrap(),
        serde_json::json!("end_turn")
    );
    let kinds: Vec<update::UpdateKind> = updates.iter().map(|item| item.kind).collect();
    assert!(kinds.contains(&update::UpdateKind::ToolCall));
    assert!(kinds.contains(&update::UpdateKind::ToolCallUpdate));
    assert!(kinds.contains(&update::UpdateKind::AgentMessage));
}

#[test]
fn reverse_requests_are_answered() {
    let (conn, incoming) = spawn("reverse.jsonl");
    init::initialize(&conn, "test", "0.1.0").expect("initialize");
    let created = session::new_session(&conn, &cwd(), Vec::new()).expect("session/new");

    // elicitation 回 decline；fs/terminal 未声明能力，回 method not found
    let (response, updates) = run_turn(&conn, &incoming, &created.session_id, "go", true);

    assert_eq!(
        serde_json::to_value(response.stop_reason).unwrap(),
        serde_json::json!("end_turn")
    );
    assert!(
        updates
            .iter()
            .any(|item| item.kind == update::UpdateKind::AgentMessage)
    );
}

#[test]
fn prompt_timeout_is_reported() {
    let (conn, _incoming) = spawn("slow.jsonl");
    init::initialize(&conn, "test", "0.1.0").expect("initialize");
    let created = session::new_session(&conn, &cwd(), Vec::new()).expect("session/new");

    let error = session::prompt(
        &conn,
        &created.session_id,
        vec![session::text_prompt("hi")],
        Duration::from_millis(50),
    )
    .expect_err("prompt must time out");
    assert!(matches!(error, Error::Timeout(_)), "got {error:?}");
}

#[test]
fn unknown_method_is_rpc_error() {
    let (conn, _incoming) = spawn("basic.jsonl");
    init::initialize(&conn, "test", "0.1.0").expect("initialize");

    let error = session::list_sessions(&conn, None, None).expect_err("list is not scripted");
    match error {
        Error::Rpc { code, .. } => assert_eq!(code, -32601),
        other => panic!("expected rpc error, got {other:?}"),
    }
}

#[test]
fn session_methods_round_trip() {
    let (conn, _incoming) = spawn("full.jsonl");
    init::initialize(&conn, "test", "0.1.0").expect("initialize");
    let created = session::new_session(&conn, &cwd(), Vec::new()).expect("session/new");

    let modes = created.modes.expect("modes");
    assert_eq!(modes.current_mode_id.to_string(), "code");
    assert_eq!(modes.available_modes.len(), 2);
    let options = created.config_options.expect("config options");
    assert_eq!(options[0].id.to_string(), "model");

    let listed = session::list_sessions(&conn, None, None).expect("session/list");
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].session_id.to_string(), "a-1");

    session::set_mode(&conn, &created.session_id, "plan", session::CALL_TIMEOUT).expect("set_mode");
    session::set_config_option(
        &conn,
        &created.session_id,
        "model",
        "m2",
        session::CALL_TIMEOUT,
    )
    .expect("set_config");
    session::load_session(
        &conn,
        &created.session_id,
        &cwd(),
        Vec::new(),
        session::CALL_TIMEOUT,
    )
    .expect("load");
    session::resume_session(
        &conn,
        &created.session_id,
        &cwd(),
        Vec::new(),
        session::CALL_TIMEOUT,
    )
    .expect("resume");
    session::close_session(&conn, &created.session_id).expect("close");
    session::delete_session(&conn, &created.session_id).expect("delete");
}

#[test]
fn malformed_frame_does_not_break_the_connection() {
    let (conn, incoming) = spawn("malformed.jsonl");

    let first = incoming
        .recv_timeout(Duration::from_secs(2))
        .expect("prologue frame");
    assert!(matches!(first, Incoming::Malformed(_)), "got {first:?}");

    let response = init::initialize(&conn, "test", "0.1.0").expect("initialize");
    assert_eq!(response.protocol_version.as_u16(), 1);
}

/// 并发跑一个回合：调用线程等 prompt 响应，当前线程消费通知与反向请求
fn run_turn(
    conn: &Connection,
    incoming: &Receiver<Incoming>,
    session_id: &SessionId,
    text: &str,
    answer_requests: bool,
) -> (
    agent_client_protocol_schema::v1::PromptResponse,
    Vec<update::Notification>,
) {
    let prompt_conn = conn.clone();
    let prompt_session = session_id.clone();
    let prompt_text = text.to_owned();
    let (done_tx, done_rx) = channel();
    std::thread::spawn(move || {
        let outcome = session::prompt(
            &prompt_conn,
            &prompt_session,
            vec![session::text_prompt(&prompt_text)],
            Duration::from_secs(10),
        );
        let _ = done_tx.send(outcome);
    });

    let mut updates = Vec::new();
    let response = loop {
        match incoming.recv_timeout(Duration::from_millis(30)) {
            Ok(message) => apply(message, conn, &mut updates, answer_requests),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => panic!("agent closed"),
        }
        if let Ok(outcome) = done_rx.try_recv() {
            // 响应先到、最后几条通知仍在队列里：先排空再收尾
            while let Ok(message) = incoming.try_recv() {
                apply(message, conn, &mut updates, answer_requests);
            }
            break outcome.expect("prompt");
        }
    };

    (response, updates)
}

fn apply(
    message: Incoming,
    conn: &Connection,
    updates: &mut Vec<update::Notification>,
    answer_requests: bool,
) {
    match message {
        Incoming::Notification { method, params } => {
            if method == "session/update" {
                updates.push(update::parse(&params).expect("valid update"));
            }
        }
        Incoming::Request { id, method, .. } => {
            if answer_requests {
                match method.as_str() {
                    "session/request_permission" => {
                        answer::permission_selected(conn, &id, "allow").expect("respond");
                    }
                    "elicitation/create" => {
                        answer::elicitation_decline(conn, &id).expect("respond");
                    }
                    other => {
                        let _ = answer::method_not_found(conn, &id, other);
                    }
                }
            } else {
                let _ = answer::method_not_found(conn, &id, &method);
            }
        }
        Incoming::Malformed(message) => eprintln!("[frame] {message}"),
        Incoming::Marker(_) => {}
    }
}
