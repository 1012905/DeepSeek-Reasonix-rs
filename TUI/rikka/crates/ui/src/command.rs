//! 前端保留命令与跨屏共用的导航助手
//!
//! 落地页与对话屏都要判断「这句话是命令还是提示词」，判定必须只有一份

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_model::{PromptDelivery, SessionId};

use crate::{KernelEntry, Outcome, Screen, UiAction};

/// 全局导航键：分派与快捷键速查共用这一份
pub(crate) const NAV_SESSIONS: Chord = Chord::new(KeyCode::Char('s'), Modifiers::ctrl());
pub(crate) const NAV_SETTINGS: Chord = Chord::new(KeyCode::Char(','), Modifiers::ctrl());

/// 保留命令的落点：换屏归 ui，其余仍是 app 动作
///
/// app 动作比屏幕与 id 大一档,但一条命令只生灭一次:装箱省下的是栈上两百字节,
/// 换来的是每次分派多一次分配与一层解引用,对输入路径没有可测收益
#[allow(clippy::large_enum_variant)]
pub(crate) enum Reserved {
    Show(Screen),
    /// `/provide`：供应商/模型管理屏，进屏前取支持矩阵
    Providers,
    /// 带会话 id 的 `/sessions`：直达对话；从落地页进入时把它留在返回栈里
    Resume(SessionId),
    Action(UiAction),
}

impl Reserved {
    /// `/rikkatui` 后面是用户要发的提示词：草稿要留到前端接受发送，失败时还能改
    pub(crate) fn keeps_draft(&self) -> bool {
        matches!(self, Self::Action(UiAction::RcipBrief { .. }))
    }
}

/// 目录里当前 agent 之后的那一项，按适配器给的顺序循环。没有显式选择时把
/// 适配器的默认项当作当前项；下一个就等于当前项时返回 `None`，调用方不必
/// 为“按了但没变化”再发一次请求
pub(crate) fn next_agent_id<'a>(
    agents: &'a [tui_model::AgentSpec],
    current: Option<&str>,
) -> Option<&'a str> {
    if agents.is_empty() {
        return None;
    }
    let start = match current {
        Some(id) => agents
            .iter()
            .position(|agent| agent.id == id)
            .map_or(0, |index| index + 1),
        None => agents
            .iter()
            .position(|agent| agent.is_default)
            .map_or(0, |index| index + 1),
    };
    let next = &agents[start % agents.len()];
    let unchanged = match current {
        Some(id) => id == next.id,
        None => next.is_default,
    };
    (!unchanged).then_some(next.id.as_str())
}

/// 全局导航键：各屏共用一份，先于各屏自己的键位处理
pub(crate) fn global_navigation(key: KeyEvent, outcome: &mut Outcome) -> bool {
    if !key.modifiers.ctrl {
        return false;
    }
    let screen = if key.code == NAV_SESSIONS.code() {
        Screen::Sessions
    } else if key.code == NAV_SETTINGS.code() {
        Screen::Settings
    } else {
        return false;
    };
    outcome.open(screen);
    true
}

/// `/rikkatui` 之后的要求正文：换行与缩进原样保留，只去掉命令后的分隔空白。
/// 命令不是它时返回 `None`；落地页据此把 brief 并进首句
pub(crate) fn rcip_request(text: &str) -> Option<String> {
    let line = text.trim_start();
    let first = line.split_whitespace().next()?;
    (tui_shell::canonical_command(first) == "/rikkatui").then(|| {
        line.split_once(char::is_whitespace)
            .map_or("", |(_, request)| request)
            .trim()
            .to_owned()
    })
}

/// `/goal` 之后的原文：落地页据此建会话并设定目标，语法与控制仍交给 app。
/// 命令不是它时返回 `None`，空串表示无参形态
pub(crate) fn goal_args(text: &str) -> Option<String> {
    let line = text.trim_start();
    let first = line.split_whitespace().next()?;
    (tui_shell::canonical_command(first) == "/goal").then(|| {
        line.split_once(char::is_whitespace)
            .map_or("", |(_, args)| args)
            .trim()
            .to_owned()
    })
}

