//! The goal machine's evidence (Go: `session/control/goal_test.go`,
//! `goal_durable_test.go`, `goal_legacy_restore_test.go`).

use std::path::Path;

use super::machine::{AdvanceInput, EvaluatorOutcome, EvaluatorVerdict, GoalMachine, GoalReport};
use super::state::{
    GOAL_RESEARCH_ON, GOAL_STATUS_BLOCKED, GOAL_STATUS_COMPLETE, GOAL_STATUS_RUNNING,
    GOAL_STATUS_STOPPED, GoalState, GoalTodo, STOP_CAUSE_BUDGET_SPEND, STOP_CAUSE_BUDGET_TURNS,
    STOP_CAUSE_EVALUATOR, UNLIMITED_GOAL_TURNS, budget_class_for_legacy_mode,
    clean_goal_block_reason, clip_goal_reason, goal_state_unknown_fields, is_removed_goal_pause,
    marshal_goal_state, normalize_budget_class, short_goal_for_notice,
};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpgoal")
        .tempdir_in(&base)
        .expect("create goal test temp dir")
}

fn session_path(dir: &Path) -> std::path::PathBuf {
    dir.join("session.jsonl")
}

fn todo(content: &str, status: &str) -> GoalTodo {
    GoalTodo {
        content: content.to_string(),
        status: status.to_string(),
        ..GoalTodo::default()
    }
}

#[test]
fn installing_a_goal_resets_the_counters_and_mints_a_scope() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let (goal, status, _) = machine.snapshot();
    assert_eq!(goal, "fix the typo");
    assert_eq!(status, GOAL_STATUS_RUNNING);
    let state = machine.build_state(&[]);
    assert!(state.scope_id.starts_with("goal-"));
    assert_eq!(state.turns_limit, UNLIMITED_GOAL_TURNS);
}

#[test]
fn an_unchanged_goal_is_a_no_op() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    assert!(machine.set("fix the typo", "").is_none());
    assert!(machine.set("other goal", "").is_some());
}

#[test]
fn an_empty_goal_stops_the_machine() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    machine.set("", "");
    let (goal, status, _) = machine.snapshot();
    assert!(goal.is_empty());
    assert_eq!(status, GOAL_STATUS_STOPPED);
}

#[test]
fn a_blocked_report_ends_the_goal_immediately() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let result = machine.advance(&AdvanceInput {
        report: Some(GoalReport {
            status: GOAL_STATUS_BLOCKED.into(),
            reason: "waiting on the user".into(),
            ..GoalReport::default()
        }),
        ..AdvanceInput::default()
    });
    assert_eq!(result.notice, "goal blocked: waiting on the user");
    assert!(!result.cont);
    let (_, status, _) = machine.snapshot();
    assert_eq!(status, GOAL_STATUS_BLOCKED);
}

#[test]
fn a_complete_report_with_no_open_todos_completes_the_goal() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let result = machine.advance(&AdvanceInput {
        report: Some(GoalReport {
            status: GOAL_STATUS_COMPLETE.into(),
            ..GoalReport::default()
        }),
        todos: vec![todo("done", "completed")],
        ..AdvanceInput::default()
    });
    assert_eq!(result.notice, "goal complete");
    let (goal, status, _) = machine.snapshot();
    assert!(goal.is_empty());
    assert_eq!(status, GOAL_STATUS_COMPLETE);
}

#[test]
fn a_complete_report_with_open_todos_continues_with_the_remainder() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let result = machine.advance(&AdvanceInput {
        report: Some(GoalReport {
            status: GOAL_STATUS_COMPLETE.into(),
            ..GoalReport::default()
        }),
        todos: vec![todo("write the test", "pending")],
        ..AdvanceInput::default()
    });
    assert!(result.cont);
    assert!(result.notice.is_empty());
    assert!(
        result
            .intercept
            .contains("the following tasks are still incomplete:")
    );
    assert!(result.intercept.contains("write the test (pending)"));
    let (_, status, _) = machine.snapshot();
    assert_eq!(status, GOAL_STATUS_RUNNING);
}

#[test]
fn a_failing_evaluator_pauses_the_goal_fail_closed() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let result = machine.advance(&AdvanceInput {
        evaluator_failed: "timeout".into(),
        ..AdvanceInput::default()
    });
    assert_eq!(
        result.notice,
        "goal paused: the completion evaluator failed: timeout"
    );
    let (_, _, stop_cause) = machine.snapshot();
    assert_eq!(stop_cause, STOP_CAUSE_EVALUATOR);
}

