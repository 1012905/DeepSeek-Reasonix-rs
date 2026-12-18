//! RCIP 编排工具：从调用体到宿主应答的整条链路

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use serde_json::{Value, json};
use tui_model::{
    AdapterEvent, AdapterInfo, CapabilitySet, EventNotification, RequestId, RequestKind, Seq,
    SessionId, SessionMeta, SessionStatus, UiOption, UiRequest, caps,
};
use tui_orch::{
    BranchCatalog, BranchCatalogState, FailureCode, OrchFailure, OrchPolicy, WorktreeSpec,
};
use tui_rcip::{CallResult, Status};
use tui_shell::Shell;

#[path = "../src/orch/blocking.rs"]
#[allow(dead_code)]
mod blocking;
#[path = "../src/orch/host.rs"]
#[allow(dead_code)]
mod orch_host;
#[path = "../src/orch/tools.rs"]
mod orch_tools;

// 源文件按产品树的分层互相引用，测试树补出同样的路径
mod orch {
    pub(crate) use crate::blocking;
    pub(crate) use crate::orch_host as host;
}

use orch_host::{BranchReader, OrchHost, WorktreeExecutor};
use orch_tools::ToolContext;

/// 读工具不碰 worktree；真被调用就是测试写错了
struct NoWorktree;

impl WorktreeExecutor for NoWorktree {
    fn submit(
        &mut self,
        _request: u64,
        _dir: PathBuf,
        _spec: WorktreeSpec,
    ) -> Result<(), OrchFailure> {
        Err(OrchFailure::new(
            FailureCode::WorktreeFailed,
            "read tools do not prepare worktrees",
        ))
    }

    fn try_result(&mut self) -> Option<(u64, Result<PathBuf, OrchFailure>)> {
        None
    }
}

#[derive(Clone, Default)]
struct FakeBranches {
    state: Rc<RefCell<FakeBranchesState>>,
}

#[derive(Default)]
struct FakeBranchesState {
    submitted: Vec<PathBuf>,
    results: Vec<(PathBuf, BranchCatalogState)>,
}

impl FakeBranches {
    fn submitted(&self) -> Vec<PathBuf> {
        self.state.borrow().submitted.clone()
    }

    fn finish(&self, dir: &std::path::Path, state: BranchCatalogState) {
        self.state
            .borrow_mut()
            .results
            .push((dir.to_path_buf(), state));
    }
}

impl BranchReader for FakeBranches {
    fn submit(&mut self, dir: &std::path::Path) -> bool {
        self.state.borrow_mut().submitted.push(dir.to_path_buf());
        true
    }

    fn try_result(&mut self) -> Option<(PathBuf, BranchCatalogState)> {
        let mut state = self.state.borrow_mut();
        if state.results.is_empty() {
            None
        } else {
            Some(state.results.remove(0))
        }
    }
}

fn adapter() -> AdapterInfo {
    AdapterInfo {
        id: "mock".to_owned(),
        name: "Mock".to_owned(),
        version: "0.1.0".to_owned(),
    }
}

fn caps() -> CapabilitySet {
    CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND)
        .with(caps::PROMPT_DELIVERY)
        .with(caps::SESSIONS_CREATE)
        .with(caps::SESSIONS_REPLAY)
        .with(caps::MODELS_LIST)
        .with(caps::AGENTS_LIST)
}

fn meta(id: &str, cwd: Option<&str>) -> SessionMeta {
    SessionMeta {
        id: SessionId::new(id),
        title: id.to_owned(),
        cwd: cwd.map(str::to_owned),
        status: SessionStatus::Idle,
        updated_at_ms: 0,
        model: None,
        agent: None,
        effort: None,
        permission: None,
    }
}

fn create(shell: &mut Shell, id: &str, cwd: Option<&str>, seq: u64) -> SessionId {
    shell.apply_event(EventNotification::session(
        Seq(seq),
        AdapterEvent::SessionCreated {
            meta: meta(id, cwd),
        },
    ));
    SessionId::new(id)
}

fn host(branches: FakeBranches) -> OrchHost {
    OrchHost::new(
        OrchPolicy::default(),
        Box::new(NoWorktree),
        Box::new(branches),
    )
}