/// 前端命令到动作的映射。`session` 与 `delivery` 只有会话内命令用得上：
/// 落地页传 `None` 时不产出会话级动作，让给下面的新建流程
pub(crate) fn reserved_command(
    text: &str,
    session: Option<&SessionId>,
    delivery: PromptDelivery,
) -> Option<Reserved> {
    let line = text.trim_start();
    let mut parts = line.split_whitespace();
    // 别名先换成主名，下面只认一张动作表；`/exit` 与 `/quit` 走同一条路
    let first = tui_shell::canonical_command(parts.next()?);
    let rest = parts.collect::<Vec<_>>().join(" ");
    match first {
        // 新建会话从落地页开始
        "/new" => Some(Reserved::Show(Screen::Launchpad)),
        "/help" => Some(Reserved::Show(Screen::Help)),
        "/doctor" => Some(Reserved::Show(Screen::Doctor)),
        "/settings" => Some(Reserved::Show(Screen::Settings)),
        "/provide" => Some(Reserved::Providers),
        // 带会话 id 时跳过列表直达；`/resume` 是同一个命令的别名
        "/sessions" => Some(if rest.is_empty() {
            Reserved::Show(Screen::Sessions)
        } else {
            Reserved::Resume(SessionId::new(rest))
        }),
        // 轨迹跟着会话走：没有会话时按保留命令吃掉，不当提示词发
        "/trace" => session.map(|session| Reserved::Show(Screen::Trajectory(session.clone()))),
        // 路径解析要会话 cwd，交给 app 取；显式参数先留着
        "/files" => Some(Reserved::Action(UiAction::OpenFiles {
            session: session.cloned(),
            path: (!rest.is_empty()).then(|| std::path::PathBuf::from(rest)),
        })),
        "/model" => Some(Reserved::Action(UiAction::OpenModel {
            query: (!rest.is_empty()).then_some(rest),
        })),
        "/agents" => Some(Reserved::Action(UiAction::OpenAgents {
            query: (!rest.is_empty()).then_some(rest),
        })),
        // 权限档位挂在会话快照上；落地页没有档位可选择
        "/permission" => Some(Reserved::Action(UiAction::OpenPermission {
            query: (!rest.is_empty()).then_some(rest),
        })),
        // 落地页也能用：选完只影响下一次新建
        "/effort" => Some(Reserved::Action(UiAction::OpenEffort {
            query: (!rest.is_empty()).then_some(rest),
        })),
        "/compact" => session.map(|session| {
            Reserved::Action(UiAction::Compact {
                session: session.clone(),
                delivery,
            })
        }),
        "/rewind" => session.map(|session| {
            Reserved::Action(UiAction::OpenRewind {
                session: session.clone(),
                at: None,
            })
        }),
        // `/goal` 的回执与错误都走提示，不占正文；落地页没有会话，也就没有目标可看
        "/goal" => session.map(|session| {
            Reserved::Action(UiAction::Goal {
                session: session.clone(),
                args: rest,
            })
        }),
        // 会话里直接发；落地页没有收信人，把它并进首句（见 `rcip_request`）
        "/rikkatui" => session.map(|session| {
            Reserved::Action(UiAction::RcipBrief {
                session: session.clone(),
                text: rcip_request(text).unwrap_or_default(),
                delivery,
            })
        }),
        // 外部编辑器只需要一段文本，落地页的草稿同样能交给它
        "/editor" => Some(Reserved::Action(UiAction::ExternalEditor {
            session: session.cloned(),
            text: String::new(),
        })),
        "/quit" => Some(Reserved::Action(UiAction::Quit)),
        // 空参取反，`on`/`off` 显式落值；未知参数按取反处理
        #[cfg(feature = "vim")]
        "/vim" => Some(Reserved::Action(UiAction::SetVim {
            enabled: match rest.as_str() {
                "on" => Some(true),
                "off" => Some(false),
                _ => None,
            },
        })),
        _ => None,
    }
}

/// `/kernel` 的形态：无参开选择器，带一个 id 直接确认，其余给出提示
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KernelCommand {
    /// 无参：打开启动组选择器
    Open,
    /// 命中已配置的启动组 id
    Switch(String),
    /// 有参数但不是已配置的 id
    Unknown(String),
    /// 参数多于一个（含空白或多余 token）
    Invalid,
}

