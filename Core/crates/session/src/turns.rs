//! The controller write side (Go `internal/session/control` — the turn
//! group: `Submit`, `Cancel`, `Steer`, and the turn lifecycle a frontend
//! needs to start and steer turns). One controller drives one runtime: it
//! owns the agent machine, binds the admission saver to the sessionstore
//! save, and lands every turn's output on the user through the sink the
//! boot composed.
//!
//! Approval orchestration (Go `approval*.go`), slash dispatch, the durable
//! inbox, and the goal loop are separate waves; this build submits raw
//! user turns and refuses nothing else with typed errors.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use reasonix_agent::approval::{
    ApprovalBroker, ApprovalConfig, BrokerAsker, HeadlessGate, InteractiveGate, PendingPrompts,
};
use reasonix_agent::cancel::CancelToken;
use reasonix_agent::commitmsg::CommitDrafter;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::seams::{HostContext, MutationObserverSeam, SteerInbox, TranscriptSaver};
use reasonix_agent::sink::Sink;
use reasonix_agent::window::{Window, WindowConfig};
use reasonix_agent::{Agent, TurnError};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::extension::ExtensionSurface;
use reasonix_contract::process::Process;
use reasonix_contract::provider::Message;
use reasonix_provider::Provider;
use reasonix_state::checkpoint::{
    CaptureSource, ConflictResolution, MutationObserver, ObserverOptions, RewindPlan, RewindResult,
    RewindScope, RewindUndo, Store,
};
use reasonix_state::sessioninbox::{
    self, BLOCK_ACK_FAILED, BLOCK_SNAPSHOT_FAILED, EnqueueRequest, Error as InboxStoreError,
    INTENT_STEER, InboxItemMeta, InboxReceipt, InboxSnapshot, PAUSE_TURN_RECORD, PAUSE_USER,
    PromptEnvelope, STATE_UNCERTAIN,
};
use reasonix_state::sessionstore::branch::{
    InFlightTurnMeta, begin_session_in_flight_turn, clear_session_in_flight_turn_if_match,
    load_branch_meta, prepare_session_in_flight_turn_commit,
};
use reasonix_state::sessionstore::eventlog::writer_id::digest_string;
use reasonix_state::sessionstore::session::digest_session_messages;
use reasonix_state::sessionstore::versions::{drop_version_matching, save_superseded_version};
use reasonix_state::sessionstore::{Session, new_session_path};
use reasonix_tools::Registry;
use reasonix_tools::builtin::delegate::{
    DelegationError, SubagentRun, SubagentRunTranscript, run_processes,
};

use crate::controller::Controller;
use crate::memory_prompt::MemoryComposer;
use crate::rewind::{RewindCommitRefusal, RewindController, RewindPrepareRefusal};
use crate::seams::{
    ExtensionSurfaceProvider, InboxTurnRunner, LegacyListingsMount, LegacyMigrationRunner,
    ProjectionRevalidator, RescueSummary, RewindSaveSeam,
};
use crate::unconfigured::NO_PROVIDER_CODE;

/// Adapts the state checkpoint [`MutationObserver`] onto the agent's
/// observer seam (Go `agent.go:530` `SetMutationObserver`). The seam speaks
/// tool/path strings; the adapter maps them onto the observer's before/after
/// capture calls against the shared checkpoint store.
struct CheckpointObserverAdapter {
    observer: Arc<MutationObserver>,
}

impl MutationObserverSeam for CheckpointObserverAdapter {
    fn before_mutation(&self, tool: &str, path: &str) {
        self.observer
            .before_mutation(path, tool, CaptureSource::Previewer);
    }

    fn after_mutation(&self, tool: &str, path: &str) {
        let _ = self.observer.after_mutation(path, tool);
    }
}

/// The parts one controller is built from (Go `control.Options` — the
/// turn-group subset this build ports). The sink is the boot-composed emit
/// pipeline; the controller shares it with the agent so a turn's events and
/// its completion fan out through one chain.
pub struct TurnControllerParts {
    pub config: AgentConfig,
    pub provider: Arc<dyn Provider>,
    pub registry: Arc<Registry>,
    pub sink: Arc<dyn Sink>,
    pub workspace_root: String,
    /// Where new transcripts land (Go `SessionDir`); empty keeps the
    /// transcript in memory only until a path is pinned.
    pub session_dir: String,
    /// The name new transcript files carry (Go `Label` — the model name).
    pub label: String,
    /// Interactive approval posture. `None` keeps the headless Asker absent
    /// while installing the gate that refuses fresh-human memory writes.
    /// A host that installs one gets Gate + Asker bound onto its agent and an
    /// `approve`/`answer` surface on this controller (Go:
    /// `EnableInteractiveApproval`).
    pub approval: Option<ApprovalConfig>,
    /// The configured permission rules every gate for this runtime starts
    /// from. Approval posture reshapes the fallback, never erases deny rules.
    pub policy: reasonix_safety::permission::Policy,
    /// The same memory adapter the registry executes against.
    pub memory: Option<Arc<crate::memory::FilesystemMemoryStore>>,
}

/// Why a submission was dropped without starting a turn (Go: the refused
/// half of `Admission`). The identity is the variant, never a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitRefusal {
    /// A turn is already running on this controller (Go: the
    /// `ctrl.Running()` guard — a dropped concurrent submit; durable
    /// follow-up is the inbox machine, not yet ported).
    Busy,
    /// The runtime was opened on the unconfigured placeholder (Go
    /// `provider.ErrNoProvider`): the turn is where the missing source is
    /// named, not the open.
    NoProviderConfigured,
}

/// Why an inbox call was refused (Go: the typed admission half of
/// `EnqueueInbox`, inbox.go:320, plus the conditions `writeInboxError` names).
/// The identity is the variant, never a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxRefusal {
    /// No durable inbox store is bound to this controller yet.
    Unavailable,
    /// The item body and its invocation are both empty.
    Empty,
    /// The single item exceeds the per-item byte limit.
    ItemTooLarge,
    /// The queued item count is at the configured cap.
    CapacityItems,
    /// The queued byte total is at the configured cap.
    CapacityBytes,
    /// The idempotency key fails the key shape check.
    InvalidIdempotencyKey,
    /// The referenced item does not exist.
    NotFound,
    /// The item's state does not allow this operation.
    InvalidState,
    /// The inbox has been closed.
    Closed,
    /// The inbox is paused.
    Paused,
    /// The guidance already reached the model, so it cannot be taken back.
    SteerApplied,
    /// The item may already have run, so retrying it could repeat it.
    RetryMayRepeat,
    /// The queue belongs to another run and cannot be taken over here.
    ForeignRun,
    /// The queued bodies could not be read, so the queue's contents are unknown.
    Unrecovered,
    /// The submission key was already used for different input.
    IdempotencyConflict,
    /// A newer on-disk schema loaded read-only.
    SchemaReadonly,
    /// The entry's frozen references would have to be re-read, and the
    /// `@`-reference resolver that freezes them is not wired in this build.
    RefreezeUnavailable,
    /// Any other store-side failure the admission mapping does not name.
    Other,
}

/// Why resuming an on-disk transcript into a freshly built controller failed
/// (Go: the open-time `LoadSession` failure). The identity is the variant;
/// the path names the transcript the open requested.
#[derive(Debug)]
pub enum ResumeTranscriptError {
    /// The transcript existed but the load chain could not decode it.
    Load {
        path: String,
        source: reasonix_state::sessionstore::session::LoadError,
    },
}

impl std::fmt::Display for ResumeTranscriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load { path, source } => {
                write!(f, "could not resume transcript {path}: {source}")
            }
        }
    }
}

impl std::error::Error for ResumeTranscriptError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Load { source, .. } => Some(source),
        }
    }
}

