//! 回合控制：审批/超时、question/plan、流控暂停、打断、排队投递与压缩

use std::time::Duration;

use serde_json::{Value, json};
use tui_model::{
    AdapterEvent, CompactionStatus, ContentBlock, ErrorCode, PromptDelivery, RequestCancelReason,
    RequestId, RequestKind, SessionStatus, TurnId, caps,
};
use tui_protocol::{
    AttachHistory, FlowPauseParams, FlowResumeParams, PromptParams, PromptResult,
    SessionAttachParams, SessionCompactParams, SessionInterruptParams, UiDismissParams,
    UiResponseParams, error_code, method,
};

use crate::client::{Client, create};

#[test]
fn dismissing_a_request_cancels_it_without_an_answer() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-dismiss");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-dismiss",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "approve now".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    let request =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::Request { .. }));
    let request_id = match &request.event {
        AdapterEvent::Request { request, .. } => request.id.clone(),
        _ => unreachable!(),
    };

    client
        .call(
            "dismiss-1",
            method::UI_DISMISS,
            &UiDismissParams {
                session: session.session.clone(),
                request: request_id,
            },
        )
        .expect("ui.dismiss");

    let cancelled =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::RequestCancelled { .. }));
    let (cancel_request, reason) = match &cancelled.event {
        AdapterEvent::RequestCancelled {
            request, reason, ..
        } => (request.clone(), *reason),
        _ => unreachable!(),
    };
    assert_eq!(cancel_request, RequestId::new("r-1"));
    assert_eq!(reason, RequestCancelReason::Dismissed);
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));
}

#[test]
fn approval_response_and_timeout_cancellation() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-approval");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-approval",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "approve now".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    let request =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::Request { .. }));
    let (request_id, expires) = match &request.event {
        AdapterEvent::Request { request, .. } => (request.id.clone(), request.expires_at_ms),
        _ => unreachable!(),
    };
    assert!(expires.is_some(), "approval request must expire");
    assert!(matches!(
        &request.event,
        AdapterEvent::Request { request, .. } if request.kind == RequestKind::Approval
    ));
    let request_kind = match &request.event {
        AdapterEvent::Request { request, .. } => request.kind,
        _ => unreachable!(),
    };
    assert_eq!(request_kind, RequestKind::Approval);

    client
        .call(
            "response-1",
            method::UI_RESPONSE,
            &UiResponseParams {
                session: session.session.clone(),
                request: request_id,
                value: json!({"decision": "allow"}),
            },
        )
        .expect("ui.response");

    let resolved =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::RequestResolved { .. }));
    let (resolved_request, resolved_value) = match resolved.event {
        AdapterEvent::RequestResolved { request, value, .. } => (request, value),
        _ => unreachable!(),
    };
    assert_eq!(resolved_request, RequestId::new("r-1"));
    assert_eq!(resolved_value["decision"], "allow");
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::Notice { .. }));
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));

    let page: AttachHistory = serde_json::from_value(
        client
            .call(
                "attach-resolved",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: session.session.clone(),
                    cursor: Some("0".to_owned()),
                    limit: Some(500),
                    mcp: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert!(page.events.iter().any(|event| matches!(
        &event.event,
        AdapterEvent::RequestResolved { request, .. } if request == &RequestId::new("r-1")
    )));

    let second = create(&mut client, "create-timeout");
    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-timeout",
                method::PROMPT,
                &PromptParams {
                    session: second.session.clone(),
                    text: "approve-timeout".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::Request { .. }));
    let cancelled =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::RequestCancelled { .. }));
    let reason = match cancelled.event {
        AdapterEvent::RequestCancelled { reason, .. } => reason,
        _ => unreachable!(),
    };
    assert_eq!(reason, RequestCancelReason::Timeout);
    let failed =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnFailed { .. }));
    let code = match failed.event {
        AdapterEvent::TurnFailed { error, .. } => error.code,
        _ => unreachable!(),
    };
    assert_eq!(code, ErrorCode::Cancelled);
    client.shutdown();
}

