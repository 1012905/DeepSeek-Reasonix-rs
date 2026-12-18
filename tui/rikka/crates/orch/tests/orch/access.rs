//! list / get / view / read / catalog：范围、可见性、截断与补历史

use std::path::PathBuf;

use tui_model::{ModelSpec, SessionId};
use tui_orch::{
    BranchCatalog, BranchCatalogState, FailureCode, ItemKind, ItemKinds, OrchCore, OrchEffect,
    OrchRequest, OrchResponse, RemoteBranch, Scope, Truncate, TurnRange, WorktreeInfo,
};

use crate::support::{Fake, caller, created, full_caps, item, policy, spawn_directory, user};

#[test]
fn catalog_attaches_the_branch_directory_when_a_repo_is_given() {
    let mut read = Fake::new(full_caps());
    read.branches = BranchCatalogState::Ready(BranchCatalog {
        current: Some("main".to_owned()),
        local: vec!["main".to_owned(), "feat/x".to_owned()],
        remote: vec![RemoteBranch {
            remote: "origin".to_owned(),
            name: "main".to_owned(),
        }],
        worktrees: vec![WorktreeInfo {
            path: PathBuf::from("/wt/feat-x"),
            branch: Some("feat/x".to_owned()),
            main: false,
        }],
    });
    let mut core = OrchCore::new(policy());
    let catalog = match core
        .handle(
            &user(),
            OrchRequest::Catalog {
                session: None,
                repo: Some(PathBuf::from("/repo")),
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Catalog(catalog) => catalog,
        other => panic!("{other:?}"),
    };
    let branches = catalog.branches.expect("branches");
    assert_eq!(branches.current.as_deref(), Some("main"));
    assert_eq!(branches.local, ["main", "feat/x"]);
    assert_eq!(branches.worktrees[0].path, PathBuf::from("/wt/feat-x"));

    // 端口还没读过：回 `branches_loading`，宿主会在后台补
    read.branches = BranchCatalogState::Loading;
    let output = core.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/loading")),
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(tui_orch::OrchFailure {
            code: FailureCode::BranchesLoading,
            ..
        })
    ));

    // 端口确认不是仓库：整个目录请求按 not_repo 拒绝
    read.branches = BranchCatalogState::NotRepo;
    let output = core.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/missing")),
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(tui_orch::OrchFailure {
            code: FailureCode::NotRepo,
            ..
        })
    ));

    // 读失败：不是「没读过」也不是「不是仓库」，原因原样带回
    read.branches = BranchCatalogState::Failed("git timed out".to_owned());
    let output = core.handle(
        &user(),
        OrchRequest::Catalog {
            session: None,
            repo: Some(PathBuf::from("/broken")),
        },
        &read,
    );
    match output.response {
        Err(failure) => {
            assert_eq!(failure.code, FailureCode::CatalogFailed);
            assert!(failure.detail.contains("git timed out"), "{failure:?}");
        }
        other => panic!("{other:?}"),
    }
}

fn rows(response: Result<OrchResponse, tui_orch::OrchFailure>) -> Vec<tui_orch::SessionRow> {
    match response.unwrap() {
        OrchResponse::Sessions(rows) => rows,
        other => panic!("expected sessions, got {other:?}"),
    }
}

#[test]
fn frontend_scope_only_shows_observed_sessions() {
    let read = Fake::new(full_caps())
        .with_session("s-1")
        .with_session("s-2");
    let mut core = OrchCore::new(policy());
    core.observe(&created("s-2"), &read);

    let frontend = rows(
        core.handle(
            &user(),
            OrchRequest::List {
                scope: Scope::Frontend,
            },
            &read,
        )
        .response,
    );
    assert_eq!(frontend.len(), 1);
    assert_eq!(frontend[0].session.as_str(), "s-2");

    let all = rows(
        core.handle(&user(), OrchRequest::List { scope: Scope::All }, &read)
            .response,
    );
    assert_eq!(all.len(), 2);
}

#[test]
fn children_scope_shows_the_caller_and_its_direct_children() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "do it");

    let rows = rows(
        core.handle(
            &caller("parent"),
            OrchRequest::List {
                scope: Scope::Children,
            },
            &read,
        )
        .response,
    );
    assert_eq!(
        rows.iter()
            .map(|row| row.session.as_str())
            .collect::<Vec<_>>(),
        ["child", "parent"]
    );
    let parent = rows
        .iter()
        .find(|row| row.session.as_str() == "parent")
        .unwrap();
    assert_eq!(parent.children, 1);
}

