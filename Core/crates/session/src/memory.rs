use std::sync::Arc;

use reasonix_state::memory::{
    self, Memory, MemoryBody, RememberRequest, SaveOptions, Store, format_memory_hits,
    normalize_activation, normalize_fact_scope, normalize_galaxy, normalize_importance,
    normalize_subject_key, normalize_type, normalize_volatility, parse_memory_expiry,
    parse_search_scope, parse_search_type, remember_request_name, resolve_activation,
    search_memories, slug,
};
use reasonix_tools::builtin::memory::{
    MemoryArchiveOutcome, MemoryExpiry, MemoryListRequest, MemoryListResponse, MemoryRecord,
    MemorySaveRequest, MemorySaveResult, MemorySearchRequest, MemorySearchResponse, MemoryStore,
    MemoryToolError,
};

use super::memory_prompt::MemoryProjectionPolicy;
use super::memory_runtime::MemoryRuntimeState;
pub use super::memory_runtime::{MemorySuggestion, MemorySuggestionError};

#[derive(Clone, Debug)]
pub struct FilesystemMemoryStore {
    pub(crate) store: Store,
    pub(crate) runtime: Arc<MemoryRuntimeState>,
}

impl FilesystemMemoryStore {
    pub fn new(store: Store) -> Self {
        Self {
            store: store.clone(),
            runtime: Arc::new(MemoryRuntimeState::with_prompt(memory::Set::with_store(
                store,
            ))),
        }
    }

    pub fn loaded(options: memory::Options) -> Self {
        Self::loaded_with_policy(options, MemoryProjectionPolicy::default())
    }

    pub fn loaded_with_policy(options: memory::Options, policy: MemoryProjectionPolicy) -> Self {
        let set = memory::load(options);
        Self {
            store: set.store.clone(),
            runtime: Arc::new(MemoryRuntimeState::with_prompt_and_policy(set, policy)),
        }
    }

    pub fn system_prompt(&self, base: &str) -> String {
        let prompt = self
            .runtime
            .prompt
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        memory::compose(base, &prompt.set)
    }

    pub fn queue_memory_note(&self, note: &str) {
        self.runtime.queue_note(note);
    }

    pub(crate) fn reload_prompt(&self) {
        let mut prompt = self
            .runtime
            .prompt
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let set = memory::load(prompt.set.load_options());
        prompt.set = Arc::new(set);
    }

    pub fn state_store(&self) -> &Store {
        &self.store
    }

    fn record(&self, memory: Memory, now: chrono::DateTime<chrono::Utc>) -> MemoryRecord {
        let reference = provider_reference(&memory);
        let scope = memory.resolved_scope().as_str().to_owned();
        let fact_type = memory.fact_type.as_str().to_owned();
        let importance = memory.resolved_importance();
        let retention_state = memory.retention_state(now).as_str().to_owned();
        let activation = resolve_activation(&memory).as_str().to_owned();
        MemoryRecord {
            id: memory.id,
            revision: memory.revision,
            created_at: memory_time(memory.created_at),
            updated_at: memory_time(memory.updated_at),
            reference,
            name: memory.name,
            title: memory.title,
            description: memory.description,
            fact_type,
            scope,
            activation,
            volatility: memory
                .volatility
                .map(|value| value.as_str().to_owned())
                .unwrap_or_default(),
            subject_key: memory.subject_key,
            expires_at: memory_time(memory.expires_at),
            last_verified_at: memory_time(memory.last_verified_at),
            keywords: memory.keywords,
            galaxy: memory.galaxy,
            importance,
            strength: memory.strength,
            last_used_at: memory_time(memory.last_used_at),
            uses: memory.uses,
            reviewed_at: memory_time(memory.reviewed_at),
            retention_state,
            body: memory.body.as_bytes().to_vec(),
        }
    }

    pub(crate) fn request_name(&self, request: &MemorySaveRequest) -> String {
        remember_request_name(&RememberRequest {
            id: request.id.clone(),
            expected_revision: request.expected_revision,
            name: request.name.clone(),
            title: request.title.clone(),
            description: request.description.clone(),
            fact_type: request.fact_type.clone(),
            scope: request.scope.clone(),
            activation: request.activation.clone(),
            volatility: request.volatility.clone(),
            subject_key: request.subject_key.clone(),
            expires_at: match &request.expires_at {
                MemoryExpiry::At(value) => value.clone(),
                MemoryExpiry::Preserve | MemoryExpiry::Clear => String::new(),
            },
            verified: request.verified,
            keywords: request.keywords.clone(),
            galaxy: request.galaxy.clone(),
            importance: request.importance,
            body: request.body.clone(),
        })
    }