#[test]
fn flow_pause_blocks_content_and_resume_completes() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-flow");

    client
        .call(
            "pause",
            method::FLOW_PAUSE,
            &FlowPauseParams {
                session: session.session.clone(),
            },
        )
        .expect("flow.pause");
    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-flow",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "slow".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnStarted { .. }));
    client.assert_no_event(
        |event| matches!(event.event, AdapterEvent::ContentDelta { .. }),
        Duration::from_millis(150),
    );

    client
        .call(
            "resume",
            method::FLOW_RESUME,
            &FlowResumeParams {
                session: session.session.clone(),
            },
        )
        .expect("flow.resume");
    let first =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::ContentDelta { .. }));
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));
    assert!(first.seq.is_some(), "content delta must carry seq");
    client.shutdown();
}

#[test]
fn interrupt_stops_the_running_turn() {
    let mut client = Client::spawn("full", &["--chunk-delay-ms", "20"]);
    client.initialize();
    let session = create(&mut client, "create-interrupt");
    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-interrupt",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "interrupt".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    client.wait_for_event(|event| matches!(event.event, AdapterEvent::ContentDelta { .. }));
    let _ = client.call(
        "interrupt-1",
        method::SESSION_INTERRUPT,
        &SessionInterruptParams {
            session: session.session.clone(),
            keep_queue: false,
        },
    );
    let failed =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnFailed { .. }));
    let (code, turn) = match failed.event {
        AdapterEvent::TurnFailed { error, turn, .. } => (error.code, turn),
        _ => unreachable!(),
    };
    assert_eq!(code, ErrorCode::Cancelled);
    assert_eq!(turn, TurnId::new("t-1"));
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionUpdated { meta } if meta.status == SessionStatus::Idle
        )
    });
    client.assert_no_event(
        |event| matches!(event.event, AdapterEvent::TurnCompleted { .. }),
        Duration::from_millis(100),
    );
    client.shutdown();
}

#[test]
fn interrupt_with_keep_queue_continues_the_follow_up() {
    let mut client = Client::spawn("full", &["--chunk-delay-ms", "20"]);
    let init = client.initialize();
    assert!(
        init.capabilities
            .contains(caps::SESSIONS_INTERRUPT_KEEP_QUEUE)
    );
    let session = create(&mut client, "create-interrupt-keep");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-active",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "slow".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    client.wait_for_event(|event| {
        matches!(&event.event, AdapterEvent::TurnStarted { turn, .. } if turn == &TurnId::new("t-1"))
    });
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::ContentDelta { .. }));

    let queued: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-queued",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "after".to_owned(),
                    delivery: PromptDelivery::FollowUp,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    let _ = client.call(
        "interrupt-keep",
        method::SESSION_INTERRUPT,
        &SessionInterruptParams {
            session: session.session.clone(),
            keep_queue: true,
        },
    );
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::TurnFailed { error, turn, .. }
                if error.code == ErrorCode::Cancelled && turn == &TurnId::new("t-1")
        )
    });
    client.wait_for_event(|event| {
        matches!(&event.event, AdapterEvent::TurnStarted { turn, .. } if turn == &queued.turn)
    });
    client.wait_for_event(|event| {
        matches!(&event.event, AdapterEvent::TurnCompleted { turn, .. } if turn == &queued.turn)
    });
    client.shutdown();
}

#[test]
fn interrupt_without_keep_queue_drops_the_follow_up() {
    let mut client = Client::spawn("full", &["--chunk-delay-ms", "20"]);
    client.initialize();
    let session = create(&mut client, "create-interrupt-clear");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-active",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "slow".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    client.wait_for_event(|event| {
        matches!(&event.event, AdapterEvent::TurnStarted { turn, .. } if turn == &TurnId::new("t-1"))
    });
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::ContentDelta { .. }));

    let queued: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-queued",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "after".to_owned(),
                    delivery: PromptDelivery::FollowUp,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    let _ = client.call(
        "interrupt-clear",
        method::SESSION_INTERRUPT,
        &SessionInterruptParams {
            session: session.session.clone(),
            keep_queue: false,
        },
    );
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::TurnFailed { error, turn, .. }
                if error.code == ErrorCode::Cancelled && turn == &TurnId::new("t-1")
        )
    });
    client.assert_no_event(
        |event| matches!(&event.event, AdapterEvent::TurnStarted { turn, .. } if turn == &queued.turn),
        Duration::from_millis(150),
    );
    client.shutdown();
}

