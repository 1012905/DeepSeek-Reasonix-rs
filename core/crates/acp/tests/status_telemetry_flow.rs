//! Status telemetry and usage accounting (ACP-015, ACP-016).

use reasonix_acp::status::{
    ReasonixUsage, SessionRuntimeState, SessionSandboxState, SessionStatusParams,
};
use reasonix_acp::status_telemetry::{
    StatusSession, StatusTelemetry, TelemetryEvent, TurnEnd, assemble_status, clip_status_text,
    session_status, status_update, usage_update,
};
use reasonix_acp::update::SessionUpdate;
use reasonix_acp::usage::UsageTotals;
use reasonix_acp::usage_quote::{
    CostAccumulator, PersistedUsage, QuotedUsage, persist_usage, restore_usage,
};

fn tokens(prompt: i64) -> UsageTotals {
    UsageTotals {
        prompt_tokens: prompt,
        usage_source: "executor".to_owned(),
        ..Default::default()
    }
}

#[test]
fn the_turn_usage_resets_while_the_cumulative_total_survives() {
    let mut telemetry = StatusTelemetry::new();
    telemetry.on_event(TelemetryEvent::Usage(QuotedUsage::unpriced(tokens(10))));
    telemetry.begin_turn();
    assert_eq!(telemetry.snapshot().turn_usage.prompt_tokens, 0);
    assert_eq!(telemetry.snapshot().cumulative.prompt_tokens, 10);
}

#[test]
fn the_phase_follows_the_event_class() {
    let mut telemetry = StatusTelemetry::new();
    telemetry.on_event(TelemetryEvent::Phase {
        source: "planner".to_owned(),
        text: String::new(),
    });
    assert_eq!(telemetry.snapshot().phase, "planning");
    telemetry.on_event(TelemetryEvent::ApprovalRequest);
    assert_eq!(telemetry.snapshot().phase, "waiting_permission");
    telemetry.on_event(TelemetryEvent::AskRequest);
    assert_eq!(telemetry.snapshot().phase, "waiting_input");
    telemetry.on_event(TelemetryEvent::ToolDispatch);
    assert_eq!(telemetry.snapshot().phase, "implementing");
}

#[test]
fn finishing_a_turn_classifies_the_outcome() {
    let mut telemetry = StatusTelemetry::new();
    telemetry.begin_turn();
    assert_eq!(
        telemetry.finish_turn(&TurnEnd {
            error: None,
            cancelled: false,
            goal_status: String::new(),
            summary: "done".to_owned(),
        }),
        "completion"
    );
    assert_eq!(telemetry.snapshot().turn_outcome.kind, "completed");

    let mut telemetry = StatusTelemetry::new();
    telemetry.begin_turn();
    assert_eq!(
        telemetry.finish_turn(&TurnEnd {
            error: Some("boom".to_owned()),
            cancelled: false,
            goal_status: String::new(),
            summary: String::new(),
        }),
        "error"
    );
    assert_eq!(telemetry.snapshot().turn_outcome.kind, "error");
}

#[test]
fn a_blocked_goal_pauses_the_turn() {
    let mut telemetry = StatusTelemetry::new();
    telemetry.begin_turn();
    assert_eq!(
        telemetry.finish_turn(&TurnEnd {
            error: None,
            cancelled: false,
            goal_status: "blocked".to_owned(),
            summary: String::new(),
        }),
        "pause"
    );
    assert_eq!(telemetry.snapshot().turn_outcome.kind, "paused");
}

#[test]
fn the_snapshot_folds_the_session_fields_in() {
    let mut telemetry = StatusTelemetry::new();
    telemetry.begin_turn();
    let session = StatusSession {
        session_id: "s1".to_owned(),
        model: " deepseek ".to_owned(),
        effort: None,
        mode: "normal".to_owned(),
        work_mode: "light".to_owned(),
        runtime_state: SessionRuntimeState {
            planner_mode: "on".to_owned(),
            sandbox: SessionSandboxState::default(),
        },
        goal_status: "running".to_owned(),
        goal_objective: "ship it".to_owned(),
        goal_runtime: None,
    };
    let status = assemble_status(&session, &telemetry);
    assert_eq!(status.schema_version, 1);
    assert_eq!(status.model, "deepseek");
    assert_eq!(status.effort, "auto");
    assert_eq!(status.work_mode, "economy");
    assert_eq!(status.planner_mode, "off");
    assert_eq!(status.goal.status, "running");
    assert_eq!(status.goal.objective.as_deref(), Some("ship it"));
    assert_eq!(status.state, "running");
    assert_eq!(status.usage.cumulative.prompt_tokens, 0);
}

