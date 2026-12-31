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

use reasonix_safety::sandbox::{Shell, ShellKind, Spec};

use crate::abi::{CallContext, Capability, CapabilitySet, Tool, ToolResult};
use crate::assembly;
use crate::builtin;
use crate::builtin::confine::{ManagedConfigHook, SessionDataGuardHook, SessionTempSource};
use crate::builtin::extension::{ExtensionHost, ExtensionTool, RuntimeTool, mint_declared};
use crate::builtin::memory::MemoryStore;
use crate::registry::{
    BindMcpFn, HeldMcp, McpBinding, McpDestructiveHint, McpMetadata, McpPackageMetadata,
    McpServerAuthorized, McpVisibleMetadata, Registry,
};

/// The call facts a host reads off the assembled live registry before a call
/// runs — roots, reach, the paths a writer will write, and the target-access
/// check (tools.md §1.12). Built by [`assemble_registry_with_env`], so the
/// session drives one object for both admission and dispatch.
#[derive(Clone)]
pub struct AssembledTools {
    registry: Arc<Registry>,
    wire: WireEnv,
}

impl AssembledTools {
    /// The live registry this assembly holds.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The live registry as a shared handle: the composition root hands it
    /// to the runtime it opens, so admission and dispatch read one object.
    pub fn registry_arc(&self) -> Arc<Registry> {
        self.registry.clone()
    }

    /// The construction inputs, so a caller can build the same policy the
    /// tools were assembled under.
    pub fn wire(&self) -> &WireEnv {
        &self.wire
    }

    /// The directories one call acts under, read off the assembled tool.
    pub fn roots(&self, name: &str, args: &serde_json::Value) -> Vec<crate::roots::Root> {
        self.registry
            .get(name)
            .map(|tool| crate::roots::roots_of(tool.as_ref(), args))
            .unwrap_or_default()
    }

    /// The reach one assembled call claims (tools.md §1.10).
    pub fn reach(&self, name: &str) -> u8 {
        self.registry
            .get(name)
            .map_or(crate::registry::REACH_UNSTATED, |tool| {
                crate::registry::reach_of(tool.as_ref())
            })
    }

    /// Whether the call writes paths its own arguments name.
    pub fn writes_named_paths(&self, name: &str) -> bool {
        self.registry
            .get(name)
            .is_some_and(|tool| crate::abi::writes_named_paths(tool.as_ref()))
    }

    /// The paths a writer declares before it runs; `None` when the tool is no
    /// such writer or the call cannot say.
    pub fn declared_write_paths(
        &self,
        name: &str,
        _ctx: &CallContext,
        args: &serde_json::Value,
    ) -> Option<Result<Vec<String>, String>> {
        self.registry
            .get(name)
            .and_then(|tool| crate::abi::write_paths_of(tool.as_ref(), args))
    }

    /// The target-access check for the policy the tools were assembled under
    /// (Go `Workspace.TargetAccessCheck`).
    pub fn target_access(&self) -> crate::builtin::target_access::TargetAccessCheck {
        self.wire.target_access()
    }

    /// Runs the assembled admission check for one call.
    pub fn admit(
        &self,
        name: &str,
        ctx: &CallContext,
        args: &serde_json::Value,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match self.registry.get(name) {
            Some(tool) => self.target_access().check(tool.as_ref(), ctx, args),
            None => Err(Box::new(std::io::Error::other(format!(
                "tool {name} is not registered"
            )))),
        }
    }

    /// Runs the assembled admission on the tool the caller already resolved.
    /// The execution path holds the resolved tool, so admission does not
    /// re-resolve the name (and cannot disagree with what will execute).
    pub fn admit_tool(
        &self,
        tool: &dyn crate::abi::Tool,
        ctx: &CallContext,
        args: &serde_json::Value,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.target_access().check(tool, ctx, args)
    }
}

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

/// The launch's `[tools.shell]` pin and the host facts its resolution needs,
/// handed to the bash tool constructor (Go boot's `ShellDiscovery` at
/// `build.go:284-304`, resolved by `session/control/shell.go:59`). Plain data
/// throughout: the composition root fills it without naming the sandbox types.
#[derive(Clone)]
pub struct ShellPin {
    /// "auto", "bash", "powershell" or "pwsh"; the stored word, lowercased.
    pub prefer: String,
    /// The pinned executable; empty leaves the candidates to speak.
    pub path: String,
    /// Launcher arguments for `path` (wsl.exe -d <distro> -- /bin/bash).
    pub args: Vec<String>,
    /// One entry per interpreter the machine has, best first (Go
    /// `DetectShells`).
    pub candidates: Vec<ShellCandidate>,
    /// Whether a bash at a path starts inside the session's OS sandbox
    /// (Go `BashConfine`); `None` asks nothing of a candidate.
    pub confine: Option<ShellConfine>,
}

