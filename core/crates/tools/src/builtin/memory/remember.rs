use std::any::Any;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::abi::{CallContext, Tool, ToolResult};

use super::args;
use super::memory_runtime_from;
use super::port::{MemorySaveRequest, MemoryStore, MemoryToolError};

pub const REMEMBER_DESCRIPTION: &str = "Save a durable background fact so it survives across sessions. Use for things worth remembering long-term: who the user is and their preferences (type \"user\"); guidance on how to work, including the why (type \"feedback\"); ongoing goals or constraints not derivable from the code (type \"project\"); or pointers to external resources (type \"reference\"). For feedback/project, structure the body with a \"**Why:**\" line and a \"**How to apply:**\" line so the fact is actionable later; link related memories inline with [[their-name]]. Do NOT save what the repo already records (code structure, git history) or facts that only matter to the current conversation; if asked to remember one of those, save instead the non-obvious point behind it. Choose scope \"project\" for the current workspace (the safe default) or \"global\" only when the fact should affect every project. Standing rules that must always be followed belong in project or global REASONIX.md/AGENTS.md instructions, not background memory. Before saving, search the store with the `memory` tool for an entry that already covers this — reuse that name to update it rather than create a near-duplicate, and use `forget` to drop one that is now wrong. Saved facts are not listed in the prompt: relevant ones are retrieved onto a later turn, and the `memory` tool reaches the rest.";

pub struct RememberTool {
    store: Arc<dyn MemoryStore>,
}

impl RememberTool {
    pub fn new(store: Arc<dyn MemoryStore>) -> Self {
        Self { store }
    }
}

impl Tool for RememberTool {
    fn name(&self) -> &str {
        "remember"
    }