#[test]
fn the_status_update_carries_the_sequence_and_the_event_name() {
    let mut telemetry = StatusTelemetry::new();
    telemetry.begin_turn();
    let session = StatusSession {
        session_id: "s1".to_owned(),
        ..Default::default()
    };
    let status = assemble_status(&session, &telemetry);
    let update = status_update("phase", &status);
    assert_eq!(update.schema_version, 1);
    assert_eq!(update.event, "phase");
    assert_eq!(update.session_id, "s1");
    assert_eq!(update.sequence, status.sequence);
}

#[test]
fn an_unknown_session_is_refused_with_the_frozen_message() {
    let sessions = |_: &str| None;
    let err = session_status(
        &SessionStatusParams {
            session_id: "s9".to_owned(),
        },
        &sessions,
    )
    .unwrap_err();
    assert_eq!(
        err.message,
        "_reasonix.io/session/status: unknown session s9"
    );
}

#[test]
fn an_interrupted_turn_restores_as_recovery_paused() {
    let mut telemetry = StatusTelemetry::new();
    telemetry.begin_turn();
    let saved = telemetry.persisted();
    let restored = StatusTelemetry::restore(&saved);
    assert_eq!(restored.snapshot().phase, "recovery_paused");
    assert_eq!(restored.snapshot().turn_outcome.kind, "paused");
}

#[test]
fn the_status_text_is_clipped_to_its_budget() {
    let long = "x".repeat(20);
    assert_eq!(clip_status_text(&long, 10).len(), 10);
    assert_eq!(clip_status_text("  padded  ", 100), "padded");
}

#[test]
fn priced_events_accumulate_the_cost_and_the_currency() {
    let mut accumulator = CostAccumulator::new();
    accumulator.add(&QuotedUsage::priced(tokens(10), "0.25", "USD", true));
    accumulator.add(&QuotedUsage::priced(tokens(5), "0.10", "USD", true));
    let wire = accumulator.wire();
    assert_eq!(wire.prompt_tokens, 15);
    assert_eq!(wire.estimated_cost, Some(0.35));
    assert_eq!(wire.currency.as_deref(), Some("USD"));
    assert_eq!(wire.cost_complete, Some(true));
}

#[test]
fn an_unpriced_event_withholds_the_cost() {
    let mut accumulator = CostAccumulator::new();
    accumulator.add(&QuotedUsage::priced(tokens(10), "0.25", "USD", true));
    accumulator.add(&QuotedUsage::unpriced(tokens(1)));
    let wire = accumulator.wire();
    assert_eq!(wire.estimated_cost, None);
    assert_eq!(wire.cost_complete, None);
}

#[test]
fn the_persisted_usage_round_trips() {
    let mut accumulator = CostAccumulator::new();
    accumulator.add(&QuotedUsage::priced(tokens(10), "0.25", "USD", true));
    let saved = persist_usage(&accumulator);
    let restored = restore_usage(&saved);
    assert_eq!(restored.tokens.prompt_tokens, 10);
    assert_eq!(restored.amount, "0.25");
    assert_eq!(restored.currency, "USD");
    assert!(restored.complete);
}

#[test]
fn a_persisted_usage_without_a_price_carries_no_completeness_flag() {
    let mut accumulator = CostAccumulator::new();
    accumulator.add(&QuotedUsage::unpriced(tokens(1)));
    let saved: PersistedUsage = persist_usage(&accumulator);
    assert_eq!(saved.cost_complete, None);
    assert_eq!(saved.priced_events, 0);
}

#[test]
fn the_finished_turn_publishes_a_usage_update() {
    let cumulative = ReasonixUsage {
        estimated_cost: Some(0.5),
        currency: Some("USD".to_owned()),
        ..Default::default()
    };
    let SessionUpdate::Usage { used, size, cost } = usage_update(1200, 8000, &cumulative).unwrap()
    else {
        panic!("usage update")
    };
    assert_eq!(used, 1200);
    assert_eq!(size, 8000);
    assert_eq!(cost.unwrap().currency, "USD");
    assert!(usage_update(1200, 0, &cumulative).is_none());
}
