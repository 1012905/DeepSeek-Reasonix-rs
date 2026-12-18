//! 编排宿主接线：派遣、继承、投递、回应、打断、补历史、worktree 与目录

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::json;
use tui_model::{
    AdapterCommand, AdapterEvent, AdapterInfo, AdapterReply, AdapterReplyEnvelope, CapabilitySet,
    EventNotification, PromptDelivery, RequestId, RequestKind, Seq, SessionId, SessionMeta,
    SessionStatus, TurnId, UiOption, UiRequest, caps,
};
use tui_orch::{
    BranchCatalog, BranchCatalogState, Caller, FailureCode, InheritSpec, OrchEvent, OrchFailure,
    OrchPolicy, OrchRequest, OrchResponse, RemoteBranch, RespondAction, Scope, SendMode, SpawnSpec,
    SpawnTarget, WorktreeInfo, WorktreeMode, WorktreeSpec,
};
use tui_shell::Shell;

#[path = "../src/orch/blocking.rs"]
#[allow(dead_code)]
mod blocking;
#[path = "../src/orch/host.rs"]
#[allow(dead_code)]
mod orch_host;

// 源文件按产品树的分层互相引用，测试树补出同样的路径
mod orch {
    pub(crate) use crate::blocking;
    pub(crate) use crate::orch_host as host;
}

use orch_host::{BranchReader, OrchHost, WorktreeExecutor};

#[derive(Clone, Default)]
struct FakeWorktree {
    state: Rc<RefCell<FakeWorktreeState>>,
}

#[derive(Default)]
struct FakeWorktreeState {
    jobs: Vec<(u64, PathBuf, WorktreeSpec)>,
    results: Vec<(u64, Result<PathBuf, OrchFailure>)>,
}

impl FakeWorktree {
    fn jobs(&self) -> Vec<(u64, PathBuf, WorktreeSpec)> {
        self.state.borrow().jobs.clone()
    }

    fn finish(&self, request: u64, result: Result<PathBuf, OrchFailure>) {
        self.state.borrow_mut().results.push((request, result));
    }
}

impl WorktreeExecutor for FakeWorktree {
    fn submit(
        &mut self,
        request: u64,
        dir: PathBuf,
        spec: WorktreeSpec,
    ) -> Result<(), OrchFailure> {
        self.state.borrow_mut().jobs.push((request, dir, spec));
        Ok(())
    }

