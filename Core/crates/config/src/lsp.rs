//! The `[lsp]` section: optional Language Server Protocol tools (lsp.go:14-30).
//!
//! No server is bundled: each resolves on PATH and a missing one yields an
//! install hint, so the capability stays dormant until a server is installed.

use std::collections::BTreeMap;

use serde::Deserialize;

/// One language server override or addition, keyed by language id.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct LspServer {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub language_id: String,
    pub extensions: Vec<String>,
    pub install_hint: String,
}

/// `[lsp]`: the LSP tool switches. Enabled defaults to true; servers launch
/// lazily when first used.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct LspSection {
    pub enabled: bool,
    pub servers: BTreeMap<String, LspServer>,
}

impl Default for LspSection {
    fn default() -> Self {
        // config.go Default: LSP{Enabled: true}; an absent [lsp] still binds the
        // tools, but no server runs until one is on PATH.
        Self {
            enabled: true,
            servers: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LspSection, LspServer};

    #[test]
    fn enabled_defaults_to_true_with_no_servers() {
        // config.go:1360 LSP{Enabled: true}.
        let lsp = LspSection::default();
        assert!(lsp.enabled);
        assert!(lsp.servers.is_empty());
    }

    #[test]
    fn servers_decode_by_language_id() {
        let lsp: LspSection = toml::from_str(
            r#"
enabled = false
[servers.go]
command = "gopls"
args = ["-remote=localhost"]
language_id = "go"
extensions = [".go"]
install_hint = "go install golang.org/x/tools/gopls@latest"
"#,
        )
        .expect("lsp document decodes");
        assert!(!lsp.enabled);
        let server = lsp.servers.get("go").expect("go server present");
        assert_eq!(server.command, "gopls");
        assert_eq!(server.args, vec!["-remote=localhost".to_owned()]);
        assert_eq!(server.language_id, "go");
        assert_eq!(server.extensions, vec![".go".to_owned()]);
        assert_eq!(
            server.install_hint,
            "go install golang.org/x/tools/gopls@latest"
        );
    }

    #[test]
    fn a_server_with_no_fields_decodes_empty() {
        let server = LspServer::default();
        assert_eq!(server.command, "");
        assert!(server.args.is_empty());
        assert!(server.env.is_empty());
    }
}
