//! Contribution provenance (contract §18.18): the scope tiers that decide
//! shadowing and the source identity a conflict report names.

use serde::{Deserialize, Serialize};

/// The tier that contributed a capability. Wire names are stable: they appear
/// in manifests, diagnostics, and conflict reports, so a rename breaks protocol.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Scope(String);

pub const SCOPE_BUILTIN: &str = "builtin";
pub const SCOPE_GLOBAL: &str = "global";
pub const SCOPE_PROJECT: &str = "project";
pub const SCOPE_PLUGIN: &str = "plugin";
pub const SCOPE_CLAUDE_COMPAT: &str = "claude_compat";
pub const SCOPE_CODEX_COMPAT: &str = "codex_compat";

/// The declared tiers, in the order the wire document lists them.
pub const KNOWN_SCOPES: [&str; 6] = [
    SCOPE_BUILTIN,
    SCOPE_GLOBAL,
    SCOPE_PROJECT,
    SCOPE_PLUGIN,
    SCOPE_CLAUDE_COMPAT,
    SCOPE_CODEX_COMPAT,
];

impl Scope {
    /// A scope named by its wire spelling.
    pub fn new(wire: impl Into<String>) -> Self {
        Self(wire.into())
    }

    /// The wire spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the name is one of the declared tiers.
    pub fn is_known(&self) -> bool {
        KNOWN_SCOPES.contains(&self.as_str())
    }

    /// The shadowing rank; a higher rank wins the same canonical ID. Unknown
    /// tiers rank below builtin so they lose every race instead of winning one.
    pub fn tier_rank(&self) -> i32 {
        match self.as_str() {
            SCOPE_PROJECT => 60,
            SCOPE_CLAUDE_COMPAT => 50,
            SCOPE_CODEX_COMPAT => 40,
            SCOPE_PLUGIN => 30,
            SCOPE_GLOBAL => 20,
            SCOPE_BUILTIN => 10,
            _ => 0,
        }
    }
}

/// Who put a contribution here. Its scope drives shadow resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContributionSource {
    pub plugin_id: String,
    pub version: String,
    pub origin: String,
    pub scope: Scope,
    /// Provenance metadata for display; per-contribution priority is separate.
    pub priority: i32,
    /// Diagnostic only: it never influences a winner rule.
    pub path: String,
}

impl ContributionSource {
    /// A source named by its tier and origin.
    pub fn new(scope: Scope, origin: impl Into<String>) -> Self {
        Self {
            scope,
            origin: origin.into(),
            ..Default::default()
        }
    }

    /// A source from one installed plugin package.
    pub fn plugin(plugin_id: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            version: version.into(),
            origin: "plugin".into(),
            scope: Scope::new(SCOPE_PLUGIN),
            priority: 0,
            path: String::new(),
        }
    }

    /// The conflict-detection identity: several files discovered by one root
    /// count as one source, so the path stays out of the key.
    pub fn key(&self) -> String {
        format!("{}|{}|{}", self.scope.as_str(), self.plugin_id, self.origin)
    }

    /// The source as a conflict report names it, preferring the plugin identity
    /// because cross-plugin conflicts are the ones a user must act on.
    pub fn label(&self) -> String {
        if !self.plugin_id.is_empty() {
            return format!("plugin {}", self.plugin_id);
        }
        if !self.origin.is_empty() {
            return format!("{} ({})", self.scope.as_str(), self.origin);
        }
        self.scope.as_str().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compat_tiers_outrank_plugin_but_lose_to_project() {
        let ranks = [
            (SCOPE_PROJECT, 60),
            (SCOPE_CLAUDE_COMPAT, 50),
            (SCOPE_CODEX_COMPAT, 40),
            (SCOPE_PLUGIN, 30),
            (SCOPE_GLOBAL, 20),
            (SCOPE_BUILTIN, 10),
            ("martian", 0),
        ];
        for (wire, want) in ranks {
            assert_eq!(Scope::new(wire).tier_rank(), want, "{wire}");
        }
    }

    #[test]
    fn the_tier_ranks_follow_the_frozen_total_order() {
        let ordered = [
            SCOPE_PROJECT,
            SCOPE_CLAUDE_COMPAT,
            SCOPE_CODEX_COMPAT,
            SCOPE_PLUGIN,
            SCOPE_GLOBAL,
            SCOPE_BUILTIN,
            "martian",
        ];
        let ranks: Vec<i32> = ordered
            .iter()
            .map(|wire| Scope::new(*wire).tier_rank())
            .collect();
        for pair in ranks.windows(2) {
            assert!(
                pair[0] > pair[1],
                "rank {} should outrank {}",
                pair[0],
                pair[1]
            );
        }
        assert_eq!(KNOWN_SCOPES.len(), 6);
    }

    #[test]
    fn an_undeclared_scope_is_known_to_be_unknown() {
        assert!(KNOWN_SCOPES.iter().all(|w| Scope::new(*w).is_known()));
        assert!(!Scope::new("Claude_Compat").is_known());
        assert!(!Scope::default().is_known());
    }

    #[test]
    fn the_source_key_folds_files_of_one_root_into_one_source() {
        let mut first = ContributionSource::new(Scope::new(SCOPE_PLUGIN), "plugin");
        first.plugin_id = "acme".into();
        let mut second = first.clone();
        second.origin = "plugin".into();
        first.path = "/roots/a/SKILL.md".into();
        second.path = "/roots/b/SKILL.md".into();
        assert_eq!(first.key(), second.key());
        let other_origin = ContributionSource::plugin("acme", "1.0.0");
        assert_eq!(other_origin.key(), first.key());
        let other_plugin = ContributionSource::plugin("other", "1.0.0");
        assert_ne!(other_plugin.key(), first.key());
    }

    #[test]
    fn the_source_label_names_the_plugin_first() {
        assert_eq!(
            ContributionSource::plugin("acme", "1.0.0").label(),
            "plugin acme"
        );
        assert_eq!(
            ContributionSource::new(Scope::new(SCOPE_PROJECT), "command_root").label(),
            "project (command_root)"
        );
        assert_eq!(
            ContributionSource::new(Scope::new(SCOPE_GLOBAL), "").label(),
            "global"
        );
    }
}
