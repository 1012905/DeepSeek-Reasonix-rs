//! 确定性夹具：图片 blob、UI 选项/表单、模型/代理/状态/待办等脚本数据

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::json;
use sha2::{Digest, Sha256};
use tui_model::{
    AgentSpec, BlobRef, CommandSpec, CompletionItem, CompletionKind, ModelSpec, PermissionMode,
    PermissionState, ProviderSpec, SkillSpec, StatusField, StatusTone, SubagentState,
    SubagentStatus, TodoItem, TodoStatus, UiField, UiFieldKind, UiOption,
};

pub(super) const PIXEL_PNG: &[u8] = include_bytes!("../../fixtures/pixel.png");
pub(super) const GRADIENT_PNG: &[u8] = include_bytes!("../../fixtures/gradient.png");

pub(super) fn fixture_blob(id: &str, name: &str, bytes: &[u8]) -> BlobRef {
    BlobRef {
        id: id.to_owned(),
        mime: "image/png".to_owned(),
        size: bytes.len() as u64,
        sha256: sha256_hex(bytes),
        name: Some(name.to_owned()),
    }
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn approval_options() -> Vec<UiOption> {
    vec![
        UiOption {
            id: "allow".to_owned(),
            label: "Allow once".to_owned(),
            description: Some("Run this mock tool once.".to_owned()),
            destructive: false,
        },
        UiOption {
            id: "deny".to_owned(),
            label: "Deny".to_owned(),
            description: None,
            destructive: true,
        },
    ]
}

pub(super) fn permission_state(mode: &str) -> PermissionState {
    PermissionState {
        mode: mode.to_owned(),
        modes: [
            ("readOnly", "只读"),
            ("dontAsk", "自动拒绝"),
            ("ask", "每次询问"),
            ("auto", "自动批准"),
            ("yolo", "全部放行"),
        ]
        .into_iter()
        .map(|(id, label)| PermissionMode {
            id: id.to_owned(),
            label: label.to_owned(),
            description: None,
        })
        .collect(),
    }
}

pub(super) fn question_options() -> Vec<UiOption> {
    vec![
        UiOption {
            id: "a".to_owned(),
            label: "Option A".to_owned(),
            description: None,
            destructive: false,
        },
        UiOption {
            id: "b".to_owned(),
            label: "Option B".to_owned(),
            description: None,
            destructive: false,
        },
    ]
}

pub(super) fn plan_options() -> Vec<UiOption> {
    vec![
        UiOption {
            id: "approve".to_owned(),
            label: "Approve plan".to_owned(),
            description: None,
            destructive: false,
        },
        UiOption {
            id: "revise".to_owned(),
            label: "Request revision".to_owned(),
            description: None,
            destructive: false,
        },
    ]
}

pub(super) fn form_fields() -> Vec<UiField> {
    vec![
        UiField {
            id: "name".to_owned(),
            label: "名称".to_owned(),
            kind: UiFieldKind::Text,
            required: true,
            default: None,
            options: Vec::new(),
            placeholder: Some("输入名称".to_owned()),
            max_len: Some(80),
            multiple: false,
            custom: false,
            description: None,
        },
        UiField {
            id: "note".to_owned(),
            label: "备注".to_owned(),
            kind: UiFieldKind::Multiline,
            required: false,
            default: None,
            options: Vec::new(),
            placeholder: None,
            max_len: Some(400),
            multiple: false,
            custom: false,
            description: None,
        },
        UiField {
            id: "mode".to_owned(),
            label: "模式".to_owned(),
            kind: UiFieldKind::Select,
            required: true,
            default: Some(json!("safe")),
            options: [("safe", "安全"), ("fast", "快速"), ("strict", "严格")]
                .into_iter()
                .map(|(id, label)| UiOption {
                    id: id.to_owned(),
                    label: label.to_owned(),
                    description: None,
                    destructive: false,
                })
                .collect(),
            placeholder: None,
            max_len: None,
            multiple: false,
            custom: false,
            description: None,
        },
        UiField {
            id: "confirm".to_owned(),
            label: "确认".to_owned(),
            kind: UiFieldKind::Bool,
            required: true,
            default: Some(json!(false)),
            options: Vec::new(),
            placeholder: None,
            max_len: None,
            multiple: false,
            custom: false,
            description: None,
        },
        UiField {
            id: "topics".to_owned(),
            label: "兴趣话题".to_owned(),
            kind: UiFieldKind::Select,
            required: false,
            default: None,
            options: [("ai", "AI/大模型"), ("game", "游戏")]
                .into_iter()
                .map(|(id, label)| UiOption {
                    id: id.to_owned(),
                    label: label.to_owned(),
                    description: None,
                    destructive: false,
                })
                .collect(),
            placeholder: None,
            max_len: None,
            multiple: true,
            custom: true,
            description: Some("可多选，也可以直接写自己的".to_owned()),
        },
        UiField {
            id: "flavor".to_owned(),
            label: "口味".to_owned(),
            kind: UiFieldKind::Select,
            required: false,
            default: None,
            options: [("mild", "清淡"), ("spicy", "重口")]
                .into_iter()
                .map(|(id, label)| UiOption {
                    id: id.to_owned(),
                    label: label.to_owned(),
                    description: None,
                    destructive: false,
                })
                .collect(),
            placeholder: None,
            max_len: None,
            multiple: false,
            custom: true,
            description: Some("单选，允许自定义回答".to_owned()),
        },
    ]
}

pub(super) fn mock_todos(completed: bool) -> Vec<TodoItem> {
    let status = if completed {
        TodoStatus::Completed
    } else {
        TodoStatus::Pending
    };
    vec![
        TodoItem {
            id: "todo-1".to_owned(),
            content: "阅读 L5 计划".to_owned(),
            status: TodoStatus::Completed,
            active_form: None,
        },
        TodoItem {
            id: "todo-2".to_owned(),
            content: if completed {
                "画布局"
            } else {
                "画布局（进行中）"
            }
            .to_owned(),
            status: if completed {
                TodoStatus::Completed
            } else {
                TodoStatus::InProgress
            },
            active_form: Some("画布局".to_owned()),
        },
        TodoItem {
            id: "todo-3".to_owned(),
            content: "实现 S0 协议".to_owned(),
            status,
            active_form: None,
        },
    ]
}

pub(super) fn mock_subagents(status: SubagentStatus) -> Vec<SubagentState> {
    vec![SubagentState {
        id: "sub-1".to_owned(),
        parent_call_id: Some("call-t-1".to_owned()),
        title: "布局调研".to_owned(),
        status,
        summary: Some("参考终端布局".to_owned()),
    }]
}

pub(super) fn mock_models() -> Vec<ModelSpec> {
    vec![
        ModelSpec {
            id: default_model().to_owned(),
            label: "Mock 1".to_owned(),
            provider: None,
            description: Some("快速".to_owned()),
            is_default: true,
            efforts: ["default", "low", "high"].map(str::to_owned).to_vec(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        },
        // 第二档模型没有可调等级：选中它时状态行不该出现思考段
        ModelSpec {
            id: "mock-2".to_owned(),
            label: "Mock 2".to_owned(),
            provider: None,
            description: Some("精确".to_owned()),
            is_default: false,
            efforts: Vec::new(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        },
    ]
}

pub(super) fn mock_providers() -> Vec<ProviderSpec> {
    vec![ProviderSpec {
        id: "mock".to_owned(),
        label: "Mock Provider".to_owned(),
        protocol: Some("openai".to_owned()),
        base_url: Some("http://127.0.0.1:8080/v1".to_owned()),
        headers: BTreeMap::from([("X-Mock".to_owned(), "1".to_owned())]),
        has_key: true,
        editable: true,
        removable: true,
        models: mock_models(),
    }]
}

pub(super) fn default_model() -> &'static str {
    "mock-1"
}

pub(super) fn mock_agents() -> &'static [AgentSpec] {
    static AGENTS: LazyLock<Vec<AgentSpec>> = LazyLock::new(|| {
        vec![
            AgentSpec {
                id: default_agent().to_owned(),
                label: "Build".to_owned(),
                description: Some("执行与修改".to_owned()),
                is_default: true,
            },
            AgentSpec {
                id: "mock-plan".to_owned(),
                label: "Plan".to_owned(),
                description: Some("只读规划".to_owned()),
                is_default: false,
            },
        ]
    });
    &AGENTS
}

pub(super) fn default_agent() -> &'static str {
    "mock-build"
}

