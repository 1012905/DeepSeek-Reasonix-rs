//! 技能注入面：写内容、删除、开关与挂载根
//!
//! 只动自己注入过的那一份：名字撞上 agent 自带技能一律按业务错误拒绝，
//! 与协议的「只碰自己人」一致

use std::path::Path;

use serde_json::Value;
use tui_model::{SkillSpec, caps};
use tui_protocol::{
    ResponseError, SkillEnabledParams, SkillMountParams, SkillRemoveParams, SkillSaveParams,
    SkillSaveResult, error_code,
};

use super::{Control, Server, business_error, decode_params, reply, to_value};

impl Server {
    pub(super) fn skill_save(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SkillSaveParams = decode_params(params)?;
        self.require_cap(caps::SKILLS_LIST, None)?;
        self.require_cap(caps::SKILLS_MANAGE, None)?;
        let draft = params.skill;
        let name = draft.name.trim().to_owned();
        if name.is_empty() {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                "skill name is required",
            ));
        }
        if draft.body.trim().is_empty() {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("skill `{name}` needs a body"),
            ));
        }
        let mut state = self.state.lock().unwrap();
        match state.skills.iter().position(|skill| skill.name == name) {
            Some(index) if !state.skills[index].injected => Err(business_error(
                format!("skill `{name}` is provided by the agent"),
                None,
            )),
            Some(index) => {
                let skill = &mut state.skills[index];
                skill.description = draft.description;
                skill.scope = Some(draft.scope);
                Ok(reply(
                    to_value(&SkillSaveResult {
                        skill: skill.clone(),
                    }),
                    Vec::new(),
                ))
            }
            None => {
                let skill = SkillSpec {
                    name,
                    description: draft.description,
                    scope: Some(draft.scope),
                    enabled: Some(true),
                    injected: true,
                    ..SkillSpec::default()
                };
                state.skills.push(skill.clone());
                Ok(reply(to_value(&SkillSaveResult { skill }), Vec::new()))
            }
        }
    }

    pub(super) fn skill_remove(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SkillRemoveParams = decode_params(params)?;
        self.require_cap(caps::SKILLS_LIST, None)?;
        self.require_cap(caps::SKILLS_MANAGE, None)?;
        let mut state = self.state.lock().unwrap();
        let index = state
            .skills
            .iter()
            .position(|skill| skill.name == params.name)
            .ok_or_else(|| business_error(format!("unknown skill `{}`", params.name), None))?;
        if !state.skills[index].injected {
            return Err(business_error(
                format!("skill `{}` is provided by the agent", params.name),
                None,
            ));
        }
        state.skills.remove(index);
        Ok(reply(Value::Null, Vec::new()))
    }

    pub(super) fn skill_enabled(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SkillEnabledParams = decode_params(params)?;
        self.require_cap(caps::SKILLS_LIST, None)?;
        self.require_cap(caps::SKILLS_MANAGE, None)?;
        let mut state = self.state.lock().unwrap();
        let skill = state
            .skills
            .iter_mut()
            .find(|skill| skill.name == params.name)
            .ok_or_else(|| business_error(format!("unknown skill `{}`", params.name), None))?;
        if !skill.injected {
            return Err(business_error(
                format!("skill `{}` is provided by the agent", params.name),
                None,
            ));
        }
        skill.enabled = Some(params.enabled);
        Ok(reply(Value::Null, Vec::new()))
    }

    /// 挂载是幂等的：同一个根挂两次等于挂一次，卸载不存在的根不算错
    pub(super) fn mount_skill(&self, params: Value) -> Result<Control, ResponseError> {
        let params: SkillMountParams = decode_params(params)?;
        self.require_cap(caps::SKILLS_MOUNT, None)?;
        let path = params.path.trim();
        if path.is_empty() {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                "skills root path is required",
            ));
        }
        let mut state = self.state.lock().unwrap();
        if params.mounted {
            if !Path::new(path).is_dir() {
                return Err(ResponseError::new(
                    error_code::INVALID_PARAMS,
                    format!("skills root `{path}` is not a directory"),
                ));
            }
            state.skill_roots.insert(path.to_owned());
        } else {
            state.skill_roots.remove(path);
        }
        Ok(reply(Value::Null, Vec::new()))
    }
}
