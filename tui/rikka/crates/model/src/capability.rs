//! 能力契约：稳定 id、域分组、依赖、声明集合与解析结果
//!
//! 域只是命名空间，不可声明；依赖由 feature 节点上的 `requires`（硬）与
//! `degrades`（软）表达。声明集合经 [`ResolvedCapabilities`] 解析成有效集：
//! 硬前置缺失阻断节点及其下游，软前置缺失只降级，planned 永不生效

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 域：纯命名空间，不可声明，也不参与阻断
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapabilityGroup {
    pub id: &'static str,
}

/// feature 是否可声明
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityKind {
    Feature,
    Planned,
}

/// 一个 feature 节点
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapabilityNode {
    pub id: &'static str,
    pub kind: CapabilityKind,
    pub requires: &'static [&'static str],
    pub degrades: &'static [&'static str],
}

macro_rules! capability_catalog {
    (
        groups { $($group_id:literal),* $(,)? }
        features {
            $(
                $kind:ident $const_name:ident = $id:literal,
                requires [$($req:literal),*],
                degrades [$($deg:literal),*];
            )*
        }
    ) => {
        /// 前端与适配器共用的能力 id
        pub mod caps {
            $(pub const $const_name: &str = $id;)*
        }

        pub const GROUPS: &[CapabilityGroup] = &[
            $(CapabilityGroup { id: $group_id }),*
        ];

        pub const NODES: &[CapabilityNode] = &[
            $(
                CapabilityNode {
                    id: $id,
                    kind: CapabilityKind::$kind,
                    requires: &[$($req),*],
                    degrades: &[$($deg),*],
                }
            ),*
        ];
    };
}

