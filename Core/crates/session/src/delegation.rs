//! TOOL-039: the hub's delegation binding — a real sub-agent runner beside the
//! store that archives its records (Go `internal/runtime/delegation/runner.go`,
//! `subagent_store.go`, `subagent_result.go`, `touched.go`).
//!
//! One object answers both registry seams. `spawn_agents` mints a child record
//! owned by the calling session, drives that child's own agent loop on a
//! dedicated thread, settles the record, and hands the answer, the reference and
//! the touched paths back as the tool result. `read_subagent_result` reads an
//! archived answer by reference, and ownership is settled from the record before
//! any text returns.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use reasonix_agent::seams::{Asker, Gate, ParentSessionSource, TargetAccessSeam};
use reasonix_agent::sink::Discard;
use reasonix_agent::{Agent, AgentConfig, TurnError};
use reasonix_contract::provider::{Message, Role};
use reasonix_state::sessionstore::Session;
use reasonix_state::sessionstore::session::load_session;
use reasonix_state::sessionstore::subagent_records::{
    ContextCapsule, SubagentMeta, SubagentStatus, subagents_dir, valid_subagent_ref,
};
use reasonix_tools::Registry;
use reasonix_tools::abi::CallContext;
use reasonix_tools::builtin::delegate::{
    DelegationError, DelegationRunner, RunOutput, RunSpec, SubagentResultStore, parent_session_from,
};

/// The tools a child may hold (Go `subagentBaseTools`). Narrowing the child
/// registry to this set is what makes "sub-agents cannot start sub-agents"
/// structural rather than a prompt instruction.
const SUBAGENT_BASE_TOOLS: [&str; 3] = ["read_file", "write_file", "bash"];
/// Go `maxTouchedPaths`.
const MAX_TOUCHED_PATHS: usize = 40;
/// Go `SubagentStore.newRef`: six random bytes, rendered as twelve hex digits.
const REF_ENTROPY_DIGITS: usize = 12;
/// How many reference collisions one `begin` tolerates before it reports the
/// store unusable.
const REF_MINT_ATTEMPTS: usize = 8;

/// The parent runtime a child borrows (Go `RunnerOptions`' parent-shared
/// members). Bound after the registry assembles: the open builds the tools this
/// object is registered into, and the controller then installs the admission,
/// gate and asker a turn runs under.
#[derive(Clone)]
pub struct ChildRuntime {
    registry: Arc<Registry>,
    provider: Arc<dyn reasonix_provider::Provider>,
    gate: Option<Arc<dyn Gate>>,
    asker: Option<Arc<dyn Asker>>,
    admission: Option<Arc<dyn TargetAccessSeam>>,
    session_dir: Arc<Mutex<String>>,
}

impl ChildRuntime {
    pub fn new(
        registry: Arc<Registry>,
        provider: Arc<dyn reasonix_provider::Provider>,
        gate: Option<Arc<dyn Gate>>,
        asker: Option<Arc<dyn Asker>>,
        admission: Option<Arc<dyn TargetAccessSeam>>,
        session_dir: Arc<Mutex<String>>,
    ) -> Self {
        Self {
            registry,
            provider,
            gate,
            asker,
            admission,
            session_dir,
        }
    }
}

/// The hub's delegation seam: child runner beside the store of archived records.
pub struct HubDelegation {
    workspace_root: String,
    model_ref: String,
    system_prompt: String,
    runtime: RwLock<Option<ChildRuntime>>,
    /// The references this process is running (Go `SubagentStore.locked`), which
    /// is what separates a live `running` record from a crash leftover.
    running: Mutex<HashSet<String>>,
}

impl HubDelegation {
    /// Builds the seam for one runtime. A child composes from the hub's declared
    /// prompt, not the parent's projected one: it inherits no standing
    /// instructions and no memory (Go `InheritedContext`'s false-by-default).
    pub fn new(workspace_root: &str, model_ref: &str, system_prompt: &str) -> Arc<Self> {
        Arc::new(Self {
            workspace_root: workspace_root.to_owned(),
            model_ref: model_ref.to_owned(),
            system_prompt: system_prompt.to_owned(),
            runtime: RwLock::new(None),
            running: Mutex::new(HashSet::new()),
        })
    }