/// 跑一次读工具，顺带收回它排出去的命令
fn call(
    host: &mut OrchHost,
    shell: &mut Shell,
    session: &SessionId,
    tool: &str,
    body: &str,
) -> (
    CallResult,
    Vec<tui_model::AdapterRequest>,
    Option<tui_orch::SpawnId>,
) {
    let mut sent = Vec::new();
    let (result, deferred) = {
        let mut send = |request: tui_model::AdapterRequest| sent.push(request);
        let mut ctx = ToolContext {
            shell,
            orch: host,
            session: session.clone(),
            call_id: "t-test:0".to_owned(),
            deferred: None,
            send: &mut send,
        };
        let result = orch_tools::execute(tool, body, &mut ctx);
        (result, ctx.deferred)
    };
    (result, sent, deferred)
}

fn parse(result: &CallResult) -> Value {
    serde_json::from_str(&result.text).unwrap_or_else(|error| panic!("{}: {error}", result.text))
}

#[test]
fn list_returns_the_caller_row_without_sending_commands() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    let (result, sent, _) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_list",
        r#"{"scope":"children"}"#,
    );
    assert_eq!(result.status, Status::Ok);
    assert!(sent.is_empty(), "读工具只查宿主状态");

    let json = parse(&result);
    assert_eq!(json["total"], 1);
    assert_eq!(json["truncated"], false);
    assert_eq!(json["sessions"][0]["session"], "parent");
    assert_eq!(json["sessions"][0]["state"], "idle");
    assert_eq!(json["sessions"][0]["title"], "parent");
}

#[test]
fn a_session_outside_the_visibility_scope_is_rejected() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    create(&mut shell, "other", None, 2);
    let mut host = host(FakeBranches::default());

    let (result, _, _) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_get",
        r#"{"session":"other"}"#,
    );
    assert_eq!(result.status, Status::Error("not_visible"));
    assert!(result.text.contains("other"), "{}", result.text);
}

#[test]
fn invalid_bodies_report_invalid_value() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    for (tool, body) in [
        ("agent_list", "[]"),
        ("agent_list", r#"{"scope":"friends"}"#),
        ("agent_get", r#"{"session":1}"#),
        ("agent_view", r#"{"limit":-1}"#),
        ("agent_read", r#"{"session":"parent"}"#),
    ] {
        let (result, _, _) = call(&mut host, &mut shell, &parent, tool, body);
        assert_eq!(result.status, Status::Error("invalid_value"), "{body}");
        assert!(!result.text.is_empty(), "{body}");
    }
}

#[test]
fn view_reports_loading_and_schedules_a_history_load() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    let (result, sent, _) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_view",
        r#"{"session":"parent"}"#,
    );
    assert_eq!(result.status, Status::Ok);
    assert!(!sent.is_empty(), "补历史要排 attach 命令");

    let json = parse(&result);
    assert_eq!(json["session"], "parent");
    assert_eq!(json["complete"], false);
    assert_eq!(json["loading"], true);
    assert!(json["turns"].as_array().expect("turns").is_empty());
}

#[test]
fn read_reports_an_unknown_item() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    let (result, _, _) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_read",
        r#"{"session":"parent","item":"t-1:0"}"#,
    );
    assert_eq!(result.status, Status::Error("unknown_item"));
}

#[test]
fn catalog_reports_loading_then_the_ready_branches() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    let branches = FakeBranches::default();
    let mut host = host(branches.clone());
    let body = json!({ "repo": "/repo" }).to_string();

    let (result, _, _) = call(&mut host, &mut shell, &parent, "agent_catalog", &body);
    assert_eq!(result.status, Status::Error("branches_loading"));
    assert_eq!(branches.submitted(), [PathBuf::from("/repo")]);

    branches.finish(
        std::path::Path::new("/repo"),
        BranchCatalogState::Ready(BranchCatalog {
            current: Some("main".to_owned()),
            local: vec!["main".to_owned()],
            remote: Vec::new(),
            worktrees: Vec::new(),
        }),
    );
    host.drain_branches();

    let (result, _, _) = call(&mut host, &mut shell, &parent, "agent_catalog", &body);
    assert_eq!(result.status, Status::Ok);
    let json = parse(&result);
    assert_eq!(json["branches"]["current"], "main");
    assert!(json["models"].as_array().expect("models").is_empty());
    assert!(json["agents"].as_array().expect("agents").is_empty());
}