/// One detected interpreter: the kind tag the machine's listing carries
/// ("bash", "pwsh", "powershell"), its executable, and launcher arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCandidate {
    pub kind: String,
    pub path: String,
    pub args: Vec<String>,
}

/// The sandbox's question about one bash path (Go `sandbox.BashConfine`).
pub type ShellConfine = Arc<dyn Fn(&str) -> bool + Send + Sync>;

impl std::fmt::Debug for ShellPin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ShellPin")
            .field("prefer", &self.prefer)
            .field("path", &self.path)
            .field("args", &self.args)
            .field("candidates", &self.candidates)
            .finish_non_exhaustive()
    }
}

impl ShellPin {
    /// Go `ShellDiscovery.Resolve` (`shell_discovery.go:40`): launcher args
    /// bind ahead of `prefer`, then `prefer` names the family; a pin nothing
    /// here satisfies leaves the tool's lazy host detection answering (the
    /// `None` arms, where Go falls through to `h.auto`).
    pub fn resolve(&self) -> Option<Shell> {
        let prefer = self.prefer.trim().to_ascii_lowercase();
        if !self.args.is_empty() {
            return self.launcher(&prefer);
        }
        match prefer.as_str() {
            "bash" => self.bash(),
            "powershell" => self.powershell(true),
            "pwsh" => self.powershell(false),
            // "", "auto" and unknown words auto-detect in Go's switch, and
            // the auto arm reads no path (`sandbox/shell.go:288`), so `None`
            // is that.
            _ => None,
        }
    }

    /// The no-launch subset of Go `checkLauncherSettings`
    /// (`sandbox/shell_launcher.go:117`): the launcher argv is a Windows fact,
    /// needs `prefer = bash`, an absolute local path and single-line args; the
    /// launch proof and WSL drive scan stay on Go's probe-budget side.
    fn launcher(&self, prefer: &str) -> Option<Shell> {
        if !cfg!(windows) || prefer != "bash" {
            return None;
        }
        if !is_local_absolute(&self.path) {
            return None;
        }
        if self
            .args
            .iter()
            .any(|arg| arg.is_empty() || arg.contains(['\0', '\r', '\n']))
        {
            return None;
        }
        Some(Shell {
            kind: ShellKind::Bash,
            path: self.path.clone(),
            launcher_args: self.args.join("\0"),
            ..Shell::default()
        })
    }

    /// Go `resolveOn`'s bash arm (`sandbox/shell.go:290`): the pinned path when it
    /// launches from here and the sandbox admits it, else an admitted
    /// detected bash; Go's run probe has no counterpart, so the pin is
    /// held to the file facts.
    fn bash(&self) -> Option<Shell> {
        let path = self.path.trim();
        if !path.is_empty() && is_launchable(path) && self.confined(path) {
            return Some(Shell {
                kind: ShellKind::Bash,
                path: path.to_owned(),
                ..Shell::default()
            });
        }
        self.candidates
            .iter()
            .find(|c| c.kind == "bash" && self.confined(&c.path))
            .map(candidate_shell)
    }

    /// Go `resolveOn`'s PowerShell arm (`sandbox/shell.go:301`): confine is a bash
    /// question, and the candidate order is pwsh first unless `prefer`
    /// named the legacy shell; Go also launch-proves the pinned path.
    fn powershell(&self, legacy_first: bool) -> Option<Shell> {
        let path = self.path.trim();
        if !path.is_empty() && is_launchable(path) {
            return Some(Shell {
                kind: ShellKind::PowerShell,
                path: path.to_owned(),
                ..Shell::default()
            });
        }
        let want = if legacy_first { "powershell" } else { "pwsh" };
        let other = if legacy_first { "pwsh" } else { "powershell" };
        self.candidates
            .iter()
            .find(|c| c.kind == want)
            .or_else(|| self.candidates.iter().find(|c| c.kind == other))
            .map(candidate_shell)
    }

    /// Go `confinedAt` (`shell_discovery.go:254`): no filter asks nothing of
    /// a candidate.
    fn confined(&self, path: &str) -> bool {
        self.confine.as_ref().is_none_or(|admits| admits(path))
    }
}

/// A pinned interpreter is a file that sits at an absolute local place (Go
/// `fileExists` + `shellLaunchPlace`); a bare name is not a pin, and network
/// shares and device namespaces answer to the spelling alone.
fn is_launchable(path: &str) -> bool {
    if !std::path::Path::new(path).is_file() {
        return false;
    }
    if cfg!(windows) {
        return is_local_absolute(path);
    }
    true
}

