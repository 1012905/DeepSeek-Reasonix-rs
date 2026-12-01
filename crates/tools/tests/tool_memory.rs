//! SESS-082: memory tool cards, argument validation, rendering, and port errors.

use std::sync::{Arc, Mutex};

use reasonix_tools::abi::{CallContext, Tool};
use reasonix_tools::builtin::memory::{
    ForgetTool, MemoryArchiveOutcome, MemoryExpiry, MemoryListRequest, MemoryListResponse,
    MemoryRecord, MemoryRuntime, MemorySaveRequest, MemorySaveResult, MemorySearchRequest,
    MemorySearchResponse, MemoryStore, MemoryTool, MemoryToolError, RememberTool,
    memory_runtime_from,
};
use reasonix_tools::{AskOutcome, Asker, CallBindings, asker_from};
use serde_json::{Value, json};

#[derive(Default)]
struct FakeStore {
    available: bool,
    calls: Mutex<Vec<&'static str>>,
    search_request: Mutex<Option<MemorySearchRequest>>,
    search_response: MemorySearchResponse,
    read_name: Mutex<Option<String>>,
    read_result: Option<MemoryRecord>,
    list_request: Mutex<Option<MemoryListRequest>>,
    list_response: MemoryListResponse,
    save_request: Mutex<Option<MemorySaveRequest>>,
    save_result: MemorySaveResult,
    archive_names: Mutex<Vec<String>>,
    archive_result: MemoryArchiveOutcome,
}

impl FakeStore {
    fn new() -> Self {
        Self {
            available: true,
            search_response: MemorySearchResponse {
                text: "state-formatted search".to_owned(),
                unreadable: Vec::new(),
            },
            list_response: MemoryListResponse::default(),
            save_result: MemorySaveResult {
                id: "mem-1".to_owned(),
                revision: 1,
                scope: "project".to_owned(),
                reference: "project/saved.md".to_owned(),
                memory: record("saved", "project", "project", "Saved", "Saved fact"),
            },
            archive_result: MemoryArchiveOutcome { archived: true },
            ..Self::default()
        }
    }

    fn record(&self, call: &'static str) {
        self.calls.lock().unwrap().push(call);
    }
}

impl MemoryStore for FakeStore {
    fn project_store_available(&self) -> bool {
        self.available
    }

    fn slug(&self, value: &str) -> String {
        let mut out = String::new();
        let mut separator = false;
        for ch in value.trim().to_lowercase().chars() {
            if ch.is_alphanumeric() {
                if separator && !out.is_empty() {
                    out.push('-');
                }
                out.push(ch);
                separator = false;
            } else {
                separator = true;
            }
        }
        out.trim_end_matches('-').to_owned()
    }

    fn search(
        &self,
        request: MemorySearchRequest,
    ) -> Result<MemorySearchResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.record("search");
        *self.search_request.lock().unwrap() = Some(request);
        Ok(self.search_response.clone())
    }

    fn read_and_record_use(
        &self,
        name: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>> {
        self.record("read_usage");
        *self.read_name.lock().unwrap() = Some(name.to_owned());
        Ok(self.read_result.clone())
    }

    fn read(
        &self,
        name: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>> {
        self.record("read_plain");
        *self.read_name.lock().unwrap() = Some(name.to_owned());
        Ok(self.read_result.clone())
    }

    fn list(
        &self,
        request: MemoryListRequest,
    ) -> Result<MemoryListResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.record("list");
        *self.list_request.lock().unwrap() = Some(request);
        Ok(self.list_response.clone())
    }

    fn save(
        &self,
        request: MemorySaveRequest,
    ) -> Result<MemorySaveResult, Box<dyn std::error::Error + Send + Sync>> {
        self.record("save");
        *self.save_request.lock().unwrap() = Some(request);
        Ok(self.save_result.clone())
    }

    fn archive(
        &self,
        name: &str,
    ) -> Result<MemoryArchiveOutcome, Box<dyn std::error::Error + Send + Sync>> {
        self.record("archive");
        self.archive_names.lock().unwrap().push(name.to_owned());
        Ok(self.archive_result.clone())
    }
}

#[derive(Default)]
struct FakeRuntime {
    claim_result: bool,
    claims: Mutex<Vec<Value>>,
    suggestion: Option<String>,
    suggestions: Mutex<Vec<MemorySaveRequest>>,
    queued: Mutex<Vec<(String, Vec<MemoryRecord>)>>,
}

