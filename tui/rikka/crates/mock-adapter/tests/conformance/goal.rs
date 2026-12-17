//! goal 契约：四个方法只表达意图，状态整份由 `goal` 事件回传

use serde_json::json;
use tui_model::{
    AdapterEvent, ContentBlock, GoalPhase, GoalProgress, GoalState, PromptDelivery, SOURCE_GOAL,
    caps,
};
use tui_protocol::{
    AttachHistory, GoalClearParams, GoalPauseParams, GoalResumeParams, GoalSetParams, PromptParams,
    PromptResult, SessionAttachParams, error_code, method,
};

use crate::client::{Client, create};

fn goal_of(event: &AdapterEvent) -> Option<&Option<GoalState>> {
    match event {
        AdapterEvent::Goal { goal, .. } => Some(goal),
        _ => None,
    }
}

#[test]
fn full_profile_declares_the_whole_goal_ladder() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    for capability in [caps::GOAL_STATE, caps::GOAL_CONTROL, caps::GOAL_BUDGET] {
        assert!(init.capabilities.contains(capability), "{capability}");
    }
    // core 档一条都不声明：芯片与 /goal 在最小会话里不该出现
    let mut core = Client::spawn("core", &[]);
    let init = core.initialize();
    assert!(!init.capabilities.contains(caps::GOAL_STATE));
    client.shutdown();
    core.shutdown();
}

#[test]
fn set_pause_resume_clear_walk_the_phases() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-goal");

    let created = client
        .call(
            "goal-set",
            method::GOAL_SET,
            &GoalSetParams {
                session: session.session.clone(),
                objective: "把 goal 契约收掉".to_owned(),
                token_budget: None,
            },
        )
        .expect("goal.set");
    assert_eq!(created, json!(null));

    let event = client.wait_for_event(|event| {
        matches!(goal_of(&event.event), Some(Some(goal)) if goal.phase == GoalPhase::Active)
    });
    let Some(Some(goal)) = goal_of(&event.event) else {
        panic!("expected a goal snapshot");
    };
    assert_eq!(goal.objective, "把 goal 契约收掉");
    assert_eq!(
        goal.progress,
        Some(GoalProgress::Rounds {
            started: 0,
            max: Some(50)
        })
    );
    let goal_id = goal.id.clone();

    let _ = client
        .call(
            "goal-pause",
            method::GOAL_PAUSE,
            &GoalPauseParams {
                session: session.session.clone(),
            },
        )
        .expect("goal.pause");
    let event = client.wait_for_event(|event| {
        matches!(goal_of(&event.event), Some(Some(goal)) if goal.phase == GoalPhase::Paused)
    });
    let Some(Some(paused)) = goal_of(&event.event) else {
        panic!("expected a paused snapshot");
    };
    assert_eq!(paused.id, goal_id, "阶段切换不换 id");
    assert!(paused.reason.is_some());

    // 已经暂停的目标再暂停一次是语义拒绝，不是协议错误
    let error = client
        .call(
            "goal-pause-again",
            method::GOAL_PAUSE,
            &GoalPauseParams {
                session: session.session.clone(),
            },
        )
        .expect_err("double pause");
    assert_eq!(error.code, error_code::BUSINESS_ERROR);

    let _ = client
        .call(
            "goal-resume",
            method::GOAL_RESUME,
            &GoalResumeParams {
                session: session.session.clone(),
            },
        )
        .expect("goal.resume");
    let event = client.wait_for_event(|event| {
        matches!(goal_of(&event.event), Some(Some(goal)) if goal.phase == GoalPhase::Active)
    });
    let Some(Some(resumed)) = goal_of(&event.event) else {
        panic!("expected an active snapshot");
    };
    assert_eq!(
        resumed.progress,
        Some(GoalProgress::Rounds {
            started: 1,
            max: Some(50)
        }),
        "恢复后的续跑算新一轮预算"
    );
    assert!(resumed.reason.is_none(), "恢复清掉暂停原因");

    // 预算形态：带了 token_budget 就换成 Budget 进度
    let _ = client
        .call(
            "goal-budget",
            method::GOAL_SET,
            &GoalSetParams {
                session: session.session.clone(),
                objective: "在 50k 内收掉".to_owned(),
                token_budget: Some(50_000),
            },
        )
        .expect("goal.set with budget");
    let event = client.wait_for_event(|event| {
        matches!(goal_of(&event.event), Some(Some(goal)) if goal.progress.is_some_and(|progress| matches!(progress, GoalProgress::Budget { .. })))
    });
    let Some(Some(budgeted)) = goal_of(&event.event) else {
        panic!("expected a budgeted snapshot");
    };
    assert_eq!(
        budgeted.progress,
        Some(GoalProgress::Budget {
            tokens_used: 0,
            token_budget: Some(50_000),
            time_used_s: Some(0)
        })
    );
    assert_ne!(budgeted.id, goal_id, "替换目标换新 id");

    let _ = client
        .call(
            "goal-clear",
            method::GOAL_CLEAR,
            &GoalClearParams {
                session: session.session.clone(),
            },
        )
        .expect("goal.clear");
    let event = client.wait_for_event(|event| matches!(goal_of(&event.event), Some(None)));
    let Some(None) = goal_of(&event.event) else {
        panic!("expected an empty snapshot");
    };

    let error = client
        .call(
            "goal-clear-again",
            method::GOAL_CLEAR,
            &GoalClearParams {
                session: session.session.clone(),
            },
        )
        .expect_err("double clear");
    assert_eq!(error.code, error_code::BUSINESS_ERROR);

    // 空目标按参数错误拒绝，前端只展示 message
    let error = client
        .call(
            "goal-empty",
            method::GOAL_SET,
            &GoalSetParams {
                session: session.session,
                objective: "  ".to_owned(),
                token_budget: None,
            },
        )
        .expect_err("empty objective");
    assert_eq!(error.code, error_code::INVALID_PARAMS);

    client.shutdown();
}