    fn try_result(&mut self) -> Option<(u64, Result<PathBuf, OrchFailure>)> {
        let mut state = self.state.borrow_mut();
        if state.results.is_empty() {
            None
        } else {
            Some(state.results.remove(0))
        }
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

    fn finish(&self, dir: &Path, state: BranchCatalogState) {
        self.state
            .borrow_mut()
            .results
            .push((dir.to_path_buf(), state));
    }
}

impl BranchReader for FakeBranches {
    fn submit(&mut self, dir: &Path) -> bool {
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

fn base_caps() -> CapabilitySet {
    CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND)
        .with(caps::PROMPT_DELIVERY)
        .with(caps::SESSIONS_CREATE)
        .with(caps::SESSIONS_FORK)
        .with(caps::SESSIONS_PARK)
        .with(caps::SESSIONS_INTERRUPT)
        .with(caps::SESSIONS_INTERRUPT_KEEP_QUEUE)
        .with(caps::MODELS_LIST)
        .with(caps::MODELS_SWITCH)
        .with(caps::MODELS_EFFORT)
        .with(caps::AGENTS_LIST)
        .with(caps::AGENTS_SWITCH)
        .with(caps::INTERACTION_PERMISSION)
        .with(caps::INTERACTION_APPROVALS)
        .with(caps::INTERACTION_QUESTIONS)
}

fn meta(id: &str) -> SessionMeta {
    SessionMeta {
        id: SessionId::new(id),
        title: id.to_owned(),
        cwd: None,
        status: SessionStatus::Idle,
        updated_at_ms: 0,
        model: None,
        agent: None,
        effort: None,
        permission: None,
    }
}

fn create(shell: &mut Shell, id: &str, seq: u64) -> SessionId {
    let session = SessionId::new(id);
    shell.apply_event(EventNotification::session(
        Seq(seq),
        AdapterEvent::SessionCreated { meta: meta(id) },
    ));
    session
}

fn envelope(id: tui_model::CommandId, reply: AdapterReply) -> AdapterReplyEnvelope {
    AdapterReplyEnvelope { id, reply }
}

fn user() -> Caller {
    Caller::User
}

fn directory_spawn(prompt: &str, cwd: PathBuf) -> SpawnSpec {
    SpawnSpec {
        prompt: prompt.to_owned(),
        title: None,
        target: Some(SpawnTarget::Directory { cwd }),
        inherit: None,
        model: None,
        agent: None,
        effort: None,
        permission: None,
    }
}

fn worktree_spawn(prompt: &str) -> SpawnSpec {
    SpawnSpec {
        prompt: prompt.to_owned(),
        title: None,
        target: Some(SpawnTarget::Worktree(WorktreeSpec {
            repo: Some(PathBuf::from("/repo")),
            branch: "agent/x".to_owned(),
            mode: WorktreeMode::New,
            base: Some("main".to_owned()),
        })),
        inherit: None,
        model: None,
        agent: None,
        effort: None,
        permission: None,
    }
}

fn request(kind: RequestKind) -> UiRequest {
    UiRequest {
        id: RequestId::new("r-1"),
        kind,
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
    }
}

fn child_ids(core: &mut OrchHost, shell: &mut Shell, parent: &SessionId) -> Vec<String> {
    let output = core.handle(
        &Caller::Session(parent.clone()),
        OrchRequest::List {
            scope: Scope::Children,
        },
        shell,
        &mut |_| {},
    );
    match output.response.unwrap() {
        OrchResponse::Sessions(rows) => rows
            .into_iter()
            .filter(|row| &row.session != parent)
            .map(|row| row.session.as_str().to_owned())
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn directory_spawn_runs_create_then_prompt() {
    let mut shell = Shell::new(adapter(), base_caps().with(caps::SESSIONS_TITLE));
    let parent = create(&mut shell, "parent", 1);
    let fake = FakeWorktree::default();
    let mut host = OrchHost::new(
        OrchPolicy::default(),
        Box::new(fake),
        Box::new(FakeBranches::default()),
    );
    let dir = std::env::temp_dir();
    let mut sent = Vec::new();

    let mut spec = directory_spawn("do it", dir);
    spec.title = Some("child".to_owned());
    let output = host.handle(
        &Caller::Session(parent.clone()),
        OrchRequest::Spawn(spec),
        &mut shell,
        &mut |request| sent.push(request),
    );
    assert!(matches!(output.response, Ok(OrchResponse::Spawned { .. })));
    let create = sent.pop().expect("create request");
    assert!(matches!(
        &create.command,
        AdapterCommand::CreateSession { cwd, .. } if cwd.is_some()
    ));

    let (_, _) = host.settle_reply(
        envelope(create.id, AdapterReply::SessionCreated(meta("child"))),
        &mut shell,
        &mut |request| sent.push(request),
    );
    // 标题在建会话之后补一次改名；先改名，再发首句
    assert_eq!(sent.len(), 2, "{sent:?}");
    let prompt = sent.pop().expect("prompt request");
    assert!(matches!(
        &prompt.command,
        AdapterCommand::Prompt {
            delivery: PromptDelivery::Steer,
            ..
        }
    ));
    let rename = sent.pop().expect("rename request");
    assert!(matches!(
        &rename.command,
        AdapterCommand::RenameSession { title, .. } if title == "child"
    ));

    let (_, output) = host.settle_reply(
        envelope(prompt.id, AdapterReply::PromptAccepted(TurnId::new("t-1"))),
        &mut shell,
        &mut |request| sent.push(request),
    );
    let events = output.expect("spawn result").events;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, OrchEvent::Spawned { .. })),
        "{events:?}"
    );
    assert_eq!(child_ids(&mut host, &mut shell, &parent), ["child"]);
}

#[test]
fn a_missing_directory_fails_the_spawn_without_a_command() {
    let mut shell = Shell::new(adapter(), base_caps());
    let parent = create(&mut shell, "parent", 1);
    let missing = std::env::temp_dir().join("agent-tui-orch-missing-dir");
    let mut host = OrchHost::new(
        OrchPolicy::default(),
        Box::new(FakeWorktree::default()),
        Box::new(FakeBranches::default()),
    );
    let mut sent = Vec::new();

    let output = host.handle(
        &Caller::Session(parent),
        OrchRequest::Spawn(directory_spawn("do it", missing)),
        &mut shell,
        &mut |request| sent.push(request),
    );
    assert!(sent.is_empty());
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::SpawnFailed { failure, .. }
            if failure.code == FailureCode::SessionCreateFailed
    )));
}

