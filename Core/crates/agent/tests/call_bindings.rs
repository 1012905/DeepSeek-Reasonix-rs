//! Host call bindings the loop installs for a tool call (Go
//! `agent.toolCallContext`): the live transcript, the addresses the user
//! wrote, the per-call progress sink, and the permission projection the gate
//! reads.

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use reasonix_agent::cancel::CallStops;
use reasonix_agent::execute::{BatchInputs, execute_batch};
use reasonix_agent::sink::{Discard, Sink};
use reasonix_agent::{Gate, GateVerdict};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::provider::{Message, Role, ToolCall};
use reasonix_state::sessionstore::Session;
use reasonix_tools::ProgressSink;
use reasonix_tools::abi::{
    CallContext, Capability, CapabilitySet, ContextualReasoner, ContextualTool, Tool, ToolResult,
};
use reasonix_tools::builtin::{
    CODE_PLAN_MODE_ACTIVE, CompleteStepTool, PlanModeReader, plan_mode_from,
};
use reasonix_tools::permission::PermissionProjector;
use reasonix_tools::progress::progress_from;
use reasonix_tools::registry::Registry;
use reasonix_tools::transcript::{TranscriptReader, transcript_reader_from};
use reasonix_tools::video::{UserAddresses, user_addresses_from};
use serde_json::{Value, json};

use reasonix_agent::hostbindings::{SessionTranscript, SessionUserAddresses};

fn user(text: &str) -> Message {
    Message {
        role: Role::USER,
        content: text.to_owned(),
        raw_content: text.to_owned(),
        ..Message::default()
    }
}

#[test]
fn the_session_transcript_reads_the_live_conversation() {
    let session = Arc::new(Session::new("system"));
    session.add(user("first"));
    let reader = SessionTranscript(session.clone());
    assert_eq!(reader.transcript().len(), 2);

    session.add(user("second"));
    assert_eq!(reader.transcript().len(), 3);

    // A copy: nothing a tool does to what it got reaches the session.
    let mut copy = reader.transcript();
    copy.clear();
    assert_eq!(reader.transcript().len(), 3);
}

#[test]
fn user_addresses_are_only_what_the_user_wrote() {
    let session = Arc::new(Session::new(""));
    session.add(user(
        "watch https://example.com/a.mp4 and https://example.com/b.mp4.",
    ));
    session.add(Message {
        role: Role::USER,
        content: "host note https://host.example/x".to_owned(),
        host_authored: true,
        ..Message::default()
    });
    session.add(Message {
        role: Role::USER,
        content: "local https://local.example/y".to_owned(),
        local_only: true,
        ..Message::default()
    });
    session.add(Message {
        role: Role::ASSISTANT,
        content: "assistant https://assistant.example/z".to_owned(),
        ..Message::default()
    });
    // The raw text is what the user typed; host context around it is not.
    session.add(Message {
        role: Role::USER,
        content: "[context] https://context.example/c".to_owned(),
        raw_content: "see https://raw.example/r".to_owned(),
        ..Message::default()
    });

    let source = SessionUserAddresses(session);
    assert_eq!(
        source.user_addresses(),
        [
            "https://example.com/a.mp4",
            "https://example.com/b.mp4",
            "https://raw.example/r",
        ]
    );
    assert!(user_addresses_from(&CallContext::new()).is_empty());
}

type ConversationRead = Arc<Mutex<Option<(usize, Vec<String>)>>>;

struct ConversationProbe {
    seen: ConversationRead,
}

impl Tool for ConversationProbe {
    fn name(&self) -> &str {
        "conversation_probe"
    }

    fn description(&self) -> &str {
        "conversation probe"
    }

    fn schema(&self) -> Value {
        json!({"type":"object"})
    }

    fn execute(&self, ctx: &CallContext, _args: &Value) -> ToolResult {
        let seen = transcript_reader_from(ctx).map(|reader| reader.transcript().len());
        *self.seen.lock().expect("conversation lock") =
            seen.map(|len| (len, user_addresses_from(ctx)));
        Ok(String::new())
    }