    /// Installs the authority a child runs under. Unbound, `spawn_agents` refuses
    /// with `delegation.child_setup` instead of running a child with no policy.
    pub fn bind_runtime(&self, runtime: ChildRuntime) {
        *self.runtime.write().expect("runtime lock") = Some(runtime);
    }

    fn runtime(&self) -> Result<ChildRuntime, DelegationError> {
        self.runtime
            .read()
            .expect("runtime lock")
            .clone()
            .ok_or_else(|| DelegationError::ChildSetup {
                detail: "the delegation seam is bound to no runtime".to_owned(),
            })
    }

    /// The workspace's session directory, read live because a session move
    /// retargets it. Empty means no state root, so no child record is written.
    fn session_dir(&self, runtime: &ChildRuntime) -> PathBuf {
        PathBuf::from(runtime.session_dir.lock().expect("dir lock").clone())
    }

    fn records_dir(&self, runtime: &ChildRuntime) -> PathBuf {
        subagents_dir(&self.session_dir(runtime))
    }

    fn meta_path(&self, runtime: &ChildRuntime, reference: &str) -> PathBuf {
        self.records_dir(runtime)
            .join(format!("{reference}.meta.json"))
    }

    fn transcript_path(&self, runtime: &ChildRuntime, reference: &str) -> PathBuf {
        self.records_dir(runtime).join(format!("{reference}.jsonl"))
    }

    /// The persisted parent session a record is owned by, off the call (Go
    /// `prepare`'s `EphemeralSubagentRun` test treats a missing one as
    /// "answer, archive nothing").
    fn record_owner(ctx: &CallContext) -> Option<String> {
        parent_session_from(ctx)
            .map(|parent| parent.trim().to_owned())
            .filter(|parent| !parent.is_empty())
    }

