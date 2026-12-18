//! 注入面一致性：MCP 对齐与会话级集合、技能写入边界、挂载与能力矩阵

use std::collections::BTreeMap;

use tui_model::{
    McpServerSpec, McpState, McpStatus, McpTransport, SkillDraft, SkillScope, SkillSpec, caps,
};
use tui_protocol::{
    McpApplyParams, McpApplyResult, McpListParams, McpListResult, SessionCreateParams,
    SessionCreateResult, SkillEnabledParams, SkillMountParams, SkillRemoveParams, SkillSaveParams,
    SkillSaveResult, SkillsListParams, SkillsListResult, method,
};

use crate::client::Client;

fn stdio(id: &str) -> McpServerSpec {
    McpServerSpec {
        id: id.to_owned(),
        transport: McpTransport::Stdio,
        command: Some("node".to_owned()),
        args: vec![format!("{id}.mjs")],
        env: BTreeMap::new(),
        url: None,
        headers: BTreeMap::new(),
        enabled: true,
    }
}

fn remote(id: &str) -> McpServerSpec {
    McpServerSpec {
        id: id.to_owned(),
        transport: McpTransport::Http,
        command: None,
        args: Vec::new(),
        env: BTreeMap::new(),
        url: Some(format!("https://{id}.example/mcp")),
        headers: BTreeMap::new(),
        enabled: true,
    }
}

fn list(client: &mut Client) -> Vec<McpState> {
    serde_json::from_value(
        client
            .call("mcp-list", method::MCP_LIST, &McpListParams {})
            .expect("mcp.list"),
    )
    .map(|result: McpListResult| result.servers)
    .expect("list result")
}

fn apply(client: &mut Client, servers: Vec<McpServerSpec>) -> Vec<McpState> {
    serde_json::from_value(
        client
            .call("mcp-apply", method::MCP_APPLY, &McpApplyParams { servers })
            .expect("mcp.apply"),
    )
    .map(|result: McpApplyResult| result.servers)
    .expect("apply result")
}

fn skills(client: &mut Client) -> Vec<SkillSpec> {
    serde_json::from_value(
        client
            .call(
                "skills",
                method::SKILLS_LIST,
                &SkillsListParams {
                    session: None,
                    cwd: None,
                },
            )
            .expect("skills.list"),
    )
    .map(|result: SkillsListResult| result.skills)
    .expect("skills result")
}

fn save(client: &mut Client, name: &str) -> SkillSpec {
    serde_json::from_value(
        client
            .call(
                "skill-save",
                method::SKILL_SAVE,
                &SkillSaveParams {
                    skill: SkillDraft {
                        name: name.to_owned(),
                        description: "probe".to_owned(),
                        body: "Say the word probe.".to_owned(),
                        scope: SkillScope::User,
                    },
                },
            )
            .expect("skill.save"),
    )
    .map(|result: SkillSaveResult| result.skill)
    .expect("save result")
}

fn statuses(rows: &[McpState]) -> Vec<(&str, McpStatus)> {
    rows.iter()
        .map(|row| (row.id.as_str(), row.status))
        .collect()
}

#[test]
fn apply_round_trips_states_and_replays_identically() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    for id in [caps::MCP_LIST, caps::MCP_MANAGE, caps::MCP_SESSION] {
        assert!(init.capabilities.contains(id), "{id} 缺声明");
    }

    let mut broken = stdio("broken");
    broken.command = None;
    let mut off = stdio("off");
    off.enabled = false;

    let servers = vec![stdio("probe"), off, broken, remote("docs")];
    let rows = apply(&mut client, servers.clone());
    assert_eq!(
        statuses(&rows),
        [
            ("broken", McpStatus::Failed),
            ("docs", McpStatus::Connected),
            ("off", McpStatus::Disabled),
            ("probe", McpStatus::Connected),
        ],
        "单条连不上不拖垮整份对齐"
    );
    let broken_row = rows.iter().find(|row| row.id == "broken").expect("broken");
    assert!(broken_row.error.is_some(), "失败行要带原因");
    assert_eq!(
        rows.iter()
            .find(|row| row.id == "probe")
            .and_then(|row| row.tools),
        Some(2)
    );

    let again = apply(&mut client, servers);
    assert_eq!(again, rows, "重放同一份清单结果不变");

    assert!(apply(&mut client, Vec::new()).is_empty(), "空清单即清空");
    assert!(list(&mut client).is_empty());
    client.shutdown();
}