impl MemoryRuntime for FakeRuntime {
    fn claim_auto_memory_write(&self, args: &Value) -> bool {
        self.claims.lock().unwrap().push(args.clone());
        self.claim_result
    }

    fn suggest_memory(&self, candidate: MemorySaveRequest) -> Option<String> {
        self.suggestions.lock().unwrap().push(candidate);
        self.suggestion.clone()
    }

    fn queue_memory(&self, note: &str, delivered: &[MemoryRecord]) {
        self.queued
            .lock()
            .unwrap()
            .push((note.to_owned(), delivered.to_vec()));
    }
}

struct NoopAsker;

impl Asker for NoopAsker {
    fn ask(&self, _questions: &[reasonix_contract::eventwire::ask::AskQuestion]) -> AskOutcome {
        AskOutcome::default()
    }
}

#[derive(Debug)]
struct SourceError;

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("source failure")
    }
}

impl std::error::Error for SourceError {}

#[derive(Debug)]
struct PortFailure {
    source: SourceError,
}

impl std::fmt::Display for PortFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("port failure")
    }
}

impl std::error::Error for PortFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

struct FailingStore {
    operation: &'static str,
}

impl MemoryStore for FailingStore {
    fn project_store_available(&self) -> bool {
        true
    }

    fn slug(&self, value: &str) -> String {
        value.to_owned()
    }

    fn search(
        &self,
        _request: MemorySearchRequest,
    ) -> Result<MemorySearchResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.fail()
    }

    fn read_and_record_use(
        &self,
        _name: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>> {
        self.fail()
    }

    fn read(
        &self,
        _name: &str,
    ) -> Result<Option<MemoryRecord>, Box<dyn std::error::Error + Send + Sync>> {
        self.fail()
    }

    fn list(
        &self,
        _request: MemoryListRequest,
    ) -> Result<MemoryListResponse, Box<dyn std::error::Error + Send + Sync>> {
        self.fail()
    }

    fn save(
        &self,
        _request: MemorySaveRequest,
    ) -> Result<MemorySaveResult, Box<dyn std::error::Error + Send + Sync>> {
        self.fail()
    }

    fn archive(
        &self,
        _name: &str,
    ) -> Result<MemoryArchiveOutcome, Box<dyn std::error::Error + Send + Sync>> {
        self.fail()
    }
}

impl FailingStore {
    fn fail<T>(&self) -> Result<T, Box<dyn std::error::Error + Send + Sync>> {
        assert_eq!(self.operation, "failure");
        Err(Box::new(PortFailure {
            source: SourceError,
        }))
    }
}

fn memory_tool(store: Arc<dyn MemoryStore>) -> MemoryTool {
    MemoryTool::new(store)
}

fn remember_tool(store: Arc<dyn MemoryStore>) -> RememberTool {
    RememberTool::new(store)
}

fn forget_tool(store: Arc<dyn MemoryStore>) -> ForgetTool {
    ForgetTool::new(store)
}

fn execute(tool: &dyn Tool, args: Value) -> reasonix_tools::abi::ToolResult {
    tool.execute(&CallContext::new(), &args)
}

fn record(
    name: &str,
    scope: &str,
    fact_type: &str,
    title: &str,
    description: &str,
) -> MemoryRecord {
    MemoryRecord {
        id: format!("id-{name}"),
        revision: 3,
        name: name.to_owned(),
        title: title.to_owned(),
        description: description.to_owned(),
        fact_type: fact_type.to_owned(),
        scope: scope.to_owned(),
        galaxy: String::new(),
        importance: 2,
        retention_state: "clear".to_owned(),
        reference: format!("{scope}/{name}.md"),
        body: b"fact body".to_vec(),
        ..MemoryRecord::default()
    }
}

fn runtime_context(runtime: Arc<FakeRuntime>) -> CallContext {
    let bound: Arc<dyn MemoryRuntime> = runtime;
    CallContext::new().with_value(Arc::new(bound))
}

fn remember_args() -> Value {
    json!({"description": "A durable fact", "body": "The full fact."})
}

