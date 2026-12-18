//! 编排通知：路由、渲染、聚合与投递边界

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tui_model::{
    AdapterCommand, AdapterError, AdapterEvent, AdapterInfo, AdapterReply, AdapterReplyEnvelope,
    CapabilitySet, ContentBlock, ErrorCode, EventNotification, PromptDelivery, Seq, SessionId,
    SessionMeta, SessionStatus, TurnId, UiOption, UiRequest, caps,
};
use tui_orch::{
    BranchCatalogState, Caller, FailureCode, OrchEvent, OrchFailure, OrchPolicy, OrchRequest,
    OrchResponse, SpawnId, SpawnSpec, SpawnTarget, WatchEvent, WatchMode, WatchSpec, WatchTarget,
    WorktreeSpec,
};
use tui_rcip::{CallResult, Status};
use tui_shell::{HostCallResult, Shell};

#[path = "../src/orch/blocking.rs"]
#[allow(dead_code)]
mod blocking;
#[path = "../src/orch/host.rs"]
#[allow(dead_code)]
mod orch_host;
#[path = "../src/orch/notices.rs"]
#[allow(dead_code)]
mod orch_notices;

// 源文件按产品树的分层互相引用，测试树补出同样的路径
mod orch {
    pub(crate) use crate::blocking;
    pub(crate) use crate::orch_host as host;
}

use orch_host::{BranchReader, OrchHost, OrchNotice, WorktreeExecutor};
use orch_notices::batches;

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
            "notifications tests do not prepare worktrees",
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
    results: Vec<(PathBuf, BranchCatalogState)>,
}

