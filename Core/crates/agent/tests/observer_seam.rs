//! Mutation observer seam on the single-agent execute path (Go
//! `agent.go:530` `SetMutationObserver`, `path_effect.go:296`
//! `observeBeforeMutation`, `path_effect.go:348` `observeAfterMutation`).
//!
//! These pin the visible path: one tracked writer call produces one before
//! and one after capture in call order; a read-only tool produces none.
//! Store-level dedup and the subagent observer clone are separate waves.

use std::any::Any;
use std::sync::{Arc, Mutex};

use reasonix_agent::MutationObserverSeam;
use reasonix_agent::cancel::CallStops;
use reasonix_agent::execute::{BatchInputs, execute_batch};
use reasonix_agent::sink::Discard;
use reasonix_contract::provider::ToolCall;
use reasonix_tools::abi::{
    CallContext, Capability, CapabilitySet, PreviewChange, Previewer, Tool, ToolResult,
};
use reasonix_tools::registry::Registry;
use serde_json::{Value, json};

#[derive(Clone)]
struct PreviewWriter {
    path: String,
}

impl Capability for PreviewWriter {}

impl Previewer for PreviewWriter {
    fn preview(&self, _ctx: &CallContext, _args: &Value) -> Result<PreviewChange, String> {
        Ok(PreviewChange {
            path: self.path.clone(),
            ..PreviewChange::default()
        })
    }
}

impl Tool for PreviewWriter {
    fn name(&self) -> &str {
        "preview_writer"
    }

    fn description(&self) -> &str {
        "preview writer"
    }

    fn schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn execute(&self, _ctx: &CallContext, _args: &Value) -> ToolResult {
        Ok("done".to_owned())
    }

    fn read_only(&self) -> bool {
        false
    }

    fn capabilities(&self) -> CapabilitySet {
        CapabilitySet::default()
            .with::<dyn Previewer>("previewer", Arc::new(self.clone()) as Arc<dyn Previewer>)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Clone, Copy, Default)]
struct ReadOnlyProbe;

impl Tool for ReadOnlyProbe {
    fn name(&self) -> &str {
        "read_only_probe"
    }

    fn description(&self) -> &str {
        "read-only probe"
    }

    fn schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn execute(&self, _ctx: &CallContext, _args: &Value) -> ToolResult {
        Ok("empty".to_owned())
    }

    fn read_only(&self) -> bool {
        true
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Before,
    After,
}

#[derive(Default)]
struct RecordingObserver {
    records: Mutex<Vec<(Phase, String, String)>>,
}

impl MutationObserverSeam for RecordingObserver {
    fn before_mutation(&self, tool: &str, path: &str) {
        self.records.lock().expect("records lock").push((
            Phase::Before,
            tool.to_owned(),
            path.to_owned(),
        ));
    }

    fn after_mutation(&self, tool: &str, path: &str) {
        self.records.lock().expect("records lock").push((
            Phase::After,
            tool.to_owned(),
            path.to_owned(),
        ));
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
fn one_writer_call_records_one_before_and_one_after_in_order() {
    let registry = Registry::new();
    registry.add(Arc::new(PreviewWriter {
        path: "notes/edit.md".to_owned(),
    }));
    let observer = Arc::new(RecordingObserver::default());
    let stops = CallStops::default();
    let inputs = BatchInputs {
        registry: &registry,
        sink: &Discard,
        gate: None,
        admission: None,
        asker: None,
        memory: None,
        conversation: None,
        progress: None,
        stops: &stops,
        cancel: None,
        observer: Some(observer.clone()),
        parent_session: None,
        plan: None,
        turn_identity: None,
    };
    let mut calls = vec![call("c1", "preview_writer", json!({}))];
    execute_batch(&mut calls, &inputs);

    let records = observer.records.lock().expect("records lock").clone();
    assert_eq!(
        records,
        vec![
            (
                Phase::Before,
                "preview_writer".to_owned(),
                "notes/edit.md".to_owned()
            ),
            (
                Phase::After,
                "preview_writer".to_owned(),
                "notes/edit.md".to_owned()
            ),
        ]
    );
}

#[test]
fn a_read_only_call_produces_no_mutation_record() {
    let registry = Registry::new();
    registry.add(Arc::new(ReadOnlyProbe));
    let observer = Arc::new(RecordingObserver::default());
    let stops = CallStops::default();
    let inputs = BatchInputs {
        registry: &registry,
        sink: &Discard,
        gate: None,
        admission: None,
        asker: None,
        memory: None,
        conversation: None,
        progress: None,
        stops: &stops,
        cancel: None,
        observer: Some(observer.clone()),
        parent_session: None,
        plan: None,
        turn_identity: None,
    };
    let mut calls = vec![call("c1", "read_only_probe", json!({}))];
    execute_batch(&mut calls, &inputs);

    assert!(observer.records.lock().expect("records lock").is_empty());
}

#[test]
fn only_the_writer_in_a_mixed_batch_is_recorded() {
    let registry = Registry::new();
    registry.add(Arc::new(PreviewWriter {
        path: "src/main.rs".to_owned(),
    }));
    registry.add(Arc::new(ReadOnlyProbe));
    let observer = Arc::new(RecordingObserver::default());
    let stops = CallStops::default();
    let inputs = BatchInputs {
        registry: &registry,
        sink: &Discard,
        gate: None,
        admission: None,
        asker: None,
        memory: None,
        conversation: None,
        progress: None,
        stops: &stops,
        cancel: None,
        observer: Some(observer.clone()),
        parent_session: None,
        plan: None,
        turn_identity: None,
    };
    let mut calls = vec![
        call("c1", "read_only_probe", json!({})),
        call("c2", "preview_writer", json!({})),
    ];
    execute_batch(&mut calls, &inputs);

    let records = observer.records.lock().expect("records lock").clone();
    assert_eq!(
        records,
        vec![
            (
                Phase::Before,
                "preview_writer".to_owned(),
                "src/main.rs".to_owned()
            ),
            (
                Phase::After,
                "preview_writer".to_owned(),
                "src/main.rs".to_owned()
            ),
        ]
    );
}
