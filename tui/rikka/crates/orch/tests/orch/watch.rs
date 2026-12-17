//! 监听：异步次数、阻塞一次性、范围目标与注销

use tui_model::SessionId;
use tui_orch::{
    Caller, FailureCode, OrchCore, OrchEvent, OrchPolicy, OrchRequest, OrchResponse, Scope,
    WatchEvent, WatchId, WatchMode, WatchSpec, WatchTarget,
};

use crate::support::{
    Fake, caller, created, full_caps, policy, removed, spawn_directory, turn_completed, user,
};

fn register(
    core: &mut OrchCore,
    read: &Fake,
    watcher: &Caller,
    target: WatchTarget,
    events: Vec<WatchEvent>,
    mode: WatchMode,
    count: Option<u32>,
) -> WatchId {
    let output = core.handle(
        watcher,
        OrchRequest::Watch(WatchSpec {
            target,
            events,
            mode,
            count,
        }),
        read,
    );
    match output.response.unwrap() {
        OrchResponse::Watching { watch } => watch,
        other => panic!("{other:?}"),
    }
}

fn fired(output: &tui_orch::OrchOutput, watch: WatchId) -> bool {
    output
        .events
        .iter()
        .any(|event| matches!(event, OrchEvent::WatchFired { watch: id, .. } if *id == watch))
}

#[test]
fn fire_events_carry_the_registered_watcher() {
    let read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());
    let watch = register(
        &mut core,
        &read,
        &caller("s-1"),
        WatchTarget::Session(SessionId::new("s-1")),
        Vec::new(),
        WatchMode::Async,
        Some(1),
    );

    let output = core.observe(&turn_completed("s-1", "t-1"), &read);
    assert!(
        output.events.iter().any(|event| matches!(
            event,
            OrchEvent::WatchFired { watch: id, watcher, .. }
                if *id == watch && *watcher == caller("s-1")
        )),
        "{:?}",
        output.events
    );
}

fn detail(core: &mut OrchCore, read: &Fake, session: &str) -> tui_orch::SessionDetail {
    match core
        .handle(
            &user(),
            OrchRequest::Get {
                session: SessionId::new(session),
            },
            read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Session(detail) => *detail,
        other => panic!("{other:?}"),
    }
}

#[test]
fn async_watch_fires_and_consumes_its_count() {
    let read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());
    let watch = register(
        &mut core,
        &read,
        &user(),
        WatchTarget::Session(SessionId::new("s-1")),
        vec![WatchEvent::TurnCompleted],
        WatchMode::Async,
        Some(1),
    );

    let output = core.observe(&turn_completed("s-1", "t-1"), &read);
    assert!(fired(&output, watch));

    let output = core.observe(&turn_completed("s-1", "t-2"), &read);
    assert!(!fired(&output, watch), "次数用完即注销");
}

#[test]
fn blocking_watch_resolves_once() {
    let read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());
    let watch = register(
        &mut core,
        &read,
        &user(),
        WatchTarget::Session(SessionId::new("s-1")),
        Vec::new(),
        WatchMode::Blocking,
        None,
    );

    let output = core.observe(&turn_completed("s-1", "t-1"), &read);
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::WatchResolved { watch: id, .. } if *id == watch
    )));

    let output = core.observe(&turn_completed("s-1", "t-2"), &read);
    assert!(!output.events.iter().any(|event| matches!(
        event,
        OrchEvent::WatchResolved { .. } | OrchEvent::WatchFired { .. }
    )));
}

#[test]
fn zero_count_unregisters_the_same_target() {
    let read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());
    register(
        &mut core,
        &read,
        &user(),
        WatchTarget::Session(SessionId::new("s-1")),
        Vec::new(),
        WatchMode::Async,
        None,
    );
    let output = core.handle(
        &user(),
        OrchRequest::Watch(WatchSpec {
            target: WatchTarget::Session(SessionId::new("s-1")),
            events: Vec::new(),
            mode: WatchMode::Async,
            count: Some(0),
        }),
        &read,
    );
    assert!(matches!(output.response, Ok(OrchResponse::Unwatched)));

    let output = core.observe(&turn_completed("s-1", "t-1"), &read);
    assert!(
        !output
            .events
            .iter()
            .any(|event| matches!(event, OrchEvent::WatchFired { .. }))
    );
}

