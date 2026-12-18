//! 供应商与模型管理：内存目录、探测与能力声明

use std::collections::BTreeSet;

use serde_json::Value;
use tui_model::{
    ManageSupport, ModelFields, ModelSpec, ModelSupport, ProtocolChoice, ProviderFields,
    ProviderProbeResult, ProviderSupport, caps,
};
use tui_protocol::{
    ManageSupportParams, ModelSaveParams, ModelSaveResult, ProviderProbeParams,
    ProviderRemoveParams, ProviderSaveParams, ProviderSaveResult, ProvidersListParams,
    ProvidersListResult, ResponseError, error_code,
};

use super::{Control, Server, decode_params, reply, to_value};
use crate::profile;

const EMPTY_MODEL_ERROR: &str = "model id is required";

impl Server {
    pub(super) fn manage_support(&self, params: Value) -> Result<Control, ResponseError> {
        let _: ManageSupportParams = decode_params(params)?;
        let state = self.state.lock().unwrap();
        let has_providers = state.capabilities.contains(caps::PROVIDERS_LIST);
        let has_models_edit = state.capabilities.contains(caps::MODELS_LIST)
            && state.capabilities.contains(caps::MODELS_EDIT);
        if !has_providers && !has_models_edit {
            return Err(ResponseError::capability_unavailable(
                profile::missing_capability(caps::PROVIDERS_LIST, None),
            ));
        }

        let provider_edit = has_providers && state.capabilities.contains(caps::PROVIDERS_EDIT);
        let provider_probe = has_providers && state.capabilities.contains(caps::PROVIDERS_PROBE);
        let models = ModelSupport {
            create: if has_providers {
                provider_edit
            } else {
                has_models_edit
            },
            update: if has_providers {
                provider_edit
            } else {
                has_models_edit
            },
            remove: if has_providers {
                provider_edit
            } else {
                has_models_edit
            },
            fetch: has_providers && provider_probe,
            fields: ModelFields {
                label: if has_providers {
                    provider_edit
                } else {
                    has_models_edit
                },
                context_window: if has_providers {
                    provider_edit
                } else {
                    has_models_edit
                },
                max_output_tokens: if has_providers {
                    provider_edit
                } else {
                    has_models_edit
                },
                input: if has_providers {
                    provider_edit
                } else {
                    has_models_edit
                },
                efforts: if has_providers {
                    provider_edit
                } else {
                    has_models_edit
                },
            },
        };
        let provider = has_providers.then(|| ProviderSupport {
            create: provider_edit,
            update: provider_edit,
            remove: provider_edit,
            probe: provider_probe,
            fields: ProviderFields {
                label: provider_edit,
                protocol: provider_edit,
                base_url: provider_edit,
                headers: provider_edit,
                api_key: provider_edit,
            },
            models,
            protocols: protocols(),
        });

        Ok(reply(
            to_value(&ManageSupport { provider, models }),
            Vec::new(),
        ))
    }

    pub(super) fn providers_list(&self, params: Value) -> Result<Control, ResponseError> {
        let _: ProvidersListParams = decode_params(params)?;
        self.require_cap(caps::PROVIDERS_LIST, None)?;
        let providers = self.state.lock().unwrap().providers.clone();
        Ok(reply(
            to_value(&ProvidersListResult { providers }),
            Vec::new(),
        ))
    }