    pub(crate) fn candidate(
        &self,
        request: MemorySaveRequest,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<(Memory, SaveOptions), MemoryToolError> {
        let name = self.request_name(&request);
        let expires_at = match &request.expires_at {
            MemoryExpiry::Preserve | MemoryExpiry::Clear => None,
            MemoryExpiry::At(value) => {
                Some(parse_memory_expiry(value).ok_or(MemoryToolError::InvalidExpiry)?)
            }
        };
        let scope = if request.scope.trim().is_empty() {
            None
        } else {
            Some(normalize_fact_scope(&request.scope))
        };
        let options = SaveOptions {
            expected_revision: request.expected_revision,
            require_expected_revision: request.expected_revision > 0,
            require_create: request.require_create,
            clear_expiry: request.expires_at == MemoryExpiry::Clear,
        };
        let memory = Memory {
            id: request.id,
            name,
            title: request.title,
            description: request.description,
            fact_type: normalize_type(&request.fact_type),
            scope,
            activation: normalize_activation(&request.activation),
            volatility: normalize_volatility(&request.volatility),
            subject_key: normalize_subject_key(&request.subject_key),
            expires_at,
            last_verified_at: request.verified.then_some(now),
            keywords: request.keywords,
            galaxy: normalize_galaxy(&request.galaxy),
            importance: normalize_importance(request.importance),
            body: MemoryBody::from(request.body.into_bytes()),
            ..Memory::default()
        };
        Ok((memory, options))
    }
}

impl MemoryStore for FilesystemMemoryStore {
    fn project_store_available(&self) -> bool {
        !self.store.dir.as_os_str().is_empty()
    }

    fn slug(&self, value: &str) -> String {
        slug(value)
    }

    fn search(
        &self,
        request: MemorySearchRequest,
    ) -> Result<MemorySearchResponse, Box<dyn std::error::Error + Send + Sync>> {
        let fact_type = request
            .fact_type
            .as_deref()
            .map(parse_search_type)
            .transpose()?
            .flatten();
        let scope = request
            .scope
            .as_deref()
            .map(parse_search_scope)
            .transpose()?
            .flatten();
        let report = search_memories(
            &self.store,
            &request.query,
            memory::SearchOptions {
                fact_type,
                scope,
                limit: request.limit as i64,
            },
        )?;
        let now = chrono::Utc::now();
        Ok(MemorySearchResponse {
            text: format_memory_hits(&request.query, &report.hits, report.omitted, now),
            unreadable: report
                .unreadable
                .into_iter()
                .map(|error| error.to_string())
                .collect(),
        })
    }

    fn read_and_record_use(
        &self,
        reference: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>> {
        let now = chrono::Utc::now();
        Ok(self
            .store
            .read_and_record_use(reference, now)?
            .map(|memory| self.record(memory, now)))
    }

    fn read(
        &self,
        reference: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>> {
        Ok(self
            .store
            .read(reference)?
            .map(|memory| self.record(memory, chrono::Utc::now())))
    }

    fn list(
        &self,
        request: MemoryListRequest,
    ) -> Result<MemoryListResponse, Box<dyn std::error::Error + Send + Sync>> {
        let fact_type = request
            .fact_type
            .as_deref()
            .map(parse_search_type)
            .transpose()?
            .flatten();
        let scope = request
            .scope
            .as_deref()
            .map(parse_search_scope)
            .transpose()?
            .flatten();
        let report = self.store.list_active()?;
        let now = chrono::Utc::now();
        let memories = report
            .facts
            .into_iter()
            .filter(|memory| {
                fact_type.is_none_or(|wanted| memory.fact_type == wanted)
                    && scope.is_none_or(|wanted| memory.resolved_scope() == wanted)
            })
            .map(|memory| self.record(memory, now))
            .collect();
        Ok(MemoryListResponse {
            memories,
            unreadable: report
                .unreadable
                .into_iter()
                .map(|error| error.to_string())
                .collect(),
        })
    }

    fn save(
        &self,
        request: MemorySaveRequest,
    ) -> Result<MemorySaveResult, Box<dyn std::error::Error + Send + Sync>> {
        let now = chrono::Utc::now();
        let (candidate, options) = self.candidate(request, now)?;
        let result = self.store.save_with_options(candidate, options)?;
        let saved_scope = result
            .memory
            .scope
            .unwrap_or_else(|| self.store.scope_for_path(&result.path));
        let reference = provider_reference(&result.memory);
        let memory = self.record(result.memory, now);
        Ok(MemorySaveResult {
            id: memory.id.clone(),
            revision: memory.revision,
            scope: saved_scope.as_str().to_owned(),
            reference,
            memory,
        })
    }

    fn archive(
        &self,
        reference: &str,
    ) -> Result<MemoryArchiveOutcome, Box<dyn std::error::Error + Send + Sync>> {
        let path = self.store.archive(reference)?;
        Ok(MemoryArchiveOutcome {
            archived: !path.as_os_str().is_empty(),
        })
    }
}

pub(crate) fn memory_time(value: Option<chrono::DateTime<chrono::Utc>>) -> Option<String> {
    value.map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
}

fn provider_reference(memory: &Memory) -> String {
    format!(
        "{}/{}.md",
        memory.resolved_scope().as_str(),
        slug(&memory.name)
    )
}