#[test]
fn children_target_only_matches_direct_children() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "x");
    let watch = register(
        &mut core,
        &read,
        &caller("parent"),
        WatchTarget::Children,
        vec![WatchEvent::TurnCompleted],
        WatchMode::Async,
        None,
    );

    let output = core.observe(&turn_completed("child", "t-1"), &read);
    assert!(fired(&output, watch));

    let output = core.observe(&turn_completed("parent", "t-2"), &read);
    assert!(!fired(&output, watch), "自己不算自己的子代理");
}

#[test]
fn visible_target_follows_the_visibility_scope() {
    let read = Fake::new(full_caps())
        .with_session("s-1")
        .with_session("s-2");
    let mut core = OrchCore::new(OrchPolicy {
        visibility: Scope::Frontend,
        ..policy()
    });
    let watch = register(
        &mut core,
        &read,
        &caller("s-1"),
        WatchTarget::Visible,
        vec![WatchEvent::TurnCompleted],
        WatchMode::Async,
        None,
    );

    let output = core.observe(&turn_completed("s-2", "t-1"), &read);
    assert!(!fired(&output, watch), "没见过的会话不在 frontend 范围");

    core.observe(&created("s-2"), &read);
    let output = core.observe(&turn_completed("s-2", "t-2"), &read);
    assert!(fired(&output, watch));
}

#[test]
fn manual_watch_silences_the_auto_one() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "x");

    let auto = detail(&mut core, &read, "child").watches[0].watch;
    let manual = register(
        &mut core,
        &read,
        &caller("parent"),
        WatchTarget::Session(SessionId::new("child")),
        vec![WatchEvent::TurnCompleted],
        WatchMode::Blocking,
        None,
    );

    let output = core.observe(&turn_completed("child", "t-1"), &read);
    let notices: Vec<_> = output
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                OrchEvent::WatchFired { .. } | OrchEvent::WatchResolved { .. }
            )
        })
        .collect();
    assert_eq!(notices.len(), 1, "一次完成只投一条：{notices:?}");
    assert!(
        matches!(notices[0], OrchEvent::WatchResolved { watch, .. } if *watch == manual),
        "手动阻塞监听结算，自动监听让位"
    );
    assert!(!fired(&output, auto));

    let output = core.observe(&turn_completed("child", "t-2"), &read);
    assert!(fired(&output, auto), "手动监听注销后自动监听继续");
}

#[test]
fn manual_async_watch_also_silences_the_auto_one() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "x");

    let auto = detail(&mut core, &read, "child").watches[0].watch;
    let manual = register(
        &mut core,
        &read,
        &caller("parent"),
        WatchTarget::Session(SessionId::new("child")),
        vec![WatchEvent::TurnCompleted],
        WatchMode::Async,
        None,
    );

    for turn in ["t-1", "t-2"] {
        let output = core.observe(&turn_completed("child", turn), &read);
        let notices: Vec<_> = output
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    OrchEvent::WatchFired { .. } | OrchEvent::WatchResolved { .. }
                )
            })
            .collect();
        assert_eq!(notices.len(), 1, "一次完成只投一条：{notices:?}");
        assert!(fired(&output, manual));
        assert!(!fired(&output, auto), "手动监听在场，自动监听不重复投递");
    }
}

#[test]
fn zero_count_keeps_the_auto_watch() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "x");

    let auto = detail(&mut core, &read, "child").watches[0].watch;
    let output = core.handle(
        &caller("parent"),
        OrchRequest::Watch(WatchSpec {
            target: WatchTarget::Session(SessionId::new("child")),
            events: Vec::new(),
            mode: WatchMode::Async,
            count: Some(0),
        }),
        &read,
    );
    assert!(matches!(output.response, Ok(OrchResponse::Unwatched)));

    let remaining = detail(&mut core, &read, "child");
    assert_eq!(remaining.watches.len(), 1, "{remaining:?}");
    assert!(remaining.watches[0].auto, "自动监听不随 count = 0 消失");

    let output = core.observe(&turn_completed("child", "t-1"), &read);
    assert!(fired(&output, auto));
}

