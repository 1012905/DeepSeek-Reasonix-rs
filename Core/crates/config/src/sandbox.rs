//! The `[permissions]` and `[sandbox]` sections (docs/contracts/config.md §4).

use serde::Deserialize;

/// The host authorities an entry grants by default (config.go Default:
/// `host_authorities: ["ssh_agent"]`).
pub const DEFAULT_HOST_AUTHORITIES: [&str; 1] = ["ssh_agent"];

/// [permissions]: the per-call permission policy. Every rule is
/// `ToolName` or `ToolName(glob)`; precedence is deny > ask > allow >
/// fallback.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct PermissionsSection {
    /// The fallback decision for writer tools: ask|allow|deny. Read-only tools
    /// always fall back to allow.
    pub mode: String,
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    /// User file only.
    pub allow_dynamic_bash: bool,
    /// User file only.
    pub ask_on_external_origin: bool,
}

impl Default for PermissionsSection {
    fn default() -> Self {
        // Mode "ask" with no rules keeps `reasonix run` autonomous (no TTY →
        // ask resolves to allow) while the TUI prompts before writers.
        Self {
            mode: "ask".to_owned(),
            allow: Vec::new(),
            ask: Vec::new(),
            deny: Vec::new(),
            allow_dynamic_bash: false,
            ask_on_external_origin: false,
        }
    }
}

impl PermissionsSection {
    /// The normalized fallback mode: ask|allow|deny, unknown reads ask.
    pub fn mode(&self) -> &'static str {
        match self.mode.trim().to_lowercase().as_str() {
            "allow" => "allow",
            "deny" => "deny",
            _ => "ask",
        }
    }
}

/// One layer of the fine-grained gate as an editor reads it (Go:
/// `control.PermissionLists`): the three ordered lists plus the fallback a call
/// falls through to. Field names are the `/permissions` wire.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionLists {
    pub mode: String,
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    pub ask_on_external_origin: Option<bool>,
}

impl PermissionLists {
    /// What `config` decides (Go: `listsFrom`). Only the fallback is normalized;
    /// the lists carry exactly what the layers accumulated.
    pub fn from_config(config: &crate::model::Config) -> Self {
        let permissions = &config.permissions;
        Self {
            mode: permissions.mode().to_owned(),
            allow: permissions.allow.clone(),
            ask: permissions.ask.clone(),
            deny: permissions.deny.clone(),
            ask_on_external_origin: Some(permissions.ask_on_external_origin),
        }
    }

    /// Reports whether two layers decide the same calls. The external-origin
    /// switch is not a list, so it does not move this (Go: `sameLists`).
    pub fn same_as(&self, other: &PermissionLists) -> bool {
        self.mode == other.mode
            && self.allow == other.allow
            && self.ask == other.ask
            && self.deny == other.deny
    }
}

/// [sandbox]: the workspace jail. Values support `${VAR}` expansion but not
/// `~`; the platform decides whether bash can be jailed at all.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct SandboxSection {
    /// Empty = the current working directory.
    pub workspace_root: String,
    pub allow_write: Vec<String>,
    pub forbid_read: Vec<String>,
    /// enforce|off; empty = the platform default.
    pub bash: String,
    /// User file only: the Windows write-restricted token.
    pub windows_integrity: bool,
    /// Egress; the built-in default is true so an absent [sandbox] keeps it.
    pub network: bool,
    /// User-global.
    pub host_authorities: Vec<String>,
    /// User-global.
    pub allow_devices: Vec<String>,
    /// A repo may set these only where the user has not.
    pub allowed_domains: Vec<String>,
    /// A repo's additions join the user's.
    pub denied_domains: Vec<String>,
    /// User file only: "allow" stops the unlisted-host question.
    pub egress_unlisted: String,
}

impl Default for SandboxSection {
    fn default() -> Self {
        // Network=true here so an absent [sandbox] keeps egress; the zero value
        // would wrongly deny it.
        Self {
            workspace_root: String::new(),
            allow_write: Vec::new(),
            forbid_read: Vec::new(),
            bash: String::new(),
            windows_integrity: false,
            network: true,
            host_authorities: DEFAULT_HOST_AUTHORITIES
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            allow_devices: Vec::new(),
            allowed_domains: Vec::new(),
            denied_domains: Vec::new(),
            egress_unlisted: String::new(),
        }
    }
}