fn is_local_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    let device = b.len() >= 4 && b[0] == b'\\' && b[1] == b'?' && b[2] == b'?' && b[3] == b'\\';
    let unc = b.len() >= 2 && b[0] == b'\\' && b[1] == b'\\';
    let drive = b.len() >= 6 && b[4].is_ascii_alphabetic() && b[5] == b':';
    if (device || unc) && !drive {
        return false;
    }
    std::path::Path::new(path).is_absolute()
}

fn candidate_shell(candidate: &ShellCandidate) -> Shell {
    let kind = match candidate.kind.as_str() {
        "powershell" | "pwsh" => ShellKind::PowerShell,
        _ => ShellKind::Bash,
    };
    Shell {
        kind,
        path: candidate.path.clone(),
        launcher_args: candidate.args.join("\0"),
        ..Shell::default()
    }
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
    /// Read roots a call may never touch (Go `Workspace.ForbidReadRoots`),
    /// checked by the assembled target-access policy.
    pub forbid_read_roots: Vec<String>,
    /// The session-data guard bound onto the writer family (Go
    /// `env.sessionGuard`). `None` keeps Go's zero value: unconfined.
    pub session_guard: Option<Arc<dyn SessionDataGuardHook>>,
    /// The managed-config escape hatch bound onto the writer family and the
    /// target-access policy (Go `Workspace.ManagedConfig`). `None` keeps Go's
    /// zero value: no config file is writable outside the roots.
    pub managed_config: Option<Arc<dyn ManagedConfigHook>>,
    /// The session temp source the writers expand `$TMPDIR` through and the
    /// target-access refusals point at (Go `Workspace.SessionTemp`).
    pub session_temp: Option<Arc<dyn SessionTempSource>>,
    /// Configured foreground cap bound onto the bash tool (Go
    /// `cfg.Tools.BashTimeoutSeconds`), resolved to a `Duration` by the host
    /// composition root. `Duration::ZERO` means "unset": the assembled tool
    /// falls back to the built-in host cap rather than running without a
    /// deadline.
    pub bash_timeout: Duration,
    /// The stored `[tools.shell]` pin bound onto the bash tool (Go boot's
    /// `resolveShellWithNotice` outcome). `None` keeps the tool's lazy host
    /// detection answering.
    pub shell_pin: Option<ShellPin>,
    /// The `[sandbox]` projection the assembled bash tool launches under (Go
    /// `resolveToolEnvironment`'s spec). A host builds it through
    /// `reasonix_session::hub::declared_bash_spec`, which is where the sandbox
    /// types may be named; the zero value confines nothing.
    pub bash_spec: Spec,
    /// Execution authority the host applies to every MCP adapter (permission,
    /// sandbox and safety gates, Go `bindMCPRuntime`). Applied at assembly,
    /// so adapters registered through [`register_external_tools`],
    /// [`bind_mcp_server`] or a later catalog swap all run through it.
    pub mcp_execution_authority: Option<BindMcpFn>,
    /// The host's sub-agent launcher (Go `delegation.Runner`). `None` keeps
    /// `spawn_agents` refusing.
    pub delegation_runner: Option<Arc<dyn builtin::delegate::DelegationRunner>>,
    /// The host's archived child results (Go `delegation.SubagentStore`).
    /// `None` keeps `read_subagent_result` refusing.
    pub subagent_store: Option<Arc<dyn builtin::delegate::SubagentResultStore>>,
    /// The production fetch host bound into the web tools' call contexts
    /// (Go `toolEnvironment`'s injected fetcher). `None` keeps the
    /// `web.host_unavailable` seam refusal.
    pub web_host: Option<Arc<dyn builtin::web::WebHost>>,
    /// The resolved `web_search` chain (Go `config.ResolveWebSearch`). `None`
    /// keeps the `web.provider_unavailable` seam refusal.
    pub web_search: Option<Arc<dyn builtin::conditional::WebSearchProvider>>,
    /// The `web_fetch` chain card (Go `fetchchain.New`), added at the step-3
    /// position where it replaces the builtin card. `None` keeps the builtin.
    pub web_fetch: Option<Arc<dyn Tool>>,
}

