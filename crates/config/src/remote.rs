//! The `[remote]` section: SSH hosts the remote module may connect to
//! (remote.go:16-20).
//!
//! Like `[secrets]` this is a user-global security control: after the project
//! merge the pinned-back value comes from the user config, so a cloned
//! repository's `reasonix.toml` can never inject hosts, jump chains, or
//! forwards.

use serde::Deserialize;

/// One persisted port-forward rule applied on connect.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct RemoteForwardEntry {
    /// "local" (-L) | "remote" (-R).
    pub r#type: String,
    /// "127.0.0.1:8080" or a bare port => 127.0.0.1:<port>.
    pub bind: String,
    /// host:port on the other side.
    pub target: String,
}

/// One SSH (or WSL) target. Credentials follow the provider idiom: the entry
/// names env vars; values live in Reasonix's global `.env`, never in TOML.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct RemoteHostEntry {
    pub name: String,
    /// "ssh" (the default) or "wsl".
    pub kind: String,
    /// The WSL distribution name when kind is "wsl".
    pub distro: String,
    pub host: String,
    /// 0 => 22 (or ssh_config value).
    pub port: i64,
    pub user: String,
    pub identity_file: String,
    pub passphrase_env: String,
    pub password_env: String,
    /// OpenSSH ProxyJump syntax, comma-separated chain.
    pub proxy_jump: String,
    /// Default remote workspace dir.
    pub workspace: String,
    /// Other folders worked in on this machine.
    pub workspaces: Vec<String>,
    /// remote CLI install: auto|npm|upload|never.
    pub serve_install: String,
    /// local (this machine, over the tunnel) | remote (that host's own).
    pub provider: String,
    /// Layer ~/.ssh/config values under unset fields.
    pub use_ssh_config: bool,
    pub forwards: Vec<RemoteForwardEntry>,
    /// Disabled keeps the row in the book but stops this machine from being
    /// dialed.
    pub disabled: bool,
}

/// `[remote]`: SSH hosts and their default forwards/workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct RemoteSection {
    /// Surface `~/.ssh/config` aliases in `reasonix remote import`.
    pub import_ssh_config: bool,
    pub hosts: Vec<RemoteHostEntry>,
}

#[cfg(test)]
mod tests {
    use super::{RemoteForwardEntry, RemoteHostEntry, RemoteSection};

    #[test]
    fn defaults_are_no_import_and_no_hosts() {
        let remote = RemoteSection::default();
        assert!(!remote.import_ssh_config);
        assert!(remote.hosts.is_empty());
    }

    #[test]
    fn hosts_and_forwards_decode_in_order() {
        let remote: RemoteSection = toml::from_str(
            r#"
import_ssh_config = true
[[hosts]]
name = "prod"
kind = "ssh"
host = "example.com"
port = 2222
user = "deploy"
workspaces = ["svc-a", "svc-b"]
[[hosts.forwards]]
type = "local"
bind = "127.0.0.1:8080"
target = "localhost:80"
[[hosts]]
name = "wsl-main"
kind = "wsl"
distro = "Ubuntu"
"#,
        )
        .expect("remote document decodes");
        assert!(remote.import_ssh_config);
        assert_eq!(remote.hosts.len(), 2);
        let prod = &remote.hosts[0];
        assert_eq!(prod.host, "example.com");
        assert_eq!(prod.port, 2222);
        assert_eq!(
            prod.workspaces,
            vec!["svc-a".to_owned(), "svc-b".to_owned()]
        );
        let forward = &prod.forwards[0];
        assert_eq!(forward.r#type, "local");
        assert_eq!(forward.bind, "127.0.0.1:8080");
        assert_eq!(forward.target, "localhost:80");
        assert_eq!(remote.hosts[1].distro, "Ubuntu");
    }

    #[test]
    fn an_empty_host_entry_decodes_zero() {
        let host = RemoteHostEntry::default();
        assert_eq!(host.name, "");
        assert_eq!(host.port, 0);
        assert!(host.forwards.is_empty());
        let forward = RemoteForwardEntry::default();
        assert_eq!(forward.r#type, "");
    }
}