#[test]
fn tool_cards_match_the_go_descriptions_schemas_and_read_only_flags() {
    let store = Arc::new(FakeStore::new());
    let memory = memory_tool(store.clone());
    let remember = remember_tool(store.clone());
    let forget = forget_tool(store);

    assert_eq!(memory.name(), "memory");
    assert!(memory.read_only());
    assert_eq!(
        memory.description(),
        "Search, list, and read saved background memories for this project, including explicitly global facts. Use this before saving a new memory to avoid duplicates, and when a saved memory from the index looks relevant but needs its full body. This tool is read-only; use remember to save or update a memory, and forget to archive one."
    );
    assert_eq!(
        memory.schema(),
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
    );

    assert_eq!(remember.name(), "remember");
    assert!(!remember.read_only());
    assert_eq!(
        remember.description(),
        "Save a durable background fact so it survives across sessions. Use for things worth remembering long-term: who the user is and their preferences (type \"user\"); guidance on how to work, including the why (type \"feedback\"); ongoing goals or constraints not derivable from the code (type \"project\"); or pointers to external resources (type \"reference\"). For feedback/project, structure the body with a \"**Why:**\" line and a \"**How to apply:**\" line so the fact is actionable later; link related memories inline with [[their-name]]. Do NOT save what the repo already records (code structure, git history) or facts that only matter to the current conversation; if asked to remember one of those, save instead the non-obvious point behind it. Choose scope \"project\" for the current workspace (the safe default) or \"global\" only when the fact should affect every project. Standing rules that must always be followed belong in project or global REASONIX.md/AGENTS.md instructions, not background memory. Before saving, search the store with the `memory` tool for an entry that already covers this — reuse that name to update it rather than create a near-duplicate, and use `forget` to drop one that is now wrong. Saved facts are not listed in the prompt: relevant ones are retrieved onto a later turn, and the `memory` tool reaches the rest."
    );
    assert_eq!(
        remember.schema(),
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
    );

    assert_eq!(forget.name(), "forget");
    assert!(!forget.read_only());
    assert_eq!(
        forget.description(),
        "Delete a saved memory by name when it is wrong, stale, or superseded, so it stops loading into future sessions. Use the stable project/<name>.md or global/<name>.md reference returned by memory search/read/list. Prefer updating a memory with `remember` (reuse its name) over forget-then-recreate; reach for forget only when the fact should no longer exist at all."
    );
    assert_eq!(
        forget.schema(),
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "Stable memory id, project/<name>.md or global/<name>.md reference, or legacy slug of the memory to archive."}
            },
            "required": ["name"]
        })
    );
}

#[test]
fn memory_unavailable_checks_the_project_dir_after_argument_parsing() {
    let store = Arc::new(FakeStore {
        available: false,
        ..FakeStore::new()
    });
    let tool = memory_tool(store.clone());
    assert_eq!(
        execute(&tool, json!({})).unwrap(),
        "Memory store is unavailable."
    );
    assert_eq!(
        execute(&tool, json!({"operation": "bogus", "type": "bogus"})).unwrap(),
        "Memory store is unavailable."
    );
    let error = execute(&tool, json!({"limit": "eight"})).unwrap_err();
    assert!(error.downcast_ref::<MemoryToolError>().is_some());
    assert!(store.calls.lock().unwrap().is_empty());
}

#[test]
fn memory_dispatch_errors_are_typed_and_exact() {
    let store = Arc::new(FakeStore::new());
    let tool = memory_tool(store);
    for (args, want) in [
        (json!({}), MemoryToolError::OperationRequired),
        (
            json!({"operation": "bogus"}),
            MemoryToolError::UnknownOperation("bogus".to_owned()),
        ),
        (
            json!({"operation": "list", "type": "constraint"}),
            MemoryToolError::InvalidType,
        ),
        (
            json!({"operation": "list", "scope": "workspace"}),
            MemoryToolError::InvalidScope,
        ),
    ] {
        let error = execute(&tool, args).unwrap_err();
        assert_eq!(error.downcast_ref::<MemoryToolError>(), Some(&want));
        assert_eq!(error.to_string(), want.to_string());
    }
}

