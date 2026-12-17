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
use std::collections::BTreeMap;

/// A discovered skill, as far as the kernel mapping reads it.
///
/// `enabled` and `switch_scope` are the caller's activation answers, carried
/// and never computed: the activation record lives in a crate `reasonix-ext`
/// may not reach, and each listing resolves them afresh rather than reusing one.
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
    /// `runAs=subagent`: the run forks its own context (Go `parseRunAs`, which
    /// also folds `context: fork` and a non-empty `agent:` into it).
    pub subagent: bool,
    /// Model override for a sub-agent run (`model:`); empty means inherited.
    pub model: String,
    /// Effort for a sub-agent run (`effort:`).
    pub effort: String,
    /// Tool allowlist for a sub-agent run (`allowed-tools`, else `tools`).
    pub allowed_tools: Vec<String>,
    /// `read-only: true`: a tool-boundary contract, not a prompt promise.
    pub read_only: bool,
    /// `invocation:` as the loader normalised it — `auto` or `manual`.
    pub invocation: String,
    /// `disable-model-invocation: true`: only the user's slash reaches it.
    pub disable_model_invocation: bool,
    /// `user-invocable: false`: the slash name must not be offered.
    pub disable_user_invocation: bool,
    /// Specification's `license:`, as written and length-bounded by the loader.
    pub license: String,
    /// Specification's `compatibility:` — what the skill expects of its host.
    pub compatibility: String,
    /// Specification's `metadata:` map; ordered so one file projects twice alike.
    pub metadata: BTreeMap<String, String>,
    /// Whether the activation record lets this skill run; the caller's answer.
    pub enabled: bool,
    /// Where that decision lives — `project`, `global`, or empty when inherited.
    pub switch_scope: String,
}

impl SkillRecord {
    /// The slash name a listing may offer, empty when the author reserved the
    /// skill away from typed invocation (Go `serve.skills`).
    pub fn offered_slash_name(&self) -> String {
        if self.disable_user_invocation {
            String::new()
        } else {
            slash_name(self)
        }
    }

    /// Whether the model never discovers this skill: the explicit flag or a
    /// `manual` invocation declaration mean the same thing to the row.
    pub fn is_manual(&self) -> bool {
        self.disable_model_invocation || self.invocation.trim().eq_ignore_ascii_case("manual")
    }
}

/// One skill as a management surface lists it (Go `serve.skillEntry`,
/// `internal/frontend/serve/catalog.go:69`): the shell's camelCase spellings live
/// here and nowhere on the record, because a record reused as a response body
/// emits `slash_prefix` where the shell reads `slashName`.
///
/// `removes`, `removes_folder` and `source` are write-side facts: the store
/// names the deletion target and the install record names the origin, so
/// `from_record` leaves all three empty and `SkillStore::entry` fills them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillEntry {
    /// Row identity: the bare name, never the slash form.
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub slash_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub scope: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub plugin: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// What uninstalling would delete; empty when the skill cannot be removed.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub removes: String,
    /// Whether `removes` is a whole folder rather than one file.
    #[serde(skip_serializing_if = "is_false")]
    pub removes_folder: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub subagent: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub read_only: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub license: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub compatibility: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "is_false")]
    pub manual: bool,
    /// Always emitted: Go leaves `enabled` out of omitempty, so an off row says so.
    pub enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub switch_scope: String,
    /// Where an installed copy came from; absent when the installer recorded none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::skill::SkillSource>,
}

