//! The kernel's REASONIX_* environment variables: what each one names and
//! which layer owns it (reference: docs/contracts/paths.md §13).
//!
//! The table is the inventory, so a variable is declared once and matched
//! from one place; a name that is not declared here belongs to no layer.

/// One declared environment variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvVarSpec {
    /// The declared name; a trailing `*` marks a prefix, and
    /// `REASONIX_CONNECTION_<32HEX>_KEY` marks the minted private slot.
    pub name: &'static str,
    /// What the variable means.
    pub meaning: &'static str,
    /// The layer that defines it.
    pub source: &'static str,
    /// Whether the variable is a test-only override.
    pub test_only: bool,
}

/// The variables the kernel reads, and the desktop-side ones it does not.
pub const KERNEL_ENV_VARS: &[EnvVarSpec] = &[
    EnvVarSpec {
        name: "REASONIX_RS_HOME",
        meaning: "pins the user home: all config, state and cache live under it",
        source: "contract/config storage_roots.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_RS_STATE_HOME",
        meaning: "moves runtime state only: sessions, archives, memory",
        source: "contract/config storage_roots.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_RS_CACHE_HOME",
        meaning: "pins the cache root; wins over the home's cache directory",
        source: "contract/config storage_roots.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_CREDENTIALS_STORE",
        meaning: "credential store selection: auto, keyring or file",
        source: "contract/config credentials.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_CONNECTION_<32HEX>_KEY",
        meaning: "private credential slot minted for a connection",
        source: "contract/config apikeyenv.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_AGENT_CHILD",
        meaning: "marks a child process of the agent",
        source: "base/secrets redact.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_LANG",
        meaning: "user-set language override",
        source: "contract/config; base/i18n detect.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_SYSTEM_LANG",
        meaning: "language the machine was installed as",
        source: "base/i18n detect.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_WORKSPACE_ROOT",
        meaning: "workspace base value the host owns",
        source: "contract/config expand.go, plugin_packages.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_PROXY_PASSWORD",
        meaning: "proxy password expansion",
        source: "contract/config render.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_REMOTE_*",
        meaning: "remote credential expansions",
        source: "contract/config remote_credentials.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_OTEL",
        meaning: "OpenTelemetry enablement",
        source: "contract/config observability_config.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_OTEL_*",
        meaning: "OpenTelemetry configuration",
        source: "frontend/serve observability.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_TELEMETRY",
        meaning: "telemetry policy override",
        source: "platform/telemetry policy.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_ACCOUNT_TOKEN",
        meaning: "account token",
        source: "platform/account token.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_ACCOUNTS_URL",
        meaning: "accounts service URL override",
        source: "frontend/serve account.go; frontend/cli account.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_FEEDBACK_URL",
        meaning: "feedback service URL override",
        source: "platform/feedback service.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_DNS",
        meaning: "DNS resolver override",
        source: "base/netdns netdns.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_EGRESS_BRIDGE",
        meaning: "sandbox egress bridge entry",
        source: "safety/sandbox egress_bridge_entry.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_EXPERIMENT_NO_MEMORY",
        meaning: "disables the memory store",
        source: "state/memory memory.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_DISABLE_MOUSE",
        meaning: "disables TUI mouse capture",
        source: "frontend/tui screen.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_THEME",
        meaning: "terminal theme override",
        source: "frontend/termrender theme.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_THEME_STYLE",
        meaning: "terminal theme style override",
        source: "contract/config render_ui.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_UPDATE_PHASE",
        meaning: "deb update phase marker",
        source: "platform/update deb.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_ASKPASS_MARK",
        meaning: "marks the askpass child",
        source: "platform/gitpush push.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_BASH_PATH__",
        meaning: "bash path override",
        source: "tools/shellrun loginenv.go",
        test_only: true,
    },
    EnvVarSpec {
        name: "REASONIX_LAYA_RESULT__",
        meaning: "laya result injection",
        source: "model/laya client.go",
        test_only: true,
    },
    EnvVarSpec {
        name: "REASONIX_NO_CLIPBOARD_IMAGE__",
        meaning: "clipboard image disable",
        source: "platform/clipimage clipimage_darwin.go",
        test_only: true,
    },
    EnvVarSpec {
        name: "REASONIX_PATH__",
        meaning: "PATH override for the stdio plugin transport",
        source: "ext/plugin transport_stdio.go",
        test_only: true,
    },
    EnvVarSpec {
        name: "REASONIX_TEST_HOME",
        meaning: "records the isolated test home",
        source: "base/testenv home.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_PLUGIN_NAME",
        meaning: "injected plugin name",
        source: "ext/hook env_contract.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_PLUGIN_ROOT",
        meaning: "injected plugin root",
        source: "ext/pluginpkg manifest_v1.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_PLUGIN_VERSION",
        meaning: "injected plugin version",
        source: "ext/hook hook.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_REMOTE_DEVICE_IDENTITY",
        meaning: "remote device identity",
        source: "platform/remotecloud identity.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_REMOTE_URL",
        meaning: "remote host override",
        source: "cmd/reasonix-studio-host main.go",
        test_only: false,
    },
    EnvVarSpec {
        name: "REASONIX_REMOTE_GATEWAY_ID",
        meaning: "remote gateway override",
        source: "cmd/reasonix-studio-host main.go",
        test_only: false,
    },
];