/// How one submitted turn ended (Go `finishGuardedTurn`'s `done` event,
/// minus the unported checkpoint/inbox fields). The same facts land on the
/// wire as the `turn_done` event.
#[derive(Debug)]
pub struct TurnReceipt {
    pub cancelled: bool,
    /// The typed turn failure; `None` when the model gave a final answer.
    pub error: Option<TurnError>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TurnPhase {
    Idle,
    Running,
    Finishing,
}

#[derive(Debug)]
struct TurnAdmission {
    phase: TurnPhase,
    cancel_requested: bool,
}

/// One controller over one runtime (Go `control.Controller`, the turn
/// group). The frozen read surface ([`Controller`]) is implemented so the
/// hub can adopt the runtime the controller drives.
pub struct TurnController {
    agent: Arc<Agent>,
    session: Arc<Session>,
    sink: Arc<dyn Sink>,
    /// The registry the agent executes against; `/context` sizes its tool
    /// surface the way the request pipeline does.
    registry: Arc<reasonix_tools::Registry>,
    /// The canonical task list the turn's tool results record (Go:
    /// `Agent.CanonicalTodoState`; `/todos` only formats it).
    todos: Arc<crate::todo_state::TodoTracker>,
    /// The plan lifecycle this controller and its agent share (Go `c.planRuntime`).
    pub(crate) plan: Arc<crate::plan_mode::Runtime>,
    /// The session goal FSM the goal pane's POST drives (Go `c.goals`).
    goal: Arc<crate::goal::GoalMachine>,
    /// The provider-declared wallet `/balance` reads. `None` answers 204.
    /// Set at open time by the construction root (the provider entry it
    /// resolved), so the parts every test builds need not carry it.
    wallet: Mutex<Option<crate::hub::RuntimeWallet>>,
    /// The canonical `provider/model` ref the open resolved (Go
    /// `currentModelRef`); `/context/window` writes against its model.
    provider_ref: Mutex<String>,
    /// Set when the open built this controller on the unconfigured
    /// placeholder; every turn is refused at the boundary while it holds.
    unconfigured_provider: AtomicBool,
    workspace_root: String,
    session_dir: Arc<Mutex<String>>,
    label: String,
    session_path: Arc<Mutex<String>>,
    steer: Arc<MemorySteerInbox>,
    /// Serializes admission, cancellation and the completion transition.
    admission: Mutex<TurnAdmission>,
    /// The host-owned approval surface; `None` is the Go-nil posture.
    broker: Option<Arc<ApprovalBroker>>,
    /// The base policy the interactive gate is shaped from.
    approval_policy: reasonix_safety::permission::Policy,
    memory: Option<Arc<crate::memory::FilesystemMemoryStore>>,
    /// The checkpoint handle this controller owns, shared by preview and
    /// commit so the in-memory plan registry survives between calls (Go:
    /// `checkpoints.storeRef()`). `None` for an in-memory session with no
    /// persisted checkpoints.
    rewind: Option<Arc<RewindController>>,
    /// The shared checkpoint store the observer and rewind handle read and
    /// write (Go `c.checkpoints.storeRef()`). Kept for the observer the
    /// controller installs on its agent; `None` only when there is no
    /// workspace root.
    checkpoint_store: Option<Arc<Store>>,
    /// The mutation observer bound to the shared checkpoint store, adapted
    /// onto the agent seam. `None` mirrors the `checkpoint_store` posture.
    observer: Option<Arc<MutationObserver>>,
    /// The controller conversation revision (Go `sessionRevision`), incremented
    /// after a committed rewind/undo so a stale plan is rejected on the next
    /// commit.
    session_revision: AtomicI64,
    /// The durable follow-up/steer inbox this controller admits into (Go:
    /// `c.inbox.store`, inbox.go:320). `None` until boot wiring opens one;
    /// admission then answers [`InboxRefusal::Unavailable`].
    inbox: Mutex<Option<Arc<sessioninbox::Store>>>,
    /// Serializes inbox admission against composition mutation (Go
    /// `compositionMutationMu`, inbox.go:321). Two concurrent enqueues take
    /// the critical section one at a time; the store's own disk transaction
    /// rolls any committed-back failure back cleanly.
    composition_mu: Mutex<()>,
    /// Active inbox item ids the controller owns while a turn runs (Go
    /// `c.inbox.activeItemIDs`). Recovery sees these as live ownership; the
    /// durable acknowledgement removes them after the TurnDone snapshot.
    active_inbox: Mutex<Vec<String>>,
    /// The driver one claimed item runs through (Go `runInboxTurn`). Bound to
    /// this controller at construction, so a queued follow-up reaches the turn
    /// loop instead of waiting for a frontend to push it (SESS-061).
    inbox_runner: Mutex<Option<Arc<dyn InboxTurnRunner>>>,
    /// Executor-layer projection revalidation seam (Go `RevalidateProjection`).
    /// The context-window owner plugs this in; `None` keeps the Go-nil path.
    projection: Arc<Mutex<Option<Arc<dyn ProjectionRevalidator>>>>,
    /// Ext uihub surface provider (Go `SetExtensionUI`). Boot/assembly
    /// constructs the hub and installs it; the read accessor delegates here.
    surface_provider: Arc<Mutex<Option<Arc<dyn ExtensionSurfaceProvider>>>>,
    /// Boot/assembly one-time legacy migration caller seam.
    legacy_migration: Arc<Mutex<Option<Arc<dyn LegacyMigrationRunner>>>>,
    /// Serve/boot legacy-listings mount seam.
    legacy_listings: Arc<Mutex<Option<Arc<dyn LegacyListingsMount>>>>,
    /// Which repository a host git read answers for: the workspace's cached
    /// repository search and its settled identity (Go `Controller.repos` and
    /// `Controller.repo`).
    git: Arc<crate::git_reads::WorkspaceGit>,
    /// The commit-message drafter `propose_commit` writes with (Go
    /// `Controller.committer`); the turn build binds it from the session's own
    /// provider, and `None` is Go's nil committer on the unconfigured model.
    commit_draft: Option<Arc<dyn CommitDrafter>>,
    /// The host's job table (Go `Controller.jobs`), installed by the open
    /// machine from the spec so a replacement adopts the table it was built on.
    jobs: Mutex<crate::seams::JobTablePort>,
    /// The run reader behind `subagent_runs` (Go `Controller.subagents`),
    /// installed by the open machine beside the delegation seam it is bound to.
    subagent_runs: Mutex<crate::seams::SubagentRunPort>,
    /// The browser session this runtime answers tabs and pages from (Go
    /// `Controller.browser`); unwired is Go's nil `c.browser`.
    browser: Mutex<crate::seams::BrowserHostPort>,
    /// Go `Controller.peers`: the spool directory this runtime answers from.
    peers: Mutex<Option<Arc<crate::peers::PeerHub>>>,
}

/// The context-window machine one launch carries (Go: the `window()` the
/// loop always reaches; `build.go:530-531` feeds it the declared window and
/// ratio). Its base bytes mirror the agent config so both request arms of
/// `Agent::prepare_request` compose the same request shape.
fn launch_window(
    config: &AgentConfig,
    workspace_root: &str,
    session: Arc<Session>,
    registry: Arc<Registry>,
    sink: Arc<dyn Sink>,
) -> Arc<Window> {
    Arc::new(Window::new(
        WindowConfig {
            context_window: config.context_window,
            compact_ratio: config.compact_ratio,
            max_output_tokens: config.max_tokens,
            temperature: config.temperature,
            system_prompt: config.system_prompt.clone(),
            workspace_id: workspace_root.to_owned(),
            model_ref: config.model_ref.clone(),
            ..WindowConfig::default()
        },
        session,
        registry,
        sink,
    ))
}

impl TurnController {
    /// Builds the controller and its agent, binding the seams the turn
    /// group owns (Go `NewController`: `SetAdmissionSaver`, the steer
    /// inbox). The admission saver writes the sessionstore save directly —
    /// the binding the agent spine's [`TranscriptSaver`] docs name.
    pub fn new(parts: TurnControllerParts) -> Arc<Self> {
        let TurnControllerParts {
            mut config,
            provider,
            registry,
            sink,
            workspace_root,
            session_dir,
            label,
            approval,
            policy,
            memory,
        } = parts;
        // The transcript opens with the cache-stable prompt (Go:
        // sessionstore.NewSession(b.prompt.prompt)); the composer leaves a
        // leading system message alone, so the wire carries it once.
        if let Some(memory) = &memory {
            config.system_prompt = memory.system_prompt(&config.system_prompt);
        }
        let session = Arc::new(Session::new(&config.system_prompt));
        let git = Arc::new(crate::git_reads::WorkspaceGit::new(workspace_root.clone()));
        // The canonical task list rides the tool results: the agent records
        // the state where the tool executes in Go, and this build records it
        // at the one sink every tool event passes through.
        let todos = Arc::new(crate::todo_state::TodoTracker::new());
        let sink: Arc<dyn Sink> = Arc::new(crate::todo_state::TodoSink::new(sink, todos.clone()));
        // Go side_models.go commitMessenger: an unconfigured model keeps the
        // nil committer, so a proposal answers `no_model` instead of calling.
        let commit_draft = if provider.name() == crate::unconfigured::UNCONFIGURED_PROVIDER {
            None
        } else {
            Some(reasonix_agent::bounded::commit_drafter(
                provider.clone(),
                config.pricing,
                &config.model_ref,
                sink.clone(),
            ))
        };
        let plan = Arc::new(crate::plan_mode::Runtime::new());
        let goal = Arc::new(crate::goal::GoalMachine::new());
        let window = launch_window(
            &config,
            &workspace_root,
            session.clone(),
            registry.clone(),
            sink.clone(),
        );
        let agent = Arc::new(Agent::new(
            config,
            provider,
            registry.clone(),
            session.clone(),
            sink.clone(),
        ));
        agent.set_window(window);
        let steer = Arc::new(MemorySteerInbox::default());
        agent.set_steer_inbox(steer.clone());
        // One runtime for both: an agent with its own would judge stale work
        // against an epoch the approval never moved.
        agent.adopt_plan_runtime(plan.clone());
        let approval_policy = policy;
        let session_path: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        if let Some(memory) = &memory {
            agent.set_composer(Arc::new(MemoryComposer::with_sink(
                memory.clone(),
                sink.clone(),
            )));
            agent.set_memory(memory.clone());
        }
        let broker = if let Some(config) = approval {
            if config.mode == reasonix_agent::approval::mode::YOLO
                && let Some(memory) = &memory
            {
                memory.set_ask_before_remember(false);
            }
            let broker = ApprovalBroker::new(config, session.clone(), sink.clone());
            broker.install_barriers(crate::adjudication::BarrierLog::new(
                session_path.clone(),
                sink.clone(),
            ));
            let gate = InteractiveGate::new(&broker, &approval_policy, &config);
            let gate = match memory.clone() {
                Some(memory) => gate.with_memory(memory),
                None => gate,
            };
            agent.set_gate(Arc::new(gate));
            agent.set_asker(Arc::new(BrokerAsker(broker.clone())));
            Some(broker)
        } else {
            let gate = HeadlessGate::new(&approval_policy);
            let gate = match memory.clone() {
                Some(memory) => gate.with_memory(memory),
                None => gate,
            };
            agent.set_gate(Arc::new(gate));
            None
        };
        let checkpoint_dir = if session_dir.is_empty() {
            None
        } else {
            Some(std::path::Path::new(&session_dir).join("session.ckpt"))
        };
        let checkpoint_store = Arc::new(Store::new(
            checkpoint_dir.as_deref(),
            std::path::Path::new(&workspace_root),
        ));
        let observer = Arc::new(MutationObserver::new(ObserverOptions {
            store: checkpoint_store.clone(),
            ownership_turn: 0,
            writer_id: "controller".to_owned(),
            background: false,
            seq: None,
        }));
        agent.set_observer(Arc::new(CheckpointObserverAdapter {
            observer: observer.clone(),
        }));
        let rewind = Some(Arc::new(RewindController::from_store(
            checkpoint_store.clone(),
        )));
        let ctrl = Arc::new(Self {
            agent,
            session,
            sink,
            registry,
            todos,
            plan,
            goal,
            wallet: Mutex::new(None),
            provider_ref: Mutex::new(String::new()),
            unconfigured_provider: AtomicBool::new(false),
            workspace_root,
            session_dir: Arc::new(Mutex::new(session_dir)),
            label,
            session_path,
            steer,
            admission: Mutex::new(TurnAdmission {
                phase: TurnPhase::Idle,
                cancel_requested: false,
            }),
            broker,
            approval_policy,
            memory,
            rewind,
            checkpoint_store: Some(checkpoint_store),
            observer: Some(observer),
            session_revision: AtomicI64::new(0),
            inbox: Mutex::new(None),
            composition_mu: Mutex::new(()),
            active_inbox: Mutex::new(Vec::new()),
            inbox_runner: Mutex::new(None),
            projection: Arc::new(Mutex::new(None)),
            surface_provider: Arc::new(Mutex::new(None)),
            legacy_migration: Arc::new(Mutex::new(None)),
            legacy_listings: Arc::new(Mutex::new(None)),
            commit_draft,
            jobs: Mutex::new(crate::seams::JobTablePort::default()),
            subagent_runs: Mutex::new(crate::seams::SubagentRunPort::default()),
            browser: Mutex::new(crate::seams::BrowserHostPort::default()),
            peers: Mutex::new(None),
            git,
        });
        ctrl.agent
            .set_transcript_saver(Arc::new(AdmissionSave(ctrl.clone())));
        // The controller is the host-context source (Go controller.go:517); the
        // blocks are read off the journals per request, so the seam is the
        // controller itself rather than a copy of its state.
        ctrl.agent.set_host_context(ctrl.clone());
        // A child record is owned by the id the parent's own records join on,
        // and that path is pinned only while a turn runs: the source reads the
        // cell per call rather than a copy taken at open.
        ctrl.agent
            .set_parent_session_source(crate::delegation::SessionPathParent::new(
                ctrl.session_path.clone(),
            ));
        ctrl
    }

    /// Installs the queue driver claimed items run through (Go `runInboxTurn`).
    /// The composition root calls it once per runtime, on the handle every later
    /// clone shares; a controller without it admits items and dispatches none.
    pub fn bind_inbox_driver(self: &Arc<Self>) {
        *self.inbox_runner.lock().expect("inbox runner lock") =
            Some(crate::inbox_run::ControllerInboxRunner::bound(self));
    }

    /// The agent machine this controller drives (Go `c.executor`).
    pub fn agent(&self) -> &Arc<Agent> {
        &self.agent
    }