#[test]
fn an_uncertain_evaluator_pauses_the_goal() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let result = machine.advance(&AdvanceInput {
        evaluator: Some(EvaluatorVerdict {
            outcome: EvaluatorOutcome::Uncertain,
            reason: String::new(),
        }),
        ..AdvanceInput::default()
    });
    assert_eq!(
        result.notice,
        "goal paused: the completion evaluator is unavailable or could not judge the turn"
    );
}

#[test]
fn an_evaluator_blocked_ends_the_goal() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let result = machine.advance(&AdvanceInput {
        evaluator: Some(EvaluatorVerdict {
            outcome: EvaluatorOutcome::Blocked,
            reason: "the reviewer refused".into(),
        }),
        ..AdvanceInput::default()
    });
    assert_eq!(result.notice, "goal blocked: the reviewer refused");
}

#[test]
fn a_continue_report_carries_its_next_action() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let result = machine.advance(&AdvanceInput {
        report: Some(GoalReport {
            status: GOAL_STATUS_RUNNING.into(),
            reason: "still working".into(),
            next_action: "run the test".into(),
        }),
        ..AdvanceInput::default()
    });
    assert!(result.cont);
    assert_eq!(result.intercept, "run the test");
}

#[test]
fn a_stale_epoch_ends_the_step() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let result = machine.advance(&AdvanceInput {
        expected_epoch: Some(999),
        report: Some(GoalReport {
            status: GOAL_STATUS_COMPLETE.into(),
            ..GoalReport::default()
        }),
        ..AdvanceInput::default()
    });
    assert!(!result.cont);
    let (_, status, _) = machine.snapshot();
    assert_eq!(status, GOAL_STATUS_RUNNING);
}

#[test]
fn a_pause_keeps_the_counters_and_a_resume_restores_the_goal() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    machine.pause_for(STOP_CAUSE_BUDGET_SPEND, "the budget ran out");
    let (_, status, stop_cause) = machine.snapshot();
    assert_eq!(status, GOAL_STATUS_BLOCKED);
    assert_eq!(stop_cause, STOP_CAUSE_BUDGET_SPEND);
    machine.resume();
    let (_, status, stop_cause) = machine.snapshot();
    assert_eq!(status, GOAL_STATUS_RUNNING);
    assert!(stop_cause.is_empty());
}

#[test]
fn a_running_goal_is_not_resumed() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    assert!(machine.resume().is_none());
}

#[test]
fn usage_is_folded_only_while_the_scope_and_epoch_match() {
    let machine = GoalMachine::new();
    machine.set("fix the typo", "");
    let (scope, _) = machine.delivery_scope().expect("a scope");
    let epoch = machine.continuation_token();
    assert!(machine.fold_usage(&scope, epoch, 100, 1));
    assert!(!machine.fold_usage(&scope, epoch + 1, 100, 1));
    assert!(!machine.fold_usage("other", epoch, 100, 1));
    let state = machine.build_state(&[]);
    assert_eq!(state.tokens_used, 100);
    assert_eq!(state.requests_used, 1);
}

#[test]
fn an_unknown_field_written_by_a_newer_peer_survives_the_rewrite() {
    let raw = br#"{"goal":"g","status":"running","futureField":{"a":1}}"#;
    let extra = goal_state_unknown_fields(raw);
    assert!(extra.contains_key("futureField"));
    let state = GoalState {
        goal: "g".into(),
        status: GOAL_STATUS_RUNNING.into(),
        ..GoalState::default()
    };
    let body = marshal_goal_state(&state, &extra).expect("marshal");
    let text = String::from_utf8(body).expect("utf-8");
    assert!(text.contains("futureField"));
    assert!(text.contains("\"goal\":\"g\""));
}

#[test]
fn a_known_field_is_dropped_from_the_unknown_set() {
    let raw = br#"{"goal":"g","deliveryCheckpoint":{"x":1},"other":2}"#;
    let extra = goal_state_unknown_fields(raw);
    assert!(!extra.contains_key("deliveryCheckpoint"));
    assert!(!extra.contains_key("goal"));
    assert!(extra.contains_key("other"));
}