/// The prefix every kernel variable carries.
pub const PREFIX: &str = "REASONIX_";

/// The suffix that marks a test-only override.
pub const TEST_ONLY_SUFFIX: &str = "__";

/// Reports whether a name is one of the kernel's variables.
pub fn is_kernel_env_var(name: &str) -> bool {
    KERNEL_ENV_VARS
        .iter()
        .any(|spec| matches_declared(name, spec.name))
}

/// Reports whether a name is a test-only override.
///
/// The double underscore is the convention; the table records which of them
/// exist so an undeclared one is not mistaken for a kernel variable.
pub fn is_test_only_override(name: &str) -> bool {
    name.starts_with(PREFIX) && name.ends_with(TEST_ONLY_SUFFIX)
}

/// The declaration a name belongs to, if any.
pub fn spec_for(name: &str) -> Option<&'static EnvVarSpec> {
    KERNEL_ENV_VARS
        .iter()
        .find(|spec| matches_declared(name, spec.name))
}

/// Matches a name against a declared spelling.
fn matches_declared(name: &str, declared: &str) -> bool {
    if declared == "REASONIX_CONNECTION_<32HEX>_KEY" {
        return is_connection_key(name);
    }
    if let Some(prefix) = declared.strip_suffix('*') {
        return name.starts_with(prefix);
    }
    name == declared
}

/// Reports whether a name is a minted private credential slot.
fn is_connection_key(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("REASONIX_CONNECTION_") else {
        return false;
    };
    let Some(key) = rest.strip_suffix("_KEY") else {
        return false;
    };
    key.len() == 32 && key.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inventory_holds_every_declared_variable() {
        assert_eq!(KERNEL_ENV_VARS.len(), 36);
        let names: Vec<&str> = KERNEL_ENV_VARS.iter().map(|spec| spec.name).collect();
        assert!(names.contains(&"REASONIX_RS_HOME"));
        assert!(names.contains(&"REASONIX_RS_STATE_HOME"));
        assert!(names.contains(&"REASONIX_RS_CACHE_HOME"));
        assert!(names.contains(&"REASONIX_AGENT_CHILD"));
        assert!(names.contains(&"REASONIX_LANG"));
        assert!(names.contains(&"REASONIX_SYSTEM_LANG"));
        assert!(names.contains(&"REASONIX_TEST_HOME"));
    }

    #[test]
    fn every_variable_declares_a_meaning_and_a_source() {
        for spec in KERNEL_ENV_VARS {
            assert!(!spec.meaning.is_empty(), "{} has no meaning", spec.name);
            assert!(!spec.source.is_empty(), "{} has no source", spec.name);
        }
    }

    #[test]
    fn declared_variables_are_recognised() {
        assert!(is_kernel_env_var("REASONIX_RS_HOME"));
        assert!(is_kernel_env_var("REASONIX_TEST_HOME"));
        assert!(is_kernel_env_var("REASONIX_REMOTE_URL"));
        assert!(is_kernel_env_var("REASONIX_OTEL_ENDPOINT"));
        assert!(!is_kernel_env_var("REASONIX_UNKNOWN"));
        assert!(!is_kernel_env_var("HOME"));
    }

    #[test]
    fn a_minted_credential_slot_matches_its_pattern() {
        let key = "a".repeat(32);
        let name = format!("REASONIX_CONNECTION_{key}_KEY");
        assert!(is_kernel_env_var(&name));
        assert!(!is_kernel_env_var(&format!(
            "REASONIX_CONNECTION_{}_KEY",
            "a".repeat(31)
        )));
        assert!(!is_kernel_env_var("REASONIX_CONNECTION_KEY"));
    }

    #[test]
    fn the_double_underscore_marks_test_only_overrides() {
        assert!(is_test_only_override("REASONIX_BASH_PATH__"));
        assert!(is_test_only_override("REASONIX_PATH__"));
        assert!(!is_test_only_override("REASONIX_RS_HOME"));
        let test_only: Vec<&str> = KERNEL_ENV_VARS
            .iter()
            .filter(|spec| spec.test_only)
            .map(|spec| spec.name)
            .collect();
        assert_eq!(
            test_only,
            [
                "REASONIX_BASH_PATH__",
                "REASONIX_LAYA_RESULT__",
                "REASONIX_NO_CLIPBOARD_IMAGE__",
                "REASONIX_PATH__"
            ]
        );
    }

    #[test]
    fn every_test_only_override_is_marked_by_its_suffix() {
        for spec in KERNEL_ENV_VARS {
            assert_eq!(
                spec.test_only,
                is_test_only_override(spec.name),
                "{} disagrees with the suffix convention",
                spec.name
            );
        }
    }
}