#[test]
fn session_scoped_servers_outlive_a_process_wide_apply() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    apply(&mut client, vec![stdio("global")]);

    let created: SessionCreateResult = serde_json::from_value(
        client
            .call(
                "create-with-mcp",
                method::SESSION_CREATE,
                &SessionCreateParams {
                    mcp: vec![stdio("scoped")],
                    ..SessionCreateParams::default()
                },
            )
            .expect("session.create with mcp"),
    )
    .expect("create result");
    assert_eq!(created.session.id.as_str(), "s-1");

    assert_eq!(
        statuses(&list(&mut client)),
        [
            ("global", McpStatus::Connected),
            ("scoped", McpStatus::Connected)
        ],
        "会话级集合也进投影"
    );

    apply(&mut client, Vec::new());
    assert_eq!(
        statuses(&list(&mut client)),
        [("scoped", McpStatus::Connected)],
        "进程级清空不影响会话级"
    );
    client.shutdown();
}

#[test]
fn skill_writes_stay_inside_the_injected_copy() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let initial = skills(&mut client);
    assert_eq!(initial.len(), 2, "agent 自带两个技能");
    assert!(initial.iter().all(|skill| !skill.injected));

    let saved = save(&mut client, "probe");
    assert!(saved.injected);
    assert_eq!(saved.scope, Some(SkillScope::User));
    assert_eq!(saved.enabled, Some(true));

    let listed = skills(&mut client);
    assert_eq!(listed.len(), 3);
    assert!(
        listed
            .iter()
            .any(|skill| skill.name == "probe" && skill.injected)
    );

    client
        .call(
            "disable",
            method::SKILL_ENABLED,
            &SkillEnabledParams {
                name: "probe".to_owned(),
                enabled: false,
            },
        )
        .expect("skill.enabled");
    assert_eq!(
        skills(&mut client)
            .into_iter()
            .find(|skill| skill.name == "probe")
            .and_then(|skill| skill.enabled),
        Some(false)
    );

    client
        .call(
            "remove",
            method::SKILL_REMOVE,
            &SkillRemoveParams {
                name: "probe".to_owned(),
            },
        )
        .expect("skill.remove");
    assert_eq!(skills(&mut client).len(), 2);

    // agent 自带的那一份碰不得
    let error = client
        .call(
            "remove-agent",
            method::SKILL_REMOVE,
            &SkillRemoveParams {
                name: "mock-review".to_owned(),
            },
        )
        .expect_err("agent 自带技能不该被删");
    assert!(error.message.contains("provided by the agent"), "{error:?}");

    let error = client
        .call(
            "save-agent",
            method::SKILL_SAVE,
            &SkillSaveParams {
                skill: SkillDraft {
                    name: "mock-review".to_owned(),
                    description: String::new(),
                    body: "overwrite".to_owned(),
                    scope: SkillScope::Project,
                },
            },
        )
        .expect_err("agent 自带技能不该被覆盖");
    assert!(error.message.contains("provided by the agent"), "{error:?}");

    // 空正文是参数错误，不是业务拒绝
    let error = client
        .call(
            "save-empty",
            method::SKILL_SAVE,
            &SkillSaveParams {
                skill: SkillDraft {
                    name: "empty".to_owned(),
                    description: String::new(),
                    body: "  ".to_owned(),
                    scope: SkillScope::User,
                },
            },
        )
        .expect_err("空正文要拒");
    assert!(error.message.contains("needs a body"), "{error:?}");
    client.shutdown();
}

#[test]
fn mounting_requires_a_real_directory_and_is_idempotent() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    assert!(init.capabilities.contains(caps::SKILLS_MOUNT));

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().display().to_string();
    for _ in 0..2 {
        client
            .call(
                "mount",
                method::SKILL_MOUNT,
                &SkillMountParams {
                    path: path.clone(),
                    mounted: true,
                },
            )
            .expect("mount twice is fine");
    }
    client
        .call(
            "unmount",
            method::SKILL_MOUNT,
            &SkillMountParams {
                path: path.clone(),
                mounted: false,
            },
        )
        .expect("unmount");

    let missing = dir.path().join("nope").display().to_string();
    let error = client
        .call(
            "mount-missing",
            method::SKILL_MOUNT,
            &SkillMountParams {
                path: missing,
                mounted: true,
            },
        )
        .expect_err("不存在的根要拒");
    assert!(error.message.contains("not a directory"), "{error:?}");
    client.shutdown();
}