    /// Mints a reference, marks it running and writes the `running` record. A
    /// reference this process holds, or whose file already exists, loses the race
    /// and is retried.
    fn begin(
        &self,
        runtime: &ChildRuntime,
        parent: &str,
        spec: &RunSpec,
        scope: &[String],
    ) -> Result<InFlight<'_>, DelegationError> {
        let dir = self.records_dir(runtime);
        std::fs::create_dir_all(&dir).map_err(|err| DelegationError::RecordWriteFailed {
            detail: format!("create {}: {err}", dir.display()),
        })?;
        let mut held = self.running.lock().expect("running lock");
        for _ in 0..REF_MINT_ATTEMPTS {
            let reference = new_reference();
            let path = self.meta_path(runtime, &reference);
            if held.contains(&reference) || path.exists() {
                continue;
            }
            let body = gojson_meta(&self.fresh_meta(
                &reference,
                parent,
                spec,
                scope,
                SubagentStatus::Running,
            ))?;
            match write_new(&path, &body) {
                Ok(()) => {
                    held.insert(reference.clone());
                    return Ok(InFlight {
                        delegation: self,
                        reference,
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => {
                    return Err(DelegationError::RecordWriteFailed {
                        detail: format!("write subagent record {reference}: {err}"),
                    });
                }
            }
        }
        Err(DelegationError::RecordWriteFailed {
            detail: format!("mint a subagent reference under {}", dir.display()),
        })
    }

    fn fresh_meta(
        &self,
        reference: &str,
        parent: &str,
        spec: &RunSpec,
        scope: &[String],
        status: SubagentStatus,
    ) -> SubagentMeta {
        SubagentMeta {
            r#ref: reference.to_owned(),
            created_at: reasonix_state::sessionstore::eventlog::record::CreatedAt::now(),
            updated_at: reasonix_state::sessionstore::eventlog::record::CreatedAt::now(),
            status,
            terminal_reason: String::new(),
            kind: spec.kind.clone(),
            name: spec.name.clone(),
            // Execution, parent tool-call and turn identities ride the child's
            // event channel, which is the delegation-sink row's landing.
            execution_id: String::new(),
            workspace_root: self.workspace_root.clone(),
            parent_session: parent.to_owned(),
            parent_tool_call_id: String::new(),
            parent_turn: String::new(),
            forked_from: String::new(),
            system_prompt_hash: String::new(),
            tool_scope: scope.to_vec(),
            tool_schema_hash: String::new(),
            model: self.model_ref.clone(),
            effort: String::new(),
            capsule: ContextCapsule::default(),
            capsule_hash: String::new(),
        }
    }

    /// Settles a record: the child transcript first, then the status that makes
    /// it readable (Go `SaveCompleted` and `SaveFailed`, both of which carry an
    /// empty terminal reason; a stopped child's cause reaches the parent as the
    /// delegation error instead).
    fn settle(
        &self,
        record: &Settlement<'_>,
        reference: &str,
        session: &Session,
        status: SubagentStatus,
    ) -> Result<(), DelegationError> {
        let transcript = self.transcript_path(record.runtime, reference);
        session.save(&transcript.to_string_lossy()).map_err(|err| {
            DelegationError::RecordWriteFailed {
                detail: format!("save subagent transcript {reference}: {err}"),
            }
        })?;
        let meta = self.fresh_meta(reference, record.parent, record.spec, record.scope, status);
        std::fs::write(
            self.meta_path(record.runtime, reference),
            gojson_meta(&meta)?,
        )
        .map_err(|err| DelegationError::RecordWriteFailed {
            detail: format!("settle subagent record {reference}: {err}"),
        })
    }

    /// Runs one child to an answer on its own thread and runtime. The transcript
    /// stays with the caller, because a stopped child still has work to archive.
    fn run_child(
        &self,
        runtime: &ChildRuntime,
        registry: Arc<Registry>,
        spec: &RunSpec,
        reference: &str,
        session: &Arc<Session>,
    ) -> Result<String, DelegationError> {
        let config = AgentConfig {
            model_ref: self.model_ref.clone(),
            system_prompt: self.system_prompt.clone(),
            ..AgentConfig::default()
        };
        let agent = Agent::new(
            config,
            runtime.provider.clone(),
            registry,
            session.clone(),
            Arc::new(Discard),
        );
        // The child adjudicates under the parent's seams: no gate would mean an
        // ungated writer, so the parent's gate, asker and admission are copied
        // rather than left nil (Go `RunnerOptions`' `Gate`, `CheckTargetAccess`).
        if let Some(gate) = &runtime.gate {
            agent.set_gate(gate.clone());
        }
        if let Some(asker) = &runtime.asker {
            agent.set_asker(asker.clone());
        }
        if let Some(admission) = &runtime.admission {
            agent.set_target_access(admission.clone());
        }
        let task = spec.task.clone();
        let index = spec.index;
        let worker = std::thread::Builder::new()
            .name(format!("reasonix-subagent-{index}"))
            .spawn(move || {
                // A tool call executes synchronously on the turn's async worker,
                // so the child loop needs its own thread and runtime — the bridge
                // the ext and remote transports already use for the same shape.
                let Ok(child) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return Err(ChildStop::Runtime);
                };
                child.block_on(agent.run(&task)).map_err(ChildStop::Turn)
            })
            .map_err(|err| DelegationError::ChildSetup {
                detail: format!("spawn the sub-agent worker: {err}"),
            })?;
        match worker.join() {
            Err(_) => Err(DelegationError::ChildThreadLost { index }),
            Ok(Ok(output)) => Ok(output.text),
            Ok(Err(ChildStop::Runtime)) => Err(DelegationError::ChildSetup {
                detail: "build the sub-agent runtime".to_owned(),
            }),
            Ok(Err(ChildStop::Turn(err))) => Err(DelegationError::ChildFailed {
                reference: reference.to_owned(),
                code: turn_code(&err),
            }),
        }
    }

    /// The archived answer for one reference (Go `SubagentStore.read`): the
    /// record is located, ownership settled, only a settled state reads, and the
    /// answer is the child's last assistant message.
    fn archived_answer(
        &self,
        runtime: &ChildRuntime,
        reference: &str,
        parent: &str,
        workspace_root: &str,
    ) -> Result<(String, String), DelegationError> {
        let meta = self.load_meta(runtime, reference)?;
        self.check_owner(reference, &meta, parent, workspace_root)?;
        let status = meta.status.as_str().to_owned();
        if meta.status != SubagentStatus::Completed {
            return Err(DelegationError::NotSettled {
                reference: reference.to_owned(),
                status,
            });
        }
        let transcript = self.transcript_path(runtime, reference);
        let session = load_session(&transcript.to_string_lossy()).map_err(|_| {
            DelegationError::TranscriptUnreadable {
                reference: reference.to_owned(),
            }
        })?;
        final_answer(&session.snapshot())
            .map(|answer| (answer, status))
            .ok_or_else(|| DelegationError::NoAnswer {
                reference: reference.to_owned(),
            })
    }

    fn load_meta(
        &self,
        runtime: &ChildRuntime,
        reference: &str,
    ) -> Result<SubagentMeta, DelegationError> {
        let path = self.meta_path(runtime, reference);
        let data = std::fs::read(&path).map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => DelegationError::NotFound {
                reference: reference.to_owned(),
            },
            _ => DelegationError::RecordUnreadable {
                reference: reference.to_owned(),
            },
        })?;
        let text = reasonix_core::fileencoding::decode_to_utf8(&data);
        let json = String::from_utf8_lossy(&text);
        serde_json::from_str::<SubagentMeta>(&json).map_err(|_| DelegationError::CorruptRecord {
            reference: reference.to_owned(),
        })
    }

    /// Ownership of a record (Go `checkOwner`): the session that owns it may read
    /// it, and only inside the workspace the record names. The ancestor-lineage
    /// walk is not ported, so another session's record never reads as this one's.
    fn check_owner(
        &self,
        reference: &str,
        meta: &SubagentMeta,
        parent: &str,
        workspace_root: &str,
    ) -> Result<(), DelegationError> {
        let owned = meta.parent_session.trim() == parent;
        let want = workspace_root.trim();
        let same_workspace = want.is_empty() || meta.workspace_root.trim() == want;
        if owned && same_workspace {
            return Ok(());
        }
        Err(DelegationError::NotOwned {
            reference: reference.to_owned(),
        })
    }

    fn held(&self, reference: &str) -> bool {
        self.running
            .lock()
            .expect("running lock")
            .contains(reference)
    }
}

