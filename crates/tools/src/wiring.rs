//! Wave 40 integration: the live registry is built by walking the frozen
//! sixteen-step assembly order instead of being appended by hand.
//!
//! Every domain lands at its [`crate::assembly::insertion_points`] anchor, so a
//! later parity check can assert position, not only presence. Steps whose
//! tools are host-owned (process loading, network providers, MCP handshakes)
//! stay empty here on purpose: `step_tools` returns an empty vector for them
//! and their GO operation names remain visible in the frozen table.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use crate::abi::{CallContext, Tool, ToolResult};
use crate::assembly;
use crate::builtin;
use crate::builtin::confine::SessionDataGuardHook;
use crate::builtin::extension::{ExtensionHost, ExtensionTool, RuntimeTool, mint_declared};
use crate::builtin::memory::MemoryStore;
use crate::registry::Registry;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MemoryMode {
    #[default]
    On,
    Off,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MemoryProactiveMode {
    #[default]
    Ask,
    Auto,
    Off,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MemoryToolPolicy {
    pub retrieval: MemoryMode,
    pub proactive: MemoryProactiveMode,
}

/// The construction inputs the assembly needs beyond the frozen table.
#[derive(Clone)]
pub struct WireEnv {
    /// Workspace root the confined writers map onto. Empty keeps writers out.
    pub workspace_root: String,
    pub memory_store: Option<Arc<dyn MemoryStore>>,
    pub memory_policy: MemoryToolPolicy,
    /// Whether the assembled file tools share one [`FileViews`] record
    /// (Go `bindFileViews`, gated on `cfg.Tools.ChangedFilesProtected()`).
    /// Go resolves an unset config flag to protected-on; this assembly slice
    /// keeps that default until the host resolves the config value itself.
    pub protect_views: bool,
    /// Read roots the read/list/search built-ins are confined to (Go
    /// `toolEnvironment.readRoots`, `workspace.go:84-97`). Empty keeps the
    /// readers unconfined, mirroring Go's nil `readRoots`.
    pub read_roots: Vec<String>,
    /// The session-data guard bound onto the writer family (Go
    /// `env.sessionGuard`). `None` keeps Go's zero value: unconfined.
    pub session_guard: Option<Arc<dyn SessionDataGuardHook>>,
    /// Configured foreground cap bound onto the bash tool (Go
    /// `cfg.Tools.BashTimeoutSeconds`), resolved to a `Duration` by the host
    /// composition root. `Duration::ZERO` means "unset": the assembled tool
    /// falls back to the built-in host cap rather than running without a
    /// deadline.
    pub bash_timeout: Duration,
}

impl Default for WireEnv {
    fn default() -> Self {
        Self {
            workspace_root: String::new(),
            memory_store: None,
            memory_policy: MemoryToolPolicy::default(),
            protect_views: true,
            read_roots: Vec::new(),
            session_guard: None,
            bash_timeout: Duration::ZERO,
        }
    }
}

impl std::fmt::Debug for WireEnv {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WireEnv")
            .field("workspace_root", &self.workspace_root)
            .field("memory_store", &self.memory_store.is_some())
            .field("memory_policy", &self.memory_policy)
            .field("protect_views", &self.protect_views)
            .field("read_roots", &self.read_roots)
            .field("session_guard", &self.session_guard.is_some())
            .field("bash_timeout", &self.bash_timeout)
            .finish()
    }
}

impl WireEnv {
    pub fn new(workspace_root: impl Into<String>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            ..Self::default()
        }
    }

    /// Maps the raw `tools.protect_changed_files` flag onto the views fork
    /// (Go `ChangedFilesProtected`): `None` keeps the Go default, protected
    /// on; `Some(false)` opts out of the shared changed-file record.
    pub fn with_changed_files_protected(mut self, protect: Option<bool>) -> Self {
        self.protect_views = protect.unwrap_or(true);
        self
    }

    /// Binds the configured bash foreground cap. A zero entry stays the
    /// unset identity: the assembled tool resolves the built-in host cap, so
    /// a command can never wait on an unbounded `try_wait`.
    pub fn with_bash_timeout(mut self, timeout: Duration) -> Self {
        self.bash_timeout = timeout;
        self
    }

    /// The foreground cap the bash tool carries: a configured positive value
    /// wins; zero (unset) falls back to the built-in host cap.
    fn resolved_bash_timeout(&self) -> Duration {
        if self.bash_timeout.is_zero() {
            builtin::DEFAULT_HOST_TIMEOUT
        } else {
            self.bash_timeout
        }
    }
}