#[test]
fn memory_search_clamps_limits_normalizes_filters_and_appends_unreadable_notes() {
    for (input, want) in [(0, 8), (-4, 8), (999, 20)] {
        let store = Arc::new(FakeStore {
            search_response: MemorySearchResponse {
                text: "No saved memories matched \"nothing\".\n\n0 results does not prove the fact was never recorded. Try:\n1. Retry with 1-3 distinctive terms (function name, task id, rare phrase) instead of a long generic sentence.\n2. For exact literals that punctuation splits (URLs, ports, file paths, command flags), search one distinctive token or inspect the memory directory directly.\n3. For verbatim original wording or exact command output, use the history tool; saved memories may paraphrase.".to_owned(),
                unreadable: vec!["read memory fact \"broken.md\": denied".to_owned()],
            },
            ..FakeStore::new()
        });
        let tool = memory_tool(store.clone());
        let output = execute(
            &tool,
            json!({
                "operation": " search ",
                "query": " nothing ",
                "type": " USER ",
                "scope": " GLOBAL ",
                "limit": input
            }),
        )
        .unwrap();
        let request = store.search_request.lock().unwrap().clone().unwrap();
        assert_eq!(request.query, " nothing ");
        assert_eq!(request.fact_type.as_deref(), Some("user"));
        assert_eq!(request.scope.as_deref(), Some("global"));
        assert_eq!(request.limit, want);
        assert!(output.ends_with("\n\nUnreadable saved memories (1 present on disk, contents unknown):\n- read memory fact \"broken.md\": denied"));
        assert!(!output.contains("Use operation=\"read\" with a stable memory id"));
    }
}

#[test]
fn memory_read_renders_the_full_fact_and_uses_the_named_read_port() {
    let mut fact = record(
        "prefers-tabs",
        "global",
        "feedback",
        " \t ",
        "Prefers   tabs\n everywhere",
    );
    fact.galaxy = "release process".to_owned();
    fact.importance = 3;
    fact.revision = 7;
    fact.id = "mem-7".to_owned();
    fact.body = b" \nUse tabs.\n ".to_vec();
    let store = Arc::new(FakeStore {
        read_result: Some(fact),
        ..FakeStore::new()
    });
    let tool = memory_tool(store.clone());
    let output = execute(
        &tool,
        json!({"operation": "read", "name": "global/prefers-tabs.md"}),
    )
    .unwrap();
    assert_eq!(
        output,
        "Memory prefers-tabs\nid: mem-7\nrevision: 7\ntitle: prefers tabs\nscope: global\ntype: feedback\ndescription: Prefers tabs everywhere\ngalaxy: release process\nimportance: 3\nstate: clear\nreference: global/prefers-tabs.md\n\nUse tabs."
    );
    assert_eq!(
        store.read_name.lock().unwrap().as_deref(),
        Some("global/prefers-tabs.md")
    );
    assert_eq!(store.calls.lock().unwrap().as_slice(), &["read_usage"]);
}

#[test]
fn memory_read_absence_uses_the_store_slug_in_the_typed_error() {
    let store = Arc::new(FakeStore::new());
    let tool = memory_tool(store);
    let error = execute(
        &tool,
        json!({"operation": "read", "name": " Missing/Name.md "}),
    )
    .unwrap_err();
    assert_eq!(
        error.downcast_ref::<MemoryToolError>(),
        Some(&MemoryToolError::NotFound("missing-name-md".to_owned()))
    );
    assert_eq!(error.to_string(), "memory \"missing-name-md\" not found");
}

#[test]
fn memory_list_renders_truncates_and_appends_unreadable_notes() {
    let store = Arc::new(FakeStore {
        list_response: MemoryListResponse {
            memories: vec![
                record("alpha", "project", "project", "Alpha", "First   fact"),
                record("beta", "global", "user", "", "Second fact"),
                record("gamma", "project", "reference", "Gamma", "Third fact"),
            ],
            unreadable: vec!["read memory fact \"broken.md\": denied".to_owned()],
        },
        ..FakeStore::new()
    });
    let tool = memory_tool(store.clone());
    let output = execute(
        &tool,
        json!({"operation": "list", "type": " PROJECT ", "scope": " PROJECT ", "limit": 2}),
    )
    .unwrap();
    assert_eq!(
        output,
        "Saved memories:\n- [Alpha](alpha.md) reference=project/alpha.md id=id-alpha revision=3 scope=project type=project - First fact\n- [beta](beta.md) reference=global/beta.md id=id-beta revision=3 scope=global type=user - Second fact\n- omitted=1 additional fact(s) because of the list limit\n\nUnreadable saved memories (1 present on disk, contents unknown):\n- read memory fact \"broken.md\": denied"
    );
    let request = store.list_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.fact_type.as_deref(), Some("project"));
    assert_eq!(request.scope.as_deref(), Some("project"));
}

#[test]
fn memory_empty_list_has_the_exact_go_text() {
    let store = Arc::new(FakeStore::new());
    let tool = memory_tool(store);
    assert_eq!(
        execute(&tool, json!({"operation": "list"})).unwrap(),
        "No saved memories found."
    );
}

