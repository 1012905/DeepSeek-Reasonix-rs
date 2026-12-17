//! 派遣状态机：目录、worktree、fork、覆盖顺序与失败收尾

use std::path::PathBuf;

use tui_model::{SessionId, TurnId};
use tui_orch::{
    Caller, EffectOutcome, FailureCode, OrchCore, OrchEffect, OrchEvent, OrchFailure, OrchPolicy,
    OrchRequest, OrchResponse, SpawnStage, SpawnTarget, WorktreeMode, WorktreeSpec,
};

use crate::support::{
    Fake, caller, directory_spawn, effect, full_caps, inherit_spawn, meta, policy, removed,
    request, spawn_directory, spawned, turn_completed, user,
};

fn failure(output: tui_orch::OrchOutput) -> FailureCode {
    match output.response {
        Err(OrchFailure { code, .. }) => code,
        other => panic!("expected failure, got {other:?}"),
    }
}

fn get_child(core: &mut OrchCore, read: &Fake) -> Vec<String> {
    match core
        .handle(
            &user(),
            OrchRequest::Get {
                session: SessionId::new("parent"),
            },
            read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Session(detail) => detail
            .child_sessions
            .iter()
            .map(|session| session.as_str().to_owned())
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn directory_spawn_creates_prompts_and_watches() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    let mut spec = directory_spawn("do it");
    spec.title = Some("child".to_owned());
    let output = core.handle(&caller("parent"), OrchRequest::Spawn(spec), &read);
    let spawn = spawned(output.clone());
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::SpawnProgress {
            stage: SpawnStage::Create,
            ..
        }
    )));
    let create = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::CreateSession { .. })
    });
    assert!(matches!(
        &create,
        OrchEffect::CreateSession { title: Some(title), .. } if title == "child"
    ));
    read.add("child");
    let output = core.on_effect_result(
        &create,
        EffectOutcome::SessionCreated {
            meta: meta("child"),
        },
        &read,
    );
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::SpawnProgress {
            stage: SpawnStage::Prompt,
            session: Some(session),
            ..
        } if session.as_str() == "child"
    )));
    // 首句还没被接受，子会话的事件就该送到父会话
    let watched = core.observe(&turn_completed("child", "t-1"), &read);
    assert!(
        watched.events.iter().any(|event| matches!(
            event,
            OrchEvent::WatchFired {
                watcher: Caller::Session(watcher),
                ..
            } if watcher.as_str() == "parent"
        )),
        "{:?}",
        watched.events
    );
    let prompt = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::Prompt { .. })
    });
    let output = core.on_effect_result(
        &prompt,
        EffectOutcome::PromptAccepted {
            turn: TurnId::new("t-1"),
        },
        &read,
    );
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::Spawned { spawn: id, session, parent }
            if *id == spawn && session.as_str() == "child" && parent.as_str() == "parent"
    )));
    assert_eq!(get_child(&mut core, &read), ["child"]);
}

#[test]
fn create_spawn_applies_permission_before_the_first_prompt() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let allowed = OrchPolicy {
        allowed_permissions: vec!["auto".to_owned()],
        ..OrchPolicy::default()
    };
    let mut core = OrchCore::new(allowed);
    let mut spec = directory_spawn("do it");
    spec.permission = Some("auto".to_owned());

    let output = core.handle(&caller("parent"), OrchRequest::Spawn(spec), &read);
    let create = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::CreateSession { .. })
    });
    read.add("child");
    let output = core.on_effect_result(
        &create,
        EffectOutcome::SessionCreated {
            meta: meta("child"),
        },
        &read,
    );
    let set = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::SetPermission { .. })
    });
    assert!(matches!(
        &set,
        OrchEffect::SetPermission { mode, .. } if mode == "auto"
    ));

    let output = core.on_effect_result(&set, EffectOutcome::Done, &read);
    assert!(
        output
            .effects
            .iter()
            .any(|effect| matches!(effect, OrchEffect::Prompt { .. }))
    );
    assert!(
        output
            .effects
            .iter()
            .all(|effect| !matches!(effect, OrchEffect::SetModel { .. })),
        "create 路径的模型随 CreateSession 一起下发"
    );
}

