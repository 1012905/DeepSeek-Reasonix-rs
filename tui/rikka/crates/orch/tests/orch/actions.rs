//! send / respond / interrupt：投递档位、策略开关与效果回执

use serde_json::json;
use tui_model::{CapabilitySet, PromptDelivery, RequestId, RequestKind, SessionId, TurnId, caps};
use tui_orch::{
    EffectOutcome, FailureCode, OrchCore, OrchEffect, OrchFailure, OrchPolicy, OrchRequest,
    OrchResponse, RespondAction, SendMode, SessionState,
};

use crate::support::{
    Fake, caller, form_request, full_caps, policy, request, send_mode, spawn_directory, user,
};

fn delivery(effect: &OrchEffect) -> PromptDelivery {
    match effect {
        OrchEffect::Prompt { delivery, .. } => *delivery,
        other => panic!("{other:?}"),
    }
}

#[test]
fn send_modes_pick_the_delivery() {
    for (state, mode, expected) in [
        (
            SessionState::Running,
            SendMode::Auto,
            PromptDelivery::FollowUp,
        ),
        (SessionState::Idle, SendMode::Auto, PromptDelivery::Steer),
        (
            SessionState::Running,
            SendMode::Queue,
            PromptDelivery::FollowUp,
        ),
        (
            SessionState::Running,
            SendMode::Steer,
            PromptDelivery::Steer,
        ),
        (
            SessionState::Running,
            SendMode::Restart,
            PromptDelivery::Interrupt,
        ),
    ] {
        let mut read = Fake::new(full_caps()).with_session("s-1");
        read.set_state("s-1", state);
        let mut core = OrchCore::new(policy());
        let output = core.handle(&user(), send_mode("s-1", "hi", mode), &read);
        assert!(
            matches!(output.response, Ok(OrchResponse::Accepted)),
            "{mode:?}: {:?}",
            output.response
        );
        assert_eq!(delivery(&output.effects[0]), expected, "{state:?} {mode:?}");
    }
}

#[test]
fn prompt_accepted_becomes_the_sent_turn() {
    let read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());
    let output = core.handle(&user(), send_mode("s-1", "hi", SendMode::Queue), &read);
    let prompt = output.effects[0].clone();

    let output = core.on_effect_result(
        &prompt,
        EffectOutcome::PromptAccepted {
            turn: TurnId::new("t-9"),
        },
        &read,
    );
    match output.response.unwrap() {
        OrchResponse::Sent { session, turn } => {
            assert_eq!(session.as_str(), "s-1");
            assert_eq!(turn.as_str(), "t-9");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn queued_send_needs_the_delivery_capability() {
    let capabilities = CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND)
        .with(caps::SESSIONS_CREATE)
        .with_hard_deps();
    let read = Fake::new(capabilities).with_session("s-1");
    let mut core = OrchCore::new(policy());
    let output = core.handle(&user(), send_mode("s-1", "hi", SendMode::Queue), &read);
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::QueueUnsupported,
            ..
        })
    ));
}

#[test]
fn prompt_failure_is_returned_to_the_sender() {
    let read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());
    let output = core.handle(&user(), send_mode("s-1", "hi", SendMode::Queue), &read);
    let prompt = output.effects[0].clone();

    let output = core.on_effect_result(
        &prompt,
        EffectOutcome::Failed {
            failure: OrchFailure::new(FailureCode::PromptFailed, "adapter said no"),
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::PromptFailed,
            ..
        })
    ));
}

