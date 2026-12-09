//! Discovery adapters (contract §18.20): one already-discovered record maps
//! onto one `Contribution`. Discovery and a source's own intra-source winner
//! rules (skill tier priority, command later-root-wins, hook accumulation)
//! stay in the source and have already run before a record arrives; the
//! kernel resolves only what crosses contributor boundaries.
//!
//! The Go inputs are concrete records owned by packages that have no Rust
//! counterpart yet, so the minimal input records live here as the seam. This
//! row is contractually a pure mapping: no cross-crate dependency is invented
//! and no record type is reshaped out of `core/crates/ext/src/mcp/`.

use crate::catalog::{
    Contribution, ContributionKind, KIND_COMMAND, KIND_HOOK, KIND_MCP_SERVER, KIND_PROVIDER,
    KIND_SKILL, Payload,
};
use crate::source::{
    ContributionSource, SCOPE_BUILTIN, SCOPE_GLOBAL, SCOPE_PLUGIN, SCOPE_PROJECT, Scope,
};
use serde::Serialize;
use serde_json::Value;

/// A discovered skill, as far as the kernel mapping reads it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SkillRecord {
    /// Internal stable name; the user-facing slash name derives from it and
    /// the optional prefix.
    pub name: String,
    /// Plugin package owner; empty for a non-plugin skill.
    pub plugin: String,
    /// Overrides `plugin` only for the invocation name (imported Claude
    /// agents use `<plugin>:agent`).
    pub slash_prefix: String,
    /// Where the skill came from: `project`, `builtin`, `custom`, `global`.
    pub scope: String,
    /// Absolute path to the skill file, or `(builtin)`.
    pub path: String,
    pub description: String,
    pub body: String,
}

/// A resolved command, after a root's own winner rule ran.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CommandRecord {
    /// User-facing name, `"review"` or `"git:commit"`.
    pub name: String,
    pub description: String,
    pub arg_hint: String,
    pub body: String,
    /// Originating file path, for diagnostics.
    pub source: String,
    /// Plugin package owner; empty for a user/project command.
    pub plugin: String,
    pub short_name: String,
    pub hidden: bool,
}

/// One resolved hook, additive within its event.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HookRecord {
    /// The intercept event the hook fires on.
    pub event: String,
    /// `project`, `plugin`, or `global`.
    pub scope: String,
    /// Absolute path to the settings file it came from.
    pub source: String,
    pub command: String,
    pub matcher: Option<String>,
}

/// One MCP server spec, keyed by the name that namespaces its tools as
/// `mcp__<server>__<tool>`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct McpServerRecord {
    pub name: String,
    /// Installed plugin package that contributed this server; host-only
    /// provenance.
    pub package: String,
    pub r#type: String,
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    /// Distinguishes workspace config, a host transport, or a user-installed
    /// plugin package.
    pub config_source: String,
}

/// One provider descriptor from the catalog.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ProviderRecord {
    /// The `<name>/<model>` ref the contribution is keyed by.
    pub reference: String,
    pub display_name: String,
    pub model: String,
    pub capabilities: Value,
}

fn source(plugin_id: String, scope: Scope, origin: String, path: String) -> ContributionSource {
    ContributionSource {
        plugin_id,
        origin,
        scope,
        path,
        ..Default::default()
    }
}

/// The user-facing slash identifier. Plugin skills use a package-qualified
/// name while the internal name stays stable; a plugin skill and a project
/// skill therefore hold distinct IDs.
fn slash_name(rec: &SkillRecord) -> String {
    let prefix = rec.slash_prefix.trim();
    let prefix = if prefix.is_empty() {
        rec.plugin.trim()
    } else {
        prefix
    };
    if prefix.is_empty() {
        rec.name.clone()
    } else {
        format!("{prefix}:{}", rec.name)
    }
}