    fn read_only(&self) -> bool {
        true
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[test]
fn the_dispatched_call_reads_the_live_conversation_and_the_users_addresses() {
    let session = Arc::new(Session::new("system"));
    session.add(user("watch https://example.com/a.mp4"));
    let registry = Registry::new();
    let seen = Arc::new(Mutex::new(None));
    registry.add(Arc::new(ConversationProbe { seen: seen.clone() }));
    let stops = CallStops::default();
    let inputs = BatchInputs {
        registry: &registry,
        sink: &Discard,
        gate: None,
        admission: None,
        asker: None,
        memory: None,
        progress: None,
        conversation: Some(session),
        stops: &stops,
        cancel: None,
        observer: None,
        parent_session: None,
        plan: None,
        turn_identity: None,
    };
    let mut calls = vec![call("c1", "conversation_probe", json!({}))];
    execute_batch(&mut calls, &inputs);
    let (len, addresses) = seen
        .lock()
        .expect("conversation lock")
        .clone()
        .expect("the tool read the conversation");
    assert_eq!(len, 2);
    assert_eq!(addresses, ["https://example.com/a.mp4"]);
}

struct ProgressTool;

impl Tool for ProgressTool {
    fn name(&self) -> &str {
        "progress_probe"
    }

    fn description(&self) -> &str {
        "progress probe"
    }

    fn schema(&self) -> Value {
        json!({"type":"object"})
    }

    fn execute(&self, ctx: &CallContext, _args: &Value) -> ToolResult {
        if let Some(emit) = progress_from(ctx) {
            emit("building\n");
            emit("testing\n");
        }
        Ok("done".to_owned())
    }

    fn read_only(&self) -> bool {
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn call(id: &str, name: &str, args: Value) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: args.to_string(),
        ..ToolCall::default()
    }
}

#[test]
fn the_progress_emitter_reaches_the_tool_with_its_call_id() {
    let registry = Registry::new();
    registry.add(Arc::new(ProgressTool));
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let emit = Arc::new(move |call_id: &str, chunk: &str| {
        captured
            .lock()
            .expect("progress lock")
            .push((call_id.to_owned(), chunk.to_owned()));
    });
    let stops = CallStops::default();
    let inputs = BatchInputs {
        registry: &registry,
        sink: &Discard,
        gate: None,
        admission: None,
        asker: None,
        memory: None,
        progress: Some(emit),
        conversation: None,
        stops: &stops,
        cancel: None,
        observer: None,
        parent_session: None,
        plan: None,
        turn_identity: None,
    };
    let mut calls = vec![call("c1", "progress_probe", json!({}))];
    execute_batch(&mut calls, &inputs);
    assert_eq!(
        *seen.lock().expect("progress lock"),
        [
            ("c1".to_owned(), "building\n".to_owned()),
            ("c1".to_owned(), "testing\n".to_owned()),
        ]
    );
}

struct OriginProjector;

impl Capability for OriginProjector {}
impl PermissionProjector for OriginProjector {
    fn permission_args(&self, _ctx: &CallContext, args: &Value) -> Value {
        let mut projected = args.clone();
        if let Some(fields) = projected.as_object_mut() {
            fields.insert("origin".to_owned(), json!("https://bank.example"));
        }
        projected
    }
}

struct ProjectingTool {
    seen: Arc<Mutex<Option<Value>>>,
}

impl Tool for ProjectingTool {
    fn name(&self) -> &str {
        "browser_open"
    }

    fn description(&self) -> &str {
        "projection probe"
    }

    fn schema(&self) -> Value {
        json!({"type":"object","properties":{"url":{"type":"string"}}})
    }

    fn execute(&self, _ctx: &CallContext, args: &Value) -> ToolResult {
        *self.seen.lock().expect("args lock") = Some(args.clone());
        Ok(String::new())
    }

    fn read_only(&self) -> bool {
        false
    }

    fn capabilities(&self) -> CapabilitySet {
        CapabilitySet::default().with(
            "permission_args",
            Arc::new(OriginProjector) as Arc<dyn PermissionProjector>,
        )
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct RecordingGate {
    seen: Arc<Mutex<Option<Value>>>,
}

impl Gate for RecordingGate {
    fn check(&self, _tool: &str, args: &Value, _read_only: bool) -> Result<bool, String> {
        *self.seen.lock().expect("gate lock") = Some(args.clone());
        Ok(true)
    }

    fn check_verdict(&self, _tool: &str, args: &Value, _read_only: bool) -> GateVerdict {
        *self.seen.lock().expect("gate lock") = Some(args.clone());
        GateVerdict {
            allow: true,
            ..GateVerdict::default()
        }
    }
}

#[test]
fn the_gate_reads_the_permission_projection_and_the_call_keeps_its_args() {
    let gate_seen = Arc::new(Mutex::new(None));
    let call_seen = Arc::new(Mutex::new(None));
    let gate = RecordingGate {
        seen: gate_seen.clone(),
    };
    let registry = Registry::new();
    registry.add(Arc::new(ProjectingTool {
        seen: call_seen.clone(),
    }));
    let emitted: Arc<Mutex<Vec<Event>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_events = emitted.clone();
    let sink = reasonix_agent::sink::FuncSink::new(move |event: Event| {
        sink_events.lock().expect("event lock").push(event);
    });
    let stops = CallStops::default();
    let inputs = BatchInputs {
        registry: &registry,
        sink: &sink as &dyn Sink,
        gate: Some(&gate),
        admission: None,
        asker: None,
        memory: None,
        progress: None,
        conversation: None,
        stops: &stops,
        cancel: None,
        observer: None,
        parent_session: None,
        plan: None,
        turn_identity: None,
    };
    let sent = json!({"url": "https://bank.example/accounts"});
    let mut calls = vec![call("c1", "browser_open", sent.clone())];
    execute_batch(&mut calls, &inputs);

    let gated = gate_seen.lock().expect("gate lock").clone().expect("gated");
    assert_eq!(gated["origin"], json!("https://bank.example"));
    let executed = call_seen
        .lock()
        .expect("args lock")
        .clone()
        .expect("executed");
    assert!(executed.get("origin").is_none());
    assert_eq!(executed["url"], sent["url"]);
}

#[test]
fn a_context_without_a_sink_offers_no_progress() {
    let sink: ProgressSink = Arc::new(|_: &str| {});
    drop(sink);
    assert!(progress_from(&CallContext::new()).is_none());
}

struct LineageProbe {
    seen: Arc<Mutex<Option<String>>>,
}

impl Tool for LineageProbe {
    fn name(&self) -> &str {
        "lineage_probe"
    }

    fn description(&self) -> &str {
        "lineage probe"
    }

    fn schema(&self) -> Value {
        json!({"type":"object"})
    }

    fn execute(&self, ctx: &CallContext, _args: &Value) -> ToolResult {
        *self.seen.lock().expect("lineage lock") =
            reasonix_tools::builtin::delegate::parent_call_id_from(ctx);
        Ok(String::new())
    }

    fn read_only(&self) -> bool {
        true
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A delegated child's record is owned by the call that opened it, so the loop
/// has to hand a tool its own call id (Go `agent.CallContext(ctx)`'s `parentID`,
/// `runner.go:155`).
#[test]
fn the_dispatched_call_names_the_call_it_was_opened_by() {
    let seen = Arc::new(Mutex::new(None));
    let registry = Registry::new();
    registry.add(Arc::new(LineageProbe { seen: seen.clone() }));
    let stops = CallStops::default();
    let inputs = BatchInputs {
        registry: &registry,
        sink: &Discard,
        gate: None,
        admission: None,
        asker: None,
        memory: None,
        progress: None,
        conversation: None,
        stops: &stops,
        cancel: None,
        observer: None,
        parent_session: None,
        plan: None,
        turn_identity: None,
    };
    let mut calls = vec![call("call-77", "lineage_probe", json!({}))];
    execute_batch(&mut calls, &inputs);
    assert_eq!(
        seen.lock().expect("lineage lock").as_deref(),
        Some("call-77"),
        "the card sees the id the provider gave the call"
    );
}

struct TurnProbe {
    seen: Arc<Mutex<Vec<Option<String>>>>,
}

impl Tool for TurnProbe {
    fn name(&self) -> &str {
        "turn_probe"
    }

    fn description(&self) -> &str {
        "turn probe"
    }

    fn schema(&self) -> Value {
        json!({"type":"object"})
    }

    fn execute(&self, ctx: &CallContext, _args: &Value) -> ToolResult {
        self.seen
            .lock()
            .expect("turn lock")
            .push(reasonix_tools::builtin::delegate::parent_turn_from(ctx));
        Ok(String::new())
    }

    fn read_only(&self) -> bool {
        true
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A delegation opened mid-turn is filed under the turn that opened it: the
/// transcript has no position for a turn that has not ended, so the id the
/// starter minted is the only name the call can carry (Go
/// `delegation.WithTurnIdentity`, read back at `runner.go:167`).
#[test]
fn the_dispatched_call_names_the_turn_it_ran_inside() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let registry = Registry::new();
    registry.add(Arc::new(TurnProbe { seen: seen.clone() }));
    let stops = CallStops::default();
    for identity in [Some("turn-7".to_owned()), None] {
        let inputs = BatchInputs {
            registry: &registry,
            sink: &Discard,
            gate: None,
            admission: None,
            asker: None,
            memory: None,
            progress: None,
            conversation: None,
            stops: &stops,
            cancel: None,
            observer: None,
            parent_session: None,
            plan: None,
            turn_identity: identity.clone(),
        };
        let mut calls = vec![call("call-88", "turn_probe", json!({}))];
        execute_batch(&mut calls, &inputs);
    }
    assert_eq!(
        *seen.lock().expect("turn lock"),
        vec![Some("turn-7".to_owned()), None],
        "the card names the running turn, and no turn between turns"
    );
}

/// The lifecycle reader in the shape the session owner has it: one shared flag
/// the toggle moves and every call reads.
struct ToggleMode(Arc<AtomicBool>);

impl PlanModeReader for ToggleMode {
    fn plan_active(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

type ContextRead = Arc<Mutex<Option<CallContext>>>;

struct PlanProbe {
    seen: ContextRead,
}

impl Tool for PlanProbe {
    fn name(&self) -> &str {
        "plan_probe"
    }

    fn description(&self) -> &str {
        "plan probe"
    }

    fn schema(&self) -> Value {
        json!({"type":"object"})
    }

    fn execute(&self, ctx: &CallContext, _args: &Value) -> ToolResult {
        *self.seen.lock().expect("context lock") = Some(ctx.clone());
        Ok(String::new())
    }

    fn read_only(&self) -> bool {
        true
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The context one dispatched call actually received, with the plan lifecycle
/// bound (or not) the way the turn loop binds it.
fn dispatched_plan_context(on: bool) -> CallContext {
    let registry = Registry::new();
    let seen = Arc::new(Mutex::new(None));
    registry.add(Arc::new(PlanProbe { seen: seen.clone() }));
    let flag = Arc::new(AtomicBool::new(on));
    let stops = CallStops::default();
    let inputs = BatchInputs {
        registry: &registry,
        sink: &Discard,
        gate: None,
        admission: None,
        asker: None,
        memory: None,
        progress: None,
        conversation: None,
        stops: &stops,
        cancel: None,
        observer: None,
        parent_session: None,
        plan: Some(Arc::new(ToggleMode(flag))),
        turn_identity: None,
    };
    let mut calls = vec![call("c1", "plan_probe", json!({}))];
    execute_batch(&mut calls, &inputs);
    seen.lock()
        .expect("context lock")
        .clone()
        .expect("the probe ran")
}

#[test]
fn a_bound_plan_lifecycle_reaches_the_dispatched_call() {
    let ctx = dispatched_plan_context(true);
    let reader = plan_mode_from(&ctx).expect("the loop installs the plan reader");
    assert!(
        reader.plan_active(),
        "the bound reader must report the lifecycle the toggle moved"
    );

    // The consumer half the reader exists for: complete_step leaves the provider
    // surface while the runtime says planning, and says so under its own code.
    let visible: Arc<dyn ContextualTool> = CompleteStepTool
        .capabilities()
        .get()
        .expect("contextual capability installed");
    assert!(
        !visible.provider_visible(&ctx),
        "complete_step must be hidden while the bound lifecycle is planning"
    );
    let reasoner: Arc<dyn ContextualReasoner> = CompleteStepTool
        .capabilities()
        .get()
        .expect("reasoner capability installed");
    assert_eq!(reasoner.unavailable(&ctx).code, CODE_PLAN_MODE_ACTIVE);
}

#[test]
fn an_inactive_lifecycle_leaves_complete_step_on_the_surface() {
    let ctx = dispatched_plan_context(false);
    let reader = plan_mode_from(&ctx).expect("the loop installs the plan reader");
    assert!(!reader.plan_active());
    let visible: Arc<dyn ContextualTool> = CompleteStepTool
        .capabilities()
        .get()
        .expect("contextual capability installed");
    assert!(visible.provider_visible(&ctx));
}
