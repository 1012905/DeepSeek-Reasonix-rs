//! The `[tools]` section and its timeout defaults (config.go ToolsConfig).

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;

use crate::background_jobs::BackgroundJobsSection;
use crate::system_one::SystemOneSection;

/// Built-in bash timeout cap in seconds (defaultBashTimeoutSeconds).
pub const DEFAULT_BASH_TIMEOUT_SECONDS: i64 = 120;
/// Built-in MCP startup cap (defaultMCPStartupTimeoutSeconds).
pub const DEFAULT_MCP_STARTUP_TIMEOUT_SECONDS: i64 = 30;
/// Built-in MCP per-call cap (defaultMCPCallTimeoutSeconds).
pub const DEFAULT_MCP_CALL_TIMEOUT_SECONDS: i64 = 300;

/// `[tools.shell]`: the interpreter the bash tool runs commands under
/// (shell_config.go:17-24). `args` and `env` are the user's alone: a project
/// cannot set or inherit them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct ShellSection {
    /// "auto" (default), "bash", or "powershell"/"pwsh".
    pub prefer: String,
    /// Optional specific shell executable.
    pub path: String,
    /// Launcher arguments for `path` (wsl.exe -d <distro> -- /bin/bash).
    pub args: Vec<String>,
    /// KEY=value variables added to every bash command's environment.
    pub env: BTreeMap<String, String>,
}

/// [tools]: the tool catalogue switches and the timeout ceilings.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct ToolsSection {
    /// Empty = every built-in tool.
    pub enabled: Vec<String>,
    /// A project file can only add to this list.
    pub disabled: Vec<String>,
    /// Bash cap; unset, negative, and 0 keep the built-in host cap.
    pub bash_timeout_seconds: Option<i64>,
    /// Startup + tools/list cap; <= 0 keeps the default.
    pub mcp_startup_timeout_seconds: Option<i64>,
    /// Per-call cap; <= 0 keeps the default.
    pub mcp_call_timeout_seconds: Option<i64>,
    pub protect_changed_files: Option<bool>,
    pub browser_tools: Option<bool>,
    pub setting_tool: Option<bool>,
    /// User file only; default off.
    pub mcp_resources: bool,
    /// User file only; default on.
    pub present_files: bool,
    /// User file only; default off.
    pub video_url_passthrough: bool,
    /// Per-server `always`|`deferred` loading.
    pub mcp_load: BTreeMap<String, String>,
    pub shell: ShellSection,
    pub system_one: SystemOneSection,
    pub background_jobs: BackgroundJobsSection,
    /// Ordered chain web_search tries, free backends first; empty keeps the
    /// model-side search.
    pub web_search_backends: Vec<String>,
    /// The user's own SearXNG instance, with its JSON format on.
    pub searxng_url: String,
    /// Paid search backends the user already agreed to be charged for.
    pub web_search_paid_allowed: Vec<String>,
    /// Ordered chain web_fetch tries: "local" free fetch, "deepseek_api" paid.
    pub web_fetch_backends: Vec<String>,
    /// Paid fetch backends already agreed to.
    pub web_fetch_paid_allowed: Vec<String>,
}

impl Default for ToolsSection {
    fn default() -> Self {
        // PresentFiles is set explicitly here, not left to the zero value: an
        // absent [tools] still presents files (config.go Default).
        Self {
            enabled: Vec::new(),
            disabled: Vec::new(),
            bash_timeout_seconds: None,
            mcp_startup_timeout_seconds: None,
            mcp_call_timeout_seconds: None,
            protect_changed_files: None,
            browser_tools: None,
            setting_tool: None,
            mcp_resources: false,
            present_files: true,
            video_url_passthrough: false,
            mcp_load: BTreeMap::new(),
            shell: ShellSection::default(),
            system_one: SystemOneSection::default(),
            background_jobs: BackgroundJobsSection::default(),
            web_search_backends: Vec::new(),
            searxng_url: String::new(),
            web_search_paid_allowed: Vec::new(),
            web_fetch_backends: Vec::new(),
            web_fetch_paid_allowed: Vec::new(),
        }
    }
}