impl SkillEntry {
    /// Projects one discovered record onto its catalog row. Everything the record
    /// answers is derived here (Go `catalog.go:122-148`); the activation pair
    /// travels on the record because the store re-reads it per scan.
    pub fn from_record(rec: &SkillRecord) -> Self {
        Self {
            name: rec.name.clone(),
            slash_name: rec.offered_slash_name(),
            description: rec.description.clone(),
            scope: rec.scope.clone(),
            plugin: rec.plugin.clone(),
            path: rec.path.clone(),
            removes: String::new(),
            removes_folder: false,
            subagent: rec.subagent,
            read_only: rec.read_only,
            model: rec.model.clone(),
            effort: rec.effort.clone(),
            allowed_tools: rec.allowed_tools.clone(),
            license: rec.license.clone(),
            compatibility: rec.compatibility.clone(),
            metadata: rec.metadata.clone(),
            manual: rec.is_manual(),
            enabled: rec.enabled,
            switch_scope: rec.switch_scope.clone(),
            source: None,
        }
    }
}

/// Go's `omitempty` on a bool: the false state is the absence of a claim.
fn is_false(value: &bool) -> bool {
    !*value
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

    /// The record a skill contribution carries, in its own field spellings.
    fn payload(ct: &Contribution) -> Value {
        match &ct.payload {
            Payload::Value(v) => v.clone(),
            _ => panic!("a skill contribution carries its record"),
        }
    }

    /// One discovered file with nothing declared beyond its identity, so a
    /// test states only the field its claim turns on.
    fn discovered(name: &str, scope: &str) -> SkillRecord {
        SkillRecord {
            name: name.into(),
            plugin: String::new(),
            slash_prefix: String::new(),
            scope: scope.into(),
            path: format!("skills/{name}/SKILL.md"),
            description: String::new(),
            body: String::new(),
            subagent: false,
            model: String::new(),
            effort: String::new(),
            allowed_tools: Vec::new(),
            read_only: false,
            invocation: "auto".into(),
            disable_model_invocation: false,
            disable_user_invocation: false,
            license: String::new(),
            compatibility: String::new(),
            metadata: BTreeMap::new(),
            // The caller answers these; an unset pair is not a discovery result.
            enabled: true,
            switch_scope: String::new(),
        }
    }

    #[test]
    fn a_plugin_skill_is_package_qualified_and_holds_the_plugin_tier() {
        let ct = skill_contribution(SkillRecord {
            plugin: "acme".into(),
            path: "plugins/acme/skills/pdf/SKILL.md".into(),
            ..discovered("pdf", "project")
        });
        assert_eq!(ct.id, "acme:pdf");
        assert_eq!(ct.source.scope.as_str(), SCOPE_PLUGIN);
        assert_eq!(ct.source.origin, "plugin");
        assert_eq!(ct.source.path, "plugins/acme/skills/pdf/SKILL.md");
    }

    #[test]
    fn a_project_skill_keeps_the_plain_name_and_project_tier() {
        let ct = skill_contribution(SkillRecord {
            path: "skills/review/SKILL.md".into(),
            ..discovered("review", "project")
        });
        assert_eq!(ct.id, "review");
        assert_eq!(ct.source.scope.as_str(), SCOPE_PROJECT);
        assert_eq!(ct.source.origin, "project");
    }

    #[test]
    fn a_custom_root_skill_falls_back_to_the_global_tier() {
        let ct = skill_contribution(SkillRecord {
            path: "/home/me/skills/notes.md".into(),
            ..discovered("notes", "custom")
        });
        assert_eq!(ct.source.scope.as_str(), SCOPE_GLOBAL);
        assert_eq!(ct.source.origin, "custom");
    }

    #[test]
    fn a_builtin_skill_keeps_the_builtin_tier() {
        let ct = skill_contribution(SkillRecord {
            path: "(builtin)".into(),
            ..discovered("diff", "builtin")
        });
        assert_eq!(ct.source.scope.as_str(), SCOPE_BUILTIN);
        assert_eq!(ct.source.origin, "builtin");
    }

    #[test]
    fn a_slash_prefix_overrides_the_plugin_only_for_the_invocation_name() {
        let ct = skill_contribution(SkillRecord {
            plugin: "acme".into(),
            slash_prefix: "imported".into(),
            path: String::new(),
            ..discovered("agent", "project")
        });
        assert_eq!(ct.id, "imported:agent");
        assert_eq!(ct.source.plugin_id, "acme");
    }

    #[test]
    fn what_the_skill_file_declares_about_its_run_reaches_the_payload() {
        let mut metadata = BTreeMap::new();
        metadata.insert("author".into(), "acme".into());
        let rec = SkillRecord {
            subagent: true,
            model: "deepseek-chat".into(),
            effort: "high".into(),
            allowed_tools: vec!["read_file".into(), "grep".into()],
            read_only: true,
            invocation: "manual".into(),
            license: "MIT".into(),
            compatibility: "requires git".into(),
            metadata,
            ..discovered("audit", "project")
        };
        assert!(rec.is_manual());
        let payload = payload(&skill_contribution(rec));
        assert_eq!(payload["subagent"], json!(true));
        assert_eq!(payload["model"], json!("deepseek-chat"));
        assert_eq!(payload["effort"], json!("high"));
        assert_eq!(payload["allowed_tools"], json!(["read_file", "grep"]));
        assert_eq!(payload["read_only"], json!(true));
        assert_eq!(payload["license"], json!("MIT"));
        assert_eq!(payload["compatibility"], json!("requires git"));
        assert_eq!(payload["metadata"]["author"], json!("acme"));
    }

    #[test]
    fn an_undeclared_run_shape_says_nothing_the_row_would_render_as_a_value() {
        let rec = discovered("plain", "project");
        assert!(!rec.subagent);
        assert!(!rec.read_only);
        assert!(rec.model.is_empty() && rec.effort.is_empty());
        assert!(rec.allowed_tools.is_empty());
        assert!(rec.license.is_empty() && rec.compatibility.is_empty());
        assert!(rec.metadata.is_empty());
        assert!(!rec.is_manual());
    }

    #[test]
    fn the_activation_answer_is_carried_rather_than_computed() {
        let rec = SkillRecord {
            enabled: false,
            switch_scope: "project".into(),
            ..discovered("notes", "global")
        };
        let ct = skill_contribution(rec);
        let payload = payload(&ct);
        assert_eq!(payload["enabled"], json!(false));
        assert_eq!(payload["switch_scope"], json!("project"));
    }

    #[test]
    fn a_second_pass_over_one_skill_reports_the_activation_it_resolved_to() {
        let before = skill_contribution(discovered("notes", "global"));
        let after = skill_contribution(SkillRecord {
            enabled: false,
            switch_scope: "global".into(),
            ..discovered("notes", "global")
        });
        assert_eq!(before.id, after.id);
        assert_eq!(before.source, after.source);
        assert!(payload(&before)["enabled"].as_bool().unwrap());
        assert_eq!(payload(&after)["enabled"], json!(false));
        assert_eq!(payload(&after)["switch_scope"], json!("global"));
    }

    #[test]
    fn a_skill_reserved_away_from_typed_invocation_offers_no_slash_name() {
        let rec = SkillRecord {
            disable_user_invocation: true,
            ..discovered("hidden", "project")
        };
        assert_eq!(rec.offered_slash_name(), "");
        // The kernel identity is the name it would have been invoked under, so
        // hiding it from a listing does not reshadow another contribution.
        assert_eq!(skill_contribution(rec.clone()).id, "hidden");
        assert_eq!(
            discovered("hidden", "project").offered_slash_name(),
            "hidden"
        );
    }

    #[test]
    fn either_declaration_makes_a_skill_manual() {
        let by_invocation = SkillRecord {
            invocation: "MANUAL".into(),
            ..discovered("a", "project")
        };
        let by_flag = SkillRecord {
            disable_model_invocation: true,
            ..discovered("b", "project")
        };
        let auto = SkillRecord {
            invocation: "auto".into(),
            ..discovered("c", "project")
        };
        assert!(by_invocation.is_manual() && by_flag.is_manual());
        assert!(!auto.is_manual());
    }

    /// The row's keys, in serializer order.
    fn row_keys(rec: &SkillRecord) -> Vec<String> {
        let row = serde_json::to_value(SkillEntry::from_record(rec)).expect("a row serializes");
        row.as_object()
            .expect("an object row")
            .keys()
            .cloned()
            .collect()
    }

    #[test]
    fn the_row_is_spelled_the_way_the_shell_reads_it() {
        let rec = SkillRecord {
            plugin: "acme".into(),
            slash_prefix: "imported".into(),
            read_only: true,
            allowed_tools: vec!["read_file".into()],
            switch_scope: "project".into(),
            description: "Audits a tree".into(),
            license: "MIT".into(),
            ..discovered("audit", "project")
        };
        let keys = row_keys(&rec);
        let row = serde_json::to_value(SkillEntry::from_record(&rec)).expect("a row serializes");
        assert_eq!(row["slashName"], json!("imported:audit"));
        assert_eq!(row["readOnly"], json!(true));
        assert_eq!(row["allowedTools"], json!(["read_file"]));
        assert_eq!(row["switchScope"], json!("project"));
        assert_eq!(row["license"], json!("MIT"));
        for snake in [
            "slash_name",
            "slash_prefix",
            "read_only",
            "allowed_tools",
            "switch_scope",
        ] {
            assert!(
                !keys.iter().any(|key| key == snake),
                "{snake} reached the row: {keys:?}"
            );
        }
    }

    #[test]
    fn a_row_says_only_what_the_skill_declared() {
        // Go marks every field but `name` and `enabled` `omitempty`, so an
        // undeclared row carries no key a surface would read as a value. The
        // plain skill still offers the slash name its identity gives it.
        assert_eq!(
            row_keys(&discovered("plain", "project")),
            vec!["enabled", "name", "path", "scope", "slashName"]
        );
    }

    #[test]
    fn the_row_derives_manual_subagent_and_the_slash_name_from_the_record() {
        // Go `catalog.go:141` (subagent), `:142` (readOnly), `:147` (manual) and
        // `:126-129` (a hidden skill offers no slash name).
        let declared = SkillRecord {
            subagent: true,
            read_only: true,
            disable_model_invocation: true,
            ..discovered("audit", "project")
        };
        let row = SkillEntry::from_record(&declared);
        assert!(row.subagent && row.read_only && row.manual);

        let by_word = SkillRecord {
            invocation: "manual".into(),
            ..discovered("audit", "project")
        };
        assert!(SkillEntry::from_record(&by_word).manual);

        let hidden = SkillRecord {
            disable_user_invocation: true,
            ..discovered("audit", "project")
        };
        let hidden_row = SkillEntry::from_record(&hidden);
        assert_eq!(hidden_row.slash_name, "");
        assert_eq!(hidden_row.name, "audit");
        assert!(!SkillEntry::from_record(&discovered("plain", "project")).manual);
    }

    #[test]
    fn a_skill_hidden_from_typing_still_offers_its_other_answers() {
        let rec = SkillRecord {
            disable_user_invocation: true,
            ..discovered("quiet", "global")
        };
        let row = serde_json::to_value(SkillEntry::from_record(&rec)).expect("a row serializes");
        assert!(row.get("slashName").is_none());
        assert_eq!(row["name"], json!("quiet"));
        assert_eq!(row["enabled"], json!(true));
    }

    #[test]
    fn a_disabled_skill_keeps_saying_so_and_where_the_answer_came_from() {
        let rec = SkillRecord {
            enabled: false,
            switch_scope: "global".into(),
            ..discovered("notes", "global")
        };
        let row = serde_json::to_value(SkillEntry::from_record(&rec)).expect("a row serializes");
        assert_eq!(row["enabled"], json!(false));
        assert_eq!(row["switchScope"], json!("global"));
        assert!(!row.as_object().expect("object").contains_key("manual"));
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
