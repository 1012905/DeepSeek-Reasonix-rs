//! observe：状态镜像、关键事件与清理

use tui_model::{ErrorCode, SessionId};
use tui_orch::{LastOutcome, OrchCore, OrchEvent, OrchRequest, OrchResponse, Scope, SessionState};

use crate::support::{
    Fake, caller, created, directory_spawn, effect, full_caps, meta, policy, removed, request,
    request_pending, request_resolved, spawn_directory, turn_completed, turn_failed, updated, user,
};

#[test]
fn state_changes_are_reported_only_when_the_snapshot_moves() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());

    let output = core.observe(&created("s-1"), &read);
    assert!(!has_state_change(&output), "首次观察不用报变化");

    read.set_state("s-1", SessionState::Running);
    let output = core.observe(&updated("s-1"), &read);
    assert!(has_state_change(&output));

    let output = core.observe(&updated("s-1"), &read);
    assert!(!has_state_change(&output));

    read.set_last_outcome("s-1", LastOutcome::Completed);
    let output = core.observe(&turn_completed("s-1", "t-1"), &read);
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::StateChanged {
            last_outcome: Some(LastOutcome::Completed),
            ..
        }
    )));
}

#[test]
fn failed_turns_carry_the_cancelled_flag() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    read.set_last_outcome("s-1", LastOutcome::Cancelled);
    let mut core = OrchCore::new(policy());
    core.observe(&created("s-1"), &read);

    let output = core.observe(&turn_failed("s-1", "t-1", ErrorCode::Cancelled), &read);
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::TurnFailed {
            cancelled: true,
            error: ErrorCode::Cancelled,
            ..
        }
    )));
}

#[test]
fn request_events_are_mirrored() {
    let read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());

    let output = core.observe(
        &request_pending("s-1", request("r-1", tui_model::RequestKind::Approval)),
        &read,
    );
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::RequestPending { request, .. } if request.as_str() == "r-1"
    )));

    let output = core.observe(&request_resolved("s-1", "r-1"), &read);
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::RequestResolved { request, .. } if request.as_str() == "r-1"
    )));
}

#[test]
fn removing_a_session_clears_the_frontend_scope() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());
    core.observe(&created("s-1"), &read);

    read.remove("s-1");
    core.observe(&removed("s-1"), &read);

    let rows = match core
        .handle(
            &user(),
            OrchRequest::List {
                scope: Scope::Frontend,
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Sessions(rows) => rows,
        other => panic!("{other:?}"),
    };
    assert!(rows.is_empty());
}

#[test]
fn a_session_removed_mid_spawn_fails_the_spawn() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    let output = core.handle(
        &caller("parent"),
        OrchRequest::Spawn(directory_spawn("x")),
        &read,
    );
    let create = effect(&output.effects, |effect| {
        matches!(effect, tui_orch::OrchEffect::CreateSession { .. })
    });
    read.add("child");
    core.on_effect_result(
        &create,
        tui_orch::EffectOutcome::SessionCreated {
            meta: meta("child"),
        },
        &read,
    );

    read.remove("child");
    let output = core.observe(&removed("child"), &read);
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::SpawnFailed { session: Some(session), .. } if session.as_str() == "child"
    )));
}

#[test]
fn spawned_children_are_visible_to_the_frontend() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "x");
    // 真实接线里 app 会把 `session_created` 转给核心；这里补上观察
    core.observe(&created("child"), &read);

    let rows = match core
        .handle(
            &caller("parent"),
            OrchRequest::List {
                scope: Scope::Frontend,
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Sessions(rows) => rows,
        other => panic!("{other:?}"),
    };
    assert!(
        rows.iter()
            .any(|row| row.session == SessionId::new("child"))
    );
}

fn has_state_change(output: &tui_orch::OrchOutput) -> bool {
    output
        .events
        .iter()
        .any(|event| matches!(event, OrchEvent::StateChanged { .. }))
}