impl ToolsSection {
    /// The bash timeout: an absent or negative value keeps the built-in cap; 0
    /// turns the tool-local cap off (config.go BashTimeoutSeconds).
    pub fn bash_timeout_seconds(&self) -> i64 {
        match self.bash_timeout_seconds {
            None | Some(..0) => DEFAULT_BASH_TIMEOUT_SECONDS,
            Some(seconds) => seconds,
        }
    }

    /// The bash foreground cap as a `Duration` for the tool constructor.
    /// Unset, negative, and explicit `0` all fall back to the built-in host
    /// cap (`DEFAULT_BASH_TIMEOUT_SECONDS`); only a positive value overrides
    /// it, as that many seconds. A zero entry is never treated as "no local
    /// deadline": a command must still be bounded by the host cap.
    pub fn bash_timeout_duration(&self) -> Duration {
        match self.bash_timeout_seconds {
            Some(seconds) if seconds > 0 => Duration::from_secs(seconds as u64),
            _ => Duration::from_secs(DEFAULT_BASH_TIMEOUT_SECONDS as u64),
        }
    }

    /// The MCP startup cap: absent, zero, and negative keep the built-in cap
    /// so a slow but healthy server can outlive the short interactive wait
    /// without running forever.
    pub fn mcp_startup_timeout_seconds(&self) -> i64 {
        match self.mcp_startup_timeout_seconds {
            Some(seconds) if seconds > 0 => seconds,
            _ => DEFAULT_MCP_STARTUP_TIMEOUT_SECONDS,
        }
    }

    /// The MCP per-call cap: absent, zero, and negative keep the built-in cap
    /// so a hung server cannot block a turn indefinitely.
    pub fn mcp_call_timeout_seconds(&self) -> i64 {
        match self.mcp_call_timeout_seconds {
            Some(seconds) if seconds > 0 => seconds,
            _ => DEFAULT_MCP_CALL_TIMEOUT_SECONDS,
        }
    }

    /// `ChangedFilesProtected` (tools_changed_files.go:6-8): whether
    /// write_file refuses to overwrite a file that changed after the agent
    /// last read or wrote it. Unset means on — the check costs nothing until a
    /// file has actually changed underneath the agent.
    pub fn changed_files_protected(&self) -> bool {
        self.protect_changed_files.unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_BASH_TIMEOUT_SECONDS, DEFAULT_MCP_CALL_TIMEOUT_SECONDS,
        DEFAULT_MCP_STARTUP_TIMEOUT_SECONDS, ShellSection, ToolsSection,
    };

    #[test]
    fn the_bash_cap_keeps_the_default_for_absent_and_negative() {
        // config.go BashTimeoutSeconds: nil and negative → 120; 0 disables.
        let mut tools = ToolsSection::default();
        assert_eq!(tools.bash_timeout_seconds(), DEFAULT_BASH_TIMEOUT_SECONDS);
        tools.bash_timeout_seconds = Some(-5);
        assert_eq!(tools.bash_timeout_seconds(), DEFAULT_BASH_TIMEOUT_SECONDS);
        tools.bash_timeout_seconds = Some(0);
        assert_eq!(tools.bash_timeout_seconds(), 0);
        tools.bash_timeout_seconds = Some(30);
        assert_eq!(tools.bash_timeout_seconds(), 30);
    }

    #[test]
    fn a_zero_configured_timeout_falls_back_to_the_host_cap() {
        use std::time::Duration;
        let mut tools = ToolsSection::default();
        let default = Duration::from_secs(DEFAULT_BASH_TIMEOUT_SECONDS as u64);
        // Unset, negative, and explicit 0 all land on the host cap; zero is
        // never an "uncapped" identity.
        assert_eq!(tools.bash_timeout_duration(), default);
        tools.bash_timeout_seconds = Some(-5);
        assert_eq!(tools.bash_timeout_duration(), default);
        tools.bash_timeout_seconds = Some(0);
        assert_eq!(tools.bash_timeout_duration(), default);
        tools.bash_timeout_seconds = Some(30);
        assert_eq!(tools.bash_timeout_duration(), Duration::from_secs(30));
    }