impl BranchReader for FakeBranches {
    fn submit(&mut self, _dir: &Path) -> bool {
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

fn base_caps() -> CapabilitySet {
    CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND)
        .with(caps::PROMPT_DELIVERY)
        .with(caps::SESSIONS_CREATE)
        .with(caps::SESSIONS_INTERRUPT)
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

fn envelope(id: tui_model::CommandId, reply: AdapterReply) -> AdapterReplyEnvelope {
    AdapterReplyEnvelope { id, reply }
}

fn observe(shell: &mut Shell, host: &mut OrchHost, event: AdapterEvent, seq: u64) {
    shell.apply_event(EventNotification::session(Seq(seq), event.clone()));
    host.observe_applied(&event, shell);
}

fn spawn_child(host: &mut OrchHost, shell: &mut Shell, parent: &SessionId, cwd: PathBuf) {
    let mut sent = Vec::new();
    let output = host.handle(
        &Caller::Session(parent.clone()),
        OrchRequest::Spawn(SpawnSpec {
            prompt: "go".to_owned(),
            title: None,
            target: Some(SpawnTarget::Directory { cwd }),
            inherit: None,
            model: None,
            agent: None,
            effort: None,
            permission: None,
        }),
        shell,
        &mut |request| sent.push(request),
    );
    assert!(matches!(output.response, Ok(OrchResponse::Spawned { .. })));

    let create = sent.pop().expect("create request");
    let child = meta("child", Some("/work/child"));
    host.settle_reply(
        envelope(create.id, AdapterReply::SessionCreated(child)),
        shell,
        &mut |request| sent.push(request),
    );
    let prompt = sent.pop().expect("prompt request");
    host.settle_reply(
        envelope(prompt.id, AdapterReply::PromptAccepted(TurnId::new("t-1"))),
        shell,
        &mut |_| {},
    );
}

fn body_of(notices: Vec<OrchNotice>, shell: &Shell) -> Vec<String> {
    batches(shell, notices)
        .into_iter()
        .map(|batch| batch.body)
        .collect()
}

#[test]
fn a_spawn_and_the_child_turn_reach_the_parent() {
    let mut shell = Shell::new(adapter(), base_caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());
    let cwd = std::env::temp_dir();
    spawn_child(&mut host, &mut shell, &parent, cwd.clone());

    // 派遣完成：spawn 行带标题与 cwd
    let bodies = body_of(host.take_notices(), &shell);
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!(
        bodies[0].contains("spawn 0 → 会话 child 已创建"),
        "{}",
        bodies[0]
    );
    assert!(bodies[0].contains("标题：child"), "{}", bodies[0]);
    assert!(bodies[0].contains("cwd：/work/child"), "{}", bodies[0]);

    // 批次交给投递端后会变成一条注入提示词
    let injected = shell
        .submit_orch_event(&parent, tui_rcip::orch_event_message(&bodies[0]))
        .expect("inject");
    assert!(matches!(
        &injected.command,
        AdapterCommand::Prompt { text, .. } if text.starts_with(tui_rcip::ORCH_START)
    ));

    // 子代理回合完成：命中自动监听，带最后输出
    let turn = TurnId::new("t-1");
    let child = SessionId::new("child");
    observe(
        &mut shell,
        &mut host,
        AdapterEvent::TurnStarted {
            session: child.clone(),
            turn: turn.clone(),
        },
        10,
    );
    observe(
        &mut shell,
        &mut host,
        AdapterEvent::UserMessage {
            session: child.clone(),
            turn: turn.clone(),
            text: "go".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
        11,
    );
    observe(
        &mut shell,
        &mut host,
        AdapterEvent::ContentDelta {
            session: child.clone(),
            turn: turn.clone(),
            seq: Seq(12),
            block: ContentBlock::Text {
                text: "登录页已完成，测试通过".to_owned(),
            },
        },
        12,
    );
    observe(
        &mut shell,
        &mut host,
        AdapterEvent::TurnCompleted {
            session: child,
            turn: turn.clone(),
            usage: None,
            ended_at_ms: None,
        },
        13,
    );

    let bodies = body_of(host.take_notices(), &shell);
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!(
        bodies[0].contains("命中：子会话 child 回合 t-1 完成"),
        "{}",
        bodies[0]
    );
    assert!(
        bodies[0].contains("最后输出：登录页已完成，测试通过"),
        "{}",
        bodies[0]
    );
}

#[test]
fn a_view_waiter_gets_the_ready_notice() {
    let mut shell = Shell::new(adapter(), base_caps().with(caps::SESSIONS_REPLAY));
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());
    let mut sent = Vec::new();

    let output = host.handle(
        &Caller::Session(parent.clone()),
        OrchRequest::View {
            session: parent.clone(),
            range: Default::default(),
            kinds: Default::default(),
            truncate: Default::default(),
        },
        &mut shell,
        &mut |request| sent.push(request),
    );
    let tree = match output.response.expect("view") {
        OrchResponse::View(tree) => tree,
        other => panic!("{other:?}"),
    };
    assert!(tree.loading);
    assert!(host.take_notices().is_empty(), "补历史前没有通知");

    let attach = sent.pop().expect("attach request");
    host.settle_reply(
        envelope(
            attach.id,
            AdapterReply::History {
                session: meta("parent", None),
                events: Vec::new(),
                next_cursor: None,
            },
        ),
        &mut shell,
        &mut |_| {},
    );
    host.settle_loads(&mut shell, &mut |_| {});

    let bodies = body_of(host.take_notices(), &shell);
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    assert!(
        bodies[0].contains("会话 parent 的上下文已就绪"),
        "{}",
        bodies[0]
    );
}

#[test]
fn an_async_write_failure_goes_back_to_the_caller() {
    let mut shell = Shell::new(adapter(), base_caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());
    spawn_child(&mut host, &mut shell, &parent, std::env::temp_dir());
    host.take_notices();
    let mut sent = Vec::new();

    let output = host.handle(
        &Caller::Session(parent.clone()),
        OrchRequest::Interrupt {
            session: SessionId::new("child"),
            keep_queue: false,
            with_children: false,
        },
        &mut shell,
        &mut |request| sent.push(request),
    );
    assert!(matches!(output.response, Ok(OrchResponse::Accepted)));
    let interrupt = sent.pop().expect("interrupt request");

    host.settle_reply(
        envelope(
            interrupt.id,
            AdapterReply::Failed(AdapterError {
                code: ErrorCode::Internal,
                message: "boom".to_owned(),
                retryable: false,
                session: None,
                turn: None,
            }),
        ),
        &mut shell,
        &mut |_| {},
    );

    // 通知回发起会话：被操作的会话只出现在正文里
    let batches = batches(&shell, host.take_notices());
    assert_eq!(batches.len(), 1);
    let failure = &batches[0];
    assert_eq!(failure.session, parent);
    assert!(
        failure
            .body
            .contains("工具 agent_interrupt 在会话 child 上失败：interrupt_failed"),
        "{}",
        failure.body
    );
    assert!(failure.body.contains("boom"), "{}", failure.body);
}

#[test]
fn a_request_pending_line_carries_its_options() {
    let mut shell = Shell::new(adapter(), base_caps());
    let child = create(&mut shell, "child", None, 1);
    let request = UiRequest {
        id: tui_model::RequestId::new("r-1"),
        kind: tui_model::RequestKind::Approval,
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
    };
    shell.apply_event(EventNotification::session(
        Seq(2),
        AdapterEvent::Request {
            session: child.clone(),
            request: request.clone(),
        },
    ));

    let notices = vec![OrchNotice::Event {
        recipient: SessionId::new("parent"),
        event: OrchEvent::RequestPending {
            session: child,
            request: request.id,
            kind: request.kind,
            title: request.title.clone(),
        },
    }];
    let bodies = body_of(notices, &shell);
    assert!(
        bodies[0].contains("有待处理请求 r-1（approval：Approve）"),
        "{}",
        bodies[0]
    );
    assert!(bodies[0].contains("选项：allow（Allow）"), "{}", bodies[0]);
}

#[test]
fn one_batch_caps_at_eight_notices() {
    let mut shell = Shell::new(adapter(), base_caps());
    let parent = create(&mut shell, "parent", None, 1);
    let notices: Vec<OrchNotice> = (0..10)
        .map(|_| OrchNotice::Event {
            recipient: parent.clone(),
            event: OrchEvent::ViewReady {
                session: SessionId::new("child"),
                complete: true,
            },
        })
        .collect();

    let bodies = body_of(notices, &shell);
    assert_eq!(bodies.len(), 1);
    assert!(bodies[0].contains("（8 条）"), "{}", bodies[0]);
    assert!(
        bodies[0].contains("还有 2 条，请用 agent_list 查看"),
        "{}",
        bodies[0]
    );
}

#[test]
fn ui_watchers_are_not_delivered() {
    let mut shell = Shell::new(adapter(), base_caps());
    let child = create(&mut shell, "child", None, 1);
    let mut host = host(FakeBranches::default());

    let output = host.handle(
        &Caller::User,
        OrchRequest::Watch(WatchSpec {
            target: WatchTarget::Visible,
            events: vec![WatchEvent::TurnCompleted],
            mode: WatchMode::Async,
            count: None,
        }),
        &mut shell,
        &mut |_| {},
    );
    assert!(matches!(output.response, Ok(OrchResponse::Watching { .. })));

    // UI 的 Visible 监听会命中，但收件人不是会话，不产生通知
    observe(
        &mut shell,
        &mut host,
        AdapterEvent::TurnCompleted {
            session: child,
            turn: TurnId::new("t-1"),
            usage: None,
            ended_at_ms: None,
        },
        2,
    );
    assert!(host.take_notices().is_empty());
}

#[test]
fn a_session_is_not_woken_by_its_own_events() {
    let mut shell = Shell::new(adapter(), base_caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    // `visible` 覆盖自己：命中自己的回合完成不能注入回来，否则回合自激
    let output = host.handle(
        &Caller::Session(parent.clone()),
        OrchRequest::Watch(WatchSpec {
            target: WatchTarget::Visible,
            events: vec![WatchEvent::TurnCompleted],
            mode: WatchMode::Async,
            count: None,
        }),
        &mut shell,
        &mut |_| {},
    );
    assert!(matches!(output.response, Ok(OrchResponse::Watching { .. })));

    observe(
        &mut shell,
        &mut host,
        AdapterEvent::TurnCompleted {
            session: parent,
            turn: TurnId::new("t-1"),
            usage: None,
            ended_at_ms: None,
        },
        2,
    );
    assert!(host.take_notices().is_empty());
}

#[test]
fn an_interrupt_drops_pending_results_and_keeps_held_events() {
    let mut shell = Shell::new(adapter(), base_caps());
    let parent = create(&mut shell, "parent", None, 1);
    let mut host = host(FakeBranches::default());

    // 派遣受理开窗；期间子代理的事件被扣住
    host.blocking_open(&parent, vec![SpawnId::new(0)], Vec::new());
    host.blocking_enqueue(
        &parent,
        OrchNotice::Event {
            recipient: parent.clone(),
            event: OrchEvent::SessionRemoved {
                session: SessionId::new("s-9"),
            },
        },
    );

    // 用户发消息打断：窗口关闭，扣住的注入交还，不丢
    let held = blocking::interrupt(&mut shell, &mut host, &parent).expect("窗口开着");
    assert_eq!(held.len(), 1);
    assert!(!host.blocking_is_open(&parent));

    // 迟到的派遣结果没有落点：卡片停在打断时的结局，不再回灌
    let report = HostCallResult {
        id: "t-1:0".to_owned(),
        result: CallResult {
            tool: "agent_spawn".to_owned(),
            status: Status::Ok,
            text: "{}".to_owned(),
        },
    };
    assert!(
        host.blocking_complete(&parent, SpawnId::new(0), report)
            .is_none()
    );
}