    fn description(&self) -> &str {
        REMEMBER_DESCRIPTION
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": {"type": "string", "description": "Stable memory id for an update. Prefer this over name when supplied by memory search/read."},
                "expected_revision": {"type": "integer", "minimum": 1, "description": "Revision returned by memory search/read. When set with id, the update fails instead of overwriting a newer change."},
                "name": {"type": "string", "description": "Stable project/<name>.md or global/<name>.md reference returned by memory search/read/list, or a short kebab-case slug for a new fact. Reusing a reference updates that exact memory. Omit to derive a new slug from the description."},
                "title": {"type": "string", "description": "Short human-readable label shown in the memory index, e.g. \"Prefers tabs\". Omit to derive one from the name."},
                "description": {"type": "string", "description": "One-line hook shown in the index — the phrase a future session reads to decide whether to open this memory. Make it specific."},
                "type": {"type": "string", "enum": ["user", "feedback", "project", "reference", "constraint"], "description": "Category of the fact. Use constraint for a rule that must always hold, such as something never to do: it is always recalled and never fades."},
                "scope": {"type": "string", "enum": ["project", "global"], "description": "Where the fact applies. For a new fact, omit for the safe default, project. When updating an existing name, omit to preserve its current scope. Use global only when it should affect every workspace."},
                "activation": {"type": "string", "enum": ["relevant", "pinned"], "description": "How the fact reaches the model: relevant (the default) is retrieval-only; pinned loads the body into every session's stable prefix. Use pinned ONLY when the user explicitly asks for an always-available fact — pinned space is budget-limited, and rules that must always hold belong in REASONIX.md/AGENTS.md instructions instead. Omit on update to preserve the current choice."},
                "volatility": {"type": "string", "enum": ["evergreen", "stable", "volatile"], "description": "How fast the fact ages, independent of type: volatile for facts that die in days (a current release branch, this week's task), stable for slow-changing ones, evergreen for facts that never age (a README location, a fixed preference). Omit to use the type default, or on update to preserve the current choice."},
                "subject_key": {"type": "string", "description": "Dotted key naming the question this fact answers, e.g. project.package_manager, project.release_branch, user.response_style. One active value per scope+subject: saving a new fact for a held subject is rejected with the holder's id — update that id so the change becomes a revision, not a contradiction. Search existing memories first and reuse their keys; omit for narrative facts that are not a single-valued answer."},
                "expires_at": {"type": "string", "description": "Hard expiry as RFC3339 or YYYY-MM-DD. Past this moment the fact stops being auto-recalled entirely. Set it when the fact has a known end of life. Omit on update to preserve; \"never\" clears an existing expiry."},
                "verified": {"type": "boolean", "description": "Set true only when you have JUST re-confirmed the fact still holds (checked the file, ran the command). Renews the freshness clock without changing the meaning of updated_at."},
                "galaxy": {"type": "string", "description": "Short name of the group of related facts this one belongs to, e.g. \"release process\". Reuse an existing galaxy name when one fits; omit when none does."},
                "importance": {"type": "integer", "enum": [1, 2, 3], "description": "How much the fact matters: 1 low, 2 normal (default), 3 high. Higher importance is recalled first and fades more slowly."},
                "keywords": {"type": "string", "description": "Space-separated search aliases a future query might use where the body's own words would miss: synonyms, translations of key terms (recall matching is lexical, so give Chinese facts English aliases and vice versa), related command or tool names. Omit when the body already carries the likely query words. When updating, omit to preserve existing keywords."},
                "body": {"type": "string", "description": "The fact itself (Markdown). For feedback/project, include a \"**Why:**\" line and a \"**How to apply:**\" line; link related memories with [[their-name]]."}
            },
            "required": ["description", "body"]
        })
    }

    fn execute(&self, ctx: &CallContext, args: &Value) -> ToolResult {
        let fields = args::object(args)?;
        let id = args::string(fields, "id")?;
        let expected_revision = args::integer(fields, "expected_revision")?;
        let name = args::string(fields, "name")?;
        let title = args::string(fields, "title")?;
        let description = args::string(fields, "description")?;
        let fact_type = args::string(fields, "type")?;
        let scope = args::string(fields, "scope")?;
        let activation = args::string(fields, "activation")?;
        let volatility = args::string(fields, "volatility")?;
        let subject_key = args::string(fields, "subject_key")?;
        let raw_expires_at = args::string(fields, "expires_at")?;
        let verified = args::boolean(fields, "verified")?;
        let keywords = args::string(fields, "keywords")?;
        let galaxy = args::string(fields, "galaxy")?;
        let importance = args::integer(fields, "importance")?;
        let body = args::string(fields, "body")?;

        if description.is_empty() || body.is_empty() {
            return Err(Box::new(MemoryToolError::DescriptionAndBodyRequired));
        }
        let scope = scope.trim().to_lowercase();
        if !scope.is_empty() && !matches!(scope.as_str(), "project" | "global") {
            return Err(Box::new(MemoryToolError::InvalidScope));
        }
        let name = if !name.trim().is_empty() {
            name.trim().to_owned()
        } else if id.is_empty() {
            let seed = if title.is_empty() {
                description.as_str()
            } else {
                title.as_str()
            };
            self.store.slug(seed)
        } else {
            String::new()
        };
        let runtime = memory_runtime_from(ctx);
        let require_create = runtime
            .as_ref()
            .is_some_and(|runtime| runtime.claim_auto_memory_write(args));
        let new_fact = id.is_empty();
        let normalized_activation = activation.trim().to_lowercase();
        if !normalized_activation.is_empty()
            && !matches!(normalized_activation.as_str(), "relevant" | "pinned")
        {
            return Err(Box::new(MemoryToolError::InvalidActivation));
        }
        let normalized_volatility = volatility.trim().to_lowercase();
        if !normalized_volatility.is_empty()
            && !matches!(
                normalized_volatility.as_str(),
                "evergreen" | "stable" | "volatile"
            )
        {
            return Err(Box::new(MemoryToolError::InvalidVolatility));
        }

        let expires_at = args::expiry(&raw_expires_at)?;
        let candidate = MemorySaveRequest {
            id,
            expected_revision,
            name,
            title,
            description,
            fact_type,
            scope,
            activation,
            volatility,
            subject_key,
            expires_at,
            verified,
            keywords,
            galaxy,
            importance,
            body,
            require_create,
        };
        if new_fact
            && let Some(runtime) = &runtime
            && let Some(id) = runtime.suggest_memory(candidate.clone())
        {
            return Ok(format!(
                "Held as suggestion {id}: the user has not saved it yet and will accept, edit or dismiss it. Do not repeat it and do not assume it is remembered."
            ));
        }
        let saved = self.store.save(candidate)?;
        if let Some(runtime) = &runtime {
            let memory = &saved.memory;
            let note = format!(
                "Saved memory \"{}\" ({}): {}\n{}",
                memory.name,
                memory.scope,
                one_line(&memory.description),
                String::from_utf8_lossy(&memory.body).trim(),
            );
            runtime.queue_memory(&note, std::slice::from_ref(memory));
        }
        Ok(format!(
            "Saved memory id={} revision={} ({} background) as {} (it applies now and its derived index loads automatically in future sessions).",
            saved.id, saved.revision, saved.scope, saved.reference
        ))
    }

    fn read_only(&self) -> bool {
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