/// The tools this crate registers for one assembly step.
///
/// An empty vector is a host-side step: the Go operation exists in the frozen
/// table, but the tool it adds needs a process, a provider or a config source
/// that the composition root owns. Keeping the step in the walk preserves its
/// position without inventing a placeholder tool.
pub fn step_tools(id: &str, env: &WireEnv) -> Vec<Arc<dyn Tool>> {
    match id {
        // Step 2 addBuiltins: the confined read/write families, the web
        // readers, and the two host-free context cards the builtin batch
        // carries (fold-on-demand compress and the budget reporter).
        "builtins" => {
            let mut tools = builtin::confine_readers(&[], &env.read_roots);
            tools.extend(builtin::web_tools());
            // Go `init` `RegisterBuiltin(bash{})`: the shell tool registers
            // with the plain builtin batch (step 2 addBuiltins). The batch
            // binds the configured foreground cap here: an unset (zero) entry
            // falls back to the built-in host cap, so the assembled tool
            // always carries a deadline rather than waiting on an unbounded
            // `try_wait`. The session guard and workspace root match the
            // other confined built-ins; the host composition root overrides
            // confinement later.
            tools.push(Arc::new(builtin::BashTool {
                guard: env.session_guard.clone(),
                work_dir: env.workspace_root.clone(),
                timeout: env.resolved_bash_timeout(),
                ..builtin::BashTool::default()
            }));
            tools.push(Arc::new(builtin::ctxfold::CompressTool));
            tools.push(Arc::new(builtin::contextbudget::ContextBudgetTool));
            if !env.workspace_root.is_empty() {
                tools.extend(builtin::confine_writers(
                    std::slice::from_ref(&env.workspace_root),
                    env.session_guard.clone(),
                    None,
                ));
            }
            tools
        }
        // Step 3 chain: addViewImage → addPresentFiles → … → addWebSearch.
        // media lands in the image slot, ahead of present_files, as Go orders
        // the image readers before file presentation.
        "image_present_views_peers_setting_systemone_advisor_websearch_fetchchain" => {
            let mut tools = builtin::media_tools();
            tools.push(Arc::new(builtin::agentstate::ViewImageTool::new(None)));
            tools.push(builtin::present_files_tool());
            tools.push(Arc::new(builtin::conditional::WebSearchTool::new(None)));
            tools
        }
        // Step 5 bindMachineTools: browser then computer, the Go relative order.
        "mcp_machine" => {
            let mut tools = builtin::browser_tools();
            tools.extend(builtin::computer_tools());
            tools
        }
        // Step 8 roles.delegation: the runner's two tools register against it.
        "delegation_runner" => vec![
            Arc::new(builtin::delegate::SpawnTool::new(None)),
            Arc::new(builtin::delegate::SubagentResultTool::new(
                None,
                env.workspace_root.clone(),
            )),
        ],
        // Step 9 registerSessionTools: planning, product docs, memory, the
        // turn-exit decision, then the user-facing ask every turn carries.
        "session_tools" => {
            let mut tools = builtin::plan_tools();
            tools.push(builtin::docs_tool(None));
            let memory_store = env.memory_store.clone().unwrap_or_else(|| {
                Arc::new(builtin::memory::UnavailableMemoryStore)
                    as Arc<dyn builtin::memory::MemoryStore>
            });
            if env.memory_policy.retrieval == MemoryMode::On {
                tools.push(Arc::new(builtin::memory::MemoryTool::new(
                    memory_store.clone(),
                )));
            }
            if env.memory_policy.proactive != MemoryProactiveMode::Off {
                tools.push(Arc::new(builtin::memory::RememberTool::new(
                    memory_store.clone(),
                )));
            }
            tools.push(Arc::new(builtin::memory::ForgetTool::new(memory_store)));
            tools.extend(builtin::turn_exit_tools());
            tools.push(Arc::new(builtin::agentstate::AwaitUserTool::new(None)));
            tools
        }
        // Step 11 addInstallSourceTool: the model-facing card, so an
        // unticketed apply answers with a plan instead of installing.
        "commands_install_source" => vec![Arc::new(
            builtin::conditional_slash::InstallSourceTool::new(None, None, true),
        )],
        // Step 12 registerSkillTools: the four skill tools, then the
        // slash-command tool LAST so it carries every entry.
        "skill_tools" => vec![
            Arc::new(builtin::skill_tools::RunSkillTool::new(None, None, None)),
            Arc::new(builtin::skill_tools::ReadOnlySkillTool::new(
                None, None, None,
            )),
            Arc::new(builtin::skill_tools::ReadSkillTool::new(None)),
            Arc::new(builtin::skill_tools::InstallSkillTool::new(None, None)),
            Arc::new(builtin::conditional_slash::SlashCommandTool::new(
                builtin::conditional_slash::SlashCatalog::build(Vec::new()),
                None,
            )),
        ],
        _ => Vec::new(),
    }
}

/// Walks the frozen table in order and collects every tool this crate owns.
pub fn assembled_tools(env: &WireEnv) -> Vec<Arc<dyn Tool>> {
    let mut tools = Vec::new();
    for supplier in assembly::builtin_suppliers() {
        tools.extend(step_tools(supplier.id, env));
    }
    tools
}

/// Builds the registry a runtime drives: the frozen order, one pass.
pub fn assemble_registry_with_env(env: &WireEnv) -> Registry {
    let registry = Registry::new();
    for tool in assembled_tools(env) {
        registry.add(tool);
    }
    // Go `bindFileViews` (boot/file_views.go:14): when changed-file protection
    // is on, the file-writing tools share one actor-owned views record. When
    // off the fork is skipped and the tools keep their absent hook.
    if env.protect_views {
        builtin::fork_file_views(&registry);
    }
    registry
}