#[test]
fn memory_json_fields_follow_go_null_defaults_and_case_folding() {
    let store = Arc::new(FakeStore::new());
    let tool = memory_tool(store.clone());
    execute(
        &tool,
        json!({"OPERATION": " list ", "TYPE": null, "SCOPE": null, "LIMIT": null}),
    )
    .unwrap();
    let request = store.list_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.fact_type, None);
    assert_eq!(request.scope, None);
}

#[test]
fn remember_required_and_enum_validation_errors_are_typed_and_exact() {
    let store = Arc::new(FakeStore::new());
    let tool = remember_tool(store.clone());
    for (args, want) in [
        (
            json!({"body": "body"}),
            MemoryToolError::DescriptionAndBodyRequired,
        ),
        (
            json!({"description": "description"}),
            MemoryToolError::DescriptionAndBodyRequired,
        ),
        (
            json!({"description": "d", "body": "b", "scope": "workspace"}),
            MemoryToolError::InvalidScope,
        ),
        (
            json!({"description": "d", "body": "b", "activation": "always"}),
            MemoryToolError::InvalidActivation,
        ),
        (
            json!({"description": "d", "body": "b", "volatility": "forever"}),
            MemoryToolError::InvalidVolatility,
        ),
    ] {
        let error = execute(&tool, args).unwrap_err();
        assert_eq!(error.downcast_ref::<MemoryToolError>(), Some(&want));
        assert_eq!(error.to_string(), want.to_string());
    }
    assert!(store.save_request.lock().unwrap().is_none());
}

#[test]
fn remember_validates_required_scope_activation_and_volatility_before_expiry() {
    let store = Arc::new(FakeStore::new());
    let tool = remember_tool(store.clone());
    for (args, want) in [
        (
            json!({"body": "body", "expires_at": "tomorrow"}),
            MemoryToolError::DescriptionAndBodyRequired,
        ),
        (
            json!({"description": "d", "body": "b", "scope": "workspace", "expires_at": "tomorrow"}),
            MemoryToolError::InvalidScope,
        ),
        (
            json!({"description": "d", "body": "b", "activation": "always", "expires_at": "tomorrow"}),
            MemoryToolError::InvalidActivation,
        ),
        (
            json!({"description": "d", "body": "b", "volatility": "forever", "expires_at": "tomorrow"}),
            MemoryToolError::InvalidVolatility,
        ),
    ] {
        let error = execute(&tool, args).unwrap_err();
        assert_eq!(error.downcast_ref::<MemoryToolError>(), Some(&want));
    }
    assert!(store.save_request.lock().unwrap().is_none());
}

#[test]
fn remember_accepts_all_go_expiry_forms_and_clear_sentinels() {
    for (input, want) in [
        ("", MemoryExpiry::Preserve),
        (" NeVeR ", MemoryExpiry::Clear),
        (" NONE ", MemoryExpiry::Clear),
        ("2026-12-31", MemoryExpiry::At("2026-12-31".to_owned())),
        (
            "2026-12-31T23:59:59.123456789Z",
            MemoryExpiry::At("2026-12-31T23:59:59.123456789Z".to_owned()),
        ),
        (
            "2026-12-31T23:59:59,5+02:30",
            MemoryExpiry::At("2026-12-31T23:59:59,5+02:30".to_owned()),
        ),
        (
            "2026-12-31T23:59:59+24:60",
            MemoryExpiry::At("2026-12-31T23:59:59+24:60".to_owned()),
        ),
    ] {
        let store = Arc::new(FakeStore::new());
        let tool = remember_tool(store.clone());
        let mut args = remember_args();
        args["expires_at"] = json!(input);
        execute(&tool, args).unwrap();
        let request = store.save_request.lock().unwrap().clone().unwrap();
        assert_eq!(request.expires_at, want);
    }
}

#[test]
fn remember_rejects_invalid_expiry_before_calling_the_port() {
    for input in [
        "2026-02-30",
        "2026-13-01",
        "2026-12-31T23:59:60Z",
        "2026-12-31 23:59:59Z",
        "2026-12-31T23:59:59",
        "2026-12-31T23:59:59+25:00",
        "2026-12-31T23:59:59+00:62",
        "tomorrow",
    ] {
        let store = Arc::new(FakeStore::new());
        let tool = remember_tool(store.clone());
        let mut args = remember_args();
        args["expires_at"] = json!(input);
        let error = execute(&tool, args).unwrap_err();
        assert_eq!(
            error.downcast_ref::<MemoryToolError>(),
            Some(&MemoryToolError::InvalidExpiry)
        );
        assert_eq!(
            error.to_string(),
            "expires_at must be RFC3339, YYYY-MM-DD, or \"never\""
        );
        assert!(store.save_request.lock().unwrap().is_none());
    }
}