#[test]
fn approvals_and_questions_are_gated_separately() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    read.add_pending("s-1", request("r-1", RequestKind::Approval), false);
    read.add_pending("s-1", request("r-2", RequestKind::Question), false);

    let mut core = OrchCore::new(policy());
    let output = core.handle(
        &user(),
        OrchRequest::Respond {
            session: SessionId::new("s-1"),
            request: RequestId::new("r-1"),
            action: RespondAction::Answer(json!({"option": "allow"})),
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::ApprovalDenied,
            ..
        })
    ));

    let allowed = OrchPolicy {
        respond_approvals: true,
        ..OrchPolicy::default()
    };
    let mut core = OrchCore::new(allowed);
    let output = core.handle(
        &user(),
        OrchRequest::Respond {
            session: SessionId::new("s-1"),
            request: RequestId::new("r-1"),
            action: RespondAction::Answer(json!({"option": "allow"})),
        },
        &read,
    );
    assert!(matches!(output.response, Ok(OrchResponse::Accepted)));
    assert!(matches!(
        &output.effects[0],
        OrchEffect::Respond { value: Some(_), .. }
    ));

    let output = core.handle(
        &user(),
        OrchRequest::Respond {
            session: SessionId::new("s-1"),
            request: RequestId::new("r-2"),
            action: RespondAction::Dismiss,
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::QuestionDenied,
            ..
        })
    ));

    let both = OrchPolicy {
        respond_approvals: true,
        respond_questions: true,
        ..OrchPolicy::default()
    };
    let mut core = OrchCore::new(both);
    let output = core.handle(
        &user(),
        OrchRequest::Respond {
            session: SessionId::new("s-1"),
            request: RequestId::new("r-2"),
            action: RespondAction::Dismiss,
        },
        &read,
    );
    assert!(matches!(output.response, Ok(OrchResponse::Accepted)));
    assert!(matches!(
        &output.effects[0],
        OrchEffect::Respond { value: None, .. }
    ));

    let output = core.on_effect_result(&output.effects[0], EffectOutcome::Done, &read);
    assert!(matches!(output.response, Ok(OrchResponse::Responded)));
}

#[test]
fn respond_needs_the_request_kind_capability() {
    let capabilities = CapabilitySet::new().with_hard_deps();
    let mut read = Fake::new(capabilities).with_session("s-1");
    read.add_pending("s-1", request("r-1", RequestKind::Approval), false);
    let allowed = OrchPolicy {
        respond_approvals: true,
        ..OrchPolicy::default()
    };
    let mut core = OrchCore::new(allowed);

    let output = core.handle(
        &user(),
        OrchRequest::Respond {
            session: SessionId::new("s-1"),
            request: RequestId::new("r-1"),
            action: RespondAction::Answer(json!({"option": "allow"})),
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::AdapterUnsupported,
            ..
        })
    ));
}

#[test]
fn respond_rejects_unknown_busy_and_invalid_requests() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    read.add_pending("s-1", form_request("form"), true);
    let allowed = OrchPolicy {
        respond_questions: true,
        ..OrchPolicy::default()
    };
    let mut core = OrchCore::new(allowed);

    let output = core.handle(
        &user(),
        OrchRequest::Respond {
            session: SessionId::new("s-1"),
            request: RequestId::new("missing"),
            action: RespondAction::Dismiss,
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::RequestUnknown,
            ..
        })
    ));

    let output = core.handle(
        &user(),
        OrchRequest::Respond {
            session: SessionId::new("s-1"),
            request: RequestId::new("form"),
            action: RespondAction::Dismiss,
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::RequestBusy,
            ..
        })
    ));

    let mut read = Fake::new(full_caps()).with_session("s-1");
    read.add_pending("s-1", form_request("form"), false);
    let output = core.handle(
        &user(),
        OrchRequest::Respond {
            session: SessionId::new("s-1"),
            request: RequestId::new("form"),
            action: RespondAction::Answer(json!({})),
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::InvalidValue,
            ..
        })
    ));
}

#[test]
fn interrupt_children_before_the_session_itself() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "do it");

    let output = core.handle(
        &caller("parent"),
        OrchRequest::Interrupt {
            session: SessionId::new("parent"),
            keep_queue: true,
            with_children: true,
        },
        &read,
    );
    assert!(matches!(output.response, Ok(OrchResponse::Accepted)));
    let targets: Vec<&str> = output
        .effects
        .iter()
        .map(|effect| match effect {
            OrchEffect::Interrupt {
                session,
                keep_queue,
            } => {
                assert!(*keep_queue);
                session.as_str()
            }
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(targets, ["child", "parent"]);

    let output = core.on_effect_result(&output.effects[1], EffectOutcome::Done, &read);
    assert!(matches!(output.response, Ok(OrchResponse::Interrupted)));
}

#[test]
fn keep_queue_needs_the_capability() {
    let capabilities = CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND)
        .with(caps::SESSIONS_INTERRUPT)
        .with_hard_deps();
    let read = Fake::new(capabilities).with_session("s-1");
    let mut core = OrchCore::new(policy());
    let output = core.handle(
        &user(),
        OrchRequest::Interrupt {
            session: SessionId::new("s-1"),
            keep_queue: true,
            with_children: false,
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(OrchFailure {
            code: FailureCode::KeepQueueUnsupported,
            ..
        })
    ));
}