/// A running child: it owns the reference until the run settles, so the record
/// is released on every exit path (Go `defer release()`).
struct InFlight<'a> {
    delegation: &'a HubDelegation,
    reference: String,
}

/// The identity inputs one child's record is written from, settled once per run:
/// a completed answer and a stopped child archive the same record, so the two
/// writes must not be free to disagree about owner, request or surface.
struct Settlement<'a> {
    runtime: &'a ChildRuntime,
    parent: &'a str,
    spec: &'a RunSpec,
    scope: &'a [String],
}

impl InFlight<'_> {
    fn reference(&self) -> &str {
        &self.reference
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        if let Ok(mut held) = self.delegation.running.lock() {
            held.remove(&self.reference);
        }
    }
}

/// What stopped a child worker before it answered: the runtime it needs, or the
/// turn's own typed failure.
enum ChildStop {
    Runtime,
    Turn(TurnError),
}

/// The cause identity of a stopped child turn. The variant decides it; the
/// parent never re-derives a class from the child's wording.
fn turn_code(err: &TurnError) -> String {
    match err {
        TurnError::Provider(_) => "turn.provider",
        TurnError::Cancelled => "turn.cancelled",
        TurnError::EmptyFinal { .. } => "turn.empty_final",
        TurnError::Composition(_) => "turn.composition",
        TurnError::ContextToolLoop { .. } => "turn.context_tool_loop",
        TurnError::CompactionRequired { .. } => "turn.compaction_required",
    }
    .to_owned()
}