#[test]
fn apply_validates_the_catalog_shape() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();

    let error = client
        .call(
            "duplicate",
            method::MCP_APPLY,
            &McpApplyParams {
                servers: vec![stdio("probe"), stdio("probe")],
            },
        )
        .expect_err("同名两条要拒");
    assert!(error.message.contains("declared twice"), "{error:?}");

    let mut empty = stdio("probe");
    empty.id = "  ".to_owned();
    let error = client
        .call(
            "empty-id",
            method::MCP_APPLY,
            &McpApplyParams {
                servers: vec![empty],
            },
        )
        .expect_err("空 id 要拒");
    assert!(error.message.contains("id is required"), "{error:?}");

    let mut sse = stdio("probe");
    sse.transport = McpTransport::Sse;
    let error = client
        .call(
            "sse",
            method::MCP_APPLY,
            &McpApplyParams { servers: vec![sse] },
        )
        .expect_err("mock 不接 sse");
    assert!(error.message.contains("unsupported transport"), "{error:?}");

    // 会话级集合走同一套形状检查
    let error = client
        .call(
            "create-duplicate",
            method::SESSION_CREATE,
            &SessionCreateParams {
                mcp: vec![remote("probe"), remote("probe")],
                ..SessionCreateParams::default()
            },
        )
        .expect_err("会话级集合同样要查重");
    assert!(error.message.contains("declared twice"), "{error:?}");
    client.shutdown();
}

#[test]
fn each_channel_is_gated_on_its_own_capability() {
    // 只能读：对齐与挂根都被挡在能力门上
    let mut read_only = Client::spawn(
        "full",
        &["--disable", "mcp.manage", "--disable", "skills.manage"],
    );
    let init = read_only.initialize();
    assert!(init.capabilities.contains(caps::MCP_LIST));
    assert!(!init.capabilities.contains(caps::MCP_MANAGE));
    assert!(!init.capabilities.contains(caps::SKILLS_MANAGE));
    assert!(init.capabilities.contains(caps::SKILLS_MOUNT));

    let error = read_only
        .call(
            "apply",
            method::MCP_APPLY,
            &McpApplyParams {
                servers: vec![stdio("probe")],
            },
        )
        .expect_err("没 mcp.manage 不能对齐");
    assert!(error.message.contains("mcp.manage"), "{error:?}");

    let error = read_only
        .call(
            "save",
            method::SKILL_SAVE,
            &SkillSaveParams {
                skill: SkillDraft {
                    name: "probe".to_owned(),
                    description: String::new(),
                    body: "body".to_owned(),
                    scope: SkillScope::User,
                },
            },
        )
        .expect_err("没 skills.manage 不能写");
    assert!(error.message.contains("skills.manage"), "{error:?}");
    assert_eq!(skills(&mut read_only).len(), 2, "目录仍然读得到");

    let dir = tempfile::tempdir().expect("tempdir");
    read_only
        .call(
            "mount",
            method::SKILL_MOUNT,
            &SkillMountParams {
                path: dir.path().display().to_string(),
                mounted: true,
            },
        )
        .expect("挂根是另一条通道");
    read_only.shutdown();

    // core 档没有注入面
    let mut core = Client::spawn("core", &[]);
    core.initialize();
    let error = core
        .call("list", method::MCP_LIST, &McpListParams {})
        .expect_err("core 没有注入面");
    assert!(error.message.contains("mcp.list"), "{error:?}");
    core.shutdown();

    // 不声明 mcp.session 时，建会话带集合要被拒
    let mut no_session = Client::spawn("full", &["--disable", "mcp.session"]);
    no_session.initialize();
    let error = no_session
        .call(
            "create",
            method::SESSION_CREATE,
            &SessionCreateParams {
                mcp: vec![stdio("probe")],
                ..SessionCreateParams::default()
            },
        )
        .expect_err("没 mcp.session 不能带集合");
    assert!(error.message.contains("mcp.session"), "{error:?}");
    no_session.shutdown();
}