#[test]
fn invisible_sessions_are_rejected() {
    let read = Fake::new(full_caps())
        .with_session("s-1")
        .with_session("s-2");
    let mut core = OrchCore::new(policy());

    let output = core.handle(
        &caller("s-1"),
        OrchRequest::Get {
            session: SessionId::new("s-2"),
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(tui_orch::OrchFailure {
            code: FailureCode::NotVisible,
            ..
        })
    ));

    let output = core.handle(
        &user(),
        OrchRequest::Get {
            session: SessionId::new("missing"),
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(tui_orch::OrchFailure {
            code: FailureCode::UnknownSession,
            ..
        })
    ));
}

#[test]
fn default_visibility_only_covers_the_caller_and_direct_children() {
    let mut read = Fake::new(full_caps())
        .with_session("parent")
        .with_session("other");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "do it");
    core.observe(&created("other"), &read);

    let output = core.handle(
        &caller("parent"),
        OrchRequest::Get {
            session: SessionId::new("child"),
        },
        &read,
    );
    assert!(
        matches!(output.response, Ok(OrchResponse::Session(_))),
        "直接子代理要可见: {:?}",
        output.response
    );

    let output = core.handle(
        &caller("parent"),
        OrchRequest::Get {
            session: SessionId::new("other"),
        },
        &read,
    );
    assert!(
        matches!(
            output.response,
            Err(tui_orch::OrchFailure {
                code: FailureCode::NotVisible,
                ..
            })
        ),
        "frontend 里别的会话不在默认子树里: {:?}",
        output.response
    );
}

#[test]
fn get_reports_topology_pending_queue_and_watches() {
    let mut read = Fake::new(full_caps()).with_session("parent");
    let mut core = OrchCore::new(policy());
    spawn_directory(&mut core, &mut read, "parent", "child", "do it");

    read.add_pending(
        "child",
        crate::support::request("r-1", tui_model::RequestKind::Approval),
        false,
    );
    read.add_queued("child", "t-2", "later");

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
    assert_eq!(
        detail.row.parent.as_ref().map(SessionId::as_str),
        Some("parent")
    );
    assert_eq!(detail.pending.len(), 1);
    assert_eq!(detail.queued.len(), 1);
    assert_eq!(detail.watches.len(), 1, "派遣会自动挂父 → 子监听");
    assert!(detail.watches[0].auto);

    let parent = match core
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
    assert_eq!(
        parent
            .child_sessions
            .iter()
            .map(SessionId::as_str)
            .collect::<Vec<_>>(),
        ["child"]
    );
    assert_eq!(parent.row.children, 1);
    assert_eq!(parent.row.watchers, 0, "自动监听盯的是子会话");
}

#[test]
fn view_filters_kinds_and_truncates_previews() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    read.add_turn(
        "s-1",
        "t-1",
        tui_orch::TurnStatus::Completed,
        vec![
            item("t-1:0", ItemKind::User, "hi"),
            item("t-1:1", ItemKind::Text, "abcdef"),
        ],
    );
    let mut core = OrchCore::new(policy());

    let tree = match core
        .handle(
            &user(),
            OrchRequest::View {
                session: SessionId::new("s-1"),
                range: TurnRange::default(),
                kinds: ItemKinds::only([ItemKind::Text]),
                truncate: Truncate { bytes: 3 },
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::View(tree) => tree,
        other => panic!("{other:?}"),
    };
    assert_eq!(tree.turns.len(), 1);
    assert_eq!(tree.turns[0].items.len(), 1);
    assert_eq!(tree.turns[0].items[0].preview, "abc…");
    assert!(tree.complete);
}

#[test]
fn view_asks_for_replay_when_history_is_incomplete() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    read.session_mut("s-1").facts.incomplete = true;
    let mut core = OrchCore::new(policy());

    let output = core.handle(
        &user(),
        OrchRequest::View {
            session: SessionId::new("s-1"),
            range: TurnRange::default(),
            kinds: ItemKinds::all(),
            truncate: Truncate::default(),
        },
        &read,
    );
    let tree = match output.response.unwrap() {
        OrchResponse::View(tree) => tree,
        other => panic!("{other:?}"),
    };
    assert!(!tree.complete);
    assert!(tree.loading);
    let load = crate::support::effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::LoadSession { .. })
    });

    // 已经在补历史：不重复发效果
    let output = core.handle(
        &user(),
        OrchRequest::View {
            session: SessionId::new("s-1"),
            range: TurnRange::default(),
            kinds: ItemKinds::all(),
            truncate: Truncate::default(),
        },
        &read,
    );
    assert!(output.effects.is_empty());

    read.session_mut("s-1").facts.incomplete = false;
    let output = core.on_effect_result(&load, tui_orch::EffectOutcome::Done, &read);
    assert!(output.events.iter().any(|event| matches!(
        event,
        tui_orch::OrchEvent::ViewReady {
            session,
            complete: true,
        } if session.as_str() == "s-1"
    )));
}