/// The child's tool surface: the parent's own tool instances, narrowed to the
/// base set and then to what the call asked for (Go `baseTools` and
/// `SubagentToolRegistryForDepth`). An empty surface is an error, not a child
/// answering from nothing.
fn child_registry(
    parent: &Registry,
    allowed: &[String],
) -> Result<(Arc<Registry>, Vec<String>), DelegationError> {
    let wanted: Vec<&str> = if allowed.is_empty() {
        SUBAGENT_BASE_TOOLS.to_vec()
    } else {
        SUBAGENT_BASE_TOOLS
            .iter()
            .copied()
            .filter(|name| allowed.iter().any(|asked| asked.trim() == *name))
            .collect()
    };
    let registry = Arc::new(Registry::new());
    for name in wanted {
        if let Some(tool) = parent.get(name) {
            registry.add(tool);
        }
    }
    let scope = registry.names();
    if scope.is_empty() {
        return Err(DelegationError::NoChildTools);
    }
    Ok((registry, scope))
}

/// The child's final answer: the last assistant message with visible text (Go
/// `read`'s backward scan).
fn final_answer(messages: &[Message]) -> Option<String> {
    messages.iter().rev().find_map(|message| {
        (message.role == Role::ASSISTANT && !message.content.trim().is_empty())
            .then(|| message.content.clone())
    })
}

/// The paths a child read and wrote, read off the structured tool calls in its
/// transcript (Go `touchedPaths`).
fn touched_paths(messages: &[Message]) -> (Vec<String>, Vec<String>) {
    let mut read: Vec<String> = Vec::new();
    let mut wrote: Vec<String> = Vec::new();
    for message in messages {
        for call in &message.tool_calls {
            let list = match call.name.as_str() {
                "read_file" => &mut read,
                "write_file" | "edit_file" => &mut wrote,
                _ => continue,
            };
            let Ok(args) = serde_json::from_str::<serde_json::Value>(&call.arguments) else {
                continue;
            };
            let path = args
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if path.trim().is_empty()
                || list.iter().any(|seen| seen == path)
                || list.len() >= MAX_TOUCHED_PATHS
            {
                continue;
            }
            list.push(path.to_owned());
        }
    }
    (read, wrote)
}

/// A record body in the encoding the tree's other subagent writers use.
fn gojson_meta(meta: &SubagentMeta) -> Result<Vec<u8>, DelegationError> {
    reasonix_contract::gojson::marshal(meta)
        .map(String::into_bytes)
        .map_err(|err| DelegationError::RecordWriteFailed {
            detail: format!("encode subagent record {}: {err}", meta.r#ref),
        })
}

/// Creates a record without overwriting one, so a duplicate reference is
/// settled by the filesystem rather than by a timestamp read.
fn write_new(path: &Path, body: &[u8]) -> Result<(), std::io::Error> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(body)
}