#[test]
fn a_restored_sidecar_normalizes_the_removed_budget_state() {
    let dir = tempdir();
    let path = session_path(dir.path());
    let sidecar = reasonix_state::store::naming::session_goal_state(&path);
    std::fs::write(
        &sidecar,
        br#"{"goal":"g","status":"running","scopeID":"scope-1","turnsLimit":5,"noProgressLimit":3,"budgetExtensions":2}"#,
    )
    .expect("write sidecar");
    let machine = GoalMachine::new();
    let outcome = machine.restore_from_state(&path);
    assert!(outcome.migrated);
    let state = machine.build_state(&[]);
    assert_eq!(state.turns_limit, UNLIMITED_GOAL_TURNS);
    assert_eq!(state.no_progress_limit, 0);
    assert_eq!(state.budget_extensions, 0);
}

#[test]
fn a_sidecar_paused_by_a_removed_gate_resumes_on_load() {
    let dir = tempdir();
    let path = session_path(dir.path());
    let sidecar = reasonix_state::store::naming::session_goal_state(&path);
    std::fs::write(
        &sidecar,
        br#"{"goal":"g","status":"blocked","scopeID":"scope-1","stopCause":"budget_turns","block":"old"}"#,
    )
    .expect("write sidecar");
    let machine = GoalMachine::new();
    machine.restore_from_state(&path);
    let (_, status, stop_cause) = machine.snapshot();
    assert_eq!(status, GOAL_STATUS_RUNNING);
    assert!(stop_cause.is_empty());
}

#[test]
fn a_sidecar_naming_the_retired_research_archive_is_rewritten() {
    let dir = tempdir();
    let path = session_path(dir.path());
    let sidecar = reasonix_state::store::naming::session_goal_state(&path);
    std::fs::write(
        &sidecar,
        br#"{"goal":"g","status":"running","scopeID":"s","autoResearchTaskID":"task-1","researchMode":1}"#,
    )
    .expect("write sidecar");
    let machine = GoalMachine::new();
    let outcome = machine.restore_from_state(&path);
    assert!(outcome.migrated);
    let state = machine.build_state(&[]);
    assert_eq!(state.research_mode, super::state::GOAL_RESEARCH_OFF);
    assert_eq!(state.budget_class, "research");
}

#[test]
fn the_progress_window_dedupes_and_reports_progress() {
    let existing = vec!["a".to_string(), "b".to_string()];
    let (merged, progressed) = super::machine::merge_goal_progress_evidence(
        &existing,
        &["b".to_string(), "c".to_string()],
    );
    assert!(progressed);
    assert_eq!(merged, vec!["a", "b", "c"]);
    let (_, progressed) =
        super::machine::merge_goal_progress_evidence(&existing, &["a".to_string()]);
    assert!(!progressed);
}

#[test]
fn an_oversized_signature_is_not_progress() {
    let long = "x".repeat(129);
    let (merged, progressed) = super::machine::merge_goal_progress_evidence(&[], &[long]);
    assert!(!progressed);
    assert!(merged.is_empty());
}

#[test]
fn the_budget_class_is_normalized_rather_than_trusted() {
    assert_eq!(
        normalize_budget_class("g", "write", GOAL_RESEARCH_ON),
        "write"
    );
    assert_eq!(
        normalize_budget_class("g", "nonsense", GOAL_RESEARCH_ON),
        "research"
    );
    assert_eq!(normalize_budget_class("g", "nonsense", 0), "");
    assert_eq!(budget_class_for_legacy_mode(GOAL_RESEARCH_ON), "research");
    assert_eq!(budget_class_for_legacy_mode(0), "");
}

#[test]
fn a_removed_pause_is_recognized_and_a_live_one_is_not() {
    assert!(is_removed_goal_pause(STOP_CAUSE_BUDGET_TURNS));
    assert!(!is_removed_goal_pause(STOP_CAUSE_BUDGET_SPEND));
    assert!(!is_removed_goal_pause(STOP_CAUSE_EVALUATOR));
}

#[test]
fn reasons_are_clipped_and_block_reasons_are_cleaned() {
    let long = "y".repeat(500);
    let clipped = clip_goal_reason(&long);
    assert_eq!(clipped.chars().count(), 403);
    assert!(clipped.ends_with("..."));
    assert_eq!(clean_goal_block_reason("  wait.  "), "wait");
    assert_eq!(short_goal_for_notice("  a   b  "), "a b");
}