pub(super) fn mock_status_fields() -> Vec<StatusField> {
    vec![
        StatusField {
            id: "effort".to_owned(),
            label: "effort".to_owned(),
            value: "medium".to_owned(),
            tone: StatusTone::Normal,
            priority: 3,
        },
        StatusField {
            id: "context".to_owned(),
            label: "ctx".to_owned(),
            value: "42k/∞".to_owned(),
            tone: StatusTone::Dim,
            priority: 2,
        },
    ]
}

pub(super) fn mock_skills() -> Vec<SkillSpec> {
    vec![
        SkillSpec {
            name: "mock-review".to_owned(),
            description: "按清单过一遍改动".to_owned(),
            when_to_use: Some("提交前自查".to_owned()),
            ..Default::default()
        },
        SkillSpec {
            // 与适配器命令同名：前端不注册 `/mock.status` 这个别名，只能用 `/skill:mock.status`
            name: "mock.status".to_owned(),
            description: "把会话要点整理成一页".to_owned(),
            ..Default::default()
        },
    ]
}

pub(super) fn mock_commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            name: "mock.set-profile".to_owned(),
            description: "切换 mock 能力档".to_owned(),
            args_hint: Some("full|core".to_owned()),
        },
        CommandSpec {
            name: "mock.status".to_owned(),
            description: "刷新状态字段".to_owned(),
            args_hint: None,
        },
        CommandSpec {
            name: "mock.todo".to_owned(),
            description: "刷新待办".to_owned(),
            args_hint: None,
        },
        CommandSpec {
            name: "mock.subagent".to_owned(),
            description: "刷新子代理".to_owned(),
            args_hint: None,
        },
        CommandSpec {
            name: "mock.suspend".to_owned(),
            description: "让前端挂起".to_owned(),
            args_hint: Some("text".to_owned()),
        },
        CommandSpec {
            name: "mock.resume".to_owned(),
            description: "解除前端挂起".to_owned(),
            args_hint: None,
        },
        CommandSpec {
            name: "mock.exit".to_owned(),
            description: "请求前端退出".to_owned(),
            args_hint: Some("text".to_owned()),
        },
    ]
}