#[test]
fn fork_spawn_loads_history_then_forks() {
    let mut shell = Shell::new(adapter(), base_caps());
    let parent = create(&mut shell, "parent", 1);
    let source = create(&mut shell, "source", 1);
    let turn = TurnId::new("t-1");
    shell.apply_event(EventNotification::session(
        Seq(2),
        AdapterEvent::TurnStarted {
            session: source.clone(),
            turn: turn.clone(),
        },
    ));
    shell.apply_event(EventNotification::session(
        Seq(3),
        AdapterEvent::UserMessage {
            session: source.clone(),
            turn: turn.clone(),
            text: "hi".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    ));
    shell.apply_event(EventNotification::session(
        Seq(4),
        AdapterEvent::TurnCompleted {
            session: source.clone(),
            turn: turn.clone(),
            usage: None,
            ended_at_ms: None,
        },
    ));

    let mut host = OrchHost::new(
        OrchPolicy::default(),
        Box::new(FakeWorktree::default()),
        Box::new(FakeBranches::default()),
    );
    let mut sent = Vec::new();
    let spec = SpawnSpec {
        prompt: "go".to_owned(),
        title: None,
        target: None,
        inherit: Some(InheritSpec {
            session: source,
            at: turn,
        }),
        model: None,
        agent: None,
        effort: None,
        permission: None,
    };
    let output = host.handle(
        &Caller::Session(parent),
        OrchRequest::Spawn(spec),
        &mut shell,
        &mut |request| sent.push(request),
    );
    assert!(
        matches!(output.response, Ok(OrchResponse::Spawned { .. })),
        "{:?}",
        output.response
    );
    let fork = sent.pop().expect("fork request");
    assert!(matches!(fork.command, AdapterCommand::ForkSession { .. }));
    assert!(
        sent.iter()
            .all(|request| !matches!(request.command, AdapterCommand::AttachSession { .. })),
        "完整投影不需要补历史"
    );

    host.settle_reply(
        envelope(fork.id, AdapterReply::SessionCreated(meta("child"))),
        &mut shell,
        &mut |request| sent.push(request),
    );
    let prompt = sent.pop().expect("prompt request");
    assert!(matches!(prompt.command, AdapterCommand::Prompt { .. }));
}

#[test]
fn send_and_interrupt_round_trip() {
    let mut shell = Shell::new(adapter(), base_caps());
    let session = create(&mut shell, "s-1", 1);
    let mut working = meta("s-1");
    working.status = SessionStatus::Working;
    shell.apply_event(EventNotification::session(
        Seq(2),
        AdapterEvent::SessionUpdated { meta: working },
    ));
    let mut host = OrchHost::new(
        OrchPolicy::default(),
        Box::new(FakeWorktree::default()),
        Box::new(FakeBranches::default()),
    );
    let mut sent = Vec::new();

    let output = host.handle(
        &user(),
        OrchRequest::Send {
            session: session.clone(),
            text: "later".to_owned(),
            mode: SendMode::Queue,
            attachments: Vec::new(),
        },
        &mut shell,
        &mut |request| sent.push(request),
    );
    assert!(matches!(output.response, Ok(OrchResponse::Accepted)));
    let prompt = sent.pop().expect("prompt request");
    assert!(matches!(
        &prompt.command,
        AdapterCommand::Prompt {
            delivery: PromptDelivery::FollowUp,
            ..
        }
    ));
    let (_, output) = host.settle_reply(
        envelope(prompt.id, AdapterReply::PromptAccepted(TurnId::new("t-9"))),
        &mut shell,
        &mut |_| {},
    );
    assert!(matches!(
        output.unwrap().response,
        Ok(OrchResponse::Sent { turn, .. }) if turn.as_str() == "t-9"
    ));

    let output = host.handle(
        &user(),
        OrchRequest::Interrupt {
            session: session.clone(),
            keep_queue: true,
            with_children: false,
        },
        &mut shell,
        &mut |request| sent.push(request),
    );
    assert!(matches!(output.response, Ok(OrchResponse::Accepted)));
    let interrupt = sent.pop().expect("interrupt request");
    assert!(matches!(
        &interrupt.command,
        AdapterCommand::InterruptSession {
            keep_queue: true,
            ..
        }
    ));
    let (_, output) = host.settle_reply(
        envelope(interrupt.id, AdapterReply::Done),
        &mut shell,
        &mut |_| {},
    );
    assert!(matches!(
        output.unwrap().response,
        Ok(OrchResponse::Interrupted)
    ));
}

#[test]
fn approval_response_round_trip() {
    let mut shell = Shell::new(adapter(), base_caps());
    let session = create(&mut shell, "s-1", 1);
    shell.apply_event(EventNotification::session(
        Seq(2),
        AdapterEvent::Request {
            session: session.clone(),
            request: request(RequestKind::Approval),
        },
    ));
    let policy = OrchPolicy {
        respond_approvals: true,
        ..OrchPolicy::default()
    };
    let mut host = OrchHost::new(
        policy,
        Box::new(FakeWorktree::default()),
        Box::new(FakeBranches::default()),
    );
    let mut sent = Vec::new();

    let output = host.handle(
        &user(),
        OrchRequest::Respond {
            session,
            request: RequestId::new("r-1"),
            action: RespondAction::Answer(json!({"option": "allow"})),
        },
        &mut shell,
        &mut |request| sent.push(request),
    );
    assert!(matches!(output.response, Ok(OrchResponse::Accepted)));
    let respond = sent.pop().expect("respond request");
    assert!(matches!(
        respond.command,
        AdapterCommand::RespondRequest { .. }
    ));

    let (_, output) = host.settle_reply(
        envelope(respond.id, AdapterReply::Done),
        &mut shell,
        &mut |_| {},
    );
    assert!(matches!(
        output.unwrap().response,
        Ok(OrchResponse::Responded)
    ));
}

#[test]
fn view_loads_history_and_reports_readiness() {
    let mut shell = Shell::new(adapter(), base_caps().with(caps::SESSIONS_REPLAY));
    let session = create(&mut shell, "s-1", 1);
    let mut host = OrchHost::new(
        OrchPolicy::default(),
        Box::new(FakeWorktree::default()),
        Box::new(FakeBranches::default()),
    );
    let mut sent = Vec::new();

    let output = host.handle(
        &user(),
        OrchRequest::View {
            session: session.clone(),
            range: Default::default(),
            kinds: Default::default(),
            truncate: Default::default(),
        },
        &mut shell,
        &mut |request| sent.push(request),
    );
    let tree = match output.response.unwrap() {
        OrchResponse::View(tree) => tree,
        other => panic!("{other:?}"),
    };
    assert!(tree.loading && !tree.complete);
    let attach = sent.pop().expect("attach request");
    assert!(matches!(
        attach.command,
        AdapterCommand::AttachSession { .. }
    ));

    host.settle_reply(
        envelope(
            attach.id,
            AdapterReply::History {
                session: meta("s-1"),
                events: Vec::new(),
                next_cursor: None,
            },
        ),
        &mut shell,
        &mut |_| {},
    );
    let outputs = host.settle_loads(&mut shell, &mut |_| {});
    assert!(
        outputs
            .iter()
            .flat_map(|output| &output.events)
            .any(|event| {
                matches!(
                    event,
                    OrchEvent::ViewReady {
                        session,
                        complete: true,
                    } if session.as_str() == "s-1"
                )
            })
    );
}

#[test]
fn worktree_effects_go_through_the_executor() {
    let mut shell = Shell::new(adapter(), base_caps());
    let parent = create(&mut shell, "parent", 1);
    let fake = FakeWorktree::default();
    let mut host = OrchHost::new(
        OrchPolicy::default(),
        Box::new(fake.clone()),
        Box::new(FakeBranches::default()),
    );
    host.remember_branches(
        Path::new("/repo"),
        BranchCatalog {
            local: vec!["main".to_owned()],
            ..BranchCatalog::default()
        },
    );
    let mut sent = Vec::new();

    let output = host.handle(
        &Caller::Session(parent.clone()),
        OrchRequest::Spawn(worktree_spawn("do it")),
        &mut shell,
        &mut |request| sent.push(request),
    );
    assert!(matches!(output.response, Ok(OrchResponse::Spawned { .. })));
    assert!(sent.is_empty());
    let jobs = fake.jobs();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].0, 0);
    assert_eq!(jobs[0].1, PathBuf::from("/repo"));

    let worktree = std::env::temp_dir().join("agent-tui-orch-worktree");
    std::fs::create_dir_all(&worktree).unwrap();
    fake.finish(0, Ok(worktree));
    let outputs = host.drain_worktrees(&mut shell, &mut |request| sent.push(request));
    assert!(
        outputs
            .iter()
            .any(|output| output.events.iter().any(|event| {
                matches!(
                    event,
                    OrchEvent::SpawnProgress {
                        stage: tui_orch::SpawnStage::Create,
                        ..
                    }
                )
            }))
    );
    let create = sent.pop().expect("create request");
    assert!(matches!(
        &create.command,
        AdapterCommand::CreateSession { cwd, .. }
            if cwd.as_deref().is_some_and(|cwd| cwd.ends_with("agent-tui-orch-worktree"))
    ));

    // 新 worktree 的分支补进快照
    let output = host.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/repo")),
        },
        &mut shell,
        &mut |_| {},
    );
    let catalog = match output.response.unwrap() {
        OrchResponse::Catalog(catalog) => catalog,
        other => panic!("{other:?}"),
    };
    assert_eq!(catalog.branches.unwrap().local, ["agent/x", "main"]);

    // 第二个派遣在 worktree 失败：发 spawn_failed，不建会话
    let second = host.handle(
        &Caller::Session(parent),
        OrchRequest::Spawn(worktree_spawn("again")),
        &mut shell,
        &mut |request| sent.push(request),
    );
    assert!(matches!(second.response, Ok(OrchResponse::Spawned { .. })));
    let request_id = fake.jobs()[1].0;
    fake.finish(
        request_id,
        Err(OrchFailure::new(FailureCode::BranchExists, "exists")),
    );
    let outputs = host.drain_worktrees(&mut shell, &mut |request| sent.push(request));
    assert!(outputs.iter().flat_map(|output| &output.events).any(|event| {
        matches!(
            event,
            OrchEvent::SpawnFailed { failure, .. } if failure.code == FailureCode::BranchExists
        )
    }));
    assert!(sent.is_empty(), "失败后不发建会话命令");
}