    /// The live session-directory cell, so a host writing records under it
    /// follows a session move instead of the path captured at open.
    pub fn session_dir_cell(&self) -> Arc<Mutex<String>> {
        self.session_dir.clone()
    }

    /// The registry this controller executes tool calls against — the same
    /// handle the host assembled, so a card fetched here is the one a turn runs.
    pub fn registry(&self) -> &Arc<reasonix_tools::Registry> {
        &self.registry
    }

    /// Binds the assembled target-access admission the agent runs before
    /// every tool execution (Go `Options.CheckTargetAccess`). The open
    /// machine installs it once, beside the registry the same assembly
    /// produced.
    pub fn set_target_access(&self, check: Arc<dyn reasonix_agent::seams::TargetAccessSeam>) {
        self.agent.set_target_access(check);
    }

    /// The memory runtime shared with the registry and both approval gates.
    pub fn memory(&self) -> Option<&Arc<crate::memory::FilesystemMemoryStore>> {
        self.memory.as_ref()
    }

    /// The repositories of this workspace (Go `Controller.GitRepos`): the
    /// workspace itself when it is one, otherwise those found below it.
    pub fn git_repos(
        &self,
    ) -> Result<reasonix_platform::git::repos::Listing, crate::model::GitReadRefusal> {
        self.git.repos()
    }

    /// The repository a git read names by its directory below the workspace, as
    /// [`TurnController::git_repos`] lists it; empty is the workspace's own
    /// (Go `Controller.RepoFor`).
    pub fn git_repo(
        &self,
        dir: &str,
    ) -> Result<reasonix_platform::git::Repo, crate::model::GitReadRefusal> {
        self.git.repo_for(dir)
    }