impl Default for WireEnv {
    fn default() -> Self {
        Self {
            workspace_root: String::new(),
            memory_store: None,
            memory_policy: MemoryToolPolicy::default(),
            protect_views: true,
            read_roots: Vec::new(),
            forbid_read_roots: Vec::new(),
            session_guard: None,
            managed_config: None,
            session_temp: None,
            bash_timeout: Duration::ZERO,
            shell_pin: None,
            bash_spec: Spec::default(),
            mcp_execution_authority: None,
            delegation_runner: None,
            subagent_store: None,
            web_host: None,
            web_search: None,
            web_fetch: None,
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
            .field("forbid_read_roots", &self.forbid_read_roots)
            .field("session_guard", &self.session_guard.is_some())
            .field("managed_config", &self.managed_config.is_some())
            .field("session_temp", &self.session_temp.is_some())
            .field("bash_timeout", &self.bash_timeout)
            .field("shell_pin", &self.shell_pin)
            .field("bash_spec", &self.bash_spec)
            .field(
                "mcp_execution_authority",
                &self.mcp_execution_authority.is_some(),
            )
            .field("delegation_runner", &self.delegation_runner.is_some())
            .field("subagent_store", &self.subagent_store.is_some())
            .field("web_host", &self.web_host.is_some())
            .field("web_search", &self.web_search.is_some())
            .field("web_fetch", &self.web_fetch.is_some())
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

    /// Binds the stored `[tools.shell]` pin (Go `boot` resolving
    /// `ShellDiscovery` before the shell tool is constructed).
    pub fn with_shell_pin(mut self, pin: ShellPin) -> Self {
        self.shell_pin = Some(pin);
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

    /// Binds the read roots and the read-forbidden list the assembled readers
    /// and the target-access policy share (Go `Workspace.ReadRoots` /
    /// `ForbidReadRoots`).
    pub fn with_read_roots(
        mut self,
        read_roots: Vec<String>,
        forbid_read_roots: Vec<String>,
    ) -> Self {
        self.read_roots = read_roots;
        self.forbid_read_roots = forbid_read_roots;
        self
    }

    /// Binds the execution authority every MCP adapter runs through (Go
    /// `bindMCPRuntime`): permission, approval and sandbox gates wrap the
    /// adapter once, so both an already-registered catalog and a later
    /// `tools/list_changed` swap carry it.
    pub fn with_mcp_execution_authority(mut self, bind: BindMcpFn) -> Self {
        self.mcp_execution_authority = Some(bind);
        self
    }

    /// The write roots the target-access policy checks writers against: the
    /// configured roots, or the workspace root when none were named (Go
    /// `TargetAccessCheck`'s `len(roots)==0 && Dir!=""` branch).
    fn write_roots(&self) -> Vec<String> {
        if !self.workspace_root.is_empty() {
            vec![self.workspace_root.clone()]
        } else {
            Vec::new()
        }
    }

    /// The admission policy the assembled tools were built under.
    pub fn target_access(&self) -> builtin::target_access::TargetAccessCheck {
        builtin::target_access::TargetAccessCheck::new(
            self.write_roots(),
            self.read_roots.clone(),
            self.forbid_read_roots.clone(),
            self.session_guard.clone(),
        )
        .with_hooks(self.managed_config.clone(), self.session_temp.clone())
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
            let mut tools = builtin::confine_readers_in(&env.workspace_root, &[], &env.read_roots);
            tools.extend(web_tools_bound(env));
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
                shell: env.shell_pin.as_ref().and_then(ShellPin::resolve),
                spec: env.bash_spec.clone(),
                ..builtin::BashTool::default()
            }));
            tools.push(Arc::new(builtin::ctxfold::CompressTool));
            tools.push(Arc::new(builtin::contextbudget::ContextBudgetTool));
            if !env.workspace_root.is_empty() {
                tools.extend(builtin::confine_writers_in(
                    &env.workspace_root,
                    env.session_temp.clone(),
                    std::slice::from_ref(&env.workspace_root),
                    env.session_guard.clone(),
                    env.managed_config.clone(),
                ));
            }
            tools
        }
        // Step 3 chain: addViewImage → addPresentFiles → … → addWebSearch.
        // media lands in the image slot, ahead of present_files, as Go orders
        // the image readers before file presentation.
        "image_present_views_peers_setting_systemone_advisor_websearch_fetchchain" => {
            let mut tools = builtin::media_tools_in(&env.workspace_root);
            tools.push(Arc::new(builtin::agentstate::ViewImageTool::new(None)));
            tools.push(builtin::present_files_tool());
            tools.push(Arc::new(builtin::conditional::WebSearchTool::new(
                env.web_search.clone(),
            )));
            // The fetch chain registers at the step's last position, where it
            // replaces the builtin `web_fetch` card (Go `addFetchChain`).
            if let Some(chain) = env.web_fetch.clone() {
                tools.push(chain);
            }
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
            Arc::new(builtin::delegate::SpawnTool::new(
                env.delegation_runner.clone(),
            )),
            Arc::new(builtin::delegate::SubagentResultTool::new(
                env.subagent_store.clone(),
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

/// Go hands the web tools their fetch host through the tool environment; the
/// Rust seam reads it off the call context, so a bound assembly wraps each
/// card once and the model-facing surface keeps one owner per name.
fn web_tools_bound(env: &WireEnv) -> Vec<Arc<dyn Tool>> {
    match &env.web_host {
        Some(host) => builtin::web_tools()
            .into_iter()
            .map(|tool| {
                Arc::new(HostBound {
                    inner: tool,
                    host: Arc::clone(host),
                }) as Arc<dyn Tool>
            })
            .collect(),
        None => builtin::web_tools(),
    }
}

/// A web card carrying the session's fetch host into its call context.
struct HostBound {
    inner: Arc<dyn Tool>,
    host: Arc<dyn builtin::web::WebHost>,
}

impl Tool for HostBound {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn schema(&self) -> serde_json::Value {
        self.inner.schema()
    }

    fn execute(&self, ctx: &CallContext, args: &serde_json::Value) -> ToolResult {
        let bound = Arc::new(Arc::clone(&self.host));
        let mut inner_ctx = CallContext::new().with_value(bound);
        if ctx.is_nested() {
            inner_ctx = inner_ctx.mark_nested();
        }
        self.inner.execute(&inner_ctx, args)
    }

    fn read_only(&self) -> bool {
        self.inner.read_only()
    }

    fn capabilities(&self) -> CapabilitySet {
        self.inner.capabilities()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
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

/// Builds the registry a runtime drives: the frozen order, one pass. The MCP
/// execution authority is bound before the walk, so every MCP adapter the
/// walk or a later catalog swap registers carries it (Go `bindMCPRuntime`).
pub fn assemble_registry_with_env(env: &WireEnv) -> Registry {
    let registry = Registry::new();
    if let Some(bind) = env.mcp_execution_authority.clone() {
        registry.bind_mcp_runtime(bind);
    }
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

/// Builds the assembled live registry together with the construction inputs
/// the host needs for admission. The MCP execution authority is bound before
/// the walk, so every MCP adapter the walk or a later catalog swap registers
/// carries it (Go `bindMCPRuntime`).
pub fn assemble_tools_with_env(env: &WireEnv) -> AssembledTools {
    AssembledTools {
        registry: Arc::new(assemble_registry_with_env(env)),
        wire: env.clone(),
    }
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

/// The host identity of one MCP tool, in the plain-data shape this crate
/// accepts from the host composition root. The ext crate owns the catalog
/// snapshot; this type is its tools-side twin, so neither crate depends on the
/// other. The identity is what [`crate::registry::mcp_binding_for`] reads back
/// into a [`McpBinding`] once the card is live.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExternalMcpIdentity {
    pub package: String,
    pub server: String,
    pub raw_name: String,
    pub visible_name: String,
}

/// The MCP annotation hints one tool carries, plus whether the user
/// authorized its server for this session (tools.md §1.7). Hints are
/// capabilities the approval catalog and the safety gate read; they never
/// appear in the schema or in a name table.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct McpToolAnnotation {
    /// The server's own `destructiveHint`.
    pub destructive: bool,
    /// Whether the user authorized this server's calls for the session.
    pub server_authorized: bool,
}

/// A tool an extension package or MCP server contributes to the runtime
/// registry. The descriptor crosses the crate boundary as plain data so the
/// tools crate does not depend on the ext crate; the production constructor
/// maps the ext snapshot onto this shape before merging.
#[derive(Clone, Debug, Default)]
pub struct ExternalToolDescriptor {
    /// The model-visible tool name: `mcp__<server>__<tool>` for MCP-backed
    /// tools (minted by [`ExternalToolDescriptor::mcp_tool`]), `ext__<plugin>__<tool>`
    /// for package tools.
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
    /// The MCP host identity, when this contribution is one server's tool.
    /// `None` is a package contribution with no host identity.
    pub mcp: Option<ExternalMcpIdentity>,
    /// Annotation hints and the server authorization; ignored when `mcp` is
    /// `None`.
    pub annotation: McpToolAnnotation,
    /// Whether the contribution itself declares read-only. The destructive
    /// hint is separate: a reading MCP tool is still authorized per server.
    pub read_only: bool,
}

impl ExternalToolDescriptor {
    /// One MCP server's tool. The canonical name is minted here with the same
    /// rule the host catalog uses (Go `ModelToolName`), so a catalog entry and
    /// a registry entry can never disagree about the name.
    pub fn mcp_tool(
        server: &str,
        raw_name: &str,
        package: &str,
        description: impl Into<String>,
        schema: serde_json::Value,
        annotation: McpToolAnnotation,
        read_only: bool,
    ) -> Self {
        Self {
            name: builtin::conditional::mcp_model_tool_name(server, raw_name),
            description: description.into(),
            schema,
            mcp: Some(ExternalMcpIdentity {
                package: package.to_owned(),
                server: server.to_owned(),
                raw_name: raw_name.to_owned(),
                visible_name: raw_name.to_owned(),
            }),
            annotation,
            read_only,
        }
    }
}

/// Adapter card over one external contribution: identity and schema come from
/// the descriptor. Dispatch still routes through the host seam; until a host
/// binds one, a call answers a typed refusal instead of pretending it ran.
struct ExternalToolCard {
    name: String,
    description: String,
    schema: serde_json::Value,
    mcp: Option<ExternalMcpIdentity>,
    annotation: McpToolAnnotation,
    read_only: bool,
}

impl ExternalToolCard {
    fn from_descriptor(descriptor: &ExternalToolDescriptor) -> Self {
        Self {
            name: descriptor.name.clone(),
            description: descriptor.description.clone(),
            schema: descriptor.schema.clone(),
            mcp: descriptor.mcp.clone(),
            annotation: descriptor.annotation,
            read_only: descriptor.read_only,
        }
    }

    fn capabilities(&self) -> CapabilitySet {
        let Some(identity) = &self.mcp else {
            return CapabilitySet::default();
        };
        // One identity object, stored once per trait the host probes: the
        // capability set dispatches by the trait-object type, so a single
        // `Arc<dyn McpMetadata>` entry would not answer a package or visible
        // lookup.
        let identity = Arc::new(CardMcpIdentity {
            identity: identity.clone(),
        });
        CapabilitySet::default()
            .with("mcp", identity.clone() as Arc<dyn McpMetadata>)
            .with(
                "mcp_visible_name",
                identity.clone() as Arc<dyn McpVisibleMetadata>,
            )
            .with("mcp_package", identity as Arc<dyn McpPackageMetadata>)
            .with(
                "mcp_destructive_hint",
                Arc::new(CardDestructiveHint {
                    destructive: self.annotation.destructive,
                }) as Arc<dyn McpDestructiveHint>,
            )
            .with(
                "mcp_server_authorized",
                Arc::new(CardServerAuthorized {
                    authorized: self.annotation.server_authorized,
                }) as Arc<dyn McpServerAuthorized>,
            )
    }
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
        self.read_only
    }

    fn capabilities(&self) -> CapabilitySet {
        ExternalToolCard::capabilities(self)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The MCP identity a card advertises; `McpMetadata` plus the visible and
/// package names, all one capability object so a card cannot publish half an
/// identity.
struct CardMcpIdentity {
    identity: ExternalMcpIdentity,
}

impl Capability for CardMcpIdentity {}

impl McpMetadata for CardMcpIdentity {
    fn mcp_server_name(&self) -> String {
        self.identity.server.clone()
    }

    fn mcp_raw_tool_name(&self) -> String {
        self.identity.raw_name.clone()
    }
}

impl McpVisibleMetadata for CardMcpIdentity {
    fn mcp_visible_tool_name(&self) -> String {
        if self.identity.visible_name.is_empty() {
            self.identity.raw_name.clone()
        } else {
            self.identity.visible_name.clone()
        }
    }
}

impl McpPackageMetadata for CardMcpIdentity {
    fn mcp_package_name(&self) -> String {
        self.identity.package.clone()
    }
}

struct CardDestructiveHint {
    destructive: bool,
}

impl Capability for CardDestructiveHint {}

impl McpDestructiveHint for CardDestructiveHint {
    fn mcp_destructive_hint(&self) -> bool {
        self.destructive
    }
}

struct CardServerAuthorized {
    authorized: bool,
}

impl Capability for CardServerAuthorized {}

impl McpServerAuthorized for CardServerAuthorized {
    fn mcp_server_authorized(&self) -> bool {
        self.authorized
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

/// One tool of an MCP server's published catalog, in the plain-data shape the
/// host hands over. The host owns the wire and the client; this crate owns the
/// registry entry.
#[derive(Clone, Debug)]
pub struct McpServerTool {
    pub raw_name: String,
    pub visible_name: String,
    pub description: String,
    pub schema: serde_json::Value,
    pub read_only: bool,
    pub destructive: bool,
}

impl McpServerTool {
    /// A tool with the server's raw name, the visible name defaulting to it.
    pub fn new(
        raw_name: impl Into<String>,
        description: impl Into<String>,
        schema: serde_json::Value,
    ) -> Self {
        let raw_name = raw_name.into();
        Self {
            visible_name: raw_name.clone(),
            raw_name,
            description: description.into(),
            schema,
            read_only: false,
            destructive: false,
        }
    }

    /// Binds a visible name that differs from the raw one.
    pub fn with_visible_name(mut self, visible_name: impl Into<String>) -> Self {
        self.visible_name = visible_name.into();
        self
    }

    /// The server's `readOnlyHint`.
    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// The server's `destructiveHint`.
    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }
}

/// One MCP server's catalog, definition policy and authorization, as the host
/// publishes it on connect and again on every `tools/list_changed` swap. The
/// tools are the registrable definitions; [`Self::disabled`] and [`Self::held`]
/// are policy records about tools that may not be registered at all.
#[derive(Clone, Debug, Default)]
pub struct McpServerBinding {
    pub server: String,
    pub package: String,
    pub server_authorized: bool,
    pub tools: Vec<McpServerTool>,
    /// Configuration-disabled definitions for this server
    /// (Go `replaceDisabledMCP`).
    pub disabled: Vec<McpBinding>,
    /// Definitions withheld until the user re-approves them (Go
    /// `replaceHeldMCP`).
    pub held: Vec<HeldMcp>,
}

impl McpServerBinding {
    /// A binding for one server, unauthorized until the host says otherwise.
    pub fn new(server: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            ..Self::default()
        }
    }

    pub fn with_package(mut self, package: impl Into<String>) -> Self {
        self.package = package.into();
        self
    }

    pub fn authorized(mut self, authorized: bool) -> Self {
        self.server_authorized = authorized;
        self
    }

    pub fn with_tool(mut self, tool: McpServerTool) -> Self {
        self.tools.push(tool);
        self
    }

    pub fn with_disabled(mut self, disabled: Vec<McpBinding>) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn with_held(mut self, held: Vec<HeldMcp>) -> Self {
        self.held = held;
        self
    }

    /// The namespace this server's tools occupy (`mcp__<server>__`).
    pub fn prefix(&self) -> String {
        builtin::conditional::mcp_tool_prefix(&self.server)
    }

    /// The descriptors this binding would register, in catalog order. A tool
    /// with an empty raw name is skipped: the host cannot address it.
    pub fn descriptors(&self) -> Vec<ExternalToolDescriptor> {
        self.tools
            .iter()
            .filter(|tool| !tool.raw_name.trim().is_empty())
            .map(|tool| {
                let mut descriptor = ExternalToolDescriptor::mcp_tool(
                    &self.server,
                    &tool.raw_name,
                    &self.package,
                    tool.description.clone(),
                    tool.schema.clone(),
                    McpToolAnnotation {
                        destructive: tool.destructive,
                        server_authorized: self.server_authorized,
                    },
                    tool.read_only,
                );
                if !tool.visible_name.is_empty()
                    && let Some(identity) = descriptor.mcp.as_mut()
                {
                    identity.visible_name = tool.visible_name.clone();
                }
                descriptor
            })
            .collect()
    }
}

/// Swaps one server's catalog onto the live registry — the connect half of the
/// host's catalog lifecycle (Go `bindExtensionTools`' MCP sibling and
/// `replaceDisabledMCP`/`replaceHeldMCP`). Policy lands first, so a refusal is
/// already in place while the definitions swap; the namespace is replaced
/// rather than appended, so a `tools/list_changed` refresh can never leave a
/// withdrawn tool behind. Returns the number of tools registered.
pub fn bind_mcp_server(registry: &Registry, binding: &McpServerBinding) -> usize {
    let server = binding.server.trim();
    if server.is_empty() {
        return 0;
    }
    registry.replace_disabled_mcp(server, &binding.disabled);
    registry.replace_held_mcp(server, &binding.held);
    let cards: Vec<Arc<dyn Tool>> = binding
        .descriptors()
        .iter()
        .map(|descriptor| Arc::new(ExternalToolCard::from_descriptor(descriptor)) as Arc<dyn Tool>)
        .collect();
    registry.replace_prefix(&binding.prefix(), &cards)
}

/// The `mcp__<server>__` namespace a server's tools occupy.
pub fn mcp_server_prefix(server: &str) -> String {
    builtin::conditional::mcp_tool_prefix(server)
}

/// Merges external (extension/MCP) contributions onto a live registry (Go
/// `bindExtensionTools`' MCP sibling). An empty slice leaves the registry
/// unchanged: a runtime with no configured server advertises no external
/// tools. MCP-backed descriptors keep their host identity, annotation hints and
/// server authorization, so aliases, the destructive hint and the disable/held
/// refusal all answer on the live registry.
pub fn register_external_tools(registry: &Registry, external: &[ExternalToolDescriptor]) {
    for descriptor in external {
        registry.add(Arc::new(ExternalToolCard::from_descriptor(descriptor)));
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

#[cfg(test)]
mod shell_pin_tests {
    use super::*;

    fn candidate(kind: &str, path: &str) -> ShellCandidate {
        ShellCandidate {
            kind: kind.to_owned(),
            path: path.to_owned(),
            args: Vec::new(),
        }
    }

    fn pin(prefer: &str) -> ShellPin {
        ShellPin {
            prefer: prefer.to_owned(),
            path: String::new(),
            args: Vec::new(),
            candidates: Vec::new(),
            confine: None,
        }
    }

    fn this_executable() -> String {
        std::env::current_exe()
            .expect("the test binary is a real absolute local file")
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn a_pinned_bash_path_survives_into_the_assembled_tool() {
        let exe = this_executable();
        let env = WireEnv::default().with_shell_pin(ShellPin {
            path: exe.clone(),
            ..pin("bash")
        });
        let registry = assemble_registry_with_env(&env);
        let bash = registry.get("bash").expect("bash registered");
        let tool = bash
            .as_any()
            .downcast_ref::<builtin::BashTool>()
            .expect("the bash card is the concrete tool");
        let bound = tool.shell.as_ref().expect("the pin lands on the tool");
        assert_eq!(bound.kind, ShellKind::Bash);
        assert_eq!(bound.path, exe);
    }

    #[test]
    fn an_unusable_bash_pin_falls_to_a_detected_bash() {
        let exe = this_executable();
        let resolved = ShellPin {
            path: "not-a-shell".to_owned(),
            candidates: vec![candidate("bash", &exe)],
            ..pin("bash")
        }
        .resolve()
        .expect("a detected bash answers the pin");
        assert_eq!(resolved.path, exe);
        assert_eq!(resolved.kind, ShellKind::Bash);
    }

    #[test]
    fn the_confine_filter_passes_over_bashes_it_refuses() {
        let exe = this_executable();
        let keep = "/opt/detected/bin/bash".to_owned();
        let admit_only = keep.clone();
        let resolved = ShellPin {
            path: exe.clone(),
            candidates: vec![candidate("bash", &keep)],
            confine: Some(Arc::new(move |path: &str| path == admit_only)),
            ..pin("bash")
        }
        .resolve()
        .expect("the admitted candidate answers, not the refused pin");
        assert_eq!(resolved.path, keep);
        let none_admitted = ShellPin {
            confine: Some(Arc::new(|_| false)),
            ..resolved_none_shape(&exe)
        }
        .resolve();
        assert!(none_admitted.is_none(), "a refused pin falls to lazy auto");
    }

    fn resolved_none_shape(exe: &str) -> ShellPin {
        ShellPin {
            path: exe.to_owned(),
            candidates: vec![candidate("bash", "/opt/detected/bin/bash")],
            ..pin("bash")
        }
    }

    #[test]
    fn powershell_candidates_order_by_the_named_word() {
        let legacy = candidate("powershell", "C:\\win\\powershell.exe");
        let modern = candidate("pwsh", "/opt/pwsh");
        let candidates = vec![legacy.clone(), modern.clone()];
        assert_eq!(
            ShellPin {
                candidates: candidates.clone(),
                ..pin("pwsh")
            }
            .resolve()
            .expect("a PowerShell candidate answers")
            .path,
            modern.path
        );
        assert_eq!(
            ShellPin {
                candidates: candidates.clone(),
                ..pin("powershell")
            }
            .resolve()
            .expect("a PowerShell candidate answers")
            .path,
            legacy.path
        );
        // Go's h.powerShell tries the list in order, so a machine with only
        // one of them answers even when `prefer` named the other.
        assert_eq!(
            ShellPin {
                candidates: vec![modern],
                ..pin("powershell")
            }
            .resolve()
            .expect("the only PowerShell row answers")
            .kind,
            ShellKind::PowerShell
        );
    }

    #[test]
    fn auto_and_unknown_pins_leave_detection_to_the_tool() {
        let exe = this_executable();
        for prefer in ["", "auto", "zsh"] {
            let resolved = ShellPin {
                path: exe.clone(),
                candidates: vec![candidate("bash", &exe)],
                ..pin(prefer)
            }
            .resolve();
            assert!(
                resolved.is_none(),
                "prefer={prefer:?} reads no path (Go's auto arm)"
            );
        }
    }

    #[test]
    fn launcher_arguments_only_bind_a_bash_launcher() {
        let exe = this_executable();
        let multiline = ShellPin {
            args: vec![String::from("-d\nx")],
            path: exe.clone(),
            ..pin("bash")
        }
        .resolve();
        assert!(multiline.is_none(), "a line break is not launcher argv");
        let wrong_prefer = ShellPin {
            args: vec![String::from("-d")],
            path: exe.clone(),
            ..pin("pwsh")
        }
        .resolve();
        assert!(wrong_prefer.is_none(), "launchers are a bash fact");
        if cfg!(windows) {
            let bound = ShellPin {
                args: vec![String::from("-d"), String::from("Ubuntu")],
                path: exe,
                ..pin("bash")
            }
            .resolve()
            .expect("an absolute local launcher binds");
            assert_eq!(bound.launcher_args, "-d\0Ubuntu");
            assert_eq!(bound.kind, ShellKind::Bash);
        }
    }
}