capability_catalog! {
    groups {
        "chat",
        "prompt",
        "tasks",
        "goal",
        "sessions",
        "interaction",
        "models",
        "providers",
        "agents",
        "files",
        "commands",
        "skills",
        "mcp",
        "status",
        "events",
        "context",
    }
    features {
        Feature CHAT_STREAM = "chat.stream", requires [], degrades [];
        Feature CHAT_REASONING = "chat.reasoning", requires [], degrades [];
        Feature CHAT_TOOLS = "chat.tools", requires [], degrades [];
        Feature CHAT_DIFF = "chat.diff", requires [], degrades [];
        Feature CHAT_IMAGES = "chat.images", requires [], degrades [];

        Feature PROMPT_SEND = "prompt.send", requires [], degrades [];
        Feature PROMPT_DELIVERY = "prompt.delivery", requires ["prompt.send"], degrades [];
        Feature PROMPT_ATTACHMENTS = "prompt.attachments", requires ["prompt.send"], degrades [];

        Feature TASKS_TODOS = "tasks.todos", requires [], degrades [];
        Feature TASKS_SUBAGENTS = "tasks.subagents", requires [], degrades [];

        Feature GOAL_STATE = "goal.state", requires [], degrades [];
        Feature GOAL_CONTROL = "goal.control", requires ["goal.state"], degrades [];
        Feature GOAL_BUDGET = "goal.budget", requires ["goal.control"], degrades [];

        Feature SESSIONS_LIST = "sessions.list", requires [], degrades [];
        Feature SESSIONS_CREATE = "sessions.create", requires [], degrades [];
        Feature SESSIONS_DELETE = "sessions.delete", requires [], degrades [];
        Feature SESSIONS_TITLE = "sessions.title", requires [], degrades [];
        Feature SESSIONS_INTERRUPT = "sessions.interrupt", requires [], degrades [];
        // 打断时保留排队 follow_up；不支持的后端只能清空
        Feature SESSIONS_INTERRUPT_KEEP_QUEUE = "sessions.interrupt_keep_queue", requires ["sessions.interrupt"], degrades [];
        Feature SESSIONS_COMPACT = "sessions.compact", requires [], degrades [];
        Planned SESSIONS_EXPORT = "sessions.export", requires [], degrades [];
        Feature SESSIONS_REPLAY = "sessions.replay", requires [], degrades [];
        Feature SESSIONS_PARK = "sessions.park", requires [], degrades ["sessions.replay"];
        Feature SESSIONS_SWITCH_RUNNING = "sessions.switch_running", requires ["sessions.park"], degrades [];
        Feature SESSIONS_FORK = "sessions.fork", requires ["sessions.park"], degrades [];
        Feature SESSIONS_REWIND = "sessions.rewind", requires ["sessions.replay"], degrades [];

        Feature INTERACTION_APPROVALS = "interaction.approvals", requires [], degrades [];
        Feature INTERACTION_PERMISSION = "interaction.permission", requires [], degrades [];
        Feature INTERACTION_QUESTIONS = "interaction.questions", requires [], degrades [];
        Feature INTERACTION_PLAN_REVIEW = "interaction.plan_review", requires [], degrades [];
        Feature INTERACTION_SUSPEND = "interaction.suspend", requires [], degrades [];
        Feature INTERACTION_EXIT = "interaction.exit", requires [], degrades [];

        Feature MODELS_LIST = "models.list", requires [], degrades [];
        Feature MODELS_SWITCH = "models.switch", requires ["models.list"], degrades [];
        Feature MODELS_EFFORT = "models.effort", requires ["models.list"], degrades [];
        // 没有供应商概念时，仍可编辑模型元数据
        Feature MODELS_EDIT = "models.edit", requires ["models.list"], degrades [];

        Feature PROVIDERS_LIST = "providers.list", requires [], degrades [];
        Feature PROVIDERS_EDIT = "providers.edit", requires ["providers.list"], degrades [];
        Feature PROVIDERS_PROBE = "providers.probe", requires ["providers.list"], degrades [];

        Feature AGENTS_LIST = "agents.list", requires [], degrades [];
        Feature AGENTS_SWITCH = "agents.switch", requires ["agents.list"], degrades [];

        Feature FILES_COMPLETE = "files.complete", requires [], degrades [];
        Planned FILES_SHARED = "files.shared", requires [], degrades [];

        Feature COMMANDS_INVOKE = "commands.invoke", requires [], degrades [];
        Feature COMMANDS_LIST = "commands.list", requires ["commands.invoke"], degrades [];

        Feature SKILLS_INVOKE = "skills.invoke", requires ["chat.stream", "prompt.send"], degrades [];
        Feature SKILLS_LIST = "skills.list", requires ["skills.invoke"], degrades [];
        // 写技能内容与注册外部技能根是两条通道：有前者的后端往往不能注册路径，反之亦然
        Feature SKILLS_MANAGE = "skills.manage", requires ["skills.list"], degrades [];
        Feature SKILLS_MOUNT = "skills.mount", requires ["skills.list"], degrades [];

        Feature MCP_LIST = "mcp.list", requires [], degrades [];
        Feature MCP_MANAGE = "mcp.manage", requires ["mcp.list"], degrades [];
        // 会话级集合只能随 session.create 带下去，没这个能力就整条不生效
        Feature MCP_SESSION = "mcp.session", requires ["sessions.create"], degrades [];

        Feature STATUS_FIELDS = "status.fields", requires [], degrades [];
        Feature STATUS_USAGE = "status.usage", requires [], degrades [];
        Feature STATUS_COST = "status.cost", requires ["status.fields"], degrades [];

        Feature EVENTS_TIMESTAMP = "events.timestamp", requires [], degrades [];
        Feature CONTEXT_INJECT = "context.inject", requires [], degrades [];
    }
}

/// 适配器发布的能力 id 集合，序列化为 JSON 字符串数组
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct CapabilitySet {
    entries: BTreeSet<String>,
}

impl CapabilitySet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, id: impl Into<String>) -> &mut Self {
        self.entries.insert(id.into());
        self
    }

    pub fn with(mut self, id: impl Into<String>) -> Self {
        self.insert(id);
        self
    }

    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(feature = "test-support")]