#[test]
fn remember_passes_raw_identity_fields_and_renders_the_exact_success() {
    let store = Arc::new(FakeStore {
        save_result: MemorySaveResult {
            id: "mem-9".to_owned(),
            revision: 4,
            scope: "global".to_owned(),
            reference: "global/prefers-tabs.md".to_owned(),
            memory: record(
                "prefers-tabs",
                "global",
                "feedback",
                "Prefers tabs",
                "A durable fact",
            ),
        },
        ..FakeStore::new()
    });
    let tool = remember_tool(store.clone());
    let output = execute(
        &tool,
        json!({
            "id": "mem-9",
            "expected_revision": 3,
            "name": " global/prefers-tabs.md ",
            "title": "Prefers tabs",
            "description": "A durable fact",
            "type": " FEEDBACK ",
            "scope": " GLOBAL ",
            "activation": " RELEVANT ",
            "volatility": " EVERGREEN ",
            "subject_key": " User.Response_Style ",
            "verified": true,
            "keywords": "indentation editor",
            "galaxy": " release   process ",
            "importance": 3,
            "body": "The full fact."
        }),
    )
    .unwrap();
    assert_eq!(
        output,
        "Saved memory id=mem-9 revision=4 (global background) as global/prefers-tabs.md (it applies now and its derived index loads automatically in future sessions)."
    );
    let request = store.save_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.id, "mem-9");
    assert_eq!(request.expected_revision, 3);
    assert_eq!(request.name, "global/prefers-tabs.md");
    assert_eq!(request.fact_type, " FEEDBACK ");
    assert_eq!(request.scope, "global");
    assert!(request.verified);
    assert_eq!(request.importance, 3);
}

#[test]
fn remember_json_fields_follow_go_null_defaults_and_case_folding() {
    let store = Arc::new(FakeStore::new());
    let tool = remember_tool(store.clone());
    let output = execute(
        &tool,
        json!({
            "Deſcription": "description",
            "BODY": "body",
            "EXPECTED_REVISION": null,
            "VERIFIED": null,
            "IMPORTANCE": null
        }),
    )
    .unwrap();
    assert!(output.starts_with("Saved memory id=mem-1 revision=1"));
    let request = store.save_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.description, "description");
    assert_eq!(request.expected_revision, 0);
    assert!(!request.verified);
    assert_eq!(request.importance, 0);
}

#[test]
fn forget_requires_a_name_before_touching_the_store() {
    let store = Arc::new(FakeStore::new());
    let tool = forget_tool(store.clone());
    let error = execute(&tool, json!({})).unwrap_err();
    assert_eq!(
        error.downcast_ref::<MemoryToolError>(),
        Some(&MemoryToolError::NameRequired)
    );
    assert!(store.calls.lock().unwrap().is_empty());
}

#[test]
fn forget_reads_before_archiving_and_renders_all_three_results() {
    for (found, archived, want) in [
        (
            true,
            true,
            "Forgot memory \"project/alpha.md\" (it no longer applies and will not load in future sessions; archived from project/alpha.md).",
        ),
        (
            false,
            true,
            "Forgot memory \"project/missing.md\" (it no longer applies and will not load in future sessions; archived).",
        ),
        (
            false,
            false,
            "Forgot memory \"project/missing.md\" (it no longer applies and will not load in future sessions).",
        ),
    ] {
        let store = Arc::new(FakeStore {
            read_result: found
                .then(|| record("alpha", "project", "project", "Alpha", "First fact")),
            archive_result: MemoryArchiveOutcome { archived },
            ..FakeStore::new()
        });
        let tool = forget_tool(store.clone());
        let name = if found {
            "project/alpha.md"
        } else {
            "project/missing.md"
        };
        assert_eq!(execute(&tool, json!({"name": name})).unwrap(), want);
        assert_eq!(
            store.calls.lock().unwrap().as_slice(),
            &["read_plain", "archive"]
        );
        assert_eq!(store.archive_names.lock().unwrap().as_slice(), &[name]);
    }
}

