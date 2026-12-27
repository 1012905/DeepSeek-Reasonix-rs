//! SESS-083: memory runtime propagation and bounded low-risk remember approval.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_agent::Gate;
use reasonix_agent::approval::{
    ApprovalBroker, ApprovalConfig, HeadlessGate, InteractiveGate, mode,
};
use reasonix_agent::cancel::CallStops;
use reasonix_agent::execute::{BatchInputs, execute_batch};
use reasonix_agent::sink::Discard;
use reasonix_contract::provider::ToolCall;
use reasonix_safety::permission::{
    Policy, REFUSAL_DENY_RULE, REFUSAL_READ_ONLY, REFUSAL_UNATTENDED,
};
use reasonix_tools::builtin::memory::{MemoryRuntime, memory_runtime_from};
use reasonix_tools::{CallContext, Registry, Tool};
use serde_json::{Value, json};

#[derive(Default)]
struct FakeRuntime {
    low_risk: bool,
    calls: AtomicUsize,
}

impl MemoryRuntime for FakeRuntime {
    fn allow_low_risk_remember(&self, _args: &Value) -> bool {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.low_risk
    }
}

struct BoundTool {
    name: &'static str,
    read_only: bool,
    seen: Arc<Mutex<Vec<Arc<dyn MemoryRuntime>>>>,
}

impl Tool for BoundTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "memory binding probe"
    }

    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }

    fn execute(&self, ctx: &CallContext, _args: &Value) -> reasonix_tools::ToolResult {
        self.seen
            .lock()
            .unwrap()
            .push(memory_runtime_from(ctx).expect("memory runtime binding"));
        Ok(self.name.to_owned())
    }

    fn read_only(&self) -> bool {
        self.read_only
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn call(id: &str, name: &str) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: "{}".to_owned(),
        ..ToolCall::default()
    }
}

#[test]
fn serial_and_parallel_tool_calls_receive_the_same_memory_runtime() {
    let runtime: Arc<dyn MemoryRuntime> = Arc::new(FakeRuntime::default());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let registry = Registry::new();
    registry.add(Arc::new(BoundTool {
        name: "memory_read_probe",
        read_only: true,
        seen: seen.clone(),
    }));
    registry.add(Arc::new(BoundTool {
        name: "memory_write_probe",
        read_only: false,
        seen: seen.clone(),
    }));
    let stops = CallStops::default();
    let mut calls = [
        call("c1", "memory_read_probe"),
        call("c2", "memory_write_probe"),
    ];
    let result = execute_batch(
        &mut calls,
        &BatchInputs {
            registry: &registry,
            sink: &Discard,
            gate: None,
            admission: None,
            asker: None,
            memory: Some(runtime.clone()),
            conversation: None,
            progress: None,
            stops: &stops,
            cancel: None,
            observer: None,
            parent_session: None,
            plan: None,
            turn_identity: None,
        },
    );
    assert!(result.outcomes.iter().all(|outcome| outcome.executed));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|bound| Arc::ptr_eq(bound, &runtime)));
}

fn remember_args() -> Value {
    json!({
        "description": "Project response style",
        "body": "Prefer concise answers.",
        "type": "reference",
        "scope": "project"
    })
}

fn broker(mode_name: &'static str) -> Arc<ApprovalBroker> {
    ApprovalBroker::new(
        ApprovalConfig {
            mode: mode_name,
            timeout: Duration::from_millis(10),
        },
        Arc::new(reasonix_state::sessionstore::Session::new("")),
        Arc::new(Discard),
    )
}

#[test]
fn low_risk_remember_is_allowed_before_an_interactive_prompt() {
    let runtime = Arc::new(FakeRuntime {
        low_risk: true,
        ..FakeRuntime::default()
    });
    let broker = broker(mode::ASK);
    let gate = InteractiveGate::new(
        &broker,
        &Policy::new("ask", &[], &[], &[]),
        &ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(10),
        },
    )
    .with_memory(runtime.clone());
    let verdict = gate.check_verdict("remember", &remember_args(), false);
    assert!(verdict.allow, "{verdict:?}");
    assert!(broker.pending_prompts().is_empty());
    assert_eq!(runtime.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn low_risk_remember_never_overrides_deny_or_read_only() {
    for (policy, expected) in [
        (
            Policy::new("allow", &[], &[], &["remember"]),
            REFUSAL_DENY_RULE,
        ),
        (
            Policy {
                read_only: true,
                ..Policy::new("allow", &[], &[], &[])
            },
            REFUSAL_READ_ONLY,
        ),
    ] {
        let runtime = Arc::new(FakeRuntime {
            low_risk: true,
            ..FakeRuntime::default()
        });
        let broker = broker(mode::ASK);
        let gate = InteractiveGate::new(
            &broker,
            &policy,
            &ApprovalConfig {
                mode: mode::ASK,
                timeout: Duration::from_millis(10),
            },
        )
        .with_memory(runtime.clone());
        let verdict = gate.check_verdict("remember", &remember_args(), false);
        assert!(!verdict.allow, "{verdict:?}");
        assert_eq!(verdict.refusal_code, expected);
        assert!(broker.pending_prompts().is_empty());
        assert_eq!(runtime.calls.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn headless_low_risk_remember_uses_the_bounded_runtime_exception() {
    let runtime = Arc::new(FakeRuntime {
        low_risk: true,
        ..FakeRuntime::default()
    });
    let gate = HeadlessGate::new(&Policy::new("ask", &[], &[], &[])).with_memory(runtime.clone());
    let verdict = gate.check_verdict("remember", &remember_args(), false);
    assert!(verdict.allow, "{verdict:?}");
    assert_eq!(runtime.calls.load(Ordering::SeqCst), 1);

    let denied = HeadlessGate::new(&Policy::new("allow", &[], &[], &["remember"]))
        .with_memory(runtime.clone());
    let verdict = denied.check_verdict("remember", &remember_args(), false);
    assert!(!verdict.allow);
    assert_eq!(verdict.refusal_code, REFUSAL_DENY_RULE);

    let fallback_deny =
        HeadlessGate::new(&Policy::new("deny", &[], &[], &[])).with_memory(runtime.clone());
    let verdict = fallback_deny.check_verdict("remember", &remember_args(), false);
    assert!(!verdict.allow);
    assert_eq!(verdict.refusal_code, REFUSAL_UNATTENDED);
    assert_eq!(runtime.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn non_low_risk_remember_still_waits_for_a_person() {
    let runtime = Arc::new(FakeRuntime::default());
    let gate = InteractiveGate::new(
        &broker(mode::ASK),
        &Policy::new("ask", &[], &[], &[]),
        &ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(10),
        },
    )
    .with_memory(runtime.clone());
    let verdict = gate.check_verdict("remember", &remember_args(), false);
    assert!(!verdict.allow, "{verdict:?}");
    assert_eq!(verdict.refusal_code, REFUSAL_UNATTENDED);
    assert_eq!(runtime.calls.load(Ordering::SeqCst), 1);
}