#[test]
fn observed_turn_events_reach_the_host() {
    let mut shell = Shell::new(adapter(), base_caps());
    let session = create(&mut shell, "s-1", 1);
    let mut host = OrchHost::new(
        OrchPolicy::default(),
        Box::new(FakeWorktree::default()),
        Box::new(FakeBranches::default()),
    );

    let event = AdapterEvent::TurnCompleted {
        session: session.clone(),
        turn: TurnId::new("t-1"),
        usage: None,
        ended_at_ms: None,
    };
    shell.apply_event(EventNotification::session(Seq(2), event.clone()));
    let output = host.observe_applied(&event, &shell);
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::TurnCompleted { turn, .. } if turn.as_str() == "t-1"
    )));
}

#[test]
fn catalog_reads_branches_through_the_reader() {
    let mut shell = Shell::new(adapter(), base_caps());
    let reader = FakeBranches::default();
    let mut host = OrchHost::new(
        OrchPolicy::default(),
        Box::new(FakeWorktree::default()),
        Box::new(reader.clone()),
    );
    let repo = Path::new("/repo");
    host.remember_branches(
        repo,
        BranchCatalog {
            current: Some("main".to_owned()),
            local: vec!["main".to_owned(), "feat/x".to_owned()],
            remote: vec![RemoteBranch {
                remote: "origin".to_owned(),
                name: "main".to_owned(),
            }],
            worktrees: vec![WorktreeInfo {
                path: PathBuf::from("/wt/feat-x"),
                branch: Some("feat/x".to_owned()),
                main: false,
            }],
        },
    );

    let output = host.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/repo")),
        },
        &mut shell,
        &mut |_| {},
    );
    let catalog = match output.response.unwrap() {
        OrchResponse::Catalog(catalog) => catalog,
        other => panic!("{other:?}"),
    };
    let branches = catalog.branches.expect("branches");
    assert_eq!(branches.current.as_deref(), Some("main"));
    assert_eq!(branches.local.len(), 2);

    // 仓库里的子目录也认这份快照
    let output = host.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/repo/sub")),
        },
        &mut shell,
        &mut |_| {},
    );
    let catalog = match output.response.unwrap() {
        OrchResponse::Catalog(catalog) => catalog,
        other => panic!("{other:?}"),
    };
    assert!(catalog.branches.is_some());

    // 没读过的目录：先回 branches_loading，并排给读取器
    let output = host.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/elsewhere")),
        },
        &mut shell,
        &mut |_| {},
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::BranchesLoading,
            ..
        })
    ));
    assert_eq!(reader.submitted(), [PathBuf::from("/elsewhere")]);

    // 读取器确认不是仓库：下一次按 not_repo 拒绝
    reader.finish(Path::new("/elsewhere"), BranchCatalogState::NotRepo);
    host.drain_branches();
    let output = host.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/elsewhere")),
        },
        &mut shell,
        &mut |_| {},
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::NotRepo,
            ..
        })
    ));

    // 读到的目录：下一次直接带分支
    let output = host.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/fresh")),
        },
        &mut shell,
        &mut |_| {},
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::BranchesLoading,
            ..
        })
    ));
    reader.finish(
        Path::new("/fresh"),
        BranchCatalogState::Ready(BranchCatalog {
            local: vec!["main".to_owned()],
            ..BranchCatalog::default()
        }),
    );
    host.drain_branches();
    let output = host.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/fresh")),
        },
        &mut shell,
        &mut |_| {},
    );
    let catalog = match output.response.unwrap() {
        OrchResponse::Catalog(catalog) => catalog,
        other => panic!("{other:?}"),
    };
    assert_eq!(catalog.branches.unwrap().local, ["main"]);

    // 迟到的读失败不把可用快照降级
    reader.finish(
        Path::new("/fresh"),
        BranchCatalogState::Failed("git timed out".to_owned()),
    );
    host.drain_branches();
    let output = host.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/fresh")),
        },
        &mut shell,
        &mut |_| {},
    );
    let catalog = match output.response.unwrap() {
        OrchResponse::Catalog(catalog) => catalog,
        other => panic!("{other:?}"),
    };
    assert_eq!(catalog.branches.unwrap().local, ["main"]);
}