#[test]
fn forget_renders_the_preliminary_read_reference_after_archive() {
    let store = Arc::new(FakeStore {
        read_result: Some(record("first", "project", "project", "First", "First fact")),
        archive_result: MemoryArchiveOutcome { archived: true },
        ..FakeStore::new()
    });
    let output = execute(&forget_tool(store), json!({"name": "project/first.md"})).unwrap();
    assert!(
        output.ends_with("archived from project/first.md)."),
        "{output}"
    );
}

#[test]
fn memory_string_rendering_uses_go_quote_escapes() {
    let store = Arc::new(FakeStore {
        archive_result: MemoryArchiveOutcome { archived: false },
        ..FakeStore::new()
    });
    let forget = forget_tool(store.clone());
    let name = "project/\0\u{7}\u{a0}😀.md";
    assert_eq!(
        execute(&forget, json!({"name": name})).unwrap(),
        "Forgot memory \"project/\\x00\\a\\u00a0😀.md\" (it no longer applies and will not load in future sessions)."
    );

    let memory = memory_tool(store);
    let operation = "bogus\0😀";
    let error = execute(&memory, json!({"operation": operation})).unwrap_err();
    assert_eq!(error.to_string(), "unknown operation \"bogus\\x00😀\"");
}

#[test]
fn port_failures_propagate_with_their_typed_source_for_every_operation() {
    let cases: [(Box<dyn MemoryStore>, Value); 5] = [
        (
            Box::new(FailingStore {
                operation: "failure",
            }),
            json!({"operation": "search", "query": "fact"}),
        ),
        (
            Box::new(FailingStore {
                operation: "failure",
            }),
            json!({"operation": "read", "name": "alpha"}),
        ),
        (
            Box::new(FailingStore {
                operation: "failure",
            }),
            json!({"operation": "list"}),
        ),
        (
            Box::new(FailingStore {
                operation: "failure",
            }),
            remember_args(),
        ),
        (
            Box::new(FailingStore {
                operation: "failure",
            }),
            json!({"name": "alpha"}),
        ),
    ];
    for (store, args) in cases {
        let store: Arc<dyn MemoryStore> = store.into();
        let result = if args.get("operation").is_some() {
            execute(&memory_tool(store), args)
        } else if args.get("description").is_some() {
            execute(&remember_tool(store), args)
        } else {
            execute(&forget_tool(store), args)
        };
        let error = result.unwrap_err();
        assert!(error.downcast_ref::<PortFailure>().is_some());
        assert!(
            std::error::Error::source(&*error)
                .and_then(|source| source.downcast_ref::<SourceError>())
                .is_some()
        );
    }
}

#[test]
fn memory_body_bytes_reach_the_tool_boundary_and_only_there_become_lossy_text() {
    let mut fact = record("binary", "project", "project", "Binary", "Invalid bytes");
    fact.body = b"body\xfftail".to_vec();
    let store = Arc::new(FakeStore {
        read_result: Some(fact.clone()),
        ..FakeStore::new()
    });
    assert_eq!(store.read_result.as_ref().unwrap().body, b"body\xfftail");
    let tool = memory_tool(store);
    let output = execute(&tool, json!({"operation": "read", "name": "binary"})).unwrap();
    assert!(output.ends_with("\n\nbody\u{fffd}tail"));
}

#[test]
fn call_bindings_keep_ask_and_memory_and_without_queue_only_shadows_memory() {
    let asker: Arc<dyn Asker> = Arc::new(NoopAsker);
    let runtime: Arc<dyn MemoryRuntime> = Arc::new(FakeRuntime::default());
    let ctx = CallBindings {
        asker: Some(asker.clone()),
        memory: Some(runtime.clone()),
        ..CallBindings::default()
    }
    .into_context();
    assert!(
        ctx.value()
            .expect("composite binding")
            .as_ref()
            .is::<CallBindings>()
    );
    assert!(Arc::ptr_eq(&asker_from(&ctx).unwrap(), &asker));
    assert!(Arc::ptr_eq(&memory_runtime_from(&ctx).unwrap(), &runtime));

    let child = ctx.without_memory();
    assert!(Arc::ptr_eq(&asker_from(&child).unwrap(), &asker));
    assert!(memory_runtime_from(&child).is_none());
}