impl SandboxSection {
    /// The jail mode this platform can honour (config.go BashModeForGOOS):
    /// Windows has no OS-level bash sandbox, so it enforces only under
    /// windows_integrity; elsewhere enforce|off, empty meaning enforce.
    pub fn bash_mode(&self) -> &'static str {
        if cfg!(windows) {
            if self.windows_integrity {
                "enforce"
            } else {
                "off"
            }
        } else {
            match self.bash.trim().to_lowercase().as_str() {
                "off" => "off",
                _ => "enforce",
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_HOST_AUTHORITIES, PermissionLists, PermissionsSection, SandboxSection};
    use crate::model::Config;

    #[test]
    fn the_permission_view_is_the_wire_shape_and_normalizes_only_the_mode() {
        // Go `listsFrom`: a blank mode reads "ask", the three lists carry what the
        // file declared, and the JSON names are the shell's (`boundary.ts`).
        let mut config = Config::default();
        config.permissions.mode = "  ".to_owned();
        config.permissions.allow = vec!["Bash(go test:*)".to_owned(), " ".to_owned()];
        config.permissions.ask = vec!["Read".to_owned()];
        config.permissions.deny = vec!["Edit(*.env*)".to_owned()];
        config.permissions.ask_on_external_origin = true;
        let view = PermissionLists::from_config(&config);
        assert_eq!(view.mode, "ask");
        assert_eq!(
            view.allow, config.permissions.allow,
            "lists are not trimmed"
        );
        assert_eq!(view.ask, vec!["Read".to_owned()]);
        assert_eq!(view.deny, vec!["Edit(*.env*)".to_owned()]);
        assert_eq!(view.ask_on_external_origin, Some(true));

        let wire = serde_json::to_value(&view).expect("serializable");
        assert_eq!(wire["mode"], "ask");
        assert_eq!(wire["askOnExternalOrigin"], serde_json::json!(true));
        assert_eq!(wire["allow"][0], "Bash(go test:*)");
        assert_eq!(wire["deny"][0], "Edit(*.env*)");
        assert!(
            wire.get("ask_on_external_origin").is_none(),
            "the wire name is camelCase"
        );
    }

    #[test]
    fn a_layer_moves_the_view_only_through_a_list() {
        // Go `sameLists`: the external-origin switch is not a list, so a merge
        // that differs only there sends no `effective` block.
        let user = PermissionLists {
            mode: "ask".to_owned(),
            allow: vec!["Bash(go test:*)".to_owned()],
            ask: Vec::new(),
            deny: vec!["Edit(*.env*)".to_owned()],
            ask_on_external_origin: Some(false),
        };
        let same_switch = PermissionLists {
            ask_on_external_origin: Some(true),
            ..user.clone()
        };
        assert!(user.same_as(&same_switch), "the switch decides no list");
        let narrower = PermissionLists {
            deny: vec!["Edit(*.env*)".to_owned(), "Read(*.env)".to_owned()],
            ..user.clone()
        };
        assert!(!user.same_as(&narrower), "an added deny is in force");
        let other_mode = PermissionLists {
            mode: "allow".to_owned(),
            ..user.clone()
        };
        assert!(!user.same_as(&other_mode));
        assert!(user.same_as(&user.clone()));
    }

    #[test]
    fn permissions_default_to_ask_with_no_rules() {
        // config.md §2: Permissions{Mode: "ask"}.
        let permissions = PermissionsSection::default();
        assert_eq!(permissions.mode, "ask");
        assert_eq!(permissions.mode(), "ask");
        assert!(permissions.allow.is_empty());
        assert!(permissions.ask.is_empty());
        assert!(permissions.deny.is_empty());
        assert!(!permissions.allow_dynamic_bash);
        assert!(!permissions.ask_on_external_origin);
    }

    #[test]
    fn the_permission_mode_matrix() {
        let mut permissions = PermissionsSection::default();
        for (raw, want) in [
            ("ALLOW", "allow"),
            (" deny ", "deny"),
            ("ask", "ask"),
            ("maybe", "ask"),
            ("", "ask"),
        ] {
            permissions.mode = raw.to_owned();
            assert_eq!(permissions.mode(), want, "mode = {raw:?}");
        }
    }

    #[test]
    fn the_sandbox_defaults_keep_egress_and_ssh_agent() {
        // config.md §2: Sandbox{Network: true, HostAuthorities: ["ssh_agent"]}.
        let sandbox = SandboxSection::default();
        assert!(sandbox.network);
        assert_eq!(
            sandbox.host_authorities,
            DEFAULT_HOST_AUTHORITIES
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        );
        assert!(sandbox.workspace_root.is_empty());
        assert!(sandbox.allow_write.is_empty());
        assert!(!sandbox.windows_integrity);
        assert!(sandbox.egress_unlisted.is_empty());
    }

    #[test]
    fn bash_mode_follows_the_platform() {
        // config.md §4 BashModeForGOOS: Windows enforces only under
        // windows_integrity; elsewhere off is the one way out.
        let mut sandbox = SandboxSection::default();
        if cfg!(windows) {
            assert_eq!(sandbox.bash_mode(), "off");
            sandbox.bash = "enforce".to_owned();
            assert_eq!(sandbox.bash_mode(), "off");
            sandbox.windows_integrity = true;
            assert_eq!(sandbox.bash_mode(), "enforce");
        } else {
            assert_eq!(sandbox.bash_mode(), "enforce");
            sandbox.bash = " enforce ".to_owned();
            assert_eq!(sandbox.bash_mode(), "enforce");
            sandbox.bash = "OFF".to_owned();
            assert_eq!(sandbox.bash_mode(), "off");
            sandbox.bash = "unrecognized".to_owned();
            assert_eq!(sandbox.bash_mode(), "enforce");
        }
    }
}