/// 启动配置为空时 `/kernel` 不是保留命令，直接返回 `None` 让输入照常走
pub(crate) fn kernel_command(text: &str, kernels: &[KernelEntry]) -> Option<KernelCommand> {
    if kernels.is_empty() {
        return None;
    }
    let line = text.trim_start();
    let mut parts = line.split_whitespace();
    if parts.next()? != "/kernel" {
        return None;
    }
    let rest: Vec<&str> = parts.collect();
    match rest.as_slice() {
        [] => Some(KernelCommand::Open),
        [id] if kernels.iter().any(|kernel| kernel.id == *id) => {
            Some(KernelCommand::Switch((*id).to_owned()))
        }
        [id] => Some(KernelCommand::Unknown((*id).to_owned())),
        _ => Some(KernelCommand::Invalid),
    }
}

/// 适配器命令：行首 token 命中会话命令目录时，把后面的空白分隔参数原样交给适配器。
/// 保留命令先于它判定，能力缺失或目录里没有这个名字都退回普通提示词
pub(crate) fn adapter_command(
    text: &str,
    commands: &[tui_model::CommandSpec],
    capabilities: &tui_model::ResolvedCapabilities,
) -> Option<(String, Vec<String>)> {
    if !capabilities.has(tui_model::caps::COMMANDS_INVOKE) {
        return None;
    }
    let mut parts = text.split_whitespace();
    let name = parts.next()?.strip_prefix('/')?;
    if name.is_empty() {
        return None;
    }
    let command = commands.iter().find(|command| command.name == name)?;
    Some((
        command.name.clone(),
        parts.map(str::to_owned).collect::<Vec<_>>(),
    ))
}

/// 技能命令的三种形态：触发、还没写名字、裸列举
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SkillCommand {
    /// `/skill:<name> [任务]`
    Call { skill: String, text: String },
    /// `/skill:`，或 `/skill` 后面跟着别的字：形态没写对，只提示用法
    Unnamed,
    /// 裸 `/skill`：列举
    List,
}

/// 名字能不能写成 `/skill:<name>`：解析按首个空白截名，含空白的技能名敲不出来。
/// 这样的技能不进第二段候选——列出来也只会命中另一个名字
pub(crate) fn skill_name_addressable(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(char::is_whitespace)
}

/// 识别技能命令。名字到首个空白为止，任务去掉命令后的分隔空白后原样保留
pub(crate) fn skill_command(text: &str) -> Option<SkillCommand> {
    let line = text.trim_start();
    let mut parts = line.split_whitespace();
    let first = parts.next()?;
    if first == "/skill" {
        return Some(if parts.next().is_some() {
            SkillCommand::Unnamed
        } else {
            SkillCommand::List
        });
    }
    let skill = first.strip_prefix("/skill:")?;
    if skill.is_empty() {
        return Some(SkillCommand::Unnamed);
    }
    let text = line
        .split_once(char::is_whitespace)
        .map_or("", |(_, rest)| rest)
        .trim()
        .to_owned();
    Some(SkillCommand::Call {
        skill: skill.to_owned(),
        text,
    })
}

/// 写回输入框的技能命令：回退这类把提示词还给用户的场合，与解析共用同一条语法
pub fn skill_command_text(skill: &str, text: &str) -> String {
    if text.is_empty() {
        format!("/skill:{skill}")
    } else {
        format!("/skill:{skill} {text}")
    }
}

/// `/name` 别名的判定结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AliasState {
    /// 已注册，`/name` 能直达
    Free,
    /// 名字本身能用，但被保留命令或适配器命令占着
    Taken,
    /// 名字不能当命令：含空白、`/`、`:` 或非 ASCII
    Unusable,
}

/// 按技能顺序判定别名：先到先得，同名只给第一个。
/// 冲突静默降级——`/skill:<name>` 永远可用，别名拿不到只是不出现
pub(crate) fn skill_aliases(
    skills: &[tui_model::SkillSpec],
    commands: &[tui_model::CommandSpec],
    kernel_available: bool,
) -> Vec<AliasState> {
    let mut registered: Vec<&str> = Vec::new();
    skills
        .iter()
        .map(|skill| {
            let name = skill.name.as_str();
            let usable = !name.is_empty()
                && name
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
            if !usable {
                return AliasState::Unusable;
            }
            let token = format!("/{name}");
            if tui_shell::is_reserved_command(&token)
                || (kernel_available && token == "/kernel")
                || commands.iter().any(|command| command.name == name)
                || registered.contains(&name)
            {
                return AliasState::Taken;
            }
            registered.push(name);
            AliasState::Free
        })
        .collect()
}