#[test]
fn fork_spawn_loads_then_forks_and_overrides_in_order() {
    let mut read = Fake::new(full_caps())
        .with_session("parent")
        .with_session("source");
    read.add_turn("source", "t-1", tui_orch::TurnStatus::Completed, Vec::new());
    let allowed = OrchPolicy {
        allowed_models: vec!["m".to_owned()],
        allowed_agents: vec!["a".to_owned()],
        allowed_permissions: vec!["auto".to_owned()],
        ..OrchPolicy::default()
    };
    let mut core = OrchCore::new(allowed);
    let mut spec = inherit_spawn("source", "t-1", "go");
    spec.model = Some("m".to_owned());
    spec.agent = Some("a".to_owned());
    spec.effort = Some("high".to_owned());
    spec.permission = Some("auto".to_owned());

    let output = core.handle(&caller("parent"), OrchRequest::Spawn(spec), &read);
    let spawned_id = spawned(output.clone());
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::SpawnProgress {
            stage: SpawnStage::Load,
            ..
        }
    )));
    let load = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::LoadSession { .. })
    });
    let output = core.on_effect_result(&load, EffectOutcome::Done, &read);
    let fork = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::ForkSession { .. })
    });
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::SpawnProgress {
            stage: SpawnStage::Fork,
            ..
        }
    )));

    read.add("child");
    let mut output = core.on_effect_result(
        &fork,
        EffectOutcome::SessionForked {
            meta: meta("child"),
        },
        &read,
    );
    let mut order = Vec::new();
    while let Some(next) = output.effects.first().cloned() {
        let kind = match &next {
            OrchEffect::SetPermission { .. } => "permission",
            OrchEffect::SetModel { .. } => "model",
            OrchEffect::SetAgent { .. } => "agent",
            OrchEffect::SetEffort { .. } => "effort",
            OrchEffect::Prompt { .. } => break,
            other => panic!("{other:?}"),
        };
        order.push(kind);
        output = core.on_effect_result(&next, EffectOutcome::Done, &read);
    }
    assert_eq!(order, ["permission", "model", "agent", "effort"]);

    let prompt = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::Prompt { .. })
    });
    let output = core.on_effect_result(
        &prompt,
        EffectOutcome::PromptAccepted {
            turn: TurnId::new("t-2"),
        },
        &read,
    );
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::Spawned { spawn, .. } if *spawn == spawned_id
    )));
}

#[test]
fn removing_the_inherit_source_after_fork_keeps_the_spawn() {
    let mut read = Fake::new(full_caps())
        .with_session("parent")
        .with_session("source");
    read.add_turn("source", "t-1", tui_orch::TurnStatus::Completed, Vec::new());
    let mut core = OrchCore::new(policy());
    let output = core.handle(
        &caller("parent"),
        OrchRequest::Spawn(inherit_spawn("source", "t-1", "x")),
        &read,
    );
    let spawn = spawned(output.clone());
    let load = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::LoadSession { .. })
    });
    let output = core.on_effect_result(&load, EffectOutcome::Done, &read);
    let fork = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::ForkSession { .. })
    });
    read.add("child");
    let output = core.on_effect_result(
        &fork,
        EffectOutcome::SessionForked {
            meta: meta("child"),
        },
        &read,
    );
    assert!(
        output
            .effects
            .iter()
            .any(|effect| matches!(effect, OrchEffect::Prompt { .. })),
        "fork 完成后应该进入首句阶段"
    );

    read.remove("source");
    let output = core.observe(&removed("source"), &read);
    assert!(
        !output
            .events
            .iter()
            .any(|event| matches!(event, OrchEvent::SpawnFailed { spawn: id, .. } if *id == spawn)),
        "fork 已完成，源会话删除不应再判派遣失败"
    );
}

#[test]
fn spawn_rejections_do_not_touch_the_adapter() {
    // 用户调用
    let read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    assert_eq!(
        failure(core.handle(&user(), OrchRequest::Spawn(directory_spawn("x")), &read)),
        FailureCode::SpawnRequiresSession
    );

    // target 与 inherit 互斥
    let mut both = directory_spawn("x");
    both.inherit = Some(tui_orch::InheritSpec {
        session: SessionId::new("source"),
        at: TurnId::new("t-1"),
    });
    assert_eq!(
        failure(core.handle(&caller("parent"), OrchRequest::Spawn(both), &read)),
        FailureCode::InheritConflict
    );

    // 两边都没有
    let neither = tui_orch::SpawnSpec {
        prompt: "x".to_owned(),
        title: None,
        target: None,
        inherit: None,
        model: None,
        agent: None,
        effort: None,
        permission: None,
    };
    assert_eq!(
        failure(core.handle(&caller("parent"), OrchRequest::Spawn(neither), &read)),
        FailureCode::MissingTarget
    );

    // 子代理不能再派遣
    let mut read = read;
    spawn_directory(&mut core, &mut read, "parent", "child", "x");
    assert_eq!(
        failure(core.handle(
            &caller("child"),
            OrchRequest::Spawn(directory_spawn("x")),
            &read
        )),
        FailureCode::DepthExceeded
    );
}

#[test]
fn child_limit_and_resource_whitelist_are_enforced() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let limited = OrchPolicy {
        max_children: 1,
        ..OrchPolicy::default()
    };
    let mut core = OrchCore::new(limited);
    spawn_directory(&mut core, &mut read, "parent", "child", "x");
    assert_eq!(
        failure(core.handle(
            &caller("parent"),
            OrchRequest::Spawn(directory_spawn("y")),
            &read
        )),
        FailureCode::ChildLimit
    );

    let read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    let mut spec = directory_spawn("x");
    spec.model = Some("m".to_owned());
    assert_eq!(
        failure(core.handle(&caller("parent"), OrchRequest::Spawn(spec), &read)),
        FailureCode::ResourceNotAllowed
    );
}

