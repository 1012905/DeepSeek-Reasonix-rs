use std::any::Any;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::abi::{CallContext, Tool, ToolResult};

use super::args;
use super::port::{MemoryListRequest, MemorySearchRequest, MemoryStore, MemoryToolError};
use super::render;

pub const MEMORY_DESCRIPTION: &str = "Search, list, and read saved background memories for this project, including explicitly global facts. Use this before saving a new memory to avoid duplicates, and when a saved memory from the index looks relevant but needs its full body. This tool is read-only; use remember to save or update a memory, and forget to archive one.";

pub struct MemoryTool {
    store: Arc<dyn MemoryStore>,
}

impl MemoryTool {
    pub fn new(store: Arc<dyn MemoryStore>) -> Self {
        Self { store }
    }
}

impl Tool for MemoryTool {
    fn name(&self) -> &str {
        "memory"
    }

    fn description(&self) -> &str {
        MEMORY_DESCRIPTION
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "operation": {"type": "string", "enum": ["search", "read", "list"], "description": "search ranks saved memories; read returns one full memory by stable id or legacy name; list returns the saved-memory index."},
                "query": {"type": "string", "description": "Search query for operation=search."},
                "name": {"type": "string", "description": "Stable memory id, project/<name>.md or global/<name>.md reference, or legacy slug for operation=read."},
                "type": {"type": "string", "enum": ["user", "feedback", "project", "reference"], "description": "Optional memory type filter for search or list."},
                "scope": {"type": "string", "enum": ["project", "global"], "description": "Optional scope filter for search or list."},
                "limit": {"type": "integer", "description": "Maximum search/list results to return, default 8, max 20."}
            },
            "required": ["operation"]
        })
    }

    fn execute(&self, _ctx: &CallContext, args: &Value) -> ToolResult {
        let fields = args::object(args)?;
        let operation = args::string(fields, "operation")?;
        let query = args::string(fields, "query")?;
        let name = args::string(fields, "name")?;
        let raw_type = args::string(fields, "type")?;
        let raw_scope = args::string(fields, "scope")?;
        let limit = clamp_limit(args::integer(fields, "limit")?);
        if !self.store.project_store_available() {
            return Ok("Memory store is unavailable.".to_owned());
        }
        let fact_type = args::type_filter(&raw_type)?;
        let scope = args::scope_filter(&raw_scope)?;
        match operation.trim() {
            "search" => {
                if query.trim().is_empty() {
                    return Err(Box::new(MemoryToolError::QueryRequired));
                }
                let response = self.store.search(MemorySearchRequest {
                    query,
                    fact_type,
                    scope,
                    limit,
                })?;
                Ok(render::with_unreadable(response.text, &response.unreadable))
            }
            "read" => {
                let memory = self.store.read_and_record_use(&name)?;
                match memory {
                    Some(memory) => Ok(render::format_memory(&memory)),
                    None => Err(Box::new(MemoryToolError::NotFound(self.store.slug(&name)))),
                }
            }
            "list" => {
                let response = self.store.list(MemoryListRequest { fact_type, scope })?;
                Ok(render::with_unreadable(
                    render::format_list(&response.memories, limit),
                    &response.unreadable,
                ))
            }
            "" => Err(Box::new(MemoryToolError::OperationRequired)),
            _ => Err(Box::new(MemoryToolError::UnknownOperation(operation))),
        }
    }

    fn read_only(&self) -> bool {
        true
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn clamp_limit(limit: i64) -> usize {
    if limit <= 0 {
        8
    } else {
        limit.min(20) as usize
    }
}