    /// Reads the staged changes and proposes a message for them (Go
    /// `Controller.ProposeCommit`). Nothing is staged, committed, or pushed.
    pub async fn propose_commit(
        &self,
        repo_dir: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<crate::commitdraft::CommitProposal, crate::commitdraft::ProposeError> {
        crate::commitdraft::propose(
            &self.git,
            crate::commitdraft::bound(self.commit_draft.as_ref()),
            repo_dir,
            cancel,
        )
        .await
    }

    /// Installs the directory this runtime took on the machine's peer spool and
    /// starts its read (Go `startPeers`). Retaining it is what lets a panel and the
    /// message cards read one spool; a launch that binds none keeps the empty answer.
    pub fn bind_peers(&self, hub: Arc<crate::peers::PeerHub>) {
        hub.start_read();
        *self.peers.lock().expect("peer hub lock") = Some(hub);
    }

    /// The peer directory this runtime reads, `None` for a launch that resolved no
    /// spool or left the `[peers]` switch off.
    pub fn peers(&self) -> Option<Arc<crate::peers::PeerHub>> {
        self.peers.lock().expect("peer hub lock").clone()
    }

    /// Stops this runtime's spool read (Go `closePeers` on the controller's close).
    pub fn stop_peers(&self) {
        if let Some(hub) = self.peers() {
            hub.stop_read();
        }
    }

    /// Installs the host's job table (Go `Controller.jobs`, handed over by
    /// `boot.Options.Jobs`). The open machine calls it once per runtime with the
    /// launch's own handle, so a rebuild reads the rows the old one started.
    pub fn bind_job_table(&self, table: crate::seams::JobTablePort) {
        *self.jobs.lock().expect("job table lock") = table;
    }

    /// The table this runtime's background jobs run on, `None` while the host
    /// published none. The panel reads (`peek_for_session`,
    /// `request_cancel_for_session`, `processes_for_session`) answer off it.
    pub fn job_table(&self) -> Option<Arc<reasonix_tools::builtin::jobs::Manager>> {
        self.jobs.lock().expect("job table lock").get()
    }

    /// Installs the browser session (Go `boot.Options.Browser`) so every face
    /// reaching this controller drives one browser rather than its own.
    pub fn bind_browser_host(&self, host: crate::seams::BrowserHostPort) {
        *self.browser.lock().expect("browser host lock") = host;
    }

    /// The browser session, `None` while the host started none — the state Go's
    /// nil `c.browser` answers with its own typed refusals.
    pub fn browser_host(&self) -> Option<Arc<dyn reasonix_tools::builtin::browser::BrowserHost>> {
        self.browser.lock().expect("browser host lock").get()
    }

    /// Installs the live-run reader (Go `Controller.subagents`) so a frontend
    /// reaching the controller gets the same runs the cards wrote.
    pub fn bind_subagent_runs(&self, runs: crate::seams::SubagentRunPort) {
        *self.subagent_runs.lock().expect("run registry lock") = runs;
    }

    /// The run registry, `None` while no delegation seam is bound. Go's controller
    /// answers an unbound reader with an empty listing (`subagent_view.go:19`);
    /// here the absence is the caller's to report, never as "spawned nothing".
    pub fn subagent_runs(
        &self,
    ) -> Option<Arc<dyn reasonix_tools::builtin::delegate::SubagentRunRegistry>> {
        self.subagent_runs.lock().expect("run registry lock").get()
    }

    /// The conversation id a child record is owned by (Go `parentSessionID`): the
    /// branch off the transcript path, which survives a rename of the file. A
    /// runtime with no persisted session has none, and so owns no runs.
    fn parent_session_id(&self) -> String {
        let path = Controller::session_path(self);
        if path.is_empty() {
            return String::new();
        }
        reasonix_state::sessionstore::branch::branch_id(&path)
    }

    /// What this session has running now, across owners (Go `Controller.Processes`,
    /// `process_view.go:12-48`). It reads in-memory state only: the table's rows
    /// scoped to the same branch the child records are owned by — Go reads
    /// `c.Jobs()`, which is `RunningForSession(parentSessionID())` — then the
    /// delegated runs this process holds that have not settled. A run reader the
    /// open never bound, or a session with no id, answers the job rows alone
    /// rather than failing the read.
    pub fn processes(&self) -> Result<Vec<Process>, DelegationError> {
        let parent = self.parent_session_id();
        let mut out = match self.job_table() {
            Some(table) => table.processes_for_session(&parent),
            None => Vec::new(),
        };
        let Some(runs) = self.subagent_runs() else {
            return Ok(out);
        };
        if parent.is_empty() {
            return Ok(out);
        }
        out.extend(run_processes(
            &runs.live_runs(&parent, &Controller::workspace_root(self))?,
        ));
        Ok(out)
    }

    /// The runs this session spawned, newest first (Go `Controller.SubagentRuns`,
    /// `subagent_view.go:16-23`): a session with no file of its own has spawned
    /// none that could be found again.
    pub fn subagent_listing(&self) -> Result<Vec<SubagentRun>, DelegationError> {
        let Some(runs) = self.subagent_runs() else {
            return Ok(Vec::new());
        };
        let parent = self.parent_session_id();
        if parent.is_empty() {
            return Ok(Vec::new());
        }
        runs.runs(&parent, &Controller::workspace_root(self))
    }

    /// One of this session's runs, a page at a time (Go `Controller.SubagentTranscript`,
    /// `subagent_view.go:26-35`). With no reader or no persisted parent the
    /// reference answers not-found: there is no lineage that could own it, so an
    /// empty page would claim a run exists and say nothing of it.
    pub fn subagent_transcript(
        &self,
        reference: &str,
        after: i64,
        limit: i64,
    ) -> Result<SubagentRunTranscript, DelegationError> {
        let missing = || DelegationError::NotFound {
            reference: reference.to_owned(),
        };
        let runs = self.subagent_runs().ok_or_else(missing)?;
        let parent = self.parent_session_id();
        if parent.is_empty() {
            return Err(missing());
        }
        runs.transcript(
            reference,
            &parent,
            &Controller::workspace_root(self),
            after,
            limit,
        )
    }

    /// The canonical task list (Go `Controller.Todos` = the agent's
    /// `CanonicalTodoState`, formatted by `/todos`).
    pub fn todos(&self) -> Vec<reasonix_tools::builtin::plan_evidence::TodoItem> {
        self.todos.snapshot()
    }

    /// Where the prompt's tokens went (Go `Controller.ContextBreakdown`).
    pub fn context_view(&self) -> crate::context_view::ContextView {
        crate::context_view::context_view(&self.agent, &self.registry)
    }

    /// The provider-declared wallet `/balance` reads (Go:
    /// `Controller.Balance` reads the active provider entry's wallet).
    pub fn wallet(&self) -> Option<crate::hub::RuntimeWallet> {
        self.wallet.lock().expect("wallet lock").clone()
    }

    /// Installs the wallet the open resolved from its provider entry.
    pub fn set_wallet(&self, wallet: crate::hub::RuntimeWallet) {
        *self.wallet.lock().expect("wallet lock") = Some(wallet);
    }

    /// The canonical `provider/model` ref this runtime runs on (Go
    /// `currentModelRef`), or the bare model when the open named only one.
    pub fn model_ref(&self) -> String {
        let reference = self.provider_ref.lock().expect("model ref lock").clone();
        if reference.is_empty() {
            self.label().to_owned()
        } else {
            reference
        }
    }

    /// Records the canonical ref the open resolved.
    pub fn set_provider_ref(&self, reference: &str) {
        *self.provider_ref.lock().expect("model ref lock") = reference.to_owned();
    }

    /// Updates the session role setting for subsequent turns without
    /// rebuilding the controller, provider, or tool schemas (Go
    /// `Controller.SetAgentPreset`): the legacy names map through before the
    /// agent stores the canonical posture it composes under. Callers hold the
    /// active-work guards.
    pub fn set_agent_preset(&self, preset: &str) {
        let mut preset = preset.trim().to_owned();
        if preset.is_empty() {
            preset = reasonix_contract::agentpreset::BALANCED.to_owned();
        }
        match preset.to_ascii_lowercase().as_str() {
            "economy" => preset = "light".to_owned(),
            "full" => preset = reasonix_contract::agentpreset::BALANCED.to_owned(),
            _ => {}
        }
        self.agent.set_agent_preset(&preset);
    }

    /// The current session role setting (Go `Controller.AgentPreset`).
    pub fn agent_preset(&self) -> String {
        self.agent.agent_preset()
    }

    /// Applies a reasoning depth to later requests without a rebuild (Go
    /// `Controller.SetEffortInPlace` minus the selection record): the level
    /// rides each request, so the cached prefix is untouched and a running
    /// turn keeps its frozen one.
    pub fn set_request_effort(&self, level: &str) {
        self.agent.set_request_effort(level);
    }

    /// The depth the next request carries over the built one, "" when none.
    pub fn request_effort(&self) -> String {
        self.agent.request_effort()
    }

    /// Marks this controller's provider as the unconfigured placeholder the
    /// open installed (Go `noprovider`).
    pub fn mark_unconfigured_provider(&self) {
        self.unconfigured_provider.store(true, Ordering::SeqCst);
    }

    /// Whether a provider source is configured for this runtime. A host that
    /// admits turns itself refuses with
    /// [`SubmitRefusal::NoProviderConfigured`] on its own boundary.
    pub fn provider_configured(&self) -> bool {
        !self.unconfigured_provider.load(Ordering::SeqCst)
    }

    /// The composed sink this controller shares with its agent. Host
    /// emitters that record their own tool work answer through it, so the
    /// canonical task list sees the same execution the model does.
    pub fn emit_sink(&self) -> Arc<dyn Sink> {
        self.sink.clone()
    }

    pub fn last_memory_recall(&self) -> Option<Arc<reasonix_state::memory::RecallResult>> {
        self.memory
            .as_ref()
            .and_then(|memory| memory.last_memory_recall())
    }

    /// Answers a pending tool approval by id (Go `Controller.Approve`).
    /// Unknown ids are ignored; the decision reaches the gate and a receipt
    /// reaches the transcript and SSE. `false` when no approval is installed
    /// or the id is not pending.
    pub fn approve(&self, id: &str, input: reasonix_agent::approval::DecisionInput) -> bool {
        self.broker.as_ref().is_some_and(|b| b.decide(id, input))
    }

    /// Answers a pending structured question by id (Go
    /// `Controller.AnswerQuestion`).
    pub fn answer(&self, id: &str, answers: Vec<reasonix_agent::approval::AskAnswer>) -> bool {
        self.broker.as_ref().is_some_and(|b| b.answer(id, answers))
    }

    /// Commits a prepared rewind through the controller's checkpoint handle
    /// (Go `CommitRewind`). Re-validates the plan against the controller
    /// revision, bridges the live session to the transaction through the save
    /// seam (superseded retention, projection revalidation, rewrite flush),
    /// emits the post-commit surface events, and increments the revision after
    /// a landed revert. The typed refusal identity reaches the command layer
    /// unchanged.
    pub fn rewind_commit(&self, plan_id: &str) -> Result<RewindResult, RewindCommitRefusal> {
        let Some(rewind) = &self.rewind else {
            return Err(RewindCommitRefusal::Other(
                "checkpoints unavailable".to_owned(),
            ));
        };
        let revision = self.session_revision.load(Ordering::Relaxed);
        let forward = serde_json::to_vec(&self.session.snapshot())
            .map_err(|err| RewindCommitRefusal::Other(err.to_string()))?;
        let seam = Arc::new(ControllerSaveSeam {
            session: self.session.clone(),
            session_path: self.session_path.clone(),
            session_dir: self.session_dir.clone(),
            projection: self.projection.clone(),
        });
        let result = rewind.commit(
            plan_id,
            revision,
            self.session.clone(),
            &forward,
            Some(seam),
        )?;
        if result.ok {
            self.emit_rewind_notice(&result);
            self.session_revision.fetch_add(1, Ordering::Relaxed);
            self.gc_checkpoints();
        }
        Ok(result)
    }

    /// Previews a turn-scoped rewind without mutating anything (Go
    /// `PrepareRewind`). Go holds a rotation flag across the build; this tree
    /// has no rotation concept, so the gate is the admission phase read once —
    /// what a plan that straddles a turn costs is settled at commit, not here.
    /// The conversation boundary comes from the checkpoint store's own records
    /// (`Store::bounds`), and a `both` scope whose boundary is absent loses file
    /// restore too, which is Go's downgrade and the reason the preview and the
    /// commit answer the same question.
    pub fn rewind_prepare(
        &self,
        turn: i64,
        scope: RewindScope,
    ) -> Result<RewindPlan, RewindPrepareRefusal> {
        let Some(rewind) = &self.rewind else {
            return Err(RewindPrepareRefusal::CheckpointsUnavailable);
        };
        if self.running() {
            return Err(RewindPrepareRefusal::TurnRunning);
        }
        let revision = self.session_revision.load(Ordering::Relaxed);
        let bound = rewind.store().bounds().get(&turn).copied();
        let mut plan = rewind.prepare(turn, scope, revision, bound.unwrap_or(0), bound.is_some());
        if scope == RewindScope::Both && !plan.can_conversation {
            plan.can_files = false;
            if plan.disabled_reason.is_empty() {
                plan.disabled_reason = "conversation boundary unavailable".to_owned();
            }
        }
        Ok(plan)
    }

    /// Answers whether a rewind can still be undone (Go
    /// `Controller.AvailableUndo`). While a turn owns the session the boundary
    /// is not stable to offer against, so the gate returns the same absence the
    /// store would; otherwise the typed offer passes through unchanged.
    pub fn available_undo(&self) -> Option<RewindUndo> {
        if self.running() {
            return None;
        }
        self.rewind.as_ref().and_then(|r| r.available_undo())
    }

    /// Reverses a landed rewind (Go `UndoRewind`): the store validates the retained
    /// inverse by transaction id, so a consumed or invalidated offer is refused
    /// before a file or a message moves, and the conversation is restored through
    /// the same save seam the rewind committed against. On a landed undo the
    /// controller bumps the revision the next plan is validated against and emits
    /// the notice the shell renders; nothing persists twice.
    pub fn rewind_undo(&self, transaction_id: &str) -> Result<RewindResult, RewindCommitRefusal> {
        let Some(rewind) = &self.rewind else {
            return Err(RewindCommitRefusal::Other(
                "checkpoints unavailable".to_owned(),
            ));
        };
        if self.running() {
            return Err(RewindCommitRefusal::TurnRunning);
        }
        let seam = Arc::new(ControllerSaveSeam {
            session: self.session.clone(),
            session_path: self.session_path.clone(),
            session_dir: self.session_dir.clone(),
            projection: self.projection.clone(),
        });
        let result = rewind.undo(transaction_id, self.session.clone(), Some(seam))?;
        if result.ok {
            self.session_revision.fetch_add(1, Ordering::Relaxed);
            self.sink.emit(Event {
                kind: "notice".to_owned(),
                level: "info".to_owned(),
                text: "undid last rewind".to_owned(),
                ..Event::default()
            });
            self.gc_checkpoints();
        }
        Ok(result)
    }

    /// Previews a single-file restore to the session's first-touch preimage
    /// (Go `PrepareFileRevert`).
    pub fn prepare_file_revert(&self, path: &str) -> Option<RewindPlan> {
        let rewind = self.rewind.as_ref()?;
        let revision = self.session_revision.load(Ordering::Relaxed);
        Some(rewind.store().prepare_file_revert(path, revision))
    }

    /// Commits a single-file restore with optional conflict resolution (Go
    /// `CommitFileRevert`). On a landed revert the controller bumps the
    /// revision, flushes the rewritten transcript, emits the code surface
    /// event, and runs the checkpoint lifecycle GC.
    pub fn commit_file_revert(
        &self,
        plan_id: &str,
        resolution: ConflictResolution,
    ) -> Result<RewindResult, RewindCommitRefusal> {
        let Some(rewind) = &self.rewind else {
            return Err(RewindCommitRefusal::Other(
                "checkpoints unavailable".to_owned(),
            ));
        };
        let revision = self.session_revision.load(Ordering::Relaxed);
        rewind.validate(plan_id, revision)?;
        let result = rewind
            .store()
            .commit_file_revert(plan_id, resolution)
            .map_err(RewindCommitRefusal::from)?;
        if result.ok {
            let _ = self.persist_rewrite();
            if !result.written.is_empty() || !result.deleted.is_empty() {
                self.sink.emit(Event {
                    kind: "notice".to_owned(),
                    level: "info".to_owned(),
                    text: format!(
                        "rewound code — {} file(s) restored, {} removed",
                        result.written.len(),
                        result.deleted.len()
                    ),
                    ..Event::default()
                });
            }
            self.session_revision.fetch_add(1, Ordering::Relaxed);
            self.gc_checkpoints();
        }
        Ok(result)
    }

    /// Emits the post-commit rewind surface events (Go `CommitRewind` lines
    /// 175-182): a code notice when files were restored/removed, a
    /// conversation notice when the conversation was rewound.
    fn emit_rewind_notice(&self, result: &RewindResult) {
        if !result.written.is_empty() || !result.deleted.is_empty() {
            self.sink.emit(Event {
                kind: "notice".to_owned(),
                level: "info".to_owned(),
                text: format!(
                    "rewound code — {} file(s) restored, {} removed",
                    result.written.len(),
                    result.deleted.len()
                ),
                ..Event::default()
            });
        }
        if result.conversation_ok {
            self.sink.emit(Event {
                kind: "notice".to_owned(),
                level: "info".to_owned(),
                text: "rewound conversation".to_owned(),
                ..Event::default()
            });
        }
    }

    /// Runs the checkpoint lifecycle GC: expire past-retain checkpoints, then
    /// enforce the blob quota, then prune orphaned blobs (Go `gcLocked` inside
    /// the checkpoint turn lifecycle). Best-effort: a GC failure is logged,
    /// never raised into the turn path.
    pub fn gc_checkpoints(&self) {
        let Some(store) = &self.checkpoint_store else {
            return;
        };
        if let Err(err) = store.gc() {
            tracing::warn!("controller: checkpoint GC: {err}");
        }
        if let Err(err) = store.prune_blobs() {
            tracing::warn!("controller: checkpoint blob prune: {err}");
        }
    }

    /// Installs the executor-layer projection revalidation seam.
    pub fn set_projection_revalidator(&self, seam: Arc<dyn ProjectionRevalidator>) {
        *self.projection.lock().expect("projection lock") = Some(seam);
    }

    /// Re-validates the context projection through the installed executor
    /// seam (Go `RevalidateProjection`). A no-op when no seam is installed.
    pub fn revalidate_projection(&self) {
        if let Some(projection) = self.projection.lock().expect("projection lock").as_ref() {
            projection.revalidate_projection();
        }
    }

    /// Installs the ext uihub surface provider (Go `SetExtensionUI`).
    pub fn set_extension_surfaces(&self, provider: Arc<dyn ExtensionSurfaceProvider>) {
        *self.surface_provider.lock().expect("surface provider lock") = Some(provider);
    }

    /// Installs the boot/assembly legacy migration caller seam.
    pub fn set_legacy_migration_runner(&self, runner: Arc<dyn LegacyMigrationRunner>) {
        *self.legacy_migration.lock().expect("migration lock") = Some(runner);
    }

    /// Installs the serve/boot legacy-listings mount seam.
    pub fn set_legacy_listings_mount(&self, mount: Arc<dyn LegacyListingsMount>) {
        *self.legacy_listings.lock().expect("listings mount lock") = Some(mount);
    }

    /// Serializes a synchronous management operation against turn admission.
    pub fn while_idle<T>(&self, operation: impl FnOnce() -> T) -> Result<T, SubmitRefusal> {
        let admission = self.admission.lock().expect("admission lock");
        if admission.phase != TurnPhase::Idle {
            return Err(SubmitRefusal::Busy);
        }
        let result = operation();
        drop(admission);
        Ok(result)
    }

    /// Invokes the installed legacy migration caller (Go `migrateLegacySources`
    /// in boot assembly). `None` answers `Ok(0)`: the boot lane owns the call
    /// site, not this controller.
    pub fn run_legacy_migration(&self) -> Result<usize, String> {
        match self
            .legacy_migration
            .lock()
            .expect("migration lock")
            .as_ref()
        {
            Some(runner) => runner.migrate_legacy_sessions(),
            None => Ok(0),
        }
    }

    /// Invokes the installed bare-rescue producer, forwarding its per-half
    /// notices (Go `RunLegacyRescue`). `None` is the unbound posture: with no
    /// producer there are no halves to report, so the caller refuses.
    pub fn run_legacy_rescue(&self, notice: &mut dyn FnMut(&str)) -> Option<RescueSummary> {
        self.legacy_migration
            .lock()
            .expect("migration lock")
            .as_ref()
            .map(|runner| runner.run_legacy_rescue(notice))
    }

    /// Invokes the installed legacy-listings mount (Go: the hub acquisition +
    /// subscription in the serve boot path). `None` is the no-op posture.
    pub fn mount_legacy_listings(&self) {
        if let Some(mount) = self
            .legacy_listings
            .lock()
            .expect("listings mount lock")
            .as_ref()
        {
            mount.mount_legacy_listings();
        }
    }

    /// Binds the durable inbox store the controller admits follow-ups and
    /// steer guidance into (Go: the store half of `ensureInbox`,
    /// inbox.go:316). Boot wiring opens the store and hands it here. Items
    /// recovered from an orphaned in-flight state record the startup-recovery
    /// counter; the unrecovered posture leaves the count unknown.
    pub fn set_inbox(&self, inbox: Arc<sessioninbox::Store>) {
        let snapshot = inbox.snapshot();
        if snapshot.recovered && snapshot.recovered_n > 0 {
            sessioninbox::note_recovered(snapshot.recovered_n);
        }
        *self.inbox.lock().expect("inbox lock") = Some(inbox);
    }

    /// Whether a durable inbox store is bound to this controller.
    pub fn has_inbox(&self) -> bool {
        self.inbox.lock().expect("inbox lock").is_some()
    }

    /// Admits one durable inbox item (Go: `EnqueueInbox`, inbox.go:320).
    /// The composition-mutation mutex serializes concurrent enqueues into one
    /// critical section; a failed admission leaves the prior queue intact
    /// (the store rolls its own transaction/blob back).
    pub fn enqueue_inbox(&self, request: EnqueueRequest) -> Result<InboxReceipt, InboxRefusal> {
        let outcome = {
            let _composition_guard = self.composition_mu.lock().expect("composition mutex");
            let inbox = self.ensure_inbox()?;
            let submit_bytes = request.envelope.submit_text.len() as i64;
            match inbox.enqueue(request) {
                Ok(receipt) => {
                    sessioninbox::note_enqueue(submit_bytes);
                    Ok(receipt)
                }
                Err(err) => {
                    match &err {
                        InboxStoreError::Empty => {}
                        InboxStoreError::ItemTooLarge
                        | InboxStoreError::CapacityItems
                        | InboxStoreError::CapacityBytes => sessioninbox::note_capacity_reject(),
                        _ => sessioninbox::note_tx_fail(),
                    }
                    Err(Self::map_inbox_refusal(err))
                }
            }
        };
        // Pending work is published before the queue is consulted (Go
        // `EnqueueInbox` then `maybeDispatchInbox`), outside the composition
        // section: the turn this starts is not part of this admission.
        if outcome.is_ok() {
            self.dispatch_inbox();
        }
        outcome
    }

    /// The current inbox projection (Go `InboxSnapshot`). Reconciles orphaned
    /// in-flight items against the ids this controller still owns before
    /// reading, and records any recovered count.
    pub fn inbox_snapshot(&self) -> InboxSnapshot {
        let Ok(store) = self.ensure_inbox() else {
            return InboxSnapshot::default();
        };
        let owned = self.active_inbox.lock().expect("active inbox lock").clone();
        if let Ok(recovered) = store.recover_orphaned_in_flight_owned_by(Some(&move |id: &str| {
            owned.iter().any(|held| held == id)
        })) && recovered > 0
        {
            sessioninbox::note_recovered(recovered);
        }
        store.snapshot()
    }

    /// Reads one queued item's metadata and envelope (Go `ReadInboxItem`).
    pub fn read_inbox_item(
        &self,
        id: &str,
    ) -> Result<(InboxItemMeta, PromptEnvelope), InboxRefusal> {
        let store = self.ensure_inbox()?;
        store
            .read_item(id)
            .map_err(|err| Self::map_inbox_refusal(err.source))
    }

    /// Pauses or resumes the queue at the user's command (Go `SetInboxPaused`).
    /// A pause records the pause counter; a resume lets the FIFO runner pick
    /// the next item up again.
    pub fn pause_inbox(&self, paused: bool) -> Result<(), InboxRefusal> {
        let store = self.ensure_inbox()?;
        if paused {
            store.pause(PAUSE_USER).map_err(Self::map_inbox_refusal)?;
            sessioninbox::note_paused();
        } else {
            store.resume().map_err(Self::map_inbox_refusal)?;
            // The hold that kept the FIFO in place lifted (Go
            // `SetInboxPaused(false)`'s kick): the next queued item runs now.
            self.dispatch_inbox();
        }
        Ok(())
    }

    /// Moves a pending item to a new queue position (Go `MoveInboxItem`).
    pub fn move_inbox_item(&self, id: &str, to_index: i64) -> Result<(), InboxRefusal> {
        let store = self.ensure_inbox()?;
        store
            .move_item(id, to_index)
            .map_err(Self::map_inbox_refusal)
    }

    /// Requeues a blocked or retry-safe uncertain item (Go `RetryInboxItem`).
    pub fn retry_inbox_item(&self, id: &str) -> Result<(), InboxRefusal> {
        let store = self.ensure_inbox()?;
        store.retry_item(id).map_err(Self::map_inbox_refusal)?;
        // A requeued line is pending work the moment it moves back (Go
        // `RetryInboxItem`'s kick), so an idle runtime takes it without waiting
        // for the panel to ask again.
        self.dispatch_inbox();
        Ok(())
    }

    /// Removes a pending item (Go `DeleteInboxItem`).
    pub fn delete_inbox_item(&self, id: &str) -> Result<(), InboxRefusal> {
        let store = self.ensure_inbox()?;
        store.delete_item(id).map_err(Self::map_inbox_refusal)
    }

    /// Cancels an accepted steer that never reached a turn (Go
    /// `CancelAcceptedSteer`).
    pub fn cancel_accepted_steer(&self, id: &str) -> Result<(), InboxRefusal> {
        let store = self.ensure_inbox()?;
        store
            .cancel_accepted_steer(id)
            .map_err(Self::map_inbox_refusal)
    }

    /// Takes one line back out of the queue (Go `DeleteInboxItem`'s decision
    /// half, inbox_cancel.go:11): a pending item is deleted, guidance an active
    /// turn has accepted is cancelled, and guidance the turn already read is
    /// `SteerApplied` rather than a state the caller could retry.
    pub fn cancel_inbox_item(&self, id: &str) -> Result<(), InboxRefusal> {
        let store = self.ensure_inbox()?;
        let Err(err) = store.delete_item(id) else {
            return Ok(());
        };
        if !matches!(err, InboxStoreError::InvalidState) {
            return Err(Self::map_inbox_refusal(err));
        }
        let (meta, _) = store
            .read_item(id)
            .map_err(|read| Self::map_inbox_refusal(read.source))?;
        if meta.state == sessioninbox::STATE_STEER_ACCEPTED {
            return store
                .cancel_accepted_steer(id)
                .map_err(Self::map_inbox_refusal);
        }
        if meta.state == sessioninbox::STATE_RUNNING
            || meta.state == sessioninbox::STATE_STEER_CONSUMED
        {
            return Err(InboxRefusal::SteerApplied);
        }
        Err(InboxRefusal::InvalidState)
    }

    /// Rewrites one pending line's text, keeping everything the queue froze
    /// beside it (Go `UpdateInboxItem`, inbox.go:420).
    pub fn update_inbox_item(&self, id: &str, input: &str) -> Result<InboxItemMeta, InboxRefusal> {
        let store = self.ensure_inbox()?;
        let (_, previous) = store
            .read_item(id)
            .map_err(|read| Self::map_inbox_refusal(read.source))?;
        // A surface action's line is that button's durable record; editing it
        // would leave the receipt quoting text nobody sent.
        if previous
            .extra
            .get(reasonix_contract::surfacespec::ACTION_MESSAGE_NAME)
            .is_some_and(|record| !record.is_empty())
        {
            return Err(InboxRefusal::InvalidState);
        }
        if Self::carries_frozen_references(&previous) {
            return Err(InboxRefusal::RefreezeUnavailable);
        }
        let submit = input.trim().to_owned();
        let env = PromptEnvelope {
            display_text: submit.clone(),
            raw_text: submit.clone(),
            submit_text: submit,
            format: previous.format,
            source: previous.source,
            explicit_refs: previous.explicit_refs,
            invocation: previous.invocation,
            invocations: previous.invocations,
            attachments: previous.attachments,
            extra: previous.extra,
            via: previous.via,
            ..PromptEnvelope::default()
        };
        store.update_item(id, env).map_err(Self::map_inbox_refusal)
    }

    /// Re-writes one pending line so its frozen context is re-taken (Go
    /// `RefreshInboxReferences`, inbox.go:545). A line that never froze a
    /// reference has nothing to re-read, so the rewrite is the whole verb.
    pub fn refresh_inbox_references(&self, id: &str) -> Result<(), InboxRefusal> {
        let store = self.ensure_inbox()?;
        let (_, env) = store
            .read_item(id)
            .map_err(|read| Self::map_inbox_refusal(read.source))?;
        if Self::carries_frozen_references(&env) {
            return Err(InboxRefusal::RefreezeUnavailable);
        }
        store
            .update_item(id, env)
            .map(|_| ())
            .map_err(Self::map_inbox_refusal)
    }

    /// Whether this envelope's text carries context the queue froze at
    /// enqueue-time, which an edit has to re-read rather than keep (Go
    /// `freezeInboxReferences`, inbox_refs.go:10).
    fn carries_frozen_references(env: &PromptEnvelope) -> bool {
        !env.refs.is_empty()
            || !env.frozen_ref_block.is_empty()
            || !env.frozen_images.is_empty()
            || env.image_inputs.is_some()
            || !env.reference_errors.is_empty()
            || env.explicit_refs.iter().any(|path| !path.trim().is_empty())
    }

    /// The ids this controller currently owns as active inbox items (Go
    /// `activeItemIDs`). Recovery treats these as live without waiting on the
    /// transcript, the file lock, or extension hooks.
    pub fn active_inbox_items(&self) -> Vec<String> {
        self.active_inbox.lock().expect("active inbox lock").clone()
    }

    /// Runs the next queued follow-up or steer through the inbox FIFO runner
    /// (Go `RunInboxTurn` / dispatch half). The runner owns durable state,
    /// active ownership and the TurnDone acknowledgement; the injected
    /// [`InboxTurnRunner`] owns composition and the actual turn run. A steer
    /// accepted for the turn records the steer counter; a runner failure
    /// marks the item uncertain and pauses the queue.
    pub fn dispatch_next_inbox_item(
        &self,
        runner: &dyn InboxTurnRunner,
    ) -> Result<Option<InboxReceipt>, InboxRefusal> {
        let store = self.ensure_inbox()?;
        let (meta, queued) = store.next_queued().map_err(Self::map_inbox_refusal)?;
        if !queued {
            return Ok(None);
        }
        let (meta, envelope) = store
            .read_item(&meta.id)
            .map_err(|err| Self::map_inbox_refusal(err.source))?;
        store
            .claim_item(&meta.id)
            .map_err(Self::map_inbox_refusal)?;
        if meta.intent == INTENT_STEER {
            sessioninbox::note_steer_accepted();
        }
        self.track_active(meta.id.clone());

        match runner.run_inbox_item(&meta.id, &meta, &envelope) {
            Ok(()) => {
                // Ownership stays published through the TurnDone window: the
                // durable acknowledgement runs in [`Self::ack_active_inbox_items`]
                // after the transcript snapshot (Go `onInboxTurnDone`).
                Ok(Some(InboxReceipt {
                    item_id: meta.id.clone(),
                    disposition: reasonix_state::sessioninbox::DISPOSITION_STARTED.clone(),
                    ..InboxReceipt::default()
                }))
            }
            Err(err) => {
                let _ = store.set_state_coded(&meta.id, STATE_UNCERTAIN, BLOCK_ACK_FAILED, &err);
                let _ = store.pause(PAUSE_TURN_RECORD);
                sessioninbox::note_uncertain();
                self.untrack_active(&meta.id);
                Err(InboxRefusal::Other)
            }
        }
    }

    /// Claims and runs one queued item as this controller's next turn (Go
    /// `dispatchInboxOnce`, which admits under the same lock it checks busy on).
    /// Taking admission before the claim is what keeps a queued item out of the
    /// uncertain state a busy rejection would leave it in: a caller that finds
    /// the gate busy claims nothing.
    fn dispatch_inbox(&self) {
        // A claim is only honest when the turn that runs it can start: with no
        // driver, no configured source, or no runtime, the item stays queued
        // for the next turn to close rather than being marked uncertain.
        if !self.has_inbox()
            || !self.provider_configured()
            || tokio::runtime::Handle::try_current().is_err()
        {
            return;
        }
        let Some(runner) = self.inbox_runner.lock().expect("inbox runner lock").clone() else {
            return;
        };
        if !self.try_admit() {
            return;
        }
        if !matches!(self.dispatch_next_inbox_item(&*runner), Ok(Some(_))) {
            // Nothing queued, or the claim refused: the slot was never handed to
            // a turn, so close it here.
            self.end_turn();
        }
    }

    /// Acknowledges durable completion of every active inbox item at the
    /// TurnDone boundary (Go `onInboxTurnDone`). The transcript snapshot is the
    /// durable receipt for the whole set: if it fails, every active item is
    /// marked uncertain and the queue pauses. Acks then remove the items; an
    /// ack failure marks the item uncertain and pauses the queue.
    pub fn ack_active_inbox_items(&self) {
        let ids = self.active_inbox.lock().expect("active inbox lock").clone();
        let Some(store) = self.inbox.lock().expect("inbox lock").clone() else {
            return;
        };
        if ids.is_empty() {
            return;
        }

        if let Err(err) = self.snapshot() {
            tracing::warn!("controller: inbox turn snapshot: {err}");
            for id in &ids {
                let _ = store.set_state_coded(
                    id,
                    STATE_UNCERTAIN,
                    BLOCK_SNAPSHOT_FAILED,
                    "turn completed but transcript snapshot failed",
                );
            }
            let _ = store.pause(PAUSE_TURN_RECORD);
            sessioninbox::note_uncertain();
            self.untrack_all_active();
            return;
        }

        let mut ack_failed = false;
        for id in &ids {
            match store.ack_dequeue(id) {
                Ok(()) => {}
                Err(InboxStoreError::NotFound) => {}
                Err(err) => {
                    tracing::warn!("controller: inbox ack dequeue: {err}");
                    let _ = store.set_state_coded(
                        id,
                        STATE_UNCERTAIN,
                        BLOCK_ACK_FAILED,
                        "turn completed but inbox acknowledgement failed",
                    );
                    ack_failed = true;
                }
            }
        }
        if ack_failed {
            let _ = store.pause(PAUSE_TURN_RECORD);
            sessioninbox::note_uncertain();
        }
        self.untrack_all_active();
    }

    /// The queue this controller admits into (Go `ensureInbox`, inbox.go:210).
    /// A store handed in by boot wiring stays authoritative; with none bound,
    /// the durable queue is adopted for the pinned transcript, because a
    /// session path is minted at the first turn and not at the open.
    fn ensure_inbox(&self) -> Result<Arc<sessioninbox::Store>, InboxRefusal> {
        let bound = self.inbox.lock().expect("inbox lock").clone();
        if let Some(store) = bound {
            return Ok(store);
        }
        let session = self.session_path();
        if session.is_empty() {
            return Err(InboxRefusal::Unavailable);
        }
        let store = Arc::new(
            sessioninbox::Store::open(
                std::path::Path::new(&session),
                sessioninbox::Limits::default(),
            )
            .map_err(|_| InboxRefusal::Unavailable)?,
        );
        self.set_inbox(store.clone());
        Ok(store)
    }

    fn track_active(&self, id: String) {
        let mut active = self.active_inbox.lock().expect("active inbox lock");
        if !active.contains(&id) {
            active.push(id);
        }
    }

    fn untrack_active(&self, id: &str) {
        let mut active = self.active_inbox.lock().expect("active inbox lock");
        active.retain(|held| held != id);
    }

    fn untrack_all_active(&self) {
        self.active_inbox.lock().expect("active inbox lock").clear();
    }

    /// Maps the state store's typed [`InboxStoreError`] onto the controller
    /// admission identity. Unmapped store failures collapse to [`Other`]
    /// rather than inventing a host-specific code.
    fn map_inbox_refusal(err: InboxStoreError) -> InboxRefusal {
        match err {
            InboxStoreError::Empty => InboxRefusal::Empty,
            InboxStoreError::ItemTooLarge => InboxRefusal::ItemTooLarge,
            InboxStoreError::CapacityItems => InboxRefusal::CapacityItems,
            InboxStoreError::CapacityBytes => InboxRefusal::CapacityBytes,
            InboxStoreError::InvalidIdempotencyKey => InboxRefusal::InvalidIdempotencyKey,
            InboxStoreError::NotFound => InboxRefusal::NotFound,
            InboxStoreError::InvalidState => InboxRefusal::InvalidState,
            InboxStoreError::Closed => InboxRefusal::Closed,
            InboxStoreError::Paused => InboxRefusal::Paused,
            InboxStoreError::RetryMayRepeat => InboxRefusal::RetryMayRepeat,
            InboxStoreError::ForeignRun => InboxRefusal::ForeignRun,
            InboxStoreError::Unrecovered => InboxRefusal::Unrecovered,
            InboxStoreError::IdempotencyConflict => InboxRefusal::IdempotencyConflict,
            InboxStoreError::SchemaReadonly => InboxRefusal::SchemaReadonly,
            _ => InboxRefusal::Other,
        }
    }

    /// Whether an interactive approval surface is installed (Go:
    /// `EnableInteractiveApproval` having run). A frontend can tell a
    /// headless run from one it can answer.
    pub fn interactive_approval(&self) -> bool {
        self.broker.is_some()
    }

    /// The prompts this run is blocked on, in a stable order (Go
    /// `PendingPrompt` + `replayPendingPromptsTo`). A frontend that attached
    /// after the original emission re-renders its card from this; the
    /// emission itself was connection-local, so the log cannot rebuild it.
    pub fn pending_prompts(&self) -> PendingPrompts {
        self.broker
            .as_ref()
            .map(|b| b.pending_prompts())
            .unwrap_or_default()
    }

    /// Whether a turn is stopped on a prompt only a person can answer (Go
    /// `Controller.PendingPrompt`).
    pub fn pending_prompt(&self) -> bool {
        !self.pending_prompts().is_empty()
    }

    /// What a prompt allowed for this session alone, as rule strings (Go
    /// `Controller.PermissionRules`' session half). Empty without a broker.
    pub fn session_grants(&self) -> Vec<String> {
        self.broker
            .as_ref()
            .map(|b| b.session_grants())
            .unwrap_or_default()
    }

    /// Takes back one session grant rule, or every one when `rule` is empty,
    /// answering how many grants it removed (Go `Controller.RevokeSessionGrant`).
    pub fn revoke_session_grant(&self, rule: &str) -> usize {
        self.broker
            .as_ref()
            .map(|b| b.revoke_session_grant(rule))
            .unwrap_or(0)
    }

    /// The live extension surfaces this controller shows (Go
    /// `ctl.ExtensionSurfaces()`). Delegates to the installed ext uihub
    /// provider; a controller with no hub installed answers an empty list.
    /// The hub construction/install belongs to boot/assembly and the ext lane;
    /// this accessor is the read seam that merges the live list on top of the
    /// persisted fold, live winning for a shared `plugin\x00surface` key.
    pub fn extension_surfaces(&self) -> Vec<ExtensionSurface> {
        self.surface_provider
            .lock()
            .expect("surface provider lock")
            .as_ref()
            .map(|provider| provider.surfaces())
            .unwrap_or_default()
    }

    /// Re-emits every pending prompt to the composed sink (Go
    /// `ReplayPendingPrompts`), so a stream that subscribes mid-prompt gets
    /// the card it is missing.
    pub fn replay_pending_prompts(&self) {
        if let Some(broker) = &self.broker {
            broker.replay_pending_prompts();
        }
    }

    /// Subscribes a client and reads the pending prompts under one hold (Go
    /// `ReplayPendingPromptsWith`): a card raised in between is either
    /// delivered as the original event or present in the snapshot. A
    /// controller with no approval surface answers an empty snapshot, which
    /// is exactly what a headless run owes.
    pub fn prompt_handoff<T>(&self, subscribe: impl FnOnce() -> T) -> (T, PendingPrompts) {
        match &self.broker {
            Some(broker) => broker.prompt_handoff(subscribe),
            None => (subscribe(), PendingPrompts::default()),
        }
    }

    /// The typed ask flow for a host that installs an `ask` tool (Go
    /// `Controller.Ask`). The plain Asker seam is installed on the agent;
    /// this surface also reports a timeout so a host can render the skip.
    pub fn ask(
        &self,
        questions: &[reasonix_contract::eventwire::ask::AskQuestion],
    ) -> Option<reasonix_agent::approval::AskResult> {
        self.broker.as_ref().map(|b| b.ask_questions(questions))
    }

    /// The prompts this process waits on (Go `approval.liveBarrierIDs`, the
    /// union of ask and approval keys): an open barrier with one of these ids
    /// is a question being asked, not an interruption.
    fn live_barrier_ids(&self) -> std::collections::BTreeSet<String> {
        let prompts = self.pending_prompts();
        prompts
            .approvals
            .iter()
            .map(|a| a.id.clone())
            .chain(prompts.asks.iter().map(|a| a.id.clone()))
            .collect()
    }

    /// The journal split for a reader: what still has to be told to the user,
    /// and what ended (Go `Controller.Adjudications`). Live ids are read here
    /// at request time, so a barrier someone is answering now is never an interruption.
    pub fn adjudications(
        &self,
    ) -> (
        Vec<crate::adjudication::AdjudicationEntry>,
        Vec<crate::adjudication::AdjudicationEntry>,
    ) {
        let path = self.session_path();
        if path.trim().is_empty() {
            return (Vec::new(), Vec::new());
        }
        let live = self.live_barrier_ids();
        crate::adjudication::adjudications(std::path::Path::new(&path), &live)
    }

    /// Tells clients the adjudication list moved without saying how: they
    /// read it back, so one authority answers all of them (Go
    /// `noteAdjudicationsChanged`; payload-free by contract).
    fn note_adjudications_changed(&self) {
        self.sink.emit(Event {
            kind: reasonix_contract::event::Kind::AdjudicationsChanged
                .wire_name()
                .to_owned(),
            ..Event::default()
        });
    }

    /// Records the handover of every interrupted barrier to the turn named by
    /// `successor`, and invalidates the list only when something moved (Go
    /// `inheritInterruptions`).
    pub fn inherit_interruptions(&self, successor: &str) -> usize {
        let path = self.session_path();
        if path.is_empty() || successor.is_empty() {
            return 0;
        }
        let live = self.live_barrier_ids();
        let inherited = crate::adjudication::inherit_interruptions(
            std::path::Path::new(&path),
            successor,
            &live,
        );
        if inherited > 0 {
            self.note_adjudications_changed();
        }
        inherited
    }

    /// Marks the starting turn on disk and hands its interrupted barriers to
    /// it (Go `markInFlightTurn` + `withInheritedInterruptions`): every path
    /// that starts a turn records the handover once the turn is durable and
    /// before the model is called.
    fn mark_in_flight_turn(&self, start_message_index: i64) -> Option<InFlightTurnMeta> {
        let path = self.session_path();
        if path.is_empty() {
            return None;
        }
        match begin_session_in_flight_turn(std::path::Path::new(&path), start_message_index, true) {
            Ok(marker) => {
                self.inherit_interruptions(&marker.id);
                Some(marker)
            }
            Err(err) => {
                tracing::warn!("controller: mark in-flight turn: {err}");
                None
            }
        }
    }

    /// Persists the completed turn's commit evidence and removes the marker
    /// (Go `finishInFlightTurn`): a crash leaves either a recoverable marker
    /// or a durable completed transcript, never an unmarked in-memory tail.
    fn finish_in_flight_turn(&self, marker: Option<InFlightTurnMeta>, saved: bool) {
        let Some(mut marker) = marker else {
            return;
        };
        let path = self.session_path();
        if path.is_empty() {
            return;
        }
        let digest = digest_session_messages(&self.session.snapshot())
            .map(|digest| digest_string(&digest))
            .unwrap_or_default();
        let mut commit_prepared = marker.id.is_empty();
        if !marker.id.is_empty() {
            match prepare_session_in_flight_turn_commit(
                std::path::Path::new(&path),
                &marker,
                &digest,
            ) {
                Ok(Some(prepared)) => {
                    marker = prepared;
                    commit_prepared = true;
                }
                Ok(None) => {}
                Err(err) => tracing::warn!("controller: prepare in-flight turn commit: {err}"),
            }
        }
        // Keep the marker when the transcript did not become durable: resume
        // can then retry recovery instead of trusting an in-memory-only tail.
        if !saved {
            tracing::warn!("controller: keeping in-flight marker after failed turn snapshot");
            return;
        }
        if !commit_prepared {
            tracing::warn!("controller: keeping in-flight marker without commit digest");
            return;
        }
        if let Err(err) =
            clear_session_in_flight_turn_if_match(std::path::Path::new(&path), &marker)
        {
            tracing::warn!("controller: clear in-flight turn marker: {err}");
        }
    }

    /// The base policy used to shape the interactive gate, for a host that
    /// rebuilds the gate after a posture change (Go `refreshInteractiveGate`).
    pub fn approval_policy(&self) -> &reasonix_safety::permission::Policy {
        &self.approval_policy
    }

    /// The transcript this controller's turns write (Go
    /// `c.executor.Session`).
    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    /// Whether a turn is running (Go `Running`): the admission guard the
    /// frontends read before submitting. Holds through the delivery of the
    /// previous turn's `turn_done`, so it outlives [`Self::turn_in_flight`].
    pub fn running(&self) -> bool {
        self.admission.lock().expect("admission lock").phase != TurnPhase::Idle
    }

    /// Whether a turn is executing right now (Go `TurnInFlight`): what a
    /// window shows, and false while the finished turn's frames are still
    /// being delivered. The two are one field in the machine and two answers
    /// on the wire.
    pub fn turn_in_flight(&self) -> bool {
        self.admission.lock().expect("admission lock").phase == TurnPhase::Running
    }

    /// The name new transcript files carry (Go `Label`).
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Whether [`Self::cancel`] was asked of the active turn (Go
    /// `CancelRequested`).
    pub fn cancel_requested(&self) -> bool {
        self.admission
            .lock()
            .expect("admission lock")
            .cancel_requested
    }

    /// Pins a fresh auto-save file when none is set and a session dir is
    /// configured (Go `EnsureSessionPath`). A no-op once a path is pinned.
    pub fn ensure_session_path(&self) {
        let mut path = self.session_path.lock().expect("path lock");
        if !path.is_empty() || self.session_dir().is_empty() {
            return;
        }
        *path = new_session_path(self.session_dir(), &self.label)
            .to_string_lossy()
            .into_owned();
    }

    /// Points auto-save at `path` without carrying new history (Go
    /// `SetSessionPath`, the fresh-pin half of `Resume`).
    pub fn set_session_path(&self, path: &str) {
        *self.session_path.lock().expect("path lock") = path.to_owned();
        // The window binds projection persistence to the same transcript
        // (Go `sess.path`), so a fold the later wave commits lands beside it.
        if let Some(window) = self.agent.window() {
            window.set_session_path(path);
        }
    }

    /// Resumes an existing on-disk transcript into this controller's
    /// conversation state (Go `Controller.Resume`'s load half): the existing
    /// loader replays the event log with the JSONL checkpoint fallback, the
    /// decoded messages seed the fresh session, and auto-save pins to the same
    /// path. The transcript is read only; the one write is retiring a landed
    /// rewind's undo offer, which would else restore the conversation this swap
    /// superseded. A path with no transcript yet stays a fresh pin
    /// ([`Self::set_session_path`]).
    ///
    /// Sidecars a Go resume also restores — goal state, guardian session,
    /// interrupted-turn and deferred conversation recovery — ride other lanes
    /// (SESS-051) and are not part of this slice.
    pub fn resume_transcript(&self, path: &str) -> Result<(), ResumeTranscriptError> {
        if !std::path::Path::new(path).exists() {
            self.set_session_path(path);
            return Ok(());
        }
        let loaded =
            reasonix_state::sessionstore::session::load_session(path).map_err(|source| {
                ResumeTranscriptError::Load {
                    path: path.to_owned(),
                    source,
                }
            })?;
        let messages = loaded.snapshot();
        if !messages.is_empty() {
            self.session.replace(messages);
            // The offer restores a conversation this session no longer has, so the
            // swap retires it the way a turn opening and an admitted write do.
            if let Some(store) = &self.checkpoint_store
                && let Err(err) = store.invalidate_undo()
            {
                tracing::warn!("controller: resume retire rewind undo offer: {err}");
            }
            // A carried-over window state must not answer for history this
            // transcript never had (Go `windowState.reset` on resume).
            if let Some(window) = self.agent.window() {
                window.reset();
            }
        }
        // Go `rebuildTodoState` rebuilds the canonical list from the loaded
        // tool calls and their successful results, so `/todos` after a resume
        // serves the plan the transcript recorded.
        self.todos.rebuild(&self.session.snapshot());
        self.restore_plan_mode(path);
        self.goal.restore_from_state(std::path::Path::new(path));
        self.set_session_path(path);
        Ok(())
    }

    /// Replaces where new transcripts land (Go `SetSessionDir`).
    pub fn set_session_dir(&self, dir: &str) {
        *self.session_dir.lock().expect("dir lock") = dir.to_owned();
    }

    /// The goal machine this controller owns (Go `c.goals`): the goal pane's
    /// POST drives it and the turn tail projects its snapshot.
    pub fn goal(&self) -> &Arc<crate::goal::GoalMachine> {
        &self.goal
    }

    /// Synchronous turn admission (Go: the `running` swap inside
    /// `runGuarded`, taken before the caller's goroutine starts). A caller
    /// that admits and then spawns never answers 202 for a turn another
    /// submit already owns — the admission decides, not the spawn order.
    pub fn try_admit(&self) -> bool {
        let mut admission = self.admission.lock().expect("admission lock");
        if admission.phase != TurnPhase::Idle {
            return false;
        }
        admission.cancel_requested = false;
        if let Some(broker) = &self.broker {
            broker.reset_for_turn();
        }
        self.agent.reset_cancellation();
        admission.phase = TurnPhase::Running;
        true
    }

    /// Drives an admitted turn to completion (Go: the body of `Submit` after
    /// admission: `runTurnLoop` → `runWithRunner`). Slash commands, memory
    /// quick-adds and shell lines are the composition machine and stay
    /// unported — this entry is the trusted user-turn path
    /// (`SubmitUserTurn`).
    ///
    /// The `turn_done` event reaches the sink before this returns, so a
    /// spawned caller publishes completion through the stream exactly once.
    pub async fn run_admitted(&self, input: &str) -> TurnReceipt {
        if !self.provider_configured() {
            return self.refuse_unconfigured_turn();
        }
        self.ensure_session_path();
        let marker = self.mark_in_flight_turn(i64::try_from(self.session.len()).unwrap_or(0));
        // The marker is the only name a delegation opened mid-turn can be filed
        // under, and the transcript has no position for a turn that has not
        // ended (Go `beginTurn`'s `delegation.WithTurnIdentity`).
        self.agent
            .set_turn_identity(marker.as_ref().map(|m| m.id.clone()));
        self.open_checkpoint_turn(input);
        let result = self.agent.run(input).await;
        self.agent.set_turn_identity(None);
        let cancelled = self.begin_finish();
        if let Some(memory) = &self.memory {
            memory.clear_auto_memory_writes();
        }
        let receipt = self.finish_turn(result, cancelled, marker);
        self.end_turn();
        // The finishing window closed with the queue still able to move: one
        // durable item is claimed here (Go `finishGuardedTurn`'s deferred kick).
        self.dispatch_inbox();
        receipt
    }

    /// Refuses an admitted turn on a runtime with no configured source: the
    /// typed code reaches the sink and the turn closes, so a frontend that
    /// admitted the turn still sees its lifecycle end.
    fn refuse_unconfigured_turn(&self) -> TurnReceipt {
        let cancelled = self.begin_finish();
        self.sink.emit(Event {
            kind: "notice".to_owned(),
            code: NO_PROVIDER_CODE.to_owned(),
            level: "warn".to_owned(),
            text: "no model provider is configured — add one to start a turn".to_owned(),
            ..Event::default()
        });
        self.sink.emit(Event {
            kind: TURN_DONE.to_owned(),
            cancelled,
            ..Event::default()
        });
        self.end_turn();
        TurnReceipt {
            cancelled,
            error: None,
        }
    }

    /// Submits raw user input as one turn and drives it to completion (Go
    /// `Submit`'s plain-turn path). Admission and the turn are one call.
    pub async fn submit(&self, input: &str) -> Result<TurnReceipt, SubmitRefusal> {
        if !self.provider_configured() {
            return Err(SubmitRefusal::NoProviderConfigured);
        }
        if !self.try_admit() {
            return Err(SubmitRefusal::Busy);
        }
        Ok(self.run_admitted(input).await)
    }

    /// Aborts the in-flight turn at its next await point (Go `Cancel`).
    pub fn cancel(&self) {
        let mut admission = self.admission.lock().expect("admission lock");
        if admission.phase != TurnPhase::Running {
            return;
        }
        admission.cancel_requested = true;
        // Arm the turn token before tearing down pending approvals. Dropping
        // the broker's reply sender wakes a parked gate early (std mpsc
        // reports Disconnected); if that turn thread races ahead before the
        // token is armed, its post-batch and loop-top cancellation checks
        // read `false` and leak another model round. Go shares one cancelled
        // context, so the gate wake and the loop stop observe the same source;
        // arming the token first reproduces that ordering here.
        self.agent.cancel();
        if let Some(broker) = &self.broker {
            broker.cancel_pending();
        }
        if let Some(memory) = &self.memory {
            memory.clear_auto_memory_writes();
        }
    }

    /// Ends one running tool call without ending the turn (Go
    /// `CancelToolCall`); reports whether a call was executing under that id.
    pub fn cancel_tool_call(&self, id: &str) -> bool {
        self.agent.cancel_tool_call(id)
    }

    /// Queues mid-turn guidance the agent consumes at its next round
    /// boundary (Go `Steer` through the executor's inbox).
    pub fn steer(&self, text: &str) {
        self.steer.push(text);
    }

    /// Persists the transcript now (Go `Snapshot`). A no-op without a
    /// pinned path.
    pub fn snapshot(&self) -> Result<(), reasonix_state::sessionstore::session::SaveError> {
        let path = self.session_path.lock().expect("path lock").clone();
        if path.is_empty() {
            return Ok(());
        }
        self.session.save(&path)
    }

    /// Persists an intentional history rewrite (Go `SnapshotRewrite`): rewind,
    /// undo, a recovered conversation, or a manual compaction. Unlike the
    /// ordinary snapshot this path does not take the up-to-date fast path, so
    /// a rewritten transcript overwrites a stale prefix on disk. A no-op
    /// without a pinned path.
    pub fn persist_rewrite(&self) -> Result<(), reasonix_state::sessionstore::session::SaveError> {
        let path = self.session_path.lock().expect("path lock").clone();
        if path.is_empty() {
            return Ok(());
        }
        self.session.save_rewrite(&path)
    }

    fn begin_finish(&self) -> bool {
        let mut admission = self.admission.lock().expect("admission lock");
        let cancelled = admission.cancel_requested;
        admission.cancel_requested = false;
        admission.phase = TurnPhase::Finishing;
        cancelled
    }

    fn end_turn(&self) {
        self.admission.lock().expect("admission lock").phase = TurnPhase::Idle;
    }

    /// Opens the current checkpoint turn before the agent loop runs (Go:
    /// the turn the checkpoint snapshots attach to). Preimages and
    /// after-images land in this turn's checkpoint; without `begin` they
    /// would not attach to any checkpoint.
    fn open_checkpoint_turn(&self, prompt: &str) {
        let Some(store) = &self.checkpoint_store else {
            return;
        };
        let turn = store.next_turn();
        let msg_index = i64::try_from(self.session.len()).unwrap_or(0);
        let _ = store.begin(turn, prompt, msg_index);
        if let Some(observer) = &self.observer {
            observer.set_ownership_turn(turn);
        }
    }

    /// The shared checkpoint store this controller owns (test wiring
    /// surface; mirrors the rewind handle's store).
    pub fn checkpoint_store(&self) -> Option<Arc<Store>> {
        self.checkpoint_store.clone()
    }

    /// The mutation observer bound to the shared checkpoint store (test
    /// wiring surface).
    pub fn observer(&self) -> Option<Arc<MutationObserver>> {
        self.observer.clone()
    }

    /// Saves a changed transcript and lands the completion event (Go:
    /// `finishInFlightTurn`'s snapshot followed by `finishGuardedTurn`'s
    /// `TurnDone`). The transcript is durable before the completion event
    /// fans out.
    fn finish_turn(
        &self,
        result: Result<reasonix_agent::TurnOutput, TurnError>,
        cancelled: bool,
        marker: Option<InFlightTurnMeta>,
    ) -> TurnReceipt {
        let (work_ms, error, turn_cancelled) = match result {
            Ok(out) => (out.work_duration_ms, None, cancelled),
            Err(err) => {
                let was_cancelled = cancelled && is_cancelled(&err);
                (0, Some(err), was_cancelled)
            }
        };
        let saved = match self.snapshot() {
            Ok(()) => true,
            Err(err) => {
                // A failed turn-end save is logged, never raised: the user's
                // answer still reached the sink (Go: the snapshot warn paths).
                tracing::warn!("controller: turn-end snapshot failed: {err}");
                false
            }
        };
        // Turn-lifecycle checkpoint GC: expire past-retain checkpoints, enforce
        // the blob quota, prune orphaned blobs (Go `gcLocked`).
        self.gc_checkpoints();
        let err_text = error.as_ref().map(|e| e.to_string()).unwrap_or_default();
        // Durable acknowledgement lands before the completion event fans out
        // (Go `finishGuardedTurn`): a frontend refreshing its inbox at TurnDone
        // must not still see the items this turn consumed.
        self.ack_active_inbox_items();
        self.sink.emit(Event {
            kind: TURN_DONE.to_owned(),
            err: err_text,
            cancelled: turn_cancelled,
            work_duration_ms: work_ms,
            ..Event::default()
        });
        self.finish_in_flight_turn(marker, saved);
        TurnReceipt {
            cancelled: turn_cancelled,
            error,
        }
    }
}

/// `event.TurnDone`'s wire name. The spine never emits it, so the name
/// lives with its only producer.
pub const TURN_DONE: &str = "turn_done";

/// Go: `errors.Is(err, context.Canceled)` — a turn the caller aborted, as
/// the spine and the provider transport each spell it.
fn is_cancelled(err: &TurnError) -> bool {
    matches!(
        err,
        TurnError::Cancelled | TurnError::Provider(reasonix_provider::ProviderError::Cancelled)
    )
}

impl Controller for TurnController {
    fn session_path(&self) -> String {
        self.session_path.lock().expect("path lock").clone()
    }

    fn session_dir(&self) -> String {
        self.session_dir.lock().expect("dir lock").clone()
    }

    fn workspace_root(&self) -> String {
        self.workspace_root.clone()
    }

    fn extension_surfaces(&self) -> Vec<ExtensionSurface> {
        self.extension_surfaces()
    }
}

/// The controller-side half of the rewind save seam: it retains the cut
/// conversation as a superseded version, re-validates the projection and
/// flushes the rewritten transcript, and drops the version a restore made
/// redundant. Held by the conversation applier through the transaction
/// (Go `conversationApplier` + `keepSupersededVersion`).
struct ControllerSaveSeam {
    session: Arc<Session>,
    session_path: Arc<Mutex<String>>,
    session_dir: Arc<Mutex<String>>,
    projection: Arc<Mutex<Option<Arc<dyn ProjectionRevalidator>>>>,
}

impl RewindSaveSeam for ControllerSaveSeam {
    fn keep_superseded(&self, msgs: &[Message]) {
        let path = self.session_path.lock().expect("path lock").clone();
        let dir = self.session_dir.lock().expect("dir lock").clone();
        if path.is_empty() || dir.is_empty() || msgs.is_empty() {
            return;
        }
        if let Err(err) = save_superseded_version(&path, msgs) {
            tracing::warn!("rewind: keep the superseded version: {err}");
        }
    }

    fn revalidate_and_flush(&self) -> Result<(), String> {
        if let Some(projection) = self.projection.lock().expect("projection lock").as_ref() {
            projection.revalidate_projection();
        }
        let path = self.session_path.lock().expect("path lock").clone();
        if path.is_empty() {
            return Ok(());
        }
        self.session
            .save_rewrite(&path)
            .map_err(|err| err.to_string())
    }

    fn drop_restored_version(&self, msgs: &[Message]) {
        let path = self.session_path.lock().expect("path lock").clone();
        if path.is_empty() {
            return;
        }
        if let Err(err) = drop_version_matching(&path, msgs) {
            tracing::warn!("rewind: drop the version the restore made redundant: {err}");
        }
    }
}

/// The turn the session is in the middle of, or empty when the last one
/// committed (Go `runningTurnID`, adjudication.go:243-252). A completed turn
/// clears its marker, which is what stops an inherited interruption from
/// following every later request.
fn running_turn_id(session_path: &std::path::Path) -> String {
    match load_branch_meta(session_path) {
        Ok(Some(meta)) => meta
            .in_flight_turn
            .map(|marker| marker.id)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// What the host owes the next request about work that did not finish (Go
/// `Controller.RequestContext`, installed on the executor at
/// controller.go:517): questions nobody is left to answer, and delegations
/// nobody is left to run. Both are read off the durable journals per request,
/// so nothing has to remember having shown them and a barrier superseded
/// mid-session cannot be re-announced from a stale copy.
impl HostContext for TurnController {
    fn request_context_blocks(&self) -> Vec<String> {
        let raw = self.session_path();
        if raw.trim().is_empty() {
            return Vec::new();
        }
        let path = std::path::Path::new(&raw);
        let live = self.live_barrier_ids();
        let running = running_turn_id(path);
        let mut blocks = Vec::new();
        if let Some(block) =
            crate::adjudication::interrupted_adjudication_context(path, &live, &running)
        {
            blocks.push(block);
        }
        if let Some(block) = crate::execution::interrupted_execution_context(path) {
            blocks.push(block);
        }
        blocks
    }
}

/// The admission saver (Go `Controller.SaveAdmittedMessage`): the next
/// periodic save is a turn away, so without this one a kill in between
/// leaves the prompt in memory only. A failed save is logged and does not
/// refuse the turn.
struct AdmissionSave(Arc<TurnController>);

impl TranscriptSaver for AdmissionSave {
    fn save_admitted_message(&self) {
        if self.0.session_path().is_empty() {
            return;
        }
        if let Err(err) = self.0.snapshot() {
            tracing::warn!("controller: save admitted user message: {err}");
        }
    }
}

/// The steer inbox a controller queues guidance into (Go `steerInbox`, the
/// in-memory half; the durable inbox wave replaces the storage).
#[derive(Default)]
struct MemorySteerInbox {
    queue: Mutex<VecDeque<String>>,
}

impl MemorySteerInbox {
    fn push(&self, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            self.queue
                .lock()
                .expect("steer lock")
                .push_back(text.to_owned());
        }
    }
}

impl SteerInbox for MemorySteerInbox {
    fn drain(&self) -> Option<String> {
        self.queue.lock().expect("steer lock").pop_front()
    }
}