    pub(super) fn provider_save(&self, params: Value) -> Result<Control, ResponseError> {
        let params: ProviderSaveParams = decode_params(params)?;
        self.require_cap(caps::PROVIDERS_LIST, None)?;
        self.require_cap(caps::PROVIDERS_EDIT, None)?;
        let mut provider = params.provider;
        provider.id = provider.id.trim().to_owned();
        if provider.id.is_empty() {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                "provider id is required",
            ));
        }
        for model in &mut provider.models {
            model.id = model.id.trim().to_owned();
            if model.id.is_empty() {
                return Err(ResponseError::new(
                    error_code::INVALID_PARAMS,
                    EMPTY_MODEL_ERROR,
                ));
            }
        }

        let mut ids = BTreeSet::new();
        for model in &provider.models {
            if !ids.insert(model.id.as_str()) {
                return Err(ResponseError::new(
                    error_code::INVALID_PARAMS,
                    format!("duplicate model `{}`", model.id),
                ));
            }
        }

        let mut state = self.state.lock().unwrap();
        if let Some((other, duplicate)) = state
            .providers
            .iter()
            .filter(|existing| existing.id != provider.id)
            .find_map(|existing| {
                existing
                    .models
                    .iter()
                    .find(|model| ids.contains(model.id.as_str()))
                    .map(|model| (existing.id.as_str(), model.id.as_str()))
            })
        {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("model `{duplicate}` already belongs to provider `{other}`"),
            ));
        }
        let previous = state
            .provider_mut(&provider.id)
            .map(|existing| (existing.has_key, existing.editable, existing.removable));
        provider.has_key = previous.is_some_and(|(has_key, ..)| has_key)
            || params.api_key.as_deref().is_some_and(|key| !key.is_empty());
        provider.editable = previous.is_none_or(|(.., editable, _)| editable);
        provider.removable = previous.is_none_or(|(.., removable)| removable);
        if let Some(existing) = state.provider_mut(&provider.id) {
            *existing = provider.clone();
        } else {
            state.providers.push(provider.clone());
        }
        Ok(reply(
            to_value(&ProviderSaveResult { provider }),
            Vec::new(),
        ))
    }

    pub(super) fn provider_remove(&self, params: Value) -> Result<Control, ResponseError> {
        let params: ProviderRemoveParams = decode_params(params)?;
        self.require_cap(caps::PROVIDERS_LIST, None)?;
        self.require_cap(caps::PROVIDERS_EDIT, None)?;
        let mut state = self.state.lock().unwrap();
        let Some(index) = state
            .providers
            .iter()
            .position(|provider| provider.id == params.id)
        else {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("unknown provider `{}`", params.id),
            ));
        };
        state.providers.remove(index);
        Ok(reply(Value::Null, Vec::new()))
    }

    /// 探测只产出候选，不写目录；固定夹具足以让前端走完多选与预填
    pub(super) fn provider_probe(&self, params: Value) -> Result<Control, ResponseError> {
        let params: ProviderProbeParams = decode_params(params)?;
        self.require_cap(caps::PROVIDERS_LIST, None)?;
        self.require_cap(caps::PROVIDERS_PROBE, None)?;
        let base_url = params.base_url.trim();
        if base_url.is_empty() {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                "base_url is required",
            ));
        }
        let protocol = params.protocol.unwrap_or_else(|| "openai".to_owned());
        let models = ["probe-1", "probe-2"]
            .into_iter()
            .map(|id| ModelSpec {
                id: id.to_owned(),
                label: id.to_owned(),
                provider: params.provider.clone(),
                description: None,
                is_default: id == "probe-1",
                efforts: ["default", "low", "high"].map(str::to_owned).to_vec(),
                context_window: Some(128_000),
                max_output_tokens: Some(8_192),
                input: vec!["text".to_owned(), "image".to_owned()],
            })
            .collect();
        Ok(reply(
            to_value(&ProviderProbeResult {
                protocol: Some(protocol),
                protocols: vec!["openai".to_owned(), "responses".to_owned()],
                base_url: Some(base_url.to_owned()),
                models,
                warnings: Vec::new(),
            }),
            Vec::new(),
        ))
    }

    pub(super) fn model_save(&self, params: Value) -> Result<Control, ResponseError> {
        let params: ModelSaveParams = decode_params(params)?;
        self.require_cap(caps::MODELS_LIST, None)?;
        self.require_cap(caps::MODELS_EDIT, None)?;
        // 有供应商目录时，模型编辑由 provider.save 承担
        let has_providers = {
            let state = self.state.lock().unwrap();
            state.capabilities.contains(caps::PROVIDERS_LIST)
        };
        if has_providers {
            self.require_cap(caps::PROVIDERS_EDIT, None)?;
        }
        let mut model = params.model;
        model.id = model.id.trim().to_owned();
        if model.id.is_empty() {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                EMPTY_MODEL_ERROR,
            ));
        }

        let mut state = self.state.lock().unwrap();
        for provider in &mut state.providers {
            if let Some(slot) = provider
                .models
                .iter_mut()
                .find(|existing| existing.id == model.id)
            {
                *slot = model.clone();
                return Ok(reply(to_value(&ModelSaveResult { model }), Vec::new()));
            }
        }
        if let Some(provider) = model
            .provider
            .as_deref()
            .and_then(|id| state.provider_mut(id))
        {
            provider.models.push(model.clone());
        } else if let Some(provider) = state.providers.first_mut() {
            provider.models.push(model.clone());
        } else {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                "no provider accepts this model",
            ));
        }
        Ok(reply(to_value(&ModelSaveResult { model }), Vec::new()))
    }
}

fn protocols() -> Vec<ProtocolChoice> {
    vec![
        ProtocolChoice {
            id: "openai".to_owned(),
            label: "OpenAI Chat Completions".to_owned(),
        },
        ProtocolChoice {
            id: "responses".to_owned(),
            label: "OpenAI Responses".to_owned(),
        },
        ProtocolChoice {
            id: "anthropic".to_owned(),
            label: "Anthropic Messages".to_owned(),
        },
        ProtocolChoice {
            id: "gemini".to_owned(),
            label: "Gemini".to_owned(),
        },
    ]
}