pub(super) fn mock_files() -> Vec<CompletionItem> {
    let file = |value: &str| CompletionItem {
        value: value.to_owned(),
        label: value.to_owned(),
        detail: None,
        kind: CompletionKind::File,
    };
    vec![
        file("src/main.rs"),
        file("src/lib.rs"),
        file("docs/requirements.md"),
        file("docs/plan/l5-plan.md"),
        CompletionItem {
            value: "crates/".to_owned(),
            label: "crates/".to_owned(),
            detail: Some("目录".to_owned()),
            kind: CompletionKind::Directory,
        },
        file("crates/ui/src/lib.rs"),
    ]
}

/// 系统提示词：多行，折叠行只显示首行，展开看到全文
pub(super) fn system_prompt() -> String {
    [
        "You are the mock coding agent.",
        "Keep diffs small and the transcript readable.",
        "Tools run inside the workspace only.",
    ]
    .join("\n")
}

/// 轨迹脚本注入的两段上下文：来源不同，供上下文行与展开验收
pub(super) fn trajectory_contexts() -> [(String, String); 2] {
    [
        (
            "system_reminder".to_owned(),
            "<system-reminder>\n当前目录是 agent-tui，改动前先读一遍投影。\n</system-reminder>"
                .to_owned(),
        ),
        (
            "workspace".to_owned(),
            "工作区：crates/ui 负责版面，crates/shell 负责投影。".to_owned(),
        ),
    ]
}