#[test]
fn catalog_falls_back_to_the_caller_cwd() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", Some("/repo"), 1);
    let branches = FakeBranches::default();
    let mut host = host(branches.clone());

    let (result, _, _) = call(&mut host, &mut shell, &parent, "agent_catalog", "{}");
    assert_eq!(result.status, Status::Error("branches_loading"));
    assert_eq!(branches.submitted(), [PathBuf::from("/repo")]);
}

#[test]
fn catalog_without_a_repo_leaves_branches_empty() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    let (result, _, _) = call(&mut host, &mut shell, &parent, "agent_catalog", "{}");
    assert_eq!(result.status, Status::Ok);
    let json = parse(&result);
    assert!(json["branches"].is_null());
}

#[test]
fn a_spawn_without_a_target_uses_the_caller_cwd() {
    let mut shell = Shell::new(adapter(), caps());
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let parent = create(&mut shell, "parent", Some(&cwd), 1);
    let mut host = host(FakeBranches::default());

    let (result, sent, deferred) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_spawn",
        r#"{"prompt":"go"}"#,
    );
    assert_eq!(result.status, Status::Ok);
    assert!(result.text.is_empty(), "派遣受理不立即回结果");
    assert_eq!(deferred, Some(tui_orch::SpawnId::new(0)));
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(matches!(
        &sent[0].command,
        tui_model::AdapterCommand::CreateSession { cwd: Some(created), .. } if created == &cwd
    ));
}

#[test]
fn a_self_send_is_rejected_before_any_command() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    let (result, sent, _) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_send",
        r#"{"session":"parent","text":"hi"}"#,
    );
    assert_eq!(result.status, Status::Error("invalid_value"));
    assert!(sent.is_empty());
}

#[test]
fn watch_and_unwatch_round_trip_through_the_tool() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    let (result, sent, _) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_watch",
        r#"{"target":"children"}"#,
    );
    assert_eq!(result.status, Status::Ok);
    assert!(sent.is_empty());
    let watch = parse(&result)["watch"].as_u64().expect("watch id");

    let (result, sent, _) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_unwatch",
        &format!(r#"{{"watch":{watch}}}"#),
    );
    assert_eq!(result.status, Status::Ok);
    assert_eq!(parse(&result)["unwatched"], true);
    assert!(sent.is_empty());
}

#[test]
fn a_core_rejection_lands_in_the_tool_result() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    // caps 里没有 `sessions.interrupt`：核心在派发效果前就拒绝
    let (result, sent, _) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_interrupt",
        r#"{"session":"parent"}"#,
    );
    assert_eq!(result.status, Status::Error("interrupt_unsupported"));
    assert!(sent.is_empty());
}

#[test]
fn respond_reports_the_policy_gate() {
    let mut shell = Shell::new(adapter(), caps());
    let parent = create(&mut shell, "parent", None, 1);
    shell.apply_event(EventNotification::session(
        Seq(2),
        AdapterEvent::Request {
            session: parent.clone(),
            request: UiRequest {
                id: RequestId::new("r-1"),
                kind: RequestKind::Approval,
                title: "Approve".to_owned(),
                body: "Allow?".to_owned(),
                options: vec![UiOption {
                    id: "allow".to_owned(),
                    label: "Allow".to_owned(),
                    description: None,
                    destructive: false,
                }],
                custom: false,
                fields: Vec::new(),
                expires_at_ms: None,
            },
        },
    ));
    let mut host = host(FakeBranches::default());

    let (result, sent, _) = call(
        &mut host,
        &mut shell,
        &parent,
        "agent_respond",
        r#"{"session":"parent","request":"r-1","answer":"allow"}"#,
    );
    assert_eq!(result.status, Status::Error("approval_denied"));
    assert!(sent.is_empty());
}