pub fn assemble_registry(workspace_root: &str) -> Registry {
    assemble_registry_with_env(&WireEnv::new(workspace_root))
}

/// The step a tool name lands in, read off the assembled walk. Used by the
/// parity test to pin position rather than mere presence.
pub fn step_of(name: &str, env: &WireEnv) -> Option<u16> {
    for supplier in assembly::builtin_suppliers() {
        if step_tools(supplier.id, env)
            .iter()
            .any(|tool| tool.name() == name)
        {
            return Some(supplier.step);
        }
    }
    None
}

/// Registers one installed extension runtime's declared tools onto a live
/// registry (Go `bindExtensionTools`). Declarations go through the same
/// name-minting and over-long decision as the card layer; the optional host
/// seam backs dispatch. Returns the minted model-visible names in declaration
/// order.
pub fn register_extension_declarations(
    registry: &Registry,
    plugin_id: &str,
    decls: &[RuntimeTool],
    host: Option<Arc<dyn ExtensionHost>>,
) -> Vec<String> {
    let minted = mint_declared(plugin_id, decls);
    let names = minted.iter().map(|minted| minted.name.clone()).collect();
    for mint in minted {
        let card = Arc::new(ExtensionTool::new(
            mint.name,
            mint.plugin_id,
            mint.decl,
            host.clone(),
        ));
        registry.add(card);
    }
    names
}

/// A tool an extension package or MCP server contributes to the runtime
/// registry. The descriptor crosses the crate boundary as plain data so the
/// tools crate does not depend on the ext crate; the production constructor
/// maps the ext snapshot onto this shape before merging.
#[derive(Clone, Debug)]
pub struct ExternalToolDescriptor {
    /// The model-visible tool name: `mcp__<server>__<tool>` for MCP-backed
    /// tools, `ext__<plugin>__<tool>` for package tools.
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}

/// Adapter card over one external contribution: identity and schema come from
/// the descriptor. Dispatch still routes through the host seam; until a host
/// binds one, a call answers a typed refusal instead of pretending it ran.
struct ExternalToolCard {
    name: String,
    description: String,
    schema: serde_json::Value,
}

impl Tool for ExternalToolCard {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn schema(&self) -> serde_json::Value {
        self.schema.clone()
    }

    fn execute(&self, _ctx: &CallContext, _args: &serde_json::Value) -> ToolResult {
        Err(Box::new(ExternalDispatchUnbound {
            name: self.name.clone(),
        }))
    }

    fn read_only(&self) -> bool {
        false
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Why an external contribution card could not dispatch through a host seam.
#[derive(Debug)]
struct ExternalDispatchUnbound {
    name: String,
}

impl std::fmt::Display for ExternalDispatchUnbound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "tool {} has no bound dispatch host", self.name)
    }
}

impl std::error::Error for ExternalDispatchUnbound {}

/// Merges external (extension/MCP) contributions onto a live registry (Go
/// `bindExtensionTools`' MCP sibling). An empty slice leaves the registry
/// unchanged: a runtime with no configured server advertises no external
/// tools.
pub fn register_external_tools(registry: &Registry, external: &[ExternalToolDescriptor]) {
    for descriptor in external {
        registry.add(Arc::new(ExternalToolCard {
            name: descriptor.name.clone(),
            description: descriptor.description.clone(),
            schema: descriptor.schema.clone(),
        }));
    }
}

#[cfg(test)]
mod extension_wiring_tests {
    use super::*;
    use serde_json::json;

    fn decl(name: &str) -> RuntimeTool {
        RuntimeTool {
            name: name.to_owned(),
            description: format!("the {name} tool"),
            input_schema: json!({"type": "object"}),
            read_only: true,
        }
    }

    #[test]
    fn declared_extension_tools_land_in_the_live_registry() {
        let registry = assemble_registry("");
        let names = register_extension_declarations(
            &registry,
            "acme",
            &[decl("search"), decl("fetch")],
            None,
        );

        assert_eq!(names, vec!["ext__acme__search", "ext__acme__fetch"]);
        let live = registry.names();
        assert!(live.contains(&"ext__acme__search".to_owned()));
        assert!(live.contains(&"ext__acme__fetch".to_owned()));
        let card = registry.get("ext__acme__search").expect("registered card");
        assert_eq!(card.name(), "ext__acme__search");
    }

    #[test]
    fn over_long_declarations_are_not_offered() {
        let registry = assemble_registry("");
        let over_long = "x".repeat(65);
        let names = register_extension_declarations(&registry, "acme", &[decl(&over_long)], None);
        assert!(
            names.is_empty(),
            "over-long names are dropped before registration"
        );
        assert!(
            registry.names().is_empty()
                || !registry
                    .names()
                    .iter()
                    .any(|n| n.starts_with("ext__acme__"))
        );
    }
}
