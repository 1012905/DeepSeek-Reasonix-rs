//! Which call ids are in flight, answered by the dispatch path itself (Go:
//! `callStops.begin` + `CancelToolCall`'s reported bool).
//!
//! These drive `execute_batch` through real tools, so the registry is read at
//! the boundary a cancel route reads it: from inside a call that is executing,
//! and after a batch has landed.

use std::any::Any;
use std::sync::{Arc, Mutex};

use reasonix_agent::cancel::{CallStops, STOPPED_CALL_OUTPUT, StopOutcome};
use reasonix_agent::execute::{BatchExecution, BatchInputs, execute_batch};
use reasonix_agent::sink::Discard;
use reasonix_contract::provider::ToolCall;
use reasonix_tools::Registry;
use reasonix_tools::abi::{CallContext, Tool, ToolResult};
use serde_json::{Value, json};

/// Stops the id its arguments name from inside its own execution, so the
/// answer is read while that call is unavoidably in flight.
struct StopProbe {
    stops: CallStops,
    read_only: bool,
    ran: Arc<Mutex<Vec<String>>>,
    answers: Arc<Mutex<Vec<(String, StopOutcome)>>>,
}

impl Tool for StopProbe {
    fn name(&self) -> &str {
        "stop_probe"
    }

    fn description(&self) -> &str {
        "stop probe"
    }

    fn schema(&self) -> Value {
        json!({"type":"object"})
    }

    fn execute(&self, _ctx: &CallContext, args: &Value) -> ToolResult {
        let id = args
            .get("self_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.ran.lock().expect("ran lock").push(id.to_owned());
        let stop = args.get("stop").and_then(Value::as_str).unwrap_or_default();
        if !stop.is_empty() {
            let outcome = self.stops.cancel(stop);
            self.answers
                .lock()
                .expect("answers lock")
                .push((stop.to_owned(), outcome));
        }
        Ok("ok".to_owned())
    }

    fn read_only(&self) -> bool {
        self.read_only
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// One batch call of the probe: `stop` is the id its execution stops, empty
/// when the call stops nothing.
fn call(id: &str, stop: &str) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: "stop_probe".to_owned(),
        arguments: json!({"self_id": id, "stop": stop}).to_string(),
        ..ToolCall::default()
    }
}

struct Harness {
    stops: CallStops,
    ran: Arc<Mutex<Vec<String>>>,
    answers: Arc<Mutex<Vec<(String, StopOutcome)>>>,
    registry: Registry,
}

impl Harness {
    fn new(read_only: bool) -> Self {
        let stops = CallStops::default();
        let ran = Arc::new(Mutex::new(Vec::new()));
        let answers = Arc::new(Mutex::new(Vec::new()));
        let registry = Registry::new();
        registry.add(Arc::new(StopProbe {
            stops: stops.clone(),
            read_only,
            ran: ran.clone(),
            answers: answers.clone(),
        }));
        Harness {
            stops,
            ran,
            answers,
            registry,
        }
    }

    fn run(&self, calls: &mut [ToolCall]) -> BatchExecution {
        execute_batch(
            calls,
            &BatchInputs {
                registry: &self.registry,
                sink: &Discard,
                gate: None,
                admission: None,
                asker: None,
                memory: None,
                progress: None,
                conversation: None,
                stops: &self.stops,
                cancel: None,
                observer: None,
                parent_session: None,
                plan: None,
                turn_identity: None,
            },
        )
    }

    fn ran(&self) -> Vec<String> {
        std::mem::take(&mut *self.ran.lock().expect("ran lock"))
    }