/// Plugin ownership wins over the discovery scope: a plugin's skill must
/// shadow and conflict as part of its package, not as the root it loaded
/// from. Custom roots have no kernel tier of their own and map to global.
fn skill_scope(rec: &SkillRecord) -> (Scope, String) {
    if !rec.plugin.is_empty() {
        return (Scope::new(SCOPE_PLUGIN), "plugin".to_owned());
    }
    match rec.scope.as_str() {
        "project" => (Scope::new(SCOPE_PROJECT), "project".to_owned()),
        "builtin" => (Scope::new(SCOPE_BUILTIN), "builtin".to_owned()),
        "custom" => (Scope::new(SCOPE_GLOBAL), "custom".to_owned()),
        _ => (Scope::new(SCOPE_GLOBAL), "global".to_owned()),
    }
}

/// Maps one discovered skill to its kernel contribution.
pub fn skill_contribution(rec: SkillRecord) -> Contribution {
    let (scope, origin) = skill_scope(&rec);
    let id = slash_name(&rec);
    let record = serde_json::to_value(&rec).unwrap_or(Value::Null);
    Contribution {
        kind: ContributionKind::new(KIND_SKILL),
        id,
        source: source(rec.plugin.clone(), scope, origin, rec.path.clone()),
        priority: 0,
        payload: Payload::Value(record),
        order: 0,
    }
}

/// Maps one resolved command to its kernel contribution. Non-plugin commands
/// map to the project tier: the root's own ordering already collapsed
/// user-vs-project into a single winner, so the survivor represents the
/// strongest applicable scope.
pub fn command_contribution(rec: CommandRecord) -> Contribution {
    let (scope, origin) = if rec.plugin.is_empty() {
        (Scope::new(SCOPE_PROJECT), "command_root".to_owned())
    } else {
        (Scope::new(SCOPE_PLUGIN), "plugin".to_owned())
    };
    let record = serde_json::to_value(&rec).unwrap_or(Value::Null);
    Contribution {
        kind: ContributionKind::new(KIND_COMMAND),
        id: rec.name.clone(),
        source: source(rec.plugin.clone(), scope, origin, rec.source.clone()),
        priority: 0,
        payload: Payload::Value(record),
        order: 0,
    }
}

fn hook_scope(scope: &str) -> Scope {
    match scope {
        "project" => Scope::new(SCOPE_PROJECT),
        "plugin" => Scope::new(SCOPE_PLUGIN),
        _ => Scope::new(SCOPE_GLOBAL),
    }
}

/// Maps one resolved hook to its additive kernel contribution. `seq` is the
/// hook's per-event index in load order, so the `event#n` ID matches the
/// order hooks fire today (project, then plugin, then global within an event).
pub fn hook_contribution(rec: HookRecord, seq: usize) -> Contribution {
    let record = serde_json::to_value(&rec).unwrap_or(Value::Null);
    Contribution {
        kind: ContributionKind::new(KIND_HOOK),
        id: format!("{}#{seq}", rec.event),
        source: source(
            String::new(),
            hook_scope(&rec.scope),
            rec.source.clone(),
            rec.source.clone(),
        ),
        priority: 0,
        payload: Payload::Value(record),
        order: 0,
    }
}

/// Derives the MCP server tier from provenance. The package is the strongest
/// signal; the config source distinguishes project/workspace config from
/// user-level config.
fn mcp_scope(rec: &McpServerRecord) -> (Scope, String) {
    let config_source = rec.config_source.trim().to_owned();
    if !rec.package.is_empty() || config_source == "plugin_package" {
        let origin = if config_source.is_empty() {
            "plugin_package".to_owned()
        } else {
            config_source
        };
        return (Scope::new(SCOPE_PLUGIN), origin);
    }
    if config_source.starts_with("project") || config_source == "workspace_config" {
        return (Scope::new(SCOPE_PROJECT), config_source);
    }
    let origin = if config_source.is_empty() {
        "user_config".to_owned()
    } else {
        config_source
    };
    (Scope::new(SCOPE_GLOBAL), origin)
}