/// `/name` 命中已注册别名时按技能执行：回技能名与任务原文
pub(crate) fn skill_by_alias(
    text: &str,
    skills: &[tui_model::SkillSpec],
    commands: &[tui_model::CommandSpec],
    kernel_available: bool,
) -> Option<(String, String)> {
    let line = text.trim_start();
    let name = line.split_whitespace().next()?.strip_prefix('/')?;
    let aliases = skill_aliases(skills, commands, kernel_available);
    let index = skills
        .iter()
        .zip(&aliases)
        .position(|(skill, state)| *state == AliasState::Free && skill.name == name)?;
    let task = line
        .split_once(char::is_whitespace)
        .map_or("", |(_, rest)| rest)
        .trim()
        .to_owned();
    Some((skills[index].name.clone(), task))
}

/// 命中前端保留命令、但当前位置没有可用形态（例如落地页没有会话的 `/compact`、
/// 不能新建会话的 `/rikkatui`）
/// 这类输入既不能执行，也不该当成提示词发给模型。`/goal` 与 `/skill` 不在此列：
/// 落地页各有形态，分别由 `goal_args` 与 `skill_command` 接走
pub(crate) fn session_command(text: &str) -> bool {
    // `/skill` 也在保留命令表里，但它有自己的落地页形态，先让开
    if skill_command(text).is_some() {
        return false;
    }
    let Some(first) = text.split_whitespace().next() else {
        return false;
    };
    tui_shell::is_reserved_command(first)
        && reserved_command(text, None, PromptDelivery::Steer).is_none()
        && goal_args(text).is_none()
}

#[cfg(test)]
mod tests {
    use tui_model::{CapabilitySet, CommandSpec, ResolvedCapabilities, caps};

    use super::*;

    fn capabilities() -> ResolvedCapabilities {
        ResolvedCapabilities::resolve(
            &CapabilitySet::new()
                .with(caps::COMMANDS_LIST)
                .with_hard_deps(),
        )
    }

    fn commands() -> Vec<CommandSpec> {
        vec![CommandSpec {
            name: "mock.todo".to_owned(),
            description: "刷新待办".to_owned(),
            args_hint: None,
        }]
    }

    /// 命中目录：参数按空白切开，名字原样回传，不带 `/`
    #[test]
    fn a_listed_command_resolves_with_its_arguments() {
        let (command, args) =
            adapter_command("/mock.todo done  now", &commands(), &capabilities()).expect("hit");
        assert_eq!(command, "mock.todo");
        assert_eq!(args, ["done", "now"]);
    }

    /// 目录里没有这个名字就不是命令：照旧进模型
    #[test]
    fn an_unlisted_name_stays_a_prompt() {
        assert!(adapter_command("/unknown x", &commands(), &capabilities()).is_none());
    }

    /// 中间段的 `/` 不是命令，句中出现的更不是
    #[test]
    fn a_command_must_start_the_line() {
        assert!(adapter_command("先说 /mock.todo", &commands(), &capabilities()).is_none());
        assert!(adapter_command("/mock.todo", &commands(), &capabilities()).is_some());
    }

    /// 适配器没声明 `commands.invoke` 时，目录再全也不点
    #[test]
    fn the_action_needs_its_capability() {
        let bare = ResolvedCapabilities::resolve(&CapabilitySet::new());
        assert!(adapter_command("/mock.todo", &commands(), &bare).is_none());
    }

    fn spec(name: &str) -> tui_model::SkillSpec {
        tui_model::SkillSpec {
            name: name.to_owned(),
            description: String::new(),
            ..Default::default()
        }
    }

    fn command(name: &str) -> CommandSpec {
        CommandSpec {
            name: name.to_owned(),
            description: String::new(),
            args_hint: None,
        }
    }

    /// 冒号形态：名字到首个空白为止，任务原样跟着走
    #[test]
    fn a_skill_call_splits_name_and_task() {
        assert_eq!(
            skill_command("/skill:review  看看这次改动"),
            Some(SkillCommand::Call {
                skill: "review".to_owned(),
                text: "看看这次改动".to_owned(),
            })
        );
        assert_eq!(
            skill_command("/skill:review"),
            Some(SkillCommand::Call {
                skill: "review".to_owned(),
                text: String::new(),
            })
        );
        assert_eq!(
            skill_command("/skill:review\n第二行  缩进"),
            Some(SkillCommand::Call {
                skill: "review".to_owned(),
                text: "第二行  缩进".to_owned(),
            })
        );
    }

