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

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use reasonix_agent::seams::{Asker, Gate, ParentSessionSource, TargetAccessSeam};
use reasonix_agent::sink::Discard;
use reasonix_agent::{Agent, AgentConfig, TurnError};
use reasonix_contract::provider::{Message, Role};
use reasonix_state::sessionstore::Session;
use reasonix_state::sessionstore::branch::load_branch_meta;
use reasonix_state::sessionstore::session::load_session;
use reasonix_state::sessionstore::subagent_records::{
    ContextCapsule, SubagentMeta, SubagentStatus, list_subagents_by_parent, subagents_dir,
    valid_subagent_ref,
};
use reasonix_tools::Registry;
use reasonix_tools::abi::CallContext;
use reasonix_tools::builtin::delegate::{
    DelegationError, DelegationRunner, OwnershipRefusal, RunOutput, RunSpec, SubagentResultStore,
    SubagentRun, SubagentRunRegistry, SubagentRunTranscript, listed_runs, parent_call_id_from,
    parent_session_from, parent_turn_from, run_state_of, transcript_is_live, transcript_window,
};
use serde::Serialize;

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

/// One run this process is executing: the reference's key plus the conversation
/// the child is writing, so a reader sees a run while it works — the child's
/// transcript file exists only once the run settles (Go `delegation.liveRun`).
struct LiveRun {
    session: Arc<Session>,
}

/// The runs this process holds, keyed by reference (Go `SubagentStore`'s
/// `locked` and `live`, which this port gives one lifetime: a reference is
/// claimed with its conversation at `begin` and let go when the run settles).
/// A launch builds one table and every runtime it opens adopts it, so a child
/// the old runtime started still answers after a rebuild.
#[derive(Default)]
pub struct SubagentRunTable {
    runs: Mutex<HashMap<String, LiveRun>>,
}

impl SubagentRunTable {
    fn guard(&self) -> MutexGuard<'_, HashMap<String, LiveRun>> {
        self.runs.lock().expect("run table lock")
    }

    /// Whether this process is executing that run now (Go `SubagentStore.held`),
    /// which is what separates a live `running` record from a crash leftover.
    pub fn holds(&self, reference: &str) -> bool {
        self.guard().contains_key(reference)
    }

    /// The conversation a live run is writing, `None` once this process let go.
    pub fn session(&self, reference: &str) -> Option<Arc<Session>> {
        self.guard().get(reference).map(|run| run.session.clone())
    }

    /// Every reference this process holds; the order is the table's, so a
    /// listing sorts before it answers.
    pub fn references(&self) -> Vec<String> {
        self.guard().keys().cloned().collect()
    }

    /// Lets go of one run. A poisoned table is treated as empty rather than
    /// panicking in a drop path: it holds no run this process is executing.
    fn release(&self, reference: &str) {
        if let Ok(mut runs) = self.runs.lock() {
            runs.remove(reference);
        }
    }
}

impl std::fmt::Debug for SubagentRunTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubagentRunTable")
            .field("held", &self.guard().len())
            .finish()
    }
}

/// The hub's delegation seam: child runner beside the store of archived records.
pub struct HubDelegation {
    workspace_root: String,
    model_ref: String,
    system_prompt: String,
    /// The posture the open wired on its client, which is what the child runs at.
    effort: String,
    runtime: RwLock<Option<ChildRuntime>>,
    /// The runs this process is executing, and the conversation each is writing.
    runs: Arc<SubagentRunTable>,
}

