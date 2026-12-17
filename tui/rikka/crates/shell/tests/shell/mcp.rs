//! 注入面：能力门、命令形状、应答落地与失败就地显示

use tui_model::{
    AdapterCommand, AdapterError, AdapterReply, AdapterReplyEnvelope, CapabilitySet, ErrorCode,
    McpServerSpec, McpState, McpStatus, McpTransport, SkillDraft, SkillScope, caps,
};
use tui_shell::{Shell, ShellError};

use crate::support::{adapter, meta};

fn inject_caps() -> CapabilitySet {
    crate::support::caps()
        .with(caps::SKILLS_INVOKE)
        .with(caps::SKILLS_LIST)
        .with(caps::SKILLS_MANAGE)
        .with(caps::SKILLS_MOUNT)
        .with(caps::MCP_LIST)
        .with(caps::MCP_MANAGE)
        .with(caps::MCP_SESSION)
}

fn server(id: &str) -> McpServerSpec {
    McpServerSpec {
        id: id.to_owned(),
        transport: McpTransport::Stdio,
        command: Some("node".to_owned()),
        args: vec![format!("{id}.mjs")],
        env: std::collections::BTreeMap::new(),
        url: None,
        headers: std::collections::BTreeMap::new(),
        enabled: true,
    }
}

fn state(id: &str, status: McpStatus) -> McpState {
    McpState {
        id: id.to_owned(),
        status,
        title: None,
        tools: None,
        error: None,
    }
}

fn draft(name: &str) -> SkillDraft {
    SkillDraft {
        name: name.to_owned(),
        description: "probe".to_owned(),
        body: "Say the word probe.".to_owned(),
        scope: SkillScope::User,
    }
}

#[test]
fn apply_sends_the_whole_catalog_and_keeps_the_projection() {
    let mut shell = Shell::new(adapter(), inject_caps());
    assert!(
        shell.set_inject_catalog(vec![server("b"), server("a")], vec![]),
        "首次装载算变化"
    );

    let request = shell.apply_mcp().expect("apply");
    match &request.command {
        AdapterCommand::ApplyMcp { servers } => {
            assert_eq!(
                servers.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
                ["a", "b"],
                "清单按 id 排好再送"
            );
        }
        other => panic!("期望 ApplyMcp，得到 {other:?}"),
    }
    assert!(shell.state().inject.awaiting());
    assert!(shell.apply_mcp().is_ok(), "可以并发对齐");

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::McpApplied(vec![
            state("a", McpStatus::Connected),
            state("b", McpStatus::Failed),
        ]),
    });
    assert!(change.last_error.is_none());
    assert_eq!(
        shell
            .state()
            .inject
            .mcp_state
            .iter()
            .map(|row| (row.id.as_str(), row.status))
            .collect::<Vec<_>>(),
        [("a", McpStatus::Connected), ("b", McpStatus::Failed)]
    );
    assert!(shell.state().inject.awaiting(), "还有一条在途");
}

#[test]
fn inject_failures_stay_on_the_inject_surface() {
    let mut shell = Shell::new(adapter(), inject_caps());
    let request = shell.list_mcp().expect("list");

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::Failed(AdapterError {
            code: ErrorCode::Internal,
            message: "boom".to_owned(),
            retryable: false,
            session: None,
            turn: None,
        }),
    });

    assert!(
        change.last_error.is_none(),
        "注入失败不弹全局提示，就地显示在注入面"
    );
    assert!(!shell.state().inject.awaiting(), "失败也要清在途");
    assert_eq!(
        shell.state().inject.error.as_ref().map(|e| e.code),
        Some(ErrorCode::Internal)
    );
    assert!(shell.state().last_error.is_none());

    // 下一次注入先清掉上一次的失败
    shell.list_mcp().expect("retry");
    assert!(shell.state().inject.error.is_none());
}

#[test]
fn inject_timeouts_reuse_the_same_surface() {
    let mut shell = Shell::new(adapter(), inject_caps());
    let request = shell
        .mount_skill("/skills".to_owned(), true)
        .expect("mount");

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::TimedOut("skill.mount".to_owned()),
    });

    assert!(change.last_error.is_none());
    let error = shell.state().inject.error.as_ref().expect("超时也要报");
    assert_eq!(error.code, ErrorCode::Protocol);
    assert!(error.message.contains("skill.mount"));
}

#[test]
fn inject_commands_are_capability_gated() {
    let mut bare = Shell::new(adapter(), crate::support::caps());
    for error in [
        bare.list_mcp().unwrap_err(),
        bare.apply_mcp().unwrap_err(),
        bare.save_skill(draft("probe")).unwrap_err(),
        bare.remove_skill("probe".to_owned()).unwrap_err(),
        bare.set_skill_enabled("probe".to_owned(), false)
            .unwrap_err(),
        bare.mount_skill("/skills".to_owned(), true).unwrap_err(),
    ] {
        assert!(
            matches!(error, ShellError::CapabilityUnavailable(_)),
            "缺少注入能力时不该发请求：{error:?}"
        );
    }

    // 只声明 `skills.list` 的适配器：能列不能写，也不能挂根
    let mut read_only = Shell::new(
        adapter(),
        crate::support::caps()
            .with(caps::SKILLS_INVOKE)
            .with(caps::SKILLS_LIST),
    );
    assert!(matches!(
        read_only.save_skill(draft("probe")).unwrap_err(),
        ShellError::CapabilityUnavailable(caps::SKILLS_MANAGE)
    ));
    assert!(matches!(
        read_only
            .mount_skill("/skills".to_owned(), true)
            .unwrap_err(),
        ShellError::CapabilityUnavailable(caps::SKILLS_MOUNT)
    ));
}