    fn answers(&self) -> Vec<(String, StopOutcome)> {
        std::mem::take(&mut *self.answers.lock().expect("answers lock"))
    }
}

#[test]
fn the_serial_dispatch_arm_registers_the_call_it_is_running() {
    let harness = Harness::new(false);
    let mut calls = vec![call("call_1", "call_1")];
    harness.run(&mut calls);

    assert_eq!(
        harness.answers(),
        [("call_1".to_owned(), StopOutcome::StoppedRunning)],
        "a stop read from inside a running call must find it in flight"
    );
    assert_eq!(harness.ran(), ["call_1".to_owned()]);
}

#[test]
fn the_parallel_dispatch_arm_registers_the_call_it_is_running() {
    let harness = Harness::new(true);
    let mut calls = vec![call("call_1", "call_1")];
    harness.run(&mut calls);

    assert_eq!(
        harness.answers(),
        [("call_1".to_owned(), StopOutcome::StoppedRunning)],
        "a read-only segment's spawned thread registers its call too"
    );
}

#[test]
fn a_completed_call_is_not_running() {
    let harness = Harness::new(false);
    let mut calls = vec![call("call_1", "")];
    harness.run(&mut calls);

    assert_eq!(harness.ran(), ["call_1".to_owned()]);
    assert!(
        !harness.stops.is_stopped("call_1"),
        "a finished call leaves no record behind"
    );
    assert_eq!(
        harness.stops.cancel("call_1"),
        StopOutcome::NotRunning,
        "Go refuses this case with tool_call.not_running: nothing was running"
    );
}

#[test]
fn a_stop_recorded_while_running_survives_the_call_and_reports_once() {
    let harness = Harness::new(false);
    let mut calls = vec![call("call_1", "call_1")];
    harness.run(&mut calls);

    assert!(
        harness.stops.is_stopped("call_1"),
        "the stop the call recorded keeps honouring the batch's later reads"
    );
    assert_eq!(
        harness.stops.cancel("call_1"),
        StopOutcome::AlreadyStopped,
        "the call has finished, so this stop reached nothing running"
    );
}

#[test]
fn a_stop_before_the_batch_reaches_a_call_still_suppresses_it() {
    let harness = Harness::new(false);
    assert_eq!(
        harness.stops.cancel("call_2"),
        StopOutcome::NotRunning,
        "nothing has dispatched, so this is not a stopped-a-running-call answer"
    );
    let mut calls = vec![call("call_1", "call_1"), call("call_2", "")];
    let batch = harness.run(&mut calls);

    assert_eq!(
        harness.ran(),
        ["call_1".to_owned()],
        "the pre-dispatch stop must keep suppressing the call it named"
    );
    assert_eq!(batch.outcomes[1].output, STOPPED_CALL_OUTPUT);
    assert_eq!(batch.outcomes[1].err_msg, "cancelled");
    assert_eq!(
        harness.answers(),
        [("call_1".to_owned(), StopOutcome::StoppedRunning)],
        "the call that did run was in flight when it stopped itself"
    );
}

#[test]
fn a_stop_reaching_a_call_not_yet_dispatched_reports_both_arms_apart() {
    let harness = Harness::new(false);
    let mut calls = vec![call("call_1", "call_2"), call("call_2", "")];
    let batch = harness.run(&mut calls);

    assert_eq!(
        harness.answers(),
        [("call_2".to_owned(), StopOutcome::NotRunning)],
        "the successor had not dispatched when the stop landed on it"
    );
    assert_eq!(harness.ran(), ["call_1".to_owned()]);
    assert_eq!(batch.outcomes[1].output, STOPPED_CALL_OUTPUT);
    assert_eq!(
        harness.stops.cancel("call_2"),
        StopOutcome::AlreadyStopped,
        "the earlier stop stays on record for that id"
    );
}

#[test]
fn an_id_nothing_ever_dispatched_is_not_running() {
    let harness = Harness::new(false);
    let mut calls = vec![call("call_1", "")];
    harness.run(&mut calls);

    assert_eq!(
        harness.stops.cancel("call_never_seen"),
        StopOutcome::NotRunning
    );
    assert_eq!(
        harness.stops.cancel("call_never_seen"),
        StopOutcome::AlreadyStopped
    );
}
