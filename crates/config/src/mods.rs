//! The `[mods]` section: Claude Code mods whose hooks module runs in this host
//! (mods_config.go:11-32). User file only: running a module is install-time
//! trust, so a repository cannot turn it on.

use serde::Deserialize;

/// Built-in mod context ceilings (defaultMods, mods_config.go:36-41).
pub const DEFAULT_MODS_CONTEXT_BYTES: i64 = 8192;
pub const DEFAULT_MODS_CONTEXT_BLOCKS: i64 = 8;
pub const DEFAULT_MODS_MESSAGES_MAX: i64 = 200;
pub const DEFAULT_MODS_SUBMIT_PER_TURN: i64 = 3;
pub const DEFAULT_MODS_SUBMIT_BYTES: i64 = 8192;

/// `[mods]`: the installed-mods switch and its per-turn ceilings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ModsSection {
    /// Run the hooks module of installed Claude Code mods. Off by default.
    pub enabled: bool,
    /// Bound one hook's own running time; 0 keeps Claude Code's 10 s.
    pub hook_budget_ms: i64,
    /// Bound the text a mod adds to a turn, per block; 0 removes the ceiling.
    pub context_bytes: i64,
    /// Per-turn block ceiling; 0 removes the ceiling.
    pub context_blocks: i64,
    /// How many transcript items one mod read may return; 0 for no ceiling.
    pub messages_max: i64,
    /// How many prompts mods may queue between two prompts you write; 0 removes
    /// it.
    pub submit_per_turn: i64,
    /// Bound one queued prompt; 0 removes the ceiling.
    pub submit_bytes: i64,
}

impl Default for ModsSection {
    fn default() -> Self {
        // defaultMods() (mods_config.go:43-45): the ceilings ship at their
        // built-in values; the switch and hook budget are off/zero.
        Self {
            enabled: false,
            hook_budget_ms: 0,
            context_bytes: DEFAULT_MODS_CONTEXT_BYTES,
            context_blocks: DEFAULT_MODS_CONTEXT_BLOCKS,
            messages_max: DEFAULT_MODS_MESSAGES_MAX,
            submit_per_turn: DEFAULT_MODS_SUBMIT_PER_TURN,
            submit_bytes: DEFAULT_MODS_SUBMIT_BYTES,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_ceilings_match_default_mods() {
        let mods = ModsSection::default();
        assert!(!mods.enabled);
        assert_eq!(mods.hook_budget_ms, 0);
        assert_eq!(mods.context_bytes, DEFAULT_MODS_CONTEXT_BYTES);
        assert_eq!(mods.context_blocks, DEFAULT_MODS_CONTEXT_BLOCKS);
        assert_eq!(mods.messages_max, DEFAULT_MODS_MESSAGES_MAX);
        assert_eq!(mods.submit_per_turn, DEFAULT_MODS_SUBMIT_PER_TURN);
        assert_eq!(mods.submit_bytes, DEFAULT_MODS_SUBMIT_BYTES);
    }

    #[test]
    fn the_section_decodes_its_keys() {
        let mods: ModsSection = toml::from_str(
            r#"
enabled = true
hook_budget_ms = 5000
context_bytes = 4096
context_blocks = 4
messages_max = 50
submit_per_turn = 1
submit_bytes = 2048
"#,
        )
        .expect("mods document decodes");
        assert!(mods.enabled);
        assert_eq!(mods.hook_budget_ms, 5000);
        assert_eq!(mods.context_bytes, 4096);
        assert_eq!(mods.context_blocks, 4);
        assert_eq!(mods.messages_max, 50);
        assert_eq!(mods.submit_per_turn, 1);
        assert_eq!(mods.submit_bytes, 2048);
    }
}