#[test]
fn child_limit_counts_spawns_that_have_not_created_a_session() {
    let read = Fake::new(full_caps()).with_session("parent");
    let limited = OrchPolicy {
        max_children: 1,
        ..OrchPolicy::default()
    };
    let mut core = OrchCore::new(limited);
    let first = core.handle(
        &caller("parent"),
        OrchRequest::Spawn(directory_spawn("x")),
        &read,
    );
    assert!(matches!(first.response, Ok(OrchResponse::Spawned { .. })));
    assert_eq!(
        failure(core.handle(
            &caller("parent"),
            OrchRequest::Spawn(directory_spawn("y")),
            &read
        )),
        FailureCode::ChildLimit
    );
}

#[test]
fn inherit_needs_fork_and_an_existing_turn() {
    let mut read = Fake::new(full_caps())
        .with_session("parent")
        .with_session("source");
    let mut core = OrchCore::new(policy());
    assert_eq!(
        failure(core.handle(
            &caller("parent"),
            OrchRequest::Spawn(inherit_spawn("source", "t-1", "x")),
            &read
        )),
        FailureCode::UnknownTurn
    );

    read.add_turn("source", "t-1", tui_orch::TurnStatus::Completed, Vec::new());
    let output = core.handle(
        &caller("parent"),
        OrchRequest::Spawn(inherit_spawn("source", "t-1", "x")),
        &read,
    );
    assert!(matches!(output.response, Ok(OrchResponse::Spawned { .. })));

    let capabilities = tui_model::CapabilitySet::new()
        .with(tui_model::caps::CHAT_STREAM)
        .with(tui_model::caps::PROMPT_SEND)
        .with(tui_model::caps::SESSIONS_CREATE)
        .with_hard_deps();
    let mut read = Fake::new(capabilities)
        .with_session("parent")
        .with_session("source");
    read.add_turn("source", "t-1", tui_orch::TurnStatus::Completed, Vec::new());
    let mut core = OrchCore::new(policy());
    assert_eq!(
        failure(core.handle(
            &caller("parent"),
            OrchRequest::Spawn(inherit_spawn("source", "t-1", "x")),
            &read
        )),
        FailureCode::InheritUnsupported
    );
}

#[test]
fn a_failed_first_prompt_keeps_the_created_session() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    let output = core.handle(
        &caller("parent"),
        OrchRequest::Spawn(directory_spawn("x")),
        &read,
    );
    let spawn = spawned(output.clone());
    let create = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::CreateSession { .. })
    });
    read.add("child");
    let output = core.on_effect_result(
        &create,
        EffectOutcome::SessionCreated {
            meta: meta("child"),
        },
        &read,
    );
    let prompt = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::Prompt { .. })
    });
    let output = core.on_effect_result(
        &prompt,
        EffectOutcome::Failed {
            failure: OrchFailure::new(FailureCode::PromptFailed, "nope"),
        },
        &read,
    );
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::SpawnFailed { spawn: id, session: Some(session), .. }
            if *id == spawn && session.as_str() == "child"
    )));
    assert_eq!(get_child(&mut core, &read), ["child"]);
}

#[test]
fn worktree_spawn_waits_for_the_directory() {
    let read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    let mut spec = directory_spawn("x");
    spec.target = Some(SpawnTarget::Worktree(WorktreeSpec {
        repo: None,
        branch: "agent/child".to_owned(),
        mode: WorktreeMode::New,
        base: None,
    }));
    let output = core.handle(&caller("parent"), OrchRequest::Spawn(spec), &read);
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::SpawnProgress {
            stage: SpawnStage::Worktree,
            ..
        }
    )));
    let worktree = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::Worktree { .. })
    });

    let output = core.on_effect_result(
        &worktree,
        EffectOutcome::WorktreeReady {
            cwd: PathBuf::from("C:/worktrees/agent-child"),
        },
        &read,
    );
    let create = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::CreateSession { .. })
    });
    assert!(matches!(
        &create,
        OrchEffect::CreateSession { cwd, .. } if cwd == &PathBuf::from("C:/worktrees/agent-child")
    ));
}

#[test]
fn pending_requests_are_reported_for_a_new_child() {
    // 仅是防止夹具漂移：新建的子会话没有继承父的待处理请求
    let mut read = Fake::new(full_caps()).with_session("parent");
    read.add_pending(
        "parent",
        request("r-1", tui_model::RequestKind::Approval),
        false,
    );
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "x");
    let detail = match core
        .handle(
            &user(),
            OrchRequest::Get {
                session: SessionId::new("child"),
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Session(detail) => detail,
        other => panic!("{other:?}"),
    };
    assert!(detail.pending.is_empty());
}