impl HubDelegation {
    /// Builds the seam for one runtime over the launch's live-run table, so the
    /// runs a reader is told about outlive the runtime that started them. A child
    /// composes from the hub's declared prompt, not the parent's projected one: it
    /// inherits no standing instructions and no memory (Go `InheritedContext`).
    pub fn new(
        workspace_root: &str,
        model_ref: &str,
        system_prompt: &str,
        effort: &str,
        runs: Arc<SubagentRunTable>,
    ) -> Arc<Self> {
        Arc::new(Self {
            workspace_root: workspace_root.to_owned(),
            model_ref: model_ref.to_owned(),
            system_prompt: system_prompt.to_owned(),
            effort: effort.to_owned(),
            runtime: RwLock::new(None),
            runs,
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

    /// The runtime a record reader may list, and `None` where there is no state
    /// root to list: Go's nil `*SubagentStore` answers an empty listing rather
    /// than an error, because a frontend polls these reads (`subagent_view.go:126`).
    fn stored_runtime(&self) -> Option<ChildRuntime> {
        let runtime = self.runtime.read().expect("runtime lock").clone()?;
        (!self.session_dir(&runtime).as_os_str().is_empty()).then_some(runtime)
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

    /// The identities one spawn writes its record from, settled before the
    /// record exists so `begin` and `settle` cannot disagree about the owner
    /// (Go `prepare`'s `SubagentSpec`, `runner.go:150-175`).
    fn lineage(ctx: &CallContext, spec: &RunSpec) -> Lineage {
        let parent_session = parent_session_from(ctx)
            .map(|parent| parent.trim().to_owned())
            .filter(|parent| !parent.is_empty())
            .unwrap_or_default();
        let parent_tool_call_id = parent_call_id_from(ctx)
            .map(|call| call.trim().to_owned())
            .unwrap_or_default();
        let parent_turn = parent_turn_from(ctx)
            .map(|turn| turn.trim().to_owned())
            .filter(|turn| !turn.is_empty())
            .unwrap_or_default();
        Lineage {
            execution_id: execution_for(&parent_tool_call_id, spec.index),
            parent_session,
            parent_tool_call_id,
            parent_turn,
        }
    }

    /// Mints a reference, claims it for the child's conversation and writes the
    /// `running` record. A reference this process holds, or whose file already
    /// exists, loses the race and is retried (Go `PrepareFresh`'s `lock`).
    fn begin(
        &self,
        runtime: &ChildRuntime,
        lineage: &Lineage,
        spec: &RunSpec,
        identity: &ToolIdentity,
        session: &Arc<Session>,
    ) -> Result<InFlight<'_>, DelegationError> {
        let dir = self.records_dir(runtime);
        std::fs::create_dir_all(&dir).map_err(|err| DelegationError::RecordWriteFailed {
            detail: format!("create {}: {err}", dir.display()),
        })?;
        let mut held = self.runs.guard();
        for _ in 0..REF_MINT_ATTEMPTS {
            let reference = new_reference();
            let path = self.meta_path(runtime, &reference);
            if held.contains_key(&reference) || path.exists() {
                continue;
            }
            let body = gojson_meta(&self.fresh_meta(
                &reference,
                lineage,
                spec,
                identity,
                SubagentStatus::Running,
            ))?;
            match write_new(&path, &body) {
                Ok(()) => {
                    held.insert(
                        reference.clone(),
                        LiveRun {
                            session: session.clone(),
                        },
                    );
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
        lineage: &Lineage,
        spec: &RunSpec,
        identity: &ToolIdentity,
        status: SubagentStatus,
    ) -> SubagentMeta {
        // Go's `metaFromSpec` builds the capsule first and copies it into the
        // record, so a record cannot claim an identity its capsule denies.
        let capsule = ContextCapsule {
            workspace_root: self.workspace_root.trim().to_owned(),
            system_prompt_source: spec.kind.trim().to_owned(),
            system_prompt_hash: bytes_hash(self.system_prompt.as_bytes()),
            tool_scope: identity.scope.clone(),
            tool_schema_hash: identity.schema_hash.clone(),
            model: self.model_ref.trim().to_owned(),
            effort: self.effort.trim().to_owned(),
            parent_session: lineage.parent_session.clone(),
            parent_tool_call_id: lineage.parent_tool_call_id.clone(),
            ..ContextCapsule::default()
        };
        SubagentMeta {
            r#ref: reference.to_owned(),
            created_at: reasonix_state::sessionstore::eventlog::record::CreatedAt::now(),
            updated_at: reasonix_state::sessionstore::eventlog::record::CreatedAt::now(),
            status,
            terminal_reason: String::new(),
            kind: spec.kind.clone(),
            name: spec.name.clone(),
            execution_id: lineage.execution_id.clone(),
            workspace_root: capsule.workspace_root.clone(),
            parent_session: capsule.parent_session.clone(),
            parent_tool_call_id: capsule.parent_tool_call_id.clone(),
            // Go reads the running turn's id off its call context
            // (`TurnIdentity`), which the loop installs from
            // `CallBindings.parent_turn`.
            parent_turn: lineage.parent_turn.clone(),
            forked_from: String::new(),
            system_prompt_hash: capsule.system_prompt_hash.clone(),
            tool_scope: capsule.tool_scope.clone(),
            tool_schema_hash: capsule.tool_schema_hash.clone(),
            model: capsule.model.clone(),
            effort: capsule.effort.clone(),
            capsule_hash: capsule.hash(),
            capsule,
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
        let meta = self.fresh_meta(
            reference,
            record.lineage,
            record.spec,
            record.identity,
            status,
        );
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
        let session_dir = self.session_dir(runtime);
        self.check_owner(reference, &meta, parent, workspace_root, &session_dir)?;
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

    /// Ownership of a record (Go `checkOwner`, `subagent_view.go:90-110`): the
    /// session that spawned it or one descending from it, in the workspace the
    /// record names. Lineage is settled from the stored sidecars, so a reload of
    /// the same directory answers the same way a live run does.
    fn check_owner(
        &self,
        reference: &str,
        meta: &SubagentMeta,
        parent: &str,
        workspace_root: &str,
        session_dir: &Path,
    ) -> Result<(), DelegationError> {
        let owner = meta.parent_session.trim();
        if owner != parent {
            match self.ancestor_of(session_dir, owner, parent) {
                Ok(true) => {}
                Ok(false) => return Err(not_owned(reference, OwnershipRefusal::OutsideLineage)),
                Err(LineageDefect::Cycle) => {
                    return Err(not_owned(reference, OwnershipRefusal::LineageCycle));
                }
                Err(LineageDefect::Unproven) => {
                    return Err(not_owned(reference, OwnershipRefusal::LineageUnproven));
                }
                // A sidecar that would not read is not a lineage answer: Go
                // returns that error unwrapped from `ErrSubagentNotOwned`.
                Err(LineageDefect::Unreadable) => {
                    return Err(DelegationError::RecordUnreadable {
                        reference: reference.to_owned(),
                    });
                }
            }
        }
        let want = workspace_root.trim();
        if !want.is_empty() && meta.workspace_root.trim() != want {
            return Err(not_owned(reference, OwnershipRefusal::OtherWorkspace));
        }
        Ok(())
    }

    /// Whether `ancestor` sits on the stored parent chain of `session` (Go
    /// `isAncestorSession`, `subagent_store.go:449-482`). One hop is one
    /// sidecar; the visited set is the bound, because a chain that returns to an
    /// id it already read is no longer a lineage.
    fn ancestor_of(
        &self,
        session_dir: &Path,
        ancestor: &str,
        session: &str,
    ) -> Result<bool, LineageDefect> {
        if ancestor.is_empty() || session.is_empty() {
            return Ok(false);
        }
        let mut seen: HashSet<String> = HashSet::new();
        let mut cursor = session.to_owned();
        while !cursor.is_empty() {
            if !seen.insert(cursor.clone()) {
                return Err(LineageDefect::Cycle);
            }
            let Some(id) = parent_session_path(session_dir, &cursor) else {
                return Err(LineageDefect::Unproven);
            };
            let meta = load_branch_meta(&id).map_err(|_| LineageDefect::Unreadable)?;
            let Some(meta) = meta else {
                return Err(LineageDefect::Unproven);
            };
            if meta.id.trim() != cursor {
                return Err(LineageDefect::Unproven);
            }
            if cursor == ancestor {
                return Ok(true);
            }
            cursor = meta.parent_id.trim().to_owned();
        }
        Ok(false)
    }

    fn held(&self, reference: &str) -> bool {
        self.runs.holds(reference)
    }
}

/// A running child: it owns the reference and its conversation until the run
/// settles, so both are released on every exit path (Go `defer release()`).
struct InFlight<'a> {
    delegation: &'a HubDelegation,
    reference: String,
}

/// The identity inputs one child's record is written from, settled once per run:
/// a completed answer and a stopped child archive the same record, so the two
/// writes must not be free to disagree about owner, request or surface.
struct Settlement<'a> {
    runtime: &'a ChildRuntime,
    lineage: &'a Lineage,
    spec: &'a RunSpec,
    identity: &'a ToolIdentity,
}

/// The lineage a child record is written against (Go `SubagentSpec`'s identity
/// fields, `runner.go:160-169`).
struct Lineage {
    execution_id: String,
    parent_session: String,
    parent_tool_call_id: String,
    parent_turn: String,
}

/// Why a stored parent chain could not answer the ownership question.
enum LineageDefect {
    /// The chain revisited a session id.
    Cycle,
    /// A hop has no readable sidecar, or one that does not identify itself.
    Unproven,
    /// A hop exists and could not be read.
    Unreadable,
}

/// The ownership refusal, named by which rule refused it.
fn not_owned(reference: &str, refusal: OwnershipRefusal) -> DelegationError {
    DelegationError::NotOwned {
        reference: reference.to_owned(),
        refusal,
    }
}

/// The transcript a session's own branch sidecar describes (Go
/// `parentSessionPath`, `subagent_store.go:264-270`). An id has to be a bare
/// file name: a shaped one would walk out of the session directory, and both
/// the caller-supplied id and every id read back off disk pass through here.
fn parent_session_path(session_dir: &Path, id: &str) -> Option<PathBuf> {
    if id.is_empty() || id == "." || id == ".." || id.contains('/') || id.contains('\\') {
        return None;
    }
    Some(session_dir.join(format!("{id}.jsonl")))
}

/// The execution a child belongs to (Go `executionFor`, `runner.go:192-197`):
/// the parent call's id with the task's slot in it.
fn execution_for(parent_tool_call_id: &str, index: usize) -> String {
    if parent_tool_call_id.is_empty() {
        return format!("exec-{index}");
    }
    format!("{parent_tool_call_id}/{index}")
}

impl InFlight<'_> {
    fn reference(&self) -> &str {
        &self.reference
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.delegation.runs.release(&self.reference);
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
fn child_registry(parent: &Registry, allowed: &[String]) -> Result<Arc<Registry>, DelegationError> {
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
    if registry.is_empty() {
        return Err(DelegationError::NoChildTools);
    }
    Ok(registry)
}

/// The tool surface one child's record states (Go `toolIdentity`'s pair,
/// `subagent_identity.go:12`): the provider-visible names, and the digest of the
/// schema bytes behind them. Computed once per run so the opening write and the
/// settling write state the same surface.
struct ToolIdentity {
    scope: Vec<String>,
    schema_hash: String,
}

fn tool_identity(registry: &Registry) -> ToolIdentity {
    let schemas = registry.schemas();
    let wire: Vec<SchemaBytes<'_>> = schemas
        .iter()
        .map(|schema| SchemaBytes {
            name: &schema.name,
            description: &schema.description,
            parameters: &schema.parameters,
        })
        .collect();
    // Go hashes the marshalled slice and keeps its own ordering: `schemas()` is
    // name-sorted, which is `NormalizeToolSchemas`' order, and a child registry
    // holds no contextual tool, so no context filter narrows it further.
    let bytes = reasonix_contract::gojson::marshal(&wire).unwrap_or_default();
    ToolIdentity {
        scope: schemas.iter().map(|schema| schema.name.clone()).collect(),
        schema_hash: bytes_hash(bytes.as_bytes()),
    }
}

/// Go `provider.ToolSchema` in its declaration order: the digest is of these
/// bytes, and a map would sort the keys out of recognition.
#[derive(Serialize)]
struct SchemaBytes<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a serde_json::Value,
}

/// Go `bytesHash`: the lowercase hex sha256 of exactly these bytes.
fn bytes_hash(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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
        let registry = child_registry(&runtime.registry, &spec.tools)?;
        let identity = tool_identity(&registry);
        let lineage = HubDelegation::lineage(ctx, spec);
        let session = Arc::new(Session::new(&self.system_prompt));
        // An unpersisted parent leaves no reference invented for a record that
        // can never exist (Go `EphemeralSubagentRun`).
        let archived = self.persisting(&runtime, &lineage);
        let reference = if archived {
            Some(self.begin(&runtime, &lineage, spec, &identity, &session)?)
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
            lineage: &lineage,
            spec,
            identity: &identity,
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
    fn persisting(&self, runtime: &ChildRuntime, lineage: &Lineage) -> bool {
        !self.session_dir(runtime).as_os_str().is_empty() && !lineage.parent_session.is_empty()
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

impl HubDelegation {
    /// One record as the run view sees it (Go `infoOf`): the stored fields, with the
    /// single correction the live table decides.
    fn run_of(&self, meta: &SubagentMeta, reference: &str) -> SubagentRun {
        SubagentRun {
            reference: reference.to_owned(),
            name: meta.name.clone(),
            kind: meta.kind.clone(),
            model: meta.model.clone(),
            effort: meta.effort.clone(),
            state: run_state_of(meta.status.as_str(), self.runs.holds(reference)),
            parent_session: meta.parent_session.clone(),
            parent_workspace: meta.workspace_root.clone(),
            parent_turn: meta.parent_turn.clone(),
            parent_call: meta.parent_tool_call_id.clone(),
            started_at_ms: meta.created_at.get().timestamp_millis(),
            updated_at_ms: meta.updated_at.get().timestamp_millis(),
        }
    }
}

/// The live-run reader the frontends poll (Go `SubagentStore`'s `Runs`, `LiveRuns`
/// and `Transcript`). Every answer is scoped to the calling session and workspace
/// before any row is built, and a runtime with no state root says "nothing ran"
/// rather than "the store is broken".
impl SubagentRunRegistry for HubDelegation {
    /// Go `Runs` (`subagent_view.go:124-146`): the durable listing of what this
    /// conversation spawned, so the row survives the process that wrote it.
    fn runs(
        &self,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<Vec<SubagentRun>, DelegationError> {
        let parent = parent_session.trim();
        if parent.is_empty() {
            return Ok(Vec::new());
        }
        let Some(runtime) = self.stored_runtime() else {
            return Ok(Vec::new());
        };
        let artifacts = list_subagents_by_parent(&self.session_dir(&runtime), parent)
            .map_err(|_| DelegationError::StoreUnavailable)?;
        let rows = artifacts
            .iter()
            .map(|artifact| self.run_of(&artifact.meta, &artifact.r#ref))
            .collect::<Vec<_>>();
        Ok(listed_runs(parent, workspace_root, &rows))
    }

    /// Go `LiveRuns` (`subagent_view.go:148-178`): only what this process holds, one
    /// record read each — so a poll costs what is running, not what ever ran.
    fn live_runs(
        &self,
        parent_session: &str,
        workspace_root: &str,
    ) -> Result<Vec<SubagentRun>, DelegationError> {
        let parent = parent_session.trim();
        let references = self.runs.references();
        if parent.is_empty() || references.is_empty() {
            return Ok(Vec::new());
        }
        let Some(runtime) = self.stored_runtime() else {
            return Ok(Vec::new());
        };
        let mut rows = Vec::with_capacity(references.len());
        for reference in references {
            match self.load_meta(&runtime, &reference) {
                Ok(meta) => rows.push(self.run_of(&meta, &reference)),
                // A record a cleanup took while its thread still ran answers no row;
                // any other failure is the reader's to see (Go skips `os.ErrNotExist`).
                Err(DelegationError::NotFound { .. }) => continue,
                Err(err) => return Err(err),
            }
        }
        Ok(listed_runs(parent, workspace_root, &rows))
    }

    /// Go `Transcript` (`subagent_view.go:180-215`): ownership first, then the page —
    /// from the child's live conversation while this process writes it, from the
    /// archived transcript once it does not.
    fn transcript(
        &self,
        reference: &str,
        parent_session: &str,
        workspace_root: &str,
        after: i64,
        limit: i64,
    ) -> Result<SubagentRunTranscript, DelegationError> {
        let reference = reference.trim();
        if !valid_subagent_ref(reference) {
            return Err(DelegationError::NotFound {
                reference: reference.to_owned(),
            });
        }
        let Some(runtime) = self.stored_runtime() else {
            return Err(DelegationError::NotFound {
                reference: reference.to_owned(),
            });
        };
        let meta = self.load_meta(&runtime, reference)?;
        let session_dir = self.session_dir(&runtime);
        self.check_owner(
            reference,
            &meta,
            parent_session,
            workspace_root,
            &session_dir,
        )?;
        let (after, limit) = transcript_window(after, limit);
        let end = (after as i64).saturating_add(limit as i64);
        let run = self.run_of(&meta, reference);
        let (total, messages, live) = match self.runs.session(reference) {
            Some(session) => (
                session.len(),
                session.message_range(after as i64, end),
                transcript_is_live(meta.status.as_str(), true),
            ),
            None => {
                let archived =
                    load_session(&self.transcript_path(&runtime, reference).to_string_lossy())
                        .map_err(|_| DelegationError::TranscriptUnreadable {
                            reference: reference.to_owned(),
                        })?;
                (
                    archived.len(),
                    archived.message_range(after as i64, end),
                    false,
                )
            }
        };
        Ok(SubagentRunTranscript::page(
            run, after, total, live, messages,
        ))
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