impl CapabilitySet {
    /// 测试辅助：递归补齐硬前置，避免测试里只声明部分能力时被静默阻断
    pub fn with_hard_deps(mut self) -> Self {
        loop {
            let mut added = false;
            for node in NODES {
                if !self.contains(node.id) {
                    continue;
                }
                for required in node.requires {
                    if !self.contains(required) {
                        self.insert(*required);
                        added = true;
                    }
                }
            }
            if !added {
                break;
            }
        }
        self
    }
}

/// 一个 feature 节点在解析后的状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeStatus {
    /// 已声明、硬前置全部生效；软前置缺失时是 [`NodeStatus::Degraded`]
    Effective,
    /// 已声明但缺硬前置；`missing` 是直接前置，它自己也可能被阻断
    Blocked { missing: &'static str },
    /// 已声明、硬前置满足，但软前置未生效：能力保留，走降级路径
    Degraded { missing: &'static str },
    /// 保留 id 的未落地能力，永不生效
    Planned,
    /// 未声明
    Missing,
}

impl NodeStatus {
    /// 对门控而言是否可用：降级节点仍然生效
    pub const fn is_effective(self) -> bool {
        matches!(self, Self::Effective | Self::Degraded { .. })
    }
}

/// 一条能力诊断；`Unknown` 携带原始声明，其余指向目录内的节点
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityIssue {
    Blocked {
        capability: &'static str,
        missing: &'static str,
    },
    Degraded {
        capability: &'static str,
        missing: &'static str,
    },
    Planned {
        capability: &'static str,
    },
    Unknown {
        id: String,
    },
}

/// 声明集合的解析结果：前端和 UI 的能力门控只认有效集
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedCapabilities {
    declared: CapabilitySet,
    effective: CapabilitySet,
    statuses: BTreeMap<&'static str, NodeStatus>,
    unknown: Vec<String>,
}

impl ResolvedCapabilities {
    pub fn resolve(declared: &CapabilitySet) -> Self {
        let mut memo = BTreeMap::new();
        for node in NODES {
            resolve_node(node.id, declared, &mut memo, &mut BTreeSet::new());
        }
        let effective = memo
            .iter()
            .filter(|(_, status)| status.is_effective())
            .fold(CapabilitySet::new(), |mut set, (id, _)| {
                set.insert(*id);
                set
            });
        let unknown = declared
            .iter()
            .filter(|id| !NODES.iter().any(|node| node.id == *id))
            .map(str::to_owned)
            .collect();
        Self {
            declared: declared.clone(),
            effective,
            statuses: memo,
            unknown,
        }
    }

    /// 本次解析依据的声明快照
    pub fn declared(&self) -> &CapabilitySet {
        &self.declared
    }

    /// 生效集：`Effective` 与 `Degraded` 的并集
    pub fn effective(&self) -> &CapabilitySet {
        &self.effective
    }

    pub fn has(&self, id: &str) -> bool {
        self.effective.contains(id)
    }

    pub fn status(&self, id: &str) -> NodeStatus {
        self.statuses
            .get(id)
            .copied()
            .unwrap_or(NodeStatus::Missing)
    }

    /// 声明了但目录里没有的 id，含被声明成能力的域
    pub fn unknown(&self) -> &[String] {
        &self.unknown
    }

    /// 需要进诊断的条目：阻断、降级、声明了 planned、未知 id
    pub fn issues(&self) -> Vec<CapabilityIssue> {
        let mut issues = Vec::new();
        for node in NODES {
            match self.status(node.id) {
                NodeStatus::Blocked { missing } => issues.push(CapabilityIssue::Blocked {
                    capability: node.id,
                    missing,
                }),
                NodeStatus::Degraded { missing } => issues.push(CapabilityIssue::Degraded {
                    capability: node.id,
                    missing,
                }),
                NodeStatus::Planned if self.declared.contains(node.id) => {
                    issues.push(CapabilityIssue::Planned {
                        capability: node.id,
                    });
                }
                _ => {}
            }
        }
        issues.extend(
            self.unknown
                .iter()
                .cloned()
                .map(|id| CapabilityIssue::Unknown { id }),
        );
        issues
    }
}

/// 深先解析一个节点；硬前置缺失时直接阻断，软前置缺失只降级
///
/// 目录本身保证硬依赖无环（见目录自检），`visiting` 只是防御性兜底
fn resolve_node(
    id: &'static str,
    declared: &CapabilitySet,
    memo: &mut BTreeMap<&'static str, NodeStatus>,
    visiting: &mut BTreeSet<&'static str>,
) -> NodeStatus {
    if let Some(status) = memo.get(id) {
        return *status;
    }
    let Some(node) = NODES.iter().find(|node| node.id == id) else {
        return NodeStatus::Missing;
    };
    if node.kind == CapabilityKind::Planned {
        memo.insert(id, NodeStatus::Planned);
        return NodeStatus::Planned;
    }
    if !declared.contains(id) {
        memo.insert(id, NodeStatus::Missing);
        return NodeStatus::Missing;
    }
    if !visiting.insert(id) {
        let status = NodeStatus::Blocked { missing: id };
        memo.insert(id, status);
        return status;
    }
    let status = match node
        .requires
        .iter()
        .copied()
        .find(|required| !resolve_node(required, declared, memo, visiting).is_effective())
    {
        Some(missing) => NodeStatus::Blocked { missing },
        None => match node
            .degrades
            .iter()
            .copied()
            .find(|required| !resolve_node(required, declared, memo, visiting).is_effective())
        {
            Some(missing) => NodeStatus::Degraded { missing },
            None => NodeStatus::Effective,
        },
    };
    visiting.remove(id);
    memo.insert(id, status);
    status
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn node_by_id(id: &str) -> &'static CapabilityNode {
        NODES.iter().find(|node| node.id == id).expect("known node")
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Visit {
        Visiting,
        Done,
    }

    fn visit_node(node: &'static CapabilityNode, states: &mut BTreeMap<&'static str, Visit>) {
        match states.get(node.id) {
            Some(Visit::Done) => return,
            Some(Visit::Visiting) => panic!("cycle reaches {}", node.id),
            None => {}
        }
        states.insert(node.id, Visit::Visiting);
        for required in node.requires {
            visit_node(node_by_id(required), states);
        }
        states.insert(node.id, Visit::Done);
    }

    #[test]
    fn catalog_is_well_formed() {
        assert_eq!(GROUPS.len(), 16);
        assert_eq!(NODES.len(), 57);
        assert_eq!(
            NODES
                .iter()
                .filter(|node| node.kind == CapabilityKind::Planned)
                .count(),
            2
        );

        let groups: BTreeSet<&str> = GROUPS.iter().map(|group| group.id).collect();
        assert_eq!(groups.len(), GROUPS.len());

        let ids: BTreeSet<&str> = NODES.iter().map(|node| node.id).collect();
        assert_eq!(ids.len(), NODES.len());

        for node in NODES {
            let (group, feature) = node.id.split_once('.').expect("two segments");
            assert!(!group.is_empty() && !feature.is_empty());
            assert!(
                !feature.contains('.'),
                "{} has more than two segments",
                node.id
            );
            assert!(groups.contains(group), "{} has unknown group", node.id);

            for required in node.requires.iter().chain(node.degrades) {
                assert_ne!(*required, node.id, "{} depends on itself", node.id);
                let target = NODES
                    .iter()
                    .find(|candidate| candidate.id == *required)
                    .unwrap_or_else(|| panic!("{} depends on unknown {required}", node.id));
                assert_ne!(
                    target.kind,
                    CapabilityKind::Planned,
                    "{} depends on planned {required}",
                    node.id
                );
            }
        }

        // 硬依赖不许成环；三色 DFS，菱形 DAG 的重复访问不算环
        for node in NODES
            .iter()
            .filter(|node| node.kind == CapabilityKind::Feature)
        {
            let mut states = BTreeMap::new();
            visit_node(node, &mut states);
        }
    }

    #[test]
    fn capability_set_round_trips_as_array() {
        let set = CapabilitySet::new()
            .with(caps::CHAT_STREAM)
            .with(caps::CHAT_TOOLS)
            .with(caps::SESSIONS_LIST);

        let value = serde_json::to_value(&set).unwrap();
        assert_eq!(
            value,
            serde_json::json!(["chat.stream", "chat.tools", "sessions.list"])
        );

        let decoded: CapabilitySet = serde_json::from_value(value).unwrap();
        assert_eq!(set, decoded);
        assert!(decoded.contains(caps::CHAT_TOOLS));
        assert!(!decoded.contains(caps::CHAT_IMAGES));
        assert_eq!(decoded.len(), 3);
    }

    #[test]
    fn duplicate_insert_is_idempotent() {
        let set = CapabilitySet::new()
            .with(caps::SESSIONS_LIST)
            .with(caps::SESSIONS_LIST);
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn hard_missing_blocks_the_node_and_its_dependents() {
        let declared = CapabilitySet::new()
            .with(caps::SESSIONS_FORK)
            .with(caps::SESSIONS_SWITCH_RUNNING)
            .with(caps::MODELS_SWITCH)
            .with(caps::COMMANDS_LIST);
        let resolved = ResolvedCapabilities::resolve(&declared);

        for id in [
            caps::SESSIONS_FORK,
            caps::SESSIONS_SWITCH_RUNNING,
            caps::MODELS_SWITCH,
            caps::COMMANDS_LIST,
        ] {
            assert!(!resolved.has(id), "{id} should be blocked");
        }
        assert_eq!(
            resolved.status(caps::SESSIONS_FORK),
            NodeStatus::Blocked {
                missing: caps::SESSIONS_PARK
            }
        );
        assert_eq!(
            resolved.status(caps::COMMANDS_LIST),
            NodeStatus::Blocked {
                missing: caps::COMMANDS_INVOKE
            }
        );

        // 直接前置齐了才生效
        let complete = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::SESSIONS_PARK)
                .with(caps::SESSIONS_REPLAY)
                .with(caps::SESSIONS_FORK),
        );
        assert!(complete.has(caps::SESSIONS_FORK));
        assert_eq!(complete.status(caps::SESSIONS_FORK), NodeStatus::Effective);
    }

    #[test]
    fn soft_dependency_degrades_without_removing_the_node() {
        let resolved = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::SESSIONS_PARK)
                .with(caps::SESSIONS_FORK),
        );
        assert!(resolved.has(caps::SESSIONS_PARK), "降级节点仍然生效");
        assert_eq!(
            resolved.status(caps::SESSIONS_PARK),
            NodeStatus::Degraded {
                missing: caps::SESSIONS_REPLAY
            }
        );
        // 降级节点对硬依赖下游仍算生效
        assert!(resolved.has(caps::SESSIONS_FORK));
        assert_eq!(resolved.status(caps::SESSIONS_FORK), NodeStatus::Effective);
        assert_eq!(
            resolved.issues(),
            vec![CapabilityIssue::Degraded {
                capability: caps::SESSIONS_PARK,
                missing: caps::SESSIONS_REPLAY
            }]
        );
    }

    #[test]
    fn planned_nodes_stay_inert_even_when_declared() {
        let resolved =
            ResolvedCapabilities::resolve(&CapabilitySet::new().with(caps::SESSIONS_EXPORT));
        assert!(!resolved.has(caps::SESSIONS_EXPORT));
        assert_eq!(resolved.status(caps::SESSIONS_EXPORT), NodeStatus::Planned);
        assert_eq!(
            resolved.issues(),
            vec![CapabilityIssue::Planned {
                capability: caps::SESSIONS_EXPORT
            }]
        );

        // 未声明时仍保留 planned 状态供查看器展示，但不算诊断
        let quiet = ResolvedCapabilities::resolve(&CapabilitySet::new());
        assert_eq!(quiet.status(caps::SESSIONS_EXPORT), NodeStatus::Planned);
        assert!(quiet.issues().is_empty());
    }

    #[test]
    fn provider_management_rides_on_the_provider_list() {
        let blocked = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::PROVIDERS_EDIT)
                .with(caps::PROVIDERS_PROBE),
        );
        assert!(!blocked.has(caps::PROVIDERS_EDIT));
        assert_eq!(
            blocked.status(caps::PROVIDERS_EDIT),
            NodeStatus::Blocked {
                missing: caps::PROVIDERS_LIST
            }
        );

        let usable = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::PROVIDERS_LIST)
                .with(caps::PROVIDERS_EDIT)
                .with(caps::PROVIDERS_PROBE),
        );
        assert!(usable.has(caps::PROVIDERS_EDIT));
        assert!(usable.has(caps::PROVIDERS_PROBE));
    }

    #[test]
    fn model_editing_rides_on_the_model_list() {
        let blocked = ResolvedCapabilities::resolve(&CapabilitySet::new().with(caps::MODELS_EDIT));
        assert!(!blocked.has(caps::MODELS_EDIT));
        let usable = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::MODELS_LIST)
                .with(caps::MODELS_EDIT),
        );
        assert!(usable.has(caps::MODELS_EDIT));
    }

    #[test]
    fn attachments_ride_on_prompt_send() {
        let blocked =
            ResolvedCapabilities::resolve(&CapabilitySet::new().with(caps::PROMPT_ATTACHMENTS));
        assert!(!blocked.has(caps::PROMPT_ATTACHMENTS));
        assert_eq!(
            blocked.status(caps::PROMPT_ATTACHMENTS),
            NodeStatus::Blocked {
                missing: caps::PROMPT_SEND
            }
        );

        let declared = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::PROMPT_SEND)
                .with(caps::PROMPT_ATTACHMENTS),
        );
        assert!(declared.has(caps::PROMPT_ATTACHMENTS));
        assert_eq!(
            declared.status(caps::PROMPT_ATTACHMENTS),
            NodeStatus::Effective
        );
        assert!(declared.issues().is_empty());
    }

    #[test]
    fn injection_rides_on_the_directories_it_reads() {
        let blocked = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::MCP_MANAGE)
                .with(caps::SKILLS_MANAGE)
                .with(caps::SKILLS_MOUNT),
        );
        for id in [caps::MCP_MANAGE, caps::SKILLS_MANAGE, caps::SKILLS_MOUNT] {
            assert!(!blocked.has(id), "{id} 缺目录读取时不该生效");
        }
        assert_eq!(
            blocked.status(caps::MCP_MANAGE),
            NodeStatus::Blocked {
                missing: caps::MCP_LIST
            }
        );

        let usable = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::CHAT_STREAM)
                .with(caps::PROMPT_SEND)
                .with(caps::MCP_LIST)
                .with(caps::MCP_MANAGE)
                .with(caps::SKILLS_INVOKE)
                .with(caps::SKILLS_LIST)
                .with(caps::SKILLS_MANAGE)
                .with(caps::SKILLS_MOUNT),
        );
        for id in [caps::MCP_MANAGE, caps::SKILLS_MANAGE, caps::SKILLS_MOUNT] {
            assert!(usable.has(id), "{id} 前置齐了应生效");
        }

        // 会话级注入只挂在建会话上，与能不能列 MCP 无关
        let session_only = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::SESSIONS_CREATE)
                .with(caps::MCP_SESSION),
        );
        assert!(session_only.has(caps::MCP_SESSION));
        assert!(!session_only.has(caps::MCP_LIST));
    }

    #[test]
    fn unknown_ids_and_group_names_are_reported() {
        let resolved = ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with("models")
                .with("custom.thing")
                .with(caps::CHAT_STREAM),
        );
        assert_eq!(resolved.unknown(), ["custom.thing", "models"]);
        assert!(resolved.has(caps::CHAT_STREAM));
        assert!(!resolved.has("custom.thing"));
        assert_eq!(
            resolved.issues(),
            vec![
                CapabilityIssue::Unknown {
                    id: "custom.thing".to_owned()
                },
                CapabilityIssue::Unknown {
                    id: "models".to_owned()
                }
            ]
        );
    }
}