#[test]
fn remember_holds_a_new_fact_before_save_and_returns_the_suggestion_id() {
    let store = Arc::new(FakeStore::new());
    let runtime = Arc::new(FakeRuntime {
        claim_result: true,
        suggestion: Some("s1".to_owned()),
        ..FakeRuntime::default()
    });
    let ctx = runtime_context(runtime.clone());
    let output = RememberTool::new(store.clone())
        .execute(
            &ctx,
            &json!({
                "title": "Prefers tabs",
                "description": "A durable fact",
                "body": "The full fact."
            }),
        )
        .unwrap();
    assert_eq!(
        output,
        "Held as suggestion s1: the user has not saved it yet and will accept, edit or dismiss it. Do not repeat it and do not assume it is remembered."
    );
    assert_eq!(runtime.claims.lock().unwrap().len(), 1);
    let suggestions = runtime.suggestions.lock().unwrap();
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].name, "prefers-tabs");
    assert!(store.save_request.lock().unwrap().is_none());
    assert!(runtime.queued.lock().unwrap().is_empty());
}

#[test]
fn remember_consumes_the_claim_before_later_validation_and_never_saves_on_error() {
    let store = Arc::new(FakeStore::new());
    let runtime = Arc::new(FakeRuntime {
        claim_result: true,
        ..FakeRuntime::default()
    });
    let ctx = runtime_context(runtime.clone());
    let error = RememberTool::new(store.clone())
        .execute(
            &ctx,
            &json!({
                "description": "A durable fact",
                "body": "The full fact.",
                "activation": "always"
            }),
        )
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<MemoryToolError>(),
        Some(&MemoryToolError::InvalidActivation)
    );
    assert_eq!(runtime.claims.lock().unwrap().len(), 1);
    assert!(runtime.suggestions.lock().unwrap().is_empty());
    assert!(store.save_request.lock().unwrap().is_none());
    assert!(runtime.queued.lock().unwrap().is_empty());
}

#[test]
fn remember_passes_create_only_claims_and_queues_the_typed_saved_fact() {
    let mut saved = record(
        "prefers-tabs",
        "project",
        "project",
        "Prefers tabs",
        "Prefers   tabs\n everywhere",
    );
    saved.body = b" \nThe full fact.\n ".to_vec();
    let store = Arc::new(FakeStore {
        save_result: MemorySaveResult {
            id: saved.id.clone(),
            revision: saved.revision,
            scope: saved.scope.clone(),
            reference: saved.reference.clone(),
            memory: saved.clone(),
        },
        ..FakeStore::new()
    });
    let runtime = Arc::new(FakeRuntime {
        claim_result: true,
        ..FakeRuntime::default()
    });
    let ctx = runtime_context(runtime.clone());
    let output = RememberTool::new(store.clone())
        .execute(
            &ctx,
            &json!({
                "title": "Prefers tabs",
                "description": "A durable fact",
                "body": "The full fact."
            }),
        )
        .unwrap();
    assert!(output.starts_with("Saved memory id=id-prefers-tabs revision=3"));
    let request = store.save_request.lock().unwrap().clone().unwrap();
    assert!(request.require_create);
    assert_eq!(request.name, "prefers-tabs");
    let queued = runtime.queued.lock().unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(
        queued[0].0,
        "Saved memory \"prefers-tabs\" (project): Prefers tabs everywhere\nThe full fact."
    );
    assert_eq!(queued[0].1, vec![saved]);
}

#[test]
fn remember_without_a_queue_saves_normally_and_does_not_require_creation() {
    let store = Arc::new(FakeStore::new());
    let output = execute(&remember_tool(store.clone()), remember_args()).unwrap();
    assert!(output.starts_with("Saved memory id=mem-1 revision=1"));
    let request = store.save_request.lock().unwrap().clone().unwrap();
    assert!(!request.require_create);
}

#[test]
fn forget_queues_the_disregard_note_without_a_delivered_fact() {
    let store = Arc::new(FakeStore {
        read_result: Some(record("alpha", "project", "project", "Alpha", "First fact")),
        ..FakeStore::new()
    });
    let runtime = Arc::new(FakeRuntime::default());
    let ctx = runtime_context(runtime.clone());
    ForgetTool::new(store)
        .execute(&ctx, &json!({"name": "project/alpha.md"}))
        .unwrap();
    let queued = runtime.queued.lock().unwrap();
    assert_eq!(
        &*queued,
        &[(
            "Forgot memory \"alpha\" — disregard its loaded guidance and background-index entry for the rest of this session.".to_owned(),
            Vec::new()
        )]
    );
}