    #[test]
    fn the_mcp_caps_keep_the_default_until_a_positive_value() {
        // config.go MCP{Startup,Call}TimeoutSeconds: <= 0 keeps the default.
        let mut tools = ToolsSection::default();
        assert_eq!(
            tools.mcp_startup_timeout_seconds(),
            DEFAULT_MCP_STARTUP_TIMEOUT_SECONDS
        );
        assert_eq!(
            tools.mcp_call_timeout_seconds(),
            DEFAULT_MCP_CALL_TIMEOUT_SECONDS
        );
        tools.mcp_startup_timeout_seconds = Some(0);
        tools.mcp_call_timeout_seconds = Some(-1);
        assert_eq!(
            tools.mcp_startup_timeout_seconds(),
            DEFAULT_MCP_STARTUP_TIMEOUT_SECONDS
        );
        assert_eq!(
            tools.mcp_call_timeout_seconds(),
            DEFAULT_MCP_CALL_TIMEOUT_SECONDS
        );
        tools.mcp_startup_timeout_seconds = Some(60);
        tools.mcp_call_timeout_seconds = Some(600);
        assert_eq!(tools.mcp_startup_timeout_seconds(), 60);
        assert_eq!(tools.mcp_call_timeout_seconds(), 600);
    }

    #[test]
    fn changed_files_protected_defaults_on_until_explicitly_off() {
        // config.go ChangedFilesProtected: nil → on; Some(true) → on; Some(false) → off.
        let mut tools = ToolsSection::default();
        assert!(tools.changed_files_protected());
        tools.protect_changed_files = Some(true);
        assert!(tools.changed_files_protected());
        tools.protect_changed_files = Some(false);
        assert!(!tools.changed_files_protected());
    }

    #[test]
    fn shell_defaults_to_auto_with_no_args_or_env() {
        let shell = ShellSection::default();
        assert_eq!(shell.prefer, "");
        assert_eq!(shell.path, "");
        assert!(shell.args.is_empty());
        assert!(shell.env.is_empty());
    }

    #[test]
    fn web_access_fields_decode_flat_under_tools() {
        let tools: ToolsSection = toml::from_str(
            r#"
web_search_backends = ["searxng"]
searxng_url = "https://searxng.example"
web_search_paid_allowed = ["deepseek_api"]
web_fetch_backends = ["local", "deepseek_api"]
web_fetch_paid_allowed = ["deepseek_api"]
"#,
        )
        .expect("tools document decodes");
        assert_eq!(tools.web_search_backends, vec!["searxng".to_owned()]);
        assert_eq!(tools.searxng_url, "https://searxng.example");
        assert_eq!(
            tools.web_search_paid_allowed,
            vec!["deepseek_api".to_owned()]
        );
        assert_eq!(
            tools.web_fetch_backends,
            vec!["local".to_owned(), "deepseek_api".to_owned()]
        );
        assert_eq!(
            tools.web_fetch_paid_allowed,
            vec!["deepseek_api".to_owned()]
        );
    }

    #[test]
    fn shell_decodes_its_table_keys() {
        let tools: ToolsSection = toml::from_str(
            r#"
[shell]
prefer = "bash"
path = "/usr/bin/bash"
args = ["-l"]
[shell.env]
LANG = "en_US.UTF-8"
"#,
        )
        .expect("tools document decodes");
        assert_eq!(tools.shell.prefer, "bash");
        assert_eq!(tools.shell.path, "/usr/bin/bash");
        assert_eq!(tools.shell.args, vec!["-l".to_owned()]);
        assert_eq!(
            tools.shell.env.get("LANG").map(String::as_str),
            Some("en_US.UTF-8")
        );
    }

    #[test]
    fn the_section_defaults_carry_present_files() {
        // config.md §2: Tools{PresentFiles: true}; everything else is zero.
        let tools = ToolsSection::default();
        assert!(tools.present_files);
        assert!(!tools.mcp_resources);
        assert!(!tools.video_url_passthrough);
        assert!(tools.enabled.is_empty());
        assert!(tools.disabled.is_empty());
        assert!(tools.protect_changed_files.is_none());
        assert!(tools.browser_tools.is_none());
        assert!(tools.setting_tool.is_none());
        assert!(tools.mcp_load.is_empty());
    }
}