#[test]
fn the_recorder_rejects_a_report_from_a_replaced_goal() {
    let machine = std::sync::Arc::new(GoalMachine::new());
    machine.set("fix the typo", "");
    let (scope, _) = machine.delivery_scope().expect("a scope");
    let epoch = machine.continuation_token();
    let recorder = super::recorder::GoalTurnRecorder::new(machine.clone(), &scope, epoch);
    machine.set("another goal", "");
    let error = recorder
        .record_goal_report(&GoalReport {
            status: GOAL_STATUS_COMPLETE.into(),
            ..GoalReport::default()
        })
        .expect_err("a stale report");
    assert_eq!(
        error,
        "update_goal: the active goal changed during this turn — report ignored; no goal state was changed"
    );
}

#[test]
fn an_identical_repeat_is_idempotent() {
    let machine = std::sync::Arc::new(GoalMachine::new());
    machine.set("fix the typo", "");
    let (scope, _) = machine.delivery_scope().expect("a scope");
    let epoch = machine.continuation_token();
    let recorder = super::recorder::GoalTurnRecorder::new(machine.clone(), &scope, epoch);
    let report = GoalReport {
        status: "continue".into(),
        reason: "same".into(),
        next_action: "repeat".into(),
    };
    assert_eq!(
        recorder.record_goal_report(&report).expect("first report"),
        "update_goal: continue recorded for this turn."
    );
    assert_eq!(
        recorder.record_goal_report(&report).expect("repeat report"),
        "update_goal: continue already recorded for this turn (identical report)."
    );
}

#[test]
fn a_continue_may_upgrade_to_complete() {
    let machine = std::sync::Arc::new(GoalMachine::new());
    machine.set("fix the typo", "");
    let (scope, _) = machine.delivery_scope().expect("a scope");
    let epoch = machine.continuation_token();
    let recorder = super::recorder::GoalTurnRecorder::new(machine.clone(), &scope, epoch);
    recorder
        .record_goal_report(&GoalReport {
            status: "continue".into(),
            ..GoalReport::default()
        })
        .expect("continue");
    assert_eq!(
        recorder
            .record_goal_report(&GoalReport {
                status: GOAL_STATUS_COMPLETE.into(),
                ..GoalReport::default()
            })
            .expect("upgrade"),
        "update_goal: complete recorded for this turn."
    );
}

#[test]
fn a_terminal_disposition_rejects_a_conflicting_later_report() {
    let machine = std::sync::Arc::new(GoalMachine::new());
    machine.set("fix the typo", "");
    let (scope, _) = machine.delivery_scope().expect("a scope");
    let epoch = machine.continuation_token();
    let recorder = super::recorder::GoalTurnRecorder::new(machine.clone(), &scope, epoch);
    recorder
        .record_goal_report(&GoalReport {
            status: GOAL_STATUS_COMPLETE.into(),
            ..GoalReport::default()
        })
        .expect("complete");
    let error = recorder
        .record_goal_report(&GoalReport {
            status: "continue".into(),
            ..GoalReport::default()
        })
        .expect_err("a conflicting report");
    assert_eq!(
        error,
        "update_goal: this turn's disposition is already final (complete); conflicting \"continue\" report ignored"
    );
}

#[test]
fn two_different_continues_conflict() {
    let machine = std::sync::Arc::new(GoalMachine::new());
    machine.set("fix the typo", "");
    let (scope, _) = machine.delivery_scope().expect("a scope");
    let epoch = machine.continuation_token();
    let recorder = super::recorder::GoalTurnRecorder::new(machine.clone(), &scope, epoch);
    recorder
        .record_goal_report(&GoalReport {
            status: "continue".into(),
            reason: "one".into(),
            ..GoalReport::default()
        })
        .expect("first");
    let error = recorder
        .record_goal_report(&GoalReport {
            status: "continue".into(),
            reason: "two".into(),
            ..GoalReport::default()
        })
        .expect_err("a conflicting report");
    assert_eq!(
        error,
        "update_goal: conflicting reports this turn (running then continue) — the later report was ignored"
    );
}

#[test]
fn the_recorder_folds_usage_only_while_the_goal_lives() {
    let machine = std::sync::Arc::new(GoalMachine::new());
    machine.set("fix the typo", "");
    let (scope, _) = machine.delivery_scope().expect("a scope");
    let epoch = machine.continuation_token();
    let recorder = super::recorder::GoalTurnRecorder::new(machine.clone(), &scope, epoch);
    recorder.add_usage_with_requests(120, 2);
    assert_eq!(recorder.usage_tokens(), 120);
    recorder.add_work_duration(900);
    let state = machine.build_state(&[]);
    assert_eq!(state.tokens_used, 120);
    assert_eq!(state.requests_used, 2);
    assert_eq!(state.work_duration_ms, 900);
}