    /// 裸 `/skill` 是列举；带冒号没名字、或跟着别的字，都算没写对形态
    #[test]
    fn list_and_unnamed_forms_stay_apart() {
        assert_eq!(skill_command("/skill"), Some(SkillCommand::List));
        assert_eq!(skill_command("/skill:"), Some(SkillCommand::Unnamed));
        assert_eq!(skill_command("/skill review"), Some(SkillCommand::Unnamed));
        assert!(skill_command("先说 /skill:review").is_none());
        assert!(skill_command("/skills:review").is_none());
        // 技能在落地页各有形态：不算无落点的会话命令
        assert!(!session_command("/skill:review 看看"));
        assert!(!session_command("/skill:"));
        assert!(!session_command("/skill"));
    }

    /// 别名四道闸：保留名、适配器命令、非法字符、同名重复
    #[test]
    fn aliases_pass_four_gates() {
        let skills = [
            spec("review"),
            spec("help"),
            spec("mock.todo"),
            spec("review"),
            spec("bad name"),
            spec("a/b"),
        ];
        let aliases = skill_aliases(&skills, &[command("mock.todo")], false);
        assert_eq!(
            aliases,
            [
                AliasState::Free,
                AliasState::Taken,
                AliasState::Taken,
                AliasState::Taken,
                AliasState::Unusable,
                AliasState::Unusable,
            ]
        );
    }

    /// 别名直达与 `/skill:<name>` 等价，未注册的别名照旧进模型
    #[test]
    fn a_registered_alias_reaches_its_skill() {
        let skills = [spec("review"), spec("mock.todo")];
        let commands = [command("mock.todo")];
        assert_eq!(
            skill_by_alias("/review 看看这次改动", &skills, &commands, false),
            Some(("review".to_owned(), "看看这次改动".to_owned()))
        );
        assert_eq!(
            skill_by_alias("/review", &skills, &commands, false).map(|hit| hit.0),
            Some("review".to_owned())
        );
        assert!(
            skill_by_alias("/mock.todo", &skills, &commands, false).is_none(),
            "被适配器命令占着的名字不是别名"
        );
        assert!(skill_by_alias("/unknown", &skills, &commands, false).is_none());
    }

    fn kernels() -> Vec<KernelEntry> {
        vec![KernelEntry {
            id: "work".to_owned(),
            description: Some("工作环境".to_owned()),
        }]
    }

    /// 没有启动配置时 `/kernel` 不是命令，按普通文本继续走
    #[test]
    fn kernel_is_absent_without_startup_groups() {
        assert!(kernel_command("/kernel", &[]).is_none());
        assert!(kernel_command("/kernel work", &[]).is_none());
    }

    /// `/kernel` 无参开选择器；带已配置 id 直接切；未知与多参各自报错
    #[test]
    fn kernel_command_checks_configured_ids() {
        let kernels = kernels();
        assert_eq!(
            kernel_command("/kernel", &kernels),
            Some(KernelCommand::Open)
        );
        assert_eq!(
            kernel_command("/kernel work", &kernels),
            Some(KernelCommand::Switch("work".to_owned()))
        );
        assert_eq!(
            kernel_command("/kernel nope", &kernels),
            Some(KernelCommand::Unknown("nope".to_owned()))
        );
        assert_eq!(
            kernel_command("/kernel work extra", &kernels),
            Some(KernelCommand::Invalid)
        );
        assert_eq!(
            kernel_command("先说 /kernel", &kernels),
            None,
            "命令必须位于行首"
        );
    }

    /// 有启动配置时 `/kernel` 占住技能别名，没有配置时别名仍可用
    #[test]
    fn kernel_takes_the_skill_alias_only_when_configured() {
        let skills = [spec("kernel")];
        assert_eq!(
            skill_aliases(&skills, &[], true),
            [AliasState::Taken],
            "启动组存在时 /kernel 归前端"
        );
        assert_eq!(
            skill_aliases(&skills, &[], false),
            [AliasState::Free],
            "没有启动组时 /kernel 是普通名字"
        );
    }
}
