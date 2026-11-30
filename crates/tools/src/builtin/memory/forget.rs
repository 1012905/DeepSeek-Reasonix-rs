use std::any::Any;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::abi::{CallContext, Tool, ToolResult};

use super::args;
use super::memory_runtime_from;
use super::port::{MemoryArchiveOutcome, MemoryStore, MemoryToolError, go_quote};

pub const FORGET_DESCRIPTION: &str = "Delete a saved memory by name when it is wrong, stale, or superseded, so it stops loading into future sessions. Use the stable project/<name>.md or global/<name>.md reference returned by memory search/read/list. Prefer updating a memory with `remember` (reuse its name) over forget-then-recreate; reach for forget only when the fact should no longer exist at all.";

pub struct ForgetTool {
    store: Arc<dyn MemoryStore>,
}

impl ForgetTool {
    pub fn new(store: Arc<dyn MemoryStore>) -> Self {
        Self { store }
    }
}

impl Tool for ForgetTool {
    fn name(&self) -> &str {
        "forget"
    }

    fn description(&self) -> &str {
        FORGET_DESCRIPTION
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Stable memory id, project/<name>.md or global/<name>.md reference, or legacy slug of the memory to archive."}
            },
            "required": ["name"]
        })
    }

    fn execute(&self, ctx: &CallContext, args: &Value) -> ToolResult {
        let fields = args::object(args)?;
        let name = args::string(fields, "name")?;
        if name.is_empty() {
            return Err(Box::new(MemoryToolError::NameRequired));
        }
        let memory = self.store.read(&name)?;
        let found = memory.is_some();
        let outcome: MemoryArchiveOutcome = self.store.archive(&name)?;
        let queued_name = memory.as_ref().map_or_else(
            || {
                self.store
                    .slug(name.strip_suffix(".md").unwrap_or(name.as_str()))
            },
            |memory| memory.name.clone(),
        );
        if let Some(runtime) = memory_runtime_from(ctx) {
            runtime.queue_memory(
                &format!(
                    "Forgot memory \"{queued_name}\" — disregard its loaded guidance and background-index entry for the rest of this session."
                ),
                &[],
            );
        }
        let quoted_name = go_quote(&name);
        let text = match (found, outcome.archived) {
            (true, true) => format!(
                "Forgot memory {quoted_name} (it no longer applies and will not load in future sessions; archived from {}).",
                memory.expect("found memory").reference
            ),
            (true, _) | (false, true) => format!(
                "Forgot memory {quoted_name} (it no longer applies and will not load in future sessions; archived)."
            ),
            (false, false) => format!(
                "Forgot memory {quoted_name} (it no longer applies and will not load in future sessions)."
            ),
        };
        Ok(text)
    }

    fn read_only(&self) -> bool {
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