#[test]
fn question_and_plan_requests() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-qa");

    for (text, expected) in [
        ("question please", RequestKind::Question),
        ("plan please", RequestKind::PlanReview),
    ] {
        let _: PromptResult = serde_json::from_value(
            client
                .call(
                    "prompt-kind",
                    method::PROMPT,
                    &PromptParams {
                        session: session.session.clone(),
                        text: text.to_owned(),
                        delivery: PromptDelivery::Steer,
                        attachments: Vec::new(),
                    },
                )
                .unwrap(),
        )
        .unwrap();
        let request =
            client.wait_for_event(|event| matches!(event.event, AdapterEvent::Request { .. }));
        let (request_id, kind) = match request.event {
            AdapterEvent::Request { request, .. } => (request.id, request.kind),
            _ => unreachable!(),
        };
        assert_eq!(kind, expected);
        client
            .call(
                "response-kind",
                method::UI_RESPONSE,
                &UiResponseParams {
                    session: session.session.clone(),
                    request: request_id,
                    value: json!({"decision": "approve"}),
                },
            )
            .expect("ui.response");
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));
    }
    client.shutdown();
}

#[test]
fn queued_prompt_runs_as_the_turn_after_the_active_one() {
    let mut client = Client::spawn("full", &["--chunk-delay-ms", "10"]);
    client.initialize();
    let session = create(&mut client, "create-queued");
    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-slow",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "slow".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let started =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnStarted { .. }));
    let active = match started.event {
        AdapterEvent::TurnStarted { turn, .. } => turn,
        _ => unreachable!(),
    };
    let queued: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-queued",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "queued".to_owned(),
                    delivery: PromptDelivery::FollowUp,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert_ne!(queued.turn, active, "排队项属于下一个回合，不并入当前回合");
    client.assert_no_event(
        |event| matches!(&event.event, AdapterEvent::UserMessage { text, .. } if text == "queued"),
        std::time::Duration::from_millis(50),
    );
    client.wait_for_event(|event| {
        matches!(&event.event, AdapterEvent::TurnStarted { turn, .. } if turn == &queued.turn)
    });
    let message = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::UserMessage { turn, text, delivery, .. }
                if turn == &queued.turn && text == "queued" && *delivery == PromptDelivery::FollowUp
        )
    });
    assert!(message.seq.is_some());
    client.shutdown();
}

#[test]
fn interrupt_keeps_the_queued_prompt_for_a_later_turn() {
    let mut client = Client::spawn("full", &["--chunk-delay-ms", "20"]);
    client.initialize();
    let session = create(&mut client, "create-interrupt");
    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-slow",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "slow".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let started =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnStarted { .. }));
    let active = match started.event {
        AdapterEvent::TurnStarted { turn, .. } => turn,
        _ => unreachable!(),
    };
    let queued: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-queued",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "queued".to_owned(),
                    delivery: PromptDelivery::FollowUp,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let next: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-interrupt",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "next".to_owned(),
                    delivery: PromptDelivery::Interrupt,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert_ne!(next.turn, active);
    client.wait_for_event(
        |event| matches!(&event.event, AdapterEvent::TurnFailed { turn, .. } if turn == &active),
    );
    client.wait_for_event(
        |event| matches!(&event.event, AdapterEvent::TurnStarted { turn, .. } if turn == &next.turn),
    );
    // 打断只停当前执行，排队项仍然在之后开自己的回合
    client.wait_for_event(
        |event| matches!(&event.event, AdapterEvent::TurnStarted { turn, .. } if turn == &queued.turn),
    );
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::UserMessage { turn, text, delivery, .. }
                if turn == &queued.turn && text == "queued" && *delivery == PromptDelivery::FollowUp
        )
    });
    client.shutdown();
}