#[test]
fn unwatch_only_accepts_the_owner() {
    let read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(policy());
    let watch = register(
        &mut core,
        &read,
        &user(),
        WatchTarget::Session(SessionId::new("s-1")),
        Vec::new(),
        WatchMode::Async,
        None,
    );

    let output = core.handle(&caller("s-1"), OrchRequest::Unwatch { id: watch }, &read);
    assert!(matches!(
        output.response,
        Err(tui_orch::OrchFailure {
            code: FailureCode::UnknownWatch,
            ..
        })
    ));

    let output = core.handle(&user(), OrchRequest::Unwatch { id: watch }, &read);
    assert!(matches!(output.response, Ok(OrchResponse::Unwatched)));
}

#[test]
fn the_registry_is_bounded() {
    let read = Fake::new(full_caps()).with_session("s-1");
    let mut core = OrchCore::new(OrchPolicy::default());
    for _ in 0..64 {
        register(
            &mut core,
            &read,
            &user(),
            WatchTarget::Session(SessionId::new("s-1")),
            Vec::new(),
            WatchMode::Async,
            None,
        );
    }
    let output = core.handle(
        &user(),
        OrchRequest::Watch(WatchSpec {
            target: WatchTarget::Session(SessionId::new("s-1")),
            events: Vec::new(),
            mode: WatchMode::Async,
            count: None,
        }),
        &read,
    );
    assert!(matches!(
        output.response,
        Err(tui_orch::OrchFailure {
            code: FailureCode::WatchLimit,
            ..
        })
    ));
}

#[test]
fn removing_the_watcher_drops_its_registrations() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "x");

    let before = detail(&mut core, &read, "child");
    assert_eq!(before.watches.len(), 1);
    assert_eq!(before.watches[0].watcher, caller("parent"));

    read.remove("parent");
    core.observe(&removed("parent"), &read);

    assert!(
        detail(&mut core, &read, "child").watches.is_empty(),
        "父会话删除后它登记的监听应该一起消失"
    );
}

#[test]
fn auto_watches_do_not_consume_the_user_limit() {
    let mut read = Fake::new(full_caps())
        .with_session("parent")
        .with_session("s-1");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "x");

    for _ in 0..64 {
        register(
            &mut core,
            &read,
            &user(),
            WatchTarget::Session(SessionId::new("s-1")),
            Vec::new(),
            WatchMode::Async,
            None,
        );
    }
    let output = core.handle(
        &user(),
        OrchRequest::Watch(WatchSpec {
            target: WatchTarget::Session(SessionId::new("s-1")),
            events: Vec::new(),
            mode: WatchMode::Async,
            count: None,
        }),
        &read,
    );
    assert!(matches!(
        output.response,
        Err(tui_orch::OrchFailure {
            code: FailureCode::WatchLimit,
            ..
        })
    ));
}

#[test]
fn session_removal_fires_watchers_then_drops_the_topology() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "x");
    let watch = register(
        &mut core,
        &read,
        &user(),
        WatchTarget::Session(SessionId::new("child")),
        vec![WatchEvent::SessionRemoved],
        WatchMode::Async,
        None,
    );

    read.remove("child");
    let output = core.observe(&removed("child"), &read);
    assert!(output.events.iter().any(|event| matches!(
        event,
        OrchEvent::SessionRemoved { session } if session.as_str() == "child"
    )));
    assert!(fired(&output, watch));

    let detail = match core
        .handle(
            &user(),
            OrchRequest::Get {
                session: SessionId::new("parent"),
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Session(detail) => detail,
        other => panic!("{other:?}"),
    };
    assert!(detail.child_sessions.is_empty(), "子会话先按根处理");
}