#[test]
fn view_keeps_the_newest_turns_within_the_range() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    for turn in ["t-1", "t-2", "t-3"] {
        read.add_turn("s-1", turn, tui_orch::TurnStatus::Completed, Vec::new());
    }
    let mut core = OrchCore::new(policy());

    let tree = match core
        .handle(
            &user(),
            OrchRequest::View {
                session: SessionId::new("s-1"),
                range: TurnRange {
                    offset: 0,
                    limit: 2,
                },
                kinds: ItemKinds::all(),
                truncate: Truncate::default(),
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::View(tree) => tree,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        tree.turns
            .iter()
            .map(|turn| turn.turn.as_str())
            .collect::<Vec<_>>(),
        ["t-2", "t-3"]
    );
}

#[test]
fn read_returns_one_item_or_an_ordered_range() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    for (turn, ids) in [("t-1", ["t-1:0", "t-1:1"]), ("t-2", ["t-2:0", "t-2:1"])] {
        read.add_turn(
            "s-1",
            turn,
            tui_orch::TurnStatus::Completed,
            ids.iter().map(|id| item(id, ItemKind::Text, id)).collect(),
        );
        for id in ids {
            read.add_item("s-1", id, ItemKind::Text, id);
        }
    }
    let mut core = OrchCore::new(policy());

    let items = match core
        .handle(
            &user(),
            OrchRequest::Read {
                session: SessionId::new("s-1"),
                items: tui_orch::ItemRef::One(tui_orch::ItemId::new("t-1:1")),
                truncate: Truncate::default(),
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Items(items) => items,
        other => panic!("{other:?}"),
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text.as_deref(), Some("t-1:1"));

    let items = match core
        .handle(
            &user(),
            OrchRequest::Read {
                session: SessionId::new("s-1"),
                items: tui_orch::ItemRef::Range {
                    from: tui_orch::ItemId::new("t-1:1"),
                    to: tui_orch::ItemId::new("t-2:0"),
                },
                truncate: Truncate::default(),
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Items(items) => items,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["t-1:1", "t-2:0"]
    );

    let output = core.handle(
        &user(),
        OrchRequest::Read {
            session: SessionId::new("s-1"),
            items: tui_orch::ItemRef::One(tui_orch::ItemId::new("missing")),
            truncate: Truncate::default(),
        },
        &read,
    );
    assert!(matches!(
        output.response,
        Err(tui_orch::OrchFailure {
            code: FailureCode::UnknownItem,
            ..
        })
    ));
}

#[test]
fn read_range_reaches_before_the_view_window() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    for index in 0..=TurnRange::MAX_LIMIT {
        let id = format!("t-{index}:0");
        read.add_turn(
            "s-1",
            &format!("t-{index}"),
            tui_orch::TurnStatus::Completed,
            vec![item(&id, ItemKind::Text, &id)],
        );
    }
    read.add_item("s-1", "t-0:0", ItemKind::Text, "old");

    let mut core = OrchCore::new(policy());
    let items = match core
        .handle(
            &user(),
            OrchRequest::Read {
                session: SessionId::new("s-1"),
                items: tui_orch::ItemRef::Range {
                    from: tui_orch::ItemId::new("t-0:0"),
                    to: tui_orch::ItemId::new("t-0:0"),
                },
                truncate: Truncate::default(),
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Items(items) => items,
        other => panic!("{other:?}"),
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text.as_deref(), Some("old"));
}

#[test]
fn catalog_follows_capabilities_and_session_permissions() {
    let mut read = Fake::new(full_caps()).with_session("s-1");
    read.models = vec![ModelSpec {
        id: "m-1".to_owned(),
        label: "Model".to_owned(),
        provider: None,
        description: None,
        is_default: false,
        efforts: Vec::new(),
        context_window: None,
        max_output_tokens: None,
        input: Vec::new(),
    }];
    read.set_permission("s-1", "ask", &["ask", "auto"]);

    let mut core = OrchCore::new(policy());
    let catalog = match core
        .handle(
            &user(),
            OrchRequest::Catalog {
                session: Some(SessionId::new("s-1")),
                repo: None,
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Catalog(catalog) => catalog,
        other => panic!("{other:?}"),
    };
    assert_eq!(catalog.models.len(), 1);
    assert_eq!(catalog.permissions.len(), 2);

    // 没有 models.list / agents.list 时目录为空
    let read = Fake::new(tui_model::CapabilitySet::new());
    let catalog = match core
        .handle(
            &user(),
            OrchRequest::Catalog {
                session: None,
                repo: None,
            },
            &read,
        )
        .response
        .unwrap()
    {
        OrchResponse::Catalog(catalog) => catalog,
        other => panic!("{other:?}"),
    };
    assert!(catalog.models.is_empty());
    assert!(catalog.agents.is_empty());
}