#[test]
fn compact_reports_running_then_completed() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-compact");

    let result = client
        .call(
            "compact-1",
            method::SESSION_COMPACT,
            &SessionCompactParams {
                session: session.session.clone(),
                delivery: PromptDelivery::Steer,
            },
        )
        .expect("session.compact");
    assert_eq!(result, Value::Null, "压缩应答只是 null，进度走事件");

    let started = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::Compaction { compaction, .. }
                if compaction.status == CompactionStatus::Running
        )
    });
    let done = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::Compaction { compaction, .. }
                if compaction.status == CompactionStatus::Completed
        )
    });
    let (started_id, done_id, summary, after) = match (&started.event, &done.event) {
        (
            AdapterEvent::Compaction {
                compaction: started,
                ..
            },
            AdapterEvent::Compaction {
                compaction: done, ..
            },
        ) => (
            started.id.clone(),
            done.id.clone(),
            done.summary.clone(),
            done.tokens_after,
        ),
        _ => unreachable!(),
    };
    assert_eq!(started_id, done_id, "同一 id 的两帧在正文里归成一条");
    assert!(summary.is_some_and(|text| !text.is_empty()));
    assert_eq!(after, Some(6_400));

    // 能力缺失时明确报错，不伪造 no-op
    let mut core = Client::spawn("core", &[]);
    core.initialize();
    let core_session = create(&mut core, "create-compact-core");
    let error = core
        .call(
            "compact-core",
            method::SESSION_COMPACT,
            &SessionCompactParams {
                session: core_session.session.clone(),
                delivery: PromptDelivery::Steer,
            },
        )
        .expect_err("core profile does not compact");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    core.shutdown();
    client.shutdown();
}

/// 轨迹脚本给出固定时间线：信封带时刻、单调，工具段夹在两段文字之间
#[test]
fn the_trajectory_script_walks_a_fixed_timeline() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-trajectory");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-trajectory",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "trajectory 演示".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    let events = client.collect_events(Duration::from_millis(800));
    let stamps: Vec<u64> = events.iter().filter_map(|event| event.at_ms).collect();
    assert_eq!(stamps.len(), events.len(), "每个信封都要带 at_ms");
    assert!(
        stamps.windows(2).all(|pair| pair[0] <= pair[1]),
        "时刻不能倒退: {stamps:?}"
    );

    let call = events
        .iter()
        .find(|event| {
            matches!(
                &event.event,
                AdapterEvent::ContentDelta {
                    block: ContentBlock::ToolCall { .. },
                    ..
                }
            )
        })
        .expect("脚本要有工具调用");
    let result = events
        .iter()
        .find(|event| {
            matches!(
                &event.event,
                AdapterEvent::ContentDelta {
                    block: ContentBlock::ToolResult { .. },
                    ..
                }
            )
        })
        .expect("脚本要有工具结果");
    let start = call.at_ms.expect("调用时刻");
    let end = result.at_ms.expect("结果时刻");
    assert!(end - start >= 2_000, "工具段要有可画的时长: {start}..{end}");

    // 系统提示词随会话创建到达，轨迹脚本再注入两段来源不同的上下文
    assert!(
        events
            .iter()
            .any(|event| matches!(event.event, AdapterEvent::SystemPrompt { .. })),
        "创建会话要给系统提示词"
    );
    let sources: Vec<&str> = events
        .iter()
        .filter_map(|event| match &event.event {
            AdapterEvent::ContentDelta {
                block: ContentBlock::Context { source, .. },
                ..
            } => Some(source.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        sources,
        ["system_reminder", "workspace"],
        "两段上下文按序到达"
    );
}