/// A fresh sub-agent reference (Go `SubagentStore.newRef`): the UTC second with
/// its nanosecond fraction, then process-distinct entropy. The id is a record
/// key, never a secret, and `write_new` is what decides a collision.
fn new_reference() -> String {
    use sha2::Digest;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = chrono::Utc::now();
    let mut seed = Vec::new();
    seed.extend_from_slice(&std::process::id().to_le_bytes());
    seed.extend_from_slice(&now.timestamp_nanos_opt().unwrap_or_default().to_le_bytes());
    seed.extend_from_slice(&COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    let digest = sha2::Sha256::digest(&seed);
    let mut entropy = String::with_capacity(REF_ENTROPY_DIGITS);
    for byte in &digest[..REF_ENTROPY_DIGITS / 2] {
        entropy.push_str(&format!("{byte:02x}"));
    }
    format!(
        "sa_{}_{:09}_{entropy}",
        now.format("%Y%m%d_%H%M%S"),
        now.timestamp_subsec_nanos()
    )
}

impl DelegationRunner for HubDelegation {
    fn run(&self, ctx: &CallContext, spec: &RunSpec) -> Result<RunOutput, DelegationError> {
        let runtime = self.runtime()?;
        let (registry, scope) = child_registry(&runtime.registry, &spec.tools)?;
        let owner = HubDelegation::record_owner(ctx);
        let parent = owner.as_deref().unwrap_or_default();
        let session = Arc::new(Session::new(&self.system_prompt));
        // An unpersisted parent leaves no reference invented for a record that
        // can never exist (Go `EphemeralSubagentRun`).
        let archived = self.persisting(&runtime, &owner);
        let reference = if archived {
            Some(self.begin(&runtime, parent, spec, &scope)?)
        } else {
            None
        };
        let outcome = self.run_child(
            &runtime,
            registry,
            spec,
            reference.as_ref().map_or("", |held| held.reference()),
            &session,
        );
        let record = Settlement {
            runtime: &runtime,
            parent,
            spec,
            scope: &scope,
        };
        let answer = match outcome {
            Ok(answer) => answer,
            Err(err) => {
                // A stopped child still has a transcript to archive (Go
                // `SaveFailed`).
                if let Some(held) = &reference
                    && let Err(write) =
                        self.settle(&record, held.reference(), &session, SubagentStatus::Failed)
                {
                    return Err(DelegationError::RecordWriteFailed {
                        detail: format!("{err}; {write}"),
                    });
                }
                return Err(err);
            }
        };
        let (read, wrote) = touched_paths(&session.snapshot());
        if let Some(held) = &reference {
            self.settle(
                &record,
                held.reference(),
                &session,
                SubagentStatus::Completed,
            )?;
        }
        Ok(RunOutput {
            reference: reference
                .as_ref()
                .map_or(String::new(), |held| held.reference().to_owned()),
            answer,
            read,
            wrote,
        })
    }
}

impl HubDelegation {
    fn persisting(&self, runtime: &ChildRuntime, parent: &Option<String>) -> bool {
        !self.session_dir(runtime).as_os_str().is_empty() && parent.is_some()
    }
}

impl SubagentResultStore for HubDelegation {
    fn read_result(
        &self,
        reference: &str,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<(String, String), DelegationError> {
        let reference = reference.trim();
        if !valid_subagent_ref(reference) {
            return Err(DelegationError::InvalidReference {
                reference: reference.to_owned(),
            });
        }
        let parent = parent_session.trim();
        if parent.is_empty() {
            return Err(DelegationError::ParentSessionUnbound);
        }
        if self.held(reference) {
            return Err(DelegationError::AlreadyRunning {
                reference: reference.to_owned(),
            });
        }
        let runtime = self.runtime()?;
        if self.session_dir(&runtime).as_os_str().is_empty() {
            return Err(DelegationError::NotFound {
                reference: reference.to_owned(),
            });
        }
        self.archived_answer(&runtime, reference, parent, workspace_root)
    }
}

/// The controller's live transcript, read as the id a child record is owned by
/// (Go `agent.ParentSession(ctx)`, resolved per call because the first turn pins
/// the path while it runs).
pub struct SessionPathParent {
    path: Arc<Mutex<String>>,
}

impl SessionPathParent {
    pub fn new(path: Arc<Mutex<String>>) -> Arc<Self> {
        Arc::new(Self { path })
    }
}

impl ParentSessionSource for SessionPathParent {
    fn parent_session(&self) -> Option<String> {
        let path = self.path.lock().expect("path lock").clone();
        if path.is_empty() {
            return None;
        }
        Some(crate::execution::parent_session_of(&path))
    }
}