#[test]
fn goal_control_hides_behind_its_capability() {
    let mut client = Client::spawn("full", &["--disable", "goal.control"]);
    let init = client.initialize();
    assert!(init.capabilities.contains(caps::GOAL_STATE));
    assert!(!init.capabilities.contains(caps::GOAL_CONTROL));

    let session = create(&mut client, "create-readonly");
    let error = client
        .call(
            "goal-set-denied",
            method::GOAL_SET,
            &GoalSetParams {
                session: session.session,
                objective: "没有控制能力".to_owned(),
                token_budget: None,
            },
        )
        .expect_err("goal.set without control");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    client.shutdown();
}

#[test]
fn budget_requires_its_own_capability() {
    let mut client = Client::spawn("full", &["--disable", "goal.budget"]);
    client.initialize();
    let session = create(&mut client, "create-no-budget");

    let error = client
        .call(
            "goal-budget-denied",
            method::GOAL_SET,
            &GoalSetParams {
                session: session.session.clone(),
                objective: "没有预算能力".to_owned(),
                token_budget: Some(1_000),
            },
        )
        .expect_err("budget without capability");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);

    // 不带预算时同一个方法仍然可用
    let _ = client
        .call(
            "goal-ok",
            method::GOAL_SET,
            &GoalSetParams {
                session: session.session,
                objective: "按轮次跑".to_owned(),
                token_budget: None,
            },
        )
        .expect("goal.set without budget");
    client.shutdown();
}

#[test]
fn goal_snapshots_replay_through_attach() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-replay");
    let _ = client
        .call(
            "goal-set",
            method::GOAL_SET,
            &GoalSetParams {
                session: session.session.clone(),
                objective: "回放也要带目标".to_owned(),
                token_budget: None,
            },
        )
        .expect("goal.set");

    let page: AttachHistory = serde_json::from_value(
        client
            .call(
                "attach",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: session.session,
                    cursor: Some("0".to_owned()),
                    limit: Some(500),
                    mcp: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let snapshots = page
        .events
        .iter()
        .filter(|entry| matches!(goal_of(&entry.event), Some(Some(_))))
        .count();
    assert_eq!(snapshots, 1, "目标快照要进回放");
    client.shutdown();
}

#[test]
fn goal_scripts_walk_phases_inside_one_turn() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-script");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-goal",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "goal".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let blocked = client.wait_for_event(|event| {
        matches!(goal_of(&event.event), Some(Some(goal)) if goal.phase == GoalPhase::Blocked)
    });
    let Some(Some(blocked)) = goal_of(&blocked.event) else {
        panic!("expected a blocked snapshot");
    };
    assert_eq!(blocked.reason.as_deref(), Some("额度不够再跑一轮"));
    let complete = client.wait_for_event(|event| {
        matches!(goal_of(&event.event), Some(Some(goal)) if goal.phase == GoalPhase::Complete)
    });
    let Some(Some(complete)) = goal_of(&complete.event) else {
        panic!("expected a complete snapshot");
    };
    assert_eq!(complete.objective, "把 goal 契约从我这边收掉");
    // 目标完成不等于回合收尾：必须等到 TurnCompleted，否则下一句会被当成 steer
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));

    // 预算形态的脚本：同一回合里 active 直接到 complete
    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-goal-budget",
                method::PROMPT,
                &PromptParams {
                    session: session.session,
                    text: "goal-budget".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let event = client.wait_for_event(|event| {
        matches!(goal_of(&event.event), Some(Some(goal)) if goal.phase == GoalPhase::Complete && goal.progress.is_some_and(|progress| matches!(progress, GoalProgress::Budget { .. })))
    });
    let Some(Some(budgeted)) = goal_of(&event.event) else {
        panic!("expected a budgeted snapshot");
    };
    assert_eq!(
        budgeted.progress,
        Some(GoalProgress::Budget {
            tokens_used: 12_300,
            token_budget: Some(50_000),
            time_used_s: Some(252),
        })
    );
    client.shutdown();
}

/// 目标脚本的注入落成 `context` 块：正文里不算用户消息，来源固定为 `goal`
#[test]
fn a_goal_script_injects_its_prompt_as_context() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-goal-turn");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-goal-turn",
                method::PROMPT,
                &PromptParams {
                    session: session.session,
                    text: "goal".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    let event = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::Context { .. },
                ..
            }
        )
    });
    let AdapterEvent::ContentDelta { block, .. } = event.event else {
        panic!("expected a content delta");
    };
    let ContentBlock::Context { source, text } = block else {
        panic!("expected a context block");
    };
    assert_eq!(source, SOURCE_GOAL);
    assert!(!text.is_empty(), "注入正文不能为空");
    client.shutdown();
}
