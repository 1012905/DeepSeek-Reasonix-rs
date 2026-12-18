//! `modes` 与 `configOptions` → 全局目录与会话当前值
//!
//! ACP 没有全局模型表，只有会话级选择；这里把会话看到的选择项固化成
//! rikka 的 models/agents/effort 目录。目录只用于展示与校验，真正的切换仍按
//! 会话自己的 option id 下发

use agent_client_protocol_schema::v1::{
    SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOptions, SessionConfigValueId, SessionModeId, SessionModeState,
};

use crate::protocol::{AgentSpec, ModelSpec};

/// rikka 的保留思考档：跟随默认。会话元数据不报它
pub(crate) const DEFAULT_EFFORT: &str = "default";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalog {
    pub models: Vec<ModelSpec>,
    pub agents: Vec<AgentSpec>,
    pub efforts: Vec<String>,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub effort: Option<String>,
}

impl Catalog {
    /// 是否报告了至少一类可切换的目录；什么都不报的会话不能占住全局目录
    pub fn has_options(&self) -> bool {
        !self.models.is_empty() || !self.agents.is_empty() || !self.efforts.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Model,
    Agent,
    Effort,
}

/// agent 省略 `category` 时的 option id 归类
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hints {
    pub model: Vec<String>,
    pub mode: Vec<String>,
    pub effort: Vec<String>,
}

impl Hints {
    fn category(&self, id: &str) -> Option<Category> {
        if self.model.iter().any(|alias| alias == id) {
            Some(Category::Model)
        } else if self.mode.iter().any(|alias| alias == id) {
            Some(Category::Mode)
        } else if self.effort.iter().any(|alias| alias == id) {
            Some(Category::ThoughtLevel)
        } else {
            None
        }
    }
}

/// 补上 agent 没报的 category：只按配置的 id 别名推断，不改已有分类
pub fn normalize(options: &mut [SessionConfigOption], hints: &Hints) {
    for option in options {
        if option.category.is_some() {
            continue;
        }
        let id = option.id.to_string();
        if let Some(category) = hints.category(&id) {
            option.category = Some(match category {
                Category::Model => SessionConfigOptionCategory::Model,
                Category::Mode => SessionConfigOptionCategory::Mode,
                Category::ThoughtLevel => SessionConfigOptionCategory::ThoughtLevel,
            });
        }
    }
}

pub fn build(modes: Option<&SessionModeState>, options: &[SessionConfigOption]) -> Catalog {
    let model_option = find(options, Category::Model);
    let mode_option = find(options, Category::Mode);
    let effort_option = find(options, Category::ThoughtLevel);

    let model = model_option.and_then(current);
    let effort = effort_option.and_then(current);
    let models = model_option
        .map(|option| {
            values(option)
                .into_iter()
                .map(|(id, label)| ModelSpec {
                    is_default: model.as_deref() == Some(id.as_str()),
                    id,
                    label,
                    description: None,
                    efforts: Vec::new(),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let agents = match modes {
        Some(modes) => modes
            .available_modes
            .iter()
            .map(|mode| AgentSpec {
                id: mode.id.to_string(),
                label: mode.name.clone(),
                description: mode.description.clone(),
                is_default: mode.id == modes.current_mode_id,
            })
            .collect(),
        None => {
            let current = mode_option.and_then(current);
            mode_option
                .map(|option| {
                    values(option)
                        .into_iter()
                        .map(|(id, label)| AgentSpec {
                            is_default: current.as_deref() == Some(id.as_str()),
                            id,
                            label,
                            description: None,
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        }
    };
    let agent = match modes {
        Some(modes) => Some(modes.current_mode_id.to_string()),
        None => mode_option.and_then(current),
    };

    let mut catalog = Catalog {
        models,
        agents,
        efforts: Vec::new(),
        model,
        agent,
        effort: None,
    };
    // 等级目录挂在模型上：没有模型就没有可展示的档位
    if !catalog.models.is_empty()
        && let Some(option) = effort_option
    {
        let levels: Vec<String> = values(option).into_iter().map(|(id, _)| id).collect();
        for model in &mut catalog.models {
            model.efforts = levels.clone();
        }
        catalog.efforts = levels;
        catalog.effort = effort.filter(|level| level != DEFAULT_EFFORT);
    }
    catalog
}

/// 当前会话里承载某一类选择器的 option
pub fn find(options: &[SessionConfigOption], category: Category) -> Option<&SessionConfigOption> {
    options
        .iter()
        .find(|option| category_of(option) == Some(category))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Model,
    Mode,
    ThoughtLevel,
}

fn category_of(option: &SessionConfigOption) -> Option<Category> {
    match option.category.as_ref()? {
        SessionConfigOptionCategory::Model => Some(Category::Model),
        SessionConfigOptionCategory::Mode => Some(Category::Mode),
        SessionConfigOptionCategory::ThoughtLevel => Some(Category::ThoughtLevel),
        _ => None,
    }
}

fn select(
    option: &SessionConfigOption,
) -> Option<&agent_client_protocol_schema::v1::SessionConfigSelect> {
    match &option.kind {
        SessionConfigKind::Select(select) => Some(select),
        _ => None,
    }
}

pub fn values(option: &SessionConfigOption) -> Vec<(String, String)> {
    let Some(select) = select(option) else {
        return Vec::new();
    };
    match &select.options {
        SessionConfigSelectOptions::Ungrouped(items) => items
            .iter()
            .map(|item| (item.value.to_string(), item.name.clone()))
            .collect(),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| {
                group
                    .options
                    .iter()
                    .map(|item| (item.value.to_string(), item.name.clone()))
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn current(option: &SessionConfigOption) -> Option<String> {
    select(option).map(|select| select.current_value.to_string())
}

/// 某个 id 是否是该 option 的合法取值
pub fn accepts(option: &SessionConfigOption, value: &str) -> bool {
    values(option).iter().any(|(id, _)| id == value)
}

/// 切换成功后同步本地快照；agent 的 `config_option_update` 到达后会再对齐一次
pub fn apply_current(
    modes: &mut Option<SessionModeState>,
    options: &mut [SessionConfigOption],
    target: Target,
    value: &str,
) {
    match target {
        Target::Agent => match modes.as_mut() {
            Some(modes) => modes.current_mode_id = SessionModeId::new(value.to_owned()),
            None => set_current(options, Category::Mode, value),
        },
        Target::Model => set_current(options, Category::Model, value),
        Target::Effort => set_current(options, Category::ThoughtLevel, value),
    }
}

fn set_current(options: &mut [SessionConfigOption], category: Category, value: &str) {
    for option in options.iter_mut() {
        if category_of(option) != Some(category) {
            continue;
        }
        if let SessionConfigKind::Select(select) = &mut option.kind {
            select.current_value = SessionConfigValueId::new(value.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::{
        SessionConfigSelect, SessionConfigSelectOption, SessionConfigValueId, SessionMode,
        SessionModeId,
    };

    fn model_option() -> SessionConfigOption {
        SessionConfigOption::select(
            "model",
            "Model",
            "flash",
            vec![
                SessionConfigSelectOption::new("flash", "Flash"),
                SessionConfigSelectOption::new("pro", "Pro"),
            ],
        )
        .category(SessionConfigOptionCategory::Model)
    }

    fn effort_option() -> SessionConfigOption {
        SessionConfigOption::select(
            "thought",
            "Thinking",
            "default",
            vec![
                SessionConfigSelectOption::new("default", "Default"),
                SessionConfigSelectOption::new("high", "High"),
            ],
        )
        .category(SessionConfigOptionCategory::ThoughtLevel)
    }

    #[test]
    fn models_carry_efforts_and_current_values() {
        let catalog = build(None, &[model_option(), effort_option()]);
        assert_eq!(catalog.model.as_deref(), Some("flash"));
        assert_eq!(catalog.models.len(), 2);
        assert!(catalog.models[0].is_default);
        assert_eq!(catalog.models[1].efforts, vec!["default", "high"]);
        assert_eq!(catalog.efforts, vec!["default", "high"]);
        assert_eq!(catalog.effort, None, "default 档不写进会话元数据");
    }

    #[test]
    fn modes_become_agents() {
        let modes = SessionModeState::new(
            SessionModeId::new("plan"),
            vec![
                SessionMode::new(SessionModeId::new("plan"), "Plan"),
                SessionMode::new(SessionModeId::new("edit"), "Edit"),
            ],
        );
        let catalog = build(Some(&modes), &[]);
        assert_eq!(catalog.agent.as_deref(), Some("plan"));
        assert_eq!(catalog.agents.len(), 2);
        assert!(catalog.agents[0].is_default);
        assert!(catalog.models.is_empty());
    }

    #[test]
    fn grouped_options_are_flattened() {
        use agent_client_protocol_schema::v1::SessionConfigSelectGroup;
        let option = SessionConfigOption::new(
            "model",
            "Model",
            SessionConfigKind::Select(SessionConfigSelect::new(
                SessionConfigValueId::new("a"),
                SessionConfigSelectOptions::Grouped(vec![SessionConfigSelectGroup::new(
                    "g",
                    "Group",
                    vec![
                        SessionConfigSelectOption::new("a", "A"),
                        SessionConfigSelectOption::new("b", "B"),
                    ],
                )]),
            )),
        )
        .category(SessionConfigOptionCategory::Model);
        let catalog = build(None, &[option]);
        assert_eq!(catalog.models.len(), 2);
    }

    #[test]
    fn hints_fill_missing_categories() {
        let model = SessionConfigOption::select(
            "model",
            "Model",
            "flash",
            vec![SessionConfigSelectOption::new("flash", "Flash")],
        )
        .category(SessionConfigOptionCategory::Model);
        let effort = SessionConfigOption::select(
            "reasoning_effort",
            "Reasoning",
            "high",
            vec![SessionConfigSelectOption::new("high", "High")],
        );
        assert!(effort.category.is_none());
        let hints = Hints {
            effort: vec!["reasoning_effort".to_owned()],
            ..Hints::default()
        };
        let mut options = vec![model, effort];
        normalize(&mut options, &hints);
        let catalog = build(None, &options);
        assert_eq!(catalog.efforts, vec!["high"]);
    }

    #[test]
    fn applying_current_updates_mode_state() {
        let mut modes = Some(SessionModeState::new(
            SessionModeId::new("plan"),
            vec![SessionMode::new(SessionModeId::new("edit"), "Edit")],
        ));
        apply_current(&mut modes, &mut [], Target::Agent, "edit");
        assert_eq!(modes.unwrap().current_mode_id.to_string(), "edit");
    }
}