#[test]
fn create_session_carries_the_catalog_only_with_the_session_capability() {
    let mut shell = Shell::new(adapter(), inject_caps());
    shell.set_inject_catalog(vec![server("probe")], vec![]);
    let request = shell
        .create_session(None, None, None, None)
        .expect("create");
    match &request.command {
        AdapterCommand::CreateSession { mcp, .. } => {
            assert_eq!(mcp.len(), 1, "声明了 mcp.session 就按会话带下去");
            assert_eq!(mcp[0].id, "probe");
        }
        other => panic!("期望 CreateSession，得到 {other:?}"),
    }

    // 只做进程内对齐的后端：同一份清单不进 session.create
    let mut process_wide = Shell::new(
        adapter(),
        crate::support::caps()
            .with(caps::MCP_LIST)
            .with(caps::MCP_MANAGE),
    );
    process_wide.set_inject_catalog(vec![server("probe")], vec![]);
    let request = process_wide
        .create_session(None, None, None, None)
        .expect("create");
    match &request.command {
        AdapterCommand::CreateSession { mcp, .. } => assert!(mcp.is_empty()),
        other => panic!("期望 CreateSession，得到 {other:?}"),
    }
}

#[test]
fn catalog_updates_report_whether_the_list_changed() {
    let mut shell = Shell::new(adapter(), inject_caps());
    assert!(
        shell.set_inject_catalog(vec![server("a")], vec![]),
        "首次装载算变化"
    );
    assert!(
        !shell.set_inject_catalog(vec![server("a")], vec![]),
        "同一份清单重放不该触发对齐"
    );
    assert!(
        shell.set_inject_catalog(vec![server("a")], vec!["/skills".to_owned()]),
        "多一个挂载根也算变化"
    );

    let mut shell = Shell::new(adapter(), inject_caps());
    shell.set_inject_catalog(vec![server("a"), server("b")], vec![]);
    shell.set_inject_catalog(vec![server("b")], vec![]);
    assert_eq!(shell.state().inject.mcp.len(), 1, "清单一换就整份替换");
    assert_eq!(shell.state().inject.mcp[0].id, "b");
}

#[test]
fn skill_writes_reach_the_adapter_with_the_draft() {
    let mut shell = Shell::new(adapter(), inject_caps());
    let request = shell.save_skill(draft("probe")).expect("save");
    match &request.command {
        AdapterCommand::SaveSkill { skill } => {
            assert_eq!(skill.name, "probe");
            assert_eq!(skill.scope, SkillScope::User);
        }
        other => panic!("期望 SaveSkill，得到 {other:?}"),
    }

    let saved = tui_model::SkillSpec {
        name: "probe".to_owned(),
        description: "probe".to_owned(),
        injected: true,
        ..Default::default()
    };
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::SkillSaved(saved),
    });
    assert!(!shell.state().inject.awaiting());
    assert!(shell.state().inject.error.is_none());
    // 内容以技能目录为准，注入面的应答不往会话缓存里写东西
    assert!(shell.state().sessions.attached().is_empty());
}

#[test]
fn ensure_inject_replays_once_per_snapshot() {
    let mut shell = Shell::new(adapter(), inject_caps());
    shell.set_inject_catalog(vec![server("probe")], vec!["/skills".to_owned()]);

    let requests = shell.ensure_inject();
    assert_eq!(requests.len(), 2, "一条对齐加一条挂根");
    assert!(matches!(
        requests[0].command,
        AdapterCommand::ApplyMcp { .. }
    ));
    match &requests[1].command {
        AdapterCommand::MountSkill { path, mounted } => {
            assert_eq!(path, "/skills");
            assert!(mounted);
        }
        other => panic!("期望 MountSkill，得到 {other:?}"),
    }
    assert!(shell.ensure_inject().is_empty(), "同一份快照只发一轮");

    shell.set_inject_catalog(
        vec![server("probe"), server("other")],
        vec!["/skills".to_owned()],
    );
    assert_eq!(shell.ensure_inject().len(), 2, "清单变了要重放");

    shell.state.replace_capabilities(inject_caps());
    assert_eq!(shell.ensure_inject().len(), 2, "能力快照变了也要重放");
}

#[test]
fn an_empty_catalog_still_reconciles() {
    let mut shell = Shell::new(adapter(), inject_caps());
    let requests = shell.ensure_inject();
    assert_eq!(requests.len(), 1, "空清单也要发一轮，把上一次注入的撤掉");
    match &requests[0].command {
        AdapterCommand::ApplyMcp { servers } => assert!(servers.is_empty()),
        other => panic!("期望 ApplyMcp，得到 {other:?}"),
    }
}

#[test]
fn ensure_inject_is_silent_without_the_capabilities() {
    let mut shell = Shell::new(adapter(), crate::support::caps());
    shell.set_inject_catalog(vec![server("probe")], vec!["/skills".to_owned()]);
    assert!(
        shell.ensure_inject().is_empty(),
        "既不能对齐也不能挂根时不发空请求"
    );
}

#[test]
fn unknown_reply_shapes_are_protocol_errors() {
    let mut shell = Shell::new(adapter(), inject_caps());
    let request = shell.list_mcp().expect("list");
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::SessionList(vec![meta("s-1")]),
    });
    assert!(change.last_error.is_some(), "形状对不上是适配器违约");
}