/// Maps one MCP server spec to its kernel contribution, keyed by server name.
pub fn mcp_server_contribution(rec: McpServerRecord) -> Contribution {
    let (scope, origin) = mcp_scope(&rec);
    let record = serde_json::to_value(&rec).unwrap_or(Value::Null);
    Contribution {
        kind: ContributionKind::new(KIND_MCP_SERVER),
        id: rec.name.clone(),
        source: source(rec.package.clone(), scope, origin, String::new()),
        priority: 0,
        payload: Payload::Value(record),
        order: 0,
    }
}

/// Maps one provider descriptor to its kernel contribution, keyed by ref
/// (`provider/model`) at the builtin tier.
pub fn provider_contribution(rec: ProviderRecord) -> Contribution {
    let record = serde_json::to_value(&rec).unwrap_or(Value::Null);
    Contribution {
        kind: ContributionKind::new(KIND_PROVIDER),
        id: rec.reference.clone(),
        source: source(
            String::new(),
            Scope::new(SCOPE_BUILTIN),
            "provider_catalog".to_owned(),
            String::new(),
        ),
        priority: 0,
        payload: Payload::Value(record),
        order: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_plugin_skill_is_package_qualified_and_holds_the_plugin_tier() {
        let ct = skill_contribution(SkillRecord {
            name: "pdf".into(),
            plugin: "acme".into(),
            slash_prefix: String::new(),
            scope: "project".into(),
            path: "plugins/acme/skills/pdf/SKILL.md".into(),
            description: String::new(),
            body: String::new(),
        });
        assert_eq!(ct.id, "acme:pdf");
        assert_eq!(ct.source.scope.as_str(), SCOPE_PLUGIN);
        assert_eq!(ct.source.origin, "plugin");
        assert_eq!(ct.source.path, "plugins/acme/skills/pdf/SKILL.md");
    }

    #[test]
    fn a_project_skill_keeps_the_plain_name_and_project_tier() {
        let ct = skill_contribution(SkillRecord {
            name: "review".into(),
            plugin: String::new(),
            slash_prefix: String::new(),
            scope: "project".into(),
            path: "skills/review/SKILL.md".into(),
            description: String::new(),
            body: String::new(),
        });
        assert_eq!(ct.id, "review");
        assert_eq!(ct.source.scope.as_str(), SCOPE_PROJECT);
        assert_eq!(ct.source.origin, "project");
    }

    #[test]
    fn a_custom_root_skill_falls_back_to_the_global_tier() {
        let ct = skill_contribution(SkillRecord {
            name: "notes".into(),
            plugin: String::new(),
            slash_prefix: String::new(),
            scope: "custom".into(),
            path: "/home/me/skills/notes.md".into(),
            description: String::new(),
            body: String::new(),
        });
        assert_eq!(ct.source.scope.as_str(), SCOPE_GLOBAL);
        assert_eq!(ct.source.origin, "custom");
    }

    #[test]
    fn a_builtin_skill_keeps_the_builtin_tier() {
        let ct = skill_contribution(SkillRecord {
            name: "diff".into(),
            plugin: String::new(),
            slash_prefix: String::new(),
            scope: "builtin".into(),
            path: "(builtin)".into(),
            description: String::new(),
            body: String::new(),
        });
        assert_eq!(ct.source.scope.as_str(), SCOPE_BUILTIN);
        assert_eq!(ct.source.origin, "builtin");
    }

    #[test]
    fn a_slash_prefix_overrides_the_plugin_only_for_the_invocation_name() {
        let ct = skill_contribution(SkillRecord {
            name: "agent".into(),
            plugin: "acme".into(),
            slash_prefix: "imported".into(),
            scope: "project".into(),
            path: String::new(),
            description: String::new(),
            body: String::new(),
        });
        assert_eq!(ct.id, "imported:agent");
        assert_eq!(ct.source.plugin_id, "acme");
    }

    #[test]
    fn a_non_plugin_command_is_project_scoped_under_the_command_root() {
        let ct = command_contribution(CommandRecord {
            name: "review".into(),
            description: String::new(),
            arg_hint: String::new(),
            body: String::new(),
            source: ".reasonix/commands/review.md".into(),
            plugin: String::new(),
            short_name: String::new(),
            hidden: false,
        });
        assert_eq!(ct.source.scope.as_str(), SCOPE_PROJECT);
        assert_eq!(ct.source.origin, "command_root");
        assert_eq!(ct.source.path, ".reasonix/commands/review.md");
    }

    #[test]
    fn a_plugin_command_holds_the_plugin_tier() {
        let ct = command_contribution(CommandRecord {
            name: "git:commit".into(),
            description: String::new(),
            arg_hint: String::new(),
            body: String::new(),
            source: "plugins/acme/commands/commit.md".into(),
            plugin: "acme".into(),
            short_name: "commit".into(),
            hidden: false,
        });
        assert_eq!(ct.source.scope.as_str(), SCOPE_PLUGIN);
        assert_eq!(ct.source.origin, "plugin");
    }

    #[test]
    fn hooks_are_additive_with_an_event_and_per_event_sequence_id() {
        let first = hook_contribution(
            HookRecord {
                event: "PreToolUse".into(),
                scope: "project".into(),
                source: ".reasonix/settings.json".into(),
                command: "notify".into(),
                matcher: None,
            },
            0,
        );
        let second = hook_contribution(
            HookRecord {
                event: "PreToolUse".into(),
                scope: "global".into(),
                source: "~/.reasonix/settings.json".into(),
                command: "log".into(),
                matcher: None,
            },
            1,
        );
        assert_eq!(first.id, "PreToolUse#0");
        assert_eq!(second.id, "PreToolUse#1");
        assert_eq!(first.source.scope.as_str(), SCOPE_PROJECT);
        assert_eq!(second.source.scope.as_str(), SCOPE_GLOBAL);
    }

    #[test]
    fn mcp_server_scope_follows_package_and_config_source() {
        let by_package = mcp_server_contribution(McpServerRecord {
            name: "github".into(),
            package: "acme".into(),
            r#type: "stdio".into(),
            command: "npx".into(),
            args: vec!["-y".into(), "github-mcp".into()],
            url: String::new(),
            config_source: String::new(),
        });
        assert_eq!(by_package.source.scope.as_str(), SCOPE_PLUGIN);
        assert_eq!(by_package.source.origin, "plugin_package");

        let by_project = mcp_server_contribution(McpServerRecord {
            name: "local".into(),
            package: String::new(),
            r#type: "stdio".into(),
            command: "node".into(),
            args: vec![],
            url: String::new(),
            config_source: "project_config".into(),
        });
        assert_eq!(by_project.source.scope.as_str(), SCOPE_PROJECT);

        let workspace = mcp_server_contribution(McpServerRecord {
            name: "w".into(),
            package: String::new(),
            r#type: "stdio".into(),
            command: String::new(),
            args: vec![],
            url: String::new(),
            config_source: "workspace_config".into(),
        });
        assert_eq!(workspace.source.scope.as_str(), SCOPE_PROJECT);

        let user = mcp_server_contribution(McpServerRecord {
            name: "memory".into(),
            package: String::new(),
            r#type: "stdio".into(),
            command: String::new(),
            args: vec![],
            url: String::new(),
            config_source: String::new(),
        });
        assert_eq!(user.source.scope.as_str(), SCOPE_GLOBAL);
        assert_eq!(user.source.origin, "user_config");
    }

    #[test]
    fn a_provider_is_keyed_by_ref_at_the_builtin_tier() {
        let ct = provider_contribution(ProviderRecord {
            reference: "deepseek/deepseek-chat".into(),
            display_name: "DeepSeek Chat".into(),
            model: "deepseek-chat".into(),
            capabilities: json!({"tools": true}),
        });
        assert_eq!(ct.id, "deepseek/deepseek-chat");
        assert_eq!(ct.source.scope.as_str(), SCOPE_BUILTIN);
        assert_eq!(ct.source.origin, "provider_catalog");
    }
}
