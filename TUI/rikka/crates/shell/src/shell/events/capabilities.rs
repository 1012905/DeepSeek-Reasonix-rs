//! 能力集替换：目录清空、加载状态复位与保留策略重算。

use tui_model::{CapabilitySet, caps};

use crate::state::Retention;

use super::super::Shell;

impl Shell {
    pub(super) fn replace_capabilities(&mut self, capabilities: CapabilitySet) {
        let had_replay = self.state.has(caps::SESSIONS_REPLAY);
        let had_models = self.state.has(caps::MODELS_LIST);
        let had_agents = self.state.has(caps::AGENTS_LIST);
        self.state.replace_capabilities(capabilities);
        let has_replay = self.state.has(caps::SESSIONS_REPLAY);
        let has_models = self.state.has(caps::MODELS_LIST);
        let has_agents = self.state.has(caps::AGENTS_LIST);
        if !self.state.has(caps::SESSIONS_FORK) {
            self.forks.clear();
        }
        if !has_models {
            self.state.models.clear();
            self.state.models_loading = false;
            self.state.models_loaded = false;
        } else if !had_models {
            self.state.models_loaded = false;
        }
        if !has_agents {
            self.state.agents.clear();
            self.state.agents_loading = false;
            self.state.agents_loaded = false;
        } else if !had_agents {
            self.state.agents_loaded = false;
        }
        // 目录跟着能力走：被挡住后旧表不能再命中，下一次附着重新拉
        let has_commands = self.state.has(caps::COMMANDS_LIST);
        let has_skills = self.state.has(caps::SKILLS_LIST);
        if !has_commands || !has_skills {
            for entry in self.state.sessions.iter_mut() {
                if !has_commands {
                    entry.commands.clear();
                    entry.commands_loaded = false;
                }
                if !has_skills {
                    entry.skills.clear();
                    entry.skills_loaded = false;
                }
            }
        }
        if had_replay && !has_replay {
            for entry in self.state.sessions.iter_mut() {
                if entry.retention == Retention::Summary {
                    entry.incomplete = true;
                }
            }
        }
        self.refresh_retention();
    }
}
