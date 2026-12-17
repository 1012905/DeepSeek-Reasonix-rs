//! The `[remote]` section: SSH hosts the remote module may connect to
//! (remote.go:16-20).
//!
//! Like `[secrets]` this is a user-global security control: after the project
//! merge the pinned-back value comes from the user config, so a cloned
//! repository's `reasonix.toml` can never inject hosts, jump chains, or
//! forwards.

use serde::{Deserialize, Serialize};

use crate::model::Config;

/// Remote host kinds (`remote.go:99-102`).
pub const REMOTE_KIND_SSH: &str = "ssh";
pub const REMOTE_KIND_WSL: &str = "wsl";

/// Where a remote session's model credentials come from (`remote.go:74-78`).
/// `local` resolves them here and is the default; `remote` reads that host's own
/// config.
pub const REMOTE_PROVIDER_LOCAL: &str = "local";
pub const REMOTE_PROVIDER_REMOTE: &str = "remote";

/// The accepted `serve_install` values (`remote.go:65`).
pub const REMOTE_SERVE_INSTALL_MODES: &[&str] = &["auto", "npm", "upload", "never"];

/// One persisted port-forward rule applied on connect.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct RemoteHostEntry {
    pub name: String,
    /// "ssh" (the default) or "wsl".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
    /// The WSL distribution name when kind is "wsl".
    #[serde(skip_serializing_if = "String::is_empty")]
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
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
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct RemoteSection {
    /// Surface `~/.ssh/config` aliases in `reasonix remote import`.
    pub import_ssh_config: bool,
    pub hosts: Vec<RemoteHostEntry>,
}

/// The distribution-name ceiling (`remote.go:267`): this package's own limit,
/// well above any name a store image or `wsl --import` produces in practice.
pub const MAX_WSL_DISTRO_NAME: usize = 64;

/// Whether `name` is spelled the way a WSL distribution is (`remote.go:273-284`):
/// ASCII letters, digits, `.`, `_` and `-`, never starting with `-`. A name
/// handed to wsl.exe after `-d` must be one argument that cannot be read as an
/// option.
pub fn valid_wsl_distro_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_WSL_DISTRO_NAME || bytes[0] == b'-' {
        return false;
    }
    bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

impl RemoteHostEntry {
    /// The normalized kind (`remote.go:106-112`): blank is ssh, and an
    /// unrecognized value is kept as written so a validator can name it rather
    /// than be read as ssh.
    pub fn host_kind(&self) -> String {
        let kind = self.kind.trim().to_lowercase();
        if kind.is_empty() {
            return REMOTE_KIND_SSH.to_owned();
        }
        kind
    }

    /// Whether this machine may be dialed; the zero value is on.
    pub fn is_enabled(&self) -> bool {
        !self.disabled
    }

    /// The configured port, defaulting to 22 (`remote.go:201-206`).
    pub fn port_or_default(&self) -> i64 {
        if self.port > 0 { self.port } else { 22 }
    }

    /// The install strategy, defaulting to auto (`remote.go:132-138`).
    pub fn serve_install_mode(&self) -> String {
        let mode = self.serve_install.trim().to_lowercase();
        if mode.is_empty() { "auto".to_owned() } else { mode }
    }

    /// Where this host's model credentials come from (`remote.go:145-153`). A
    /// WSL row always reads its own: it cannot be handed this machine's.
    pub fn provider_mode(&self) -> &'static str {
        if self.host_kind() == REMOTE_KIND_WSL {
            return REMOTE_PROVIDER_REMOTE;
        }
        if self.provider.trim().eq_ignore_ascii_case(REMOTE_PROVIDER_REMOTE) {
            return REMOTE_PROVIDER_REMOTE;
        }
        REMOTE_PROVIDER_LOCAL
    }

    /// Every folder this host is worked in, default first and no duplicates
    /// (`remote.go:158-170`).
    pub fn workspace_list(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(self.workspaces.len() + 1);
        let declared = std::iter::once(self.workspace.as_str());
        for dir in declared.chain(self.workspaces.iter().map(String::as_str)) {
            let dir = dir.trim();
            if dir.is_empty() || out.iter().any(|kept| kept == dir) {
                continue;
            }
            out.push(dir.to_owned());
        }
        out
    }

    /// The folder a bare connect lands in: the declared default, else the head
    /// of the list (`remote.go:173-181`).
    pub fn default_workspace(&self) -> String {
        let declared = self.workspace.trim();
        if !declared.is_empty() {
            return declared.to_owned();
        }
        self.workspace_list()
            .first()
            .cloned()
            .unwrap_or_default()
    }

    /// Rewrites both folder fields from one list, so the pair can never disagree
    /// about which one a bare connect lands in (`remote.go:186-198`).
    fn with_workspace_list(mut self, dirs: Vec<String>) -> Self {
        self.workspace = String::new();
        self.workspaces = dirs;
        let normalized = self.workspace_list();
        self.workspaces = Vec::new();
        if let Some((head, rest)) = normalized.split_first() {
            self.workspace = head.clone();
            self.workspaces = rest.to_vec();
        }
        self
    }

    /// The way a person would type this machine (`remote.go:117-129`):
    /// `user@host[:port]` with the port shown only when it is not 22, or
    /// `wsl:<distro>`.
    pub fn target(&self) -> String {
        if self.host_kind() == REMOTE_KIND_WSL {
            return format!("wsl:{}", self.distro);
        }
        let mut target = String::new();
        if !self.user.is_empty() {
            target.push_str(&self.user);
            target.push('@');
        }
        target.push_str(&self.host);
        if self.port > 0 && self.port != 22 {
            target.push(':');
            target.push_str(&self.port.to_string());
        }
        target
    }

    /// The book's own rules for one row (`remote.go:208-263`).
    pub fn validate(&self) -> Result<(), RemoteHostError> {
        if self.name.trim().is_empty() {
            return Err(RemoteHostError::NameRequired);
        }
        if self.name.contains([' ', '\t', '/', ':', '@']) {
            return Err(RemoteHostError::NameInvalid {
                name: self.name.clone(),
            });
        }
        match self.host_kind().as_str() {
            REMOTE_KIND_SSH => {
                if !self.distro.trim().is_empty() {
                    return Err(RemoteHostError::SshCarriesDistro {
                        name: self.name.clone(),
                    });
                }
                if self.host.trim().is_empty() {
                    return Err(RemoteHostError::HostRequired {
                        name: self.name.clone(),
                    });
                }
                if !(0..=65535).contains(&self.port) {
                    return Err(RemoteHostError::PortOutOfRange {
                        name: self.name.clone(),
                        port: self.port,
                    });
                }
            }
            REMOTE_KIND_WSL => self.validate_wsl()?,
            _ => return Err(RemoteHostError::KindInvalid { name: self.name.clone() }),
        }
        if !REMOTE_SERVE_INSTALL_MODES.contains(&self.serve_install_mode().as_str()) {
            return Err(RemoteHostError::ServeInstallInvalid {
                name: self.name.clone(),
            });
        }
        self.validate_forwards()
    }

    /// A distribution reached without a network hop has no address, login, key
    /// or tunnel, and keeping those out means no reader mistakes one for
    /// configuration that is in force (`remote.go:290-300`).
    fn validate_wsl(&self) -> Result<(), RemoteHostError> {
        if !valid_wsl_distro_name(&self.distro) {
            return Err(RemoteHostError::DistroInvalid {
                name: self.name.clone(),
            });
        }
        let ssh_fields = !self.host.is_empty()
            || self.port != 0
            || !self.user.is_empty()
            || !self.identity_file.is_empty()
            || !self.passphrase_env.is_empty()
            || !self.password_env.is_empty()
            || !self.proxy_jump.is_empty()
            || self.use_ssh_config
            || !self.forwards.is_empty();
        if ssh_fields {
            return Err(RemoteHostError::WslCarriesSshFields {
                name: self.name.clone(),
            });
        }
        Ok(())
    }

    fn validate_forwards(&self) -> Result<(), RemoteHostError> {
        let mut seen: Vec<String> = Vec::new();
        for forward in &self.forwards {
            let kind = forward.r#type.trim().to_lowercase();
            if kind != "local" && kind != "remote" {
                return Err(RemoteHostError::ForwardTypeInvalid {
                    name: self.name.clone(),
                });
            }
            if forward.bind.trim().is_empty() || forward.target.trim().is_empty() {
                return Err(RemoteHostError::ForwardIncomplete {
                    name: self.name.clone(),
                });
            }
            let bind = validate_forward_address(&forward.bind, true).map_err(|reason| {
                RemoteHostError::ForwardBindInvalid {
                    name: self.name.clone(),
                    bind: forward.bind.clone(),
                    reason,
                }
            })?;
            validate_forward_address(&forward.target, false).map_err(|reason| {
                RemoteHostError::ForwardTargetInvalid {
                    name: self.name.clone(),
                    target: forward.target.clone(),
                    reason,
                }
            })?;
            let key = format!("{kind}\0{bind}");
            if seen.contains(&key) {
                return Err(RemoteHostError::ForwardBindDuplicate {
                    name: self.name.clone(),
                    kind,
                    bind: forward.bind.clone(),
                });
            }
            seen.push(key);
        }
        Ok(())
    }
}

/// Why one host row is not bookable. Each arm keeps the reference sentence:
/// the settings pane shows a plain-error refusal's text, so a wording change
/// here is a wire change.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RemoteHostError {
    #[error("remote host: name is required")]
    NameRequired,
    #[error("remote host {name:?}: name must not contain spaces, '/', ':' or '@'")]
    NameInvalid { name: String },
    #[error("remote host {name:?}: distro belongs to kind \"wsl\"")]
    SshCarriesDistro { name: String },
    #[error("remote host {name:?}: host is required")]
    HostRequired { name: String },
    #[error("remote host {name:?}: port {port} out of range")]
    PortOutOfRange { name: String, port: i64 },
    #[error("remote host {name:?}: kind must be \"ssh\" or \"wsl\"")]
    KindInvalid { name: String },
    #[error("remote host {name:?}: distro must be 1 to {MAX_WSL_DISTRO_NAME} letters, digits, '.', '_' or '-', not starting with '-'")]
    DistroInvalid { name: String },
    #[error("remote host {name:?}: host, port, user, identity_file, passphrase_env, password_env, proxy_jump, use_ssh_config and forwards apply to ssh hosts only")]
    WslCarriesSshFields { name: String },
    #[error("remote host {name:?}: serve_install must be one of auto|npm|upload|never")]
    ServeInstallInvalid { name: String },
    #[error("remote host {name:?}: forward type must be \"local\" or \"remote\"")]
    ForwardTypeInvalid { name: String },
    #[error("remote host {name:?}: forward needs both bind and target")]
    ForwardIncomplete { name: String },
    #[error("remote host {name:?}: invalid forward bind {bind:?}: {reason}")]
    ForwardBindInvalid {
        name: String,
        bind: String,
        reason: String,
    },
    #[error("remote host {name:?}: invalid forward target {target:?}: {reason}")]
    ForwardTargetInvalid {
        name: String,
        target: String,
        reason: String,
    },
    #[error("remote host {name:?}: duplicate {kind} forward bind {bind:?}")]
    ForwardBindDuplicate {
        name: String,
        kind: String,
        bind: String,
    },
}

/// Go `validateRemoteForwardAddress` (`remote.go:302-319`): a bind may be a bare
/// port and takes 127.0.0.1, a target must name its host, and port 0 is only a
/// bind's spelling of "any".
fn validate_forward_address(raw: &str, bind: bool) -> Result<String, String> {
    let addr = raw.trim();
    let (host, port_text) = match addr.rsplit_once(':') {
        Some((host, port)) => (host, port),
        None if bind => ("127.0.0.1", addr),
        None => return Err(format!("address {addr}: missing port in address")),
    };
    if !bind && host.trim().is_empty() {
        return Err("host is required".to_owned());
    }
    // Go reads a non-numeric port and an out-of-range one as one sentence
    // (`remote.go:314-317`); the window shows this text, so they stay merged.
    let Ok(port) = port_text.parse::<i64>() else {
        return Err("port out of range".to_owned());
    };
    if port < 0 || port > 65535 || (!bind && port == 0) {
        return Err("port out of range".to_owned());
    }
    Ok(format!("{host}:{port}"))
}

impl Config {
    /// The row named `name`, if the book has one (`remote.go:322-329`).
    pub fn remote_host(&self, name: &str) -> Option<&RemoteHostEntry> {
        self.remote.hosts.iter().find(|host| host.name == name)
    }

    /// Adds `entry`, or replaces the host with the same name and keeps its
    /// position (`remote.go:333-346`).
    pub fn upsert_remote_host(&mut self, entry: RemoteHostEntry) -> Result<(), RemoteHostError> {
        let workspaces = entry.workspace_list();
        let entry = entry.with_workspace_list(workspaces);
        entry.validate()?;
        if let Some(existing) = self
            .remote
            .hosts
            .iter_mut()
            .find(|host| host.name == entry.name)
        {
            *existing = entry;
            return Ok(());
        }
        self.remote.hosts.push(entry);
        Ok(())
    }

    /// Deletes the named row, reporting whether it was present
    /// (`remote.go:411-419`).
    pub fn remove_remote_host(&mut self, name: &str) -> bool {
        let before = self.remote.hosts.len();
        self.remote.hosts.retain(|host| host.name != name);
        self.remote.hosts.len() != before
    }

    /// Puts `name` immediately before `before`, or last when `before` is empty:
    /// the order the sidebar lists machines in (`remote.go:388-408`). Reports
    /// whether the book changed.
    pub fn place_remote_host(&mut self, name: &str, before: &str) -> bool {
        let hosts = &self.remote.hosts;
        let Some(from) = hosts.iter().position(|host| host.name == name) else {
            return false;
        };
        if name == before {
            return false;
        }
        let moved = hosts[from].clone();
        let mut rest: Vec<RemoteHostEntry> = Vec::with_capacity(hosts.len());
        rest.extend(hosts.iter().take(from).cloned());
        rest.extend(hosts.iter().skip(from + 1).cloned());
        let at = if before.is_empty() {
            rest.len()
        } else {
            match rest.iter().position(|host| host.name == before) {
                Some(at) => at,
                None => return false,
            }
        };
        rest.insert(at, moved);
        let unchanged = rest.len() == hosts.len()
            && rest.iter().zip(hosts.iter()).all(|(a, b)| a.name == b.name);
        if unchanged {
            return false;
        }
        self.remote.hosts = rest;
        true
    }

    /// Records `dir` among the folders `name` is worked in, keeping whichever one
    /// is already the default at the head (`remote.go:353-364`). A machine with
    /// no folder written down yet takes this one as its default.
    pub fn add_remote_workspace(&mut self, name: &str, dir: &str) -> bool {
        let dir = dir.trim();
        let Some(entry) = self.remote_host(name).cloned() else {
            return false;
        };
        if dir.is_empty() {
            return false;
        }
        let list = entry.workspace_list();
        if list.iter().any(|kept| kept == dir) {
            return false;
        }
        let dirs = list.into_iter().chain(std::iter::once(dir.to_owned())).collect();
        self.upsert_remote_host(entry.with_workspace_list(dirs)).is_ok()
    }

    /// Drops `dir` from `name`'s folders, promoting the next one when the head
    /// went (`remote.go:370-382`). Nothing on the far machine is touched.
    pub fn remove_remote_workspace(&mut self, name: &str, dir: &str) -> bool {
        let dir = dir.trim();
        let Some(entry) = self.remote_host(name).cloned() else {
            return false;
        };
        if dir.is_empty() {
            return false;
        }
        let list = entry.workspace_list();
        let kept: Vec<String> = list
            .iter()
            .filter(|kept| kept.as_str() != dir)
            .cloned()
            .collect();
        if kept.len() == list.len() {
            return false;
        }
        self.upsert_remote_host(entry.with_workspace_list(kept))
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        REMOTE_KIND_SSH, REMOTE_KIND_WSL, RemoteForwardEntry, RemoteHostEntry, RemoteHostError,
        RemoteSection,
    };
    use crate::model::Config;
    use crate::roots::RootEnv;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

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

    fn scratch(name: &str) -> PathBuf {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/test-tmp")
            .join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("create scratch dir");
        base
    }

    /// A binding pinned to a scratch home, so the edit lock stays inside it.
    fn binding(home: &Path) -> RootEnv {
        let mut vars = BTreeMap::new();
        vars.insert(
            "REASONIX_RS_HOME".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        RootEnv {
            env: crate::paths::DirEnv::with_vars(vars, home.to_path_buf()),
            stated_home: home.to_path_buf(),
            configured: Vec::new(),
        }
    }

    fn ssh_row(name: &str, host: &str) -> RemoteHostEntry {
        RemoteHostEntry {
            name: name.to_owned(),
            kind: REMOTE_KIND_SSH.to_owned(),
            host: host.to_owned(),
            ..Default::default()
        }
    }

    fn wsl_row(name: &str, distro: &str) -> RemoteHostEntry {
        RemoteHostEntry {
            name: name.to_owned(),
            kind: REMOTE_KIND_WSL.to_owned(),
            distro: distro.to_owned(),
            ..Default::default()
        }
    }

    fn order(cfg: &Config) -> Vec<&str> {
        cfg.remote.hosts.iter().map(|h| h.name.as_str()).collect()
    }

    #[test]
    fn the_book_survives_a_save_and_a_reload() {
        let home = scratch(".remotebook");
        let path = home.join("config.toml");
        let mut cfg = Config::load_for_edit(&path);
        let mut prod = ssh_row("prod", "example.com");
        prod.port = 2222;
        prod.user = "deploy".to_owned();
        prod.workspace = "/srv/a".to_owned();
        prod.workspaces = vec!["/srv/b".to_owned()];
        prod.provider = crate::remote::REMOTE_PROVIDER_REMOTE.to_owned();
        prod.forwards = vec![RemoteForwardEntry {
            r#type: "local".to_owned(),
            bind: "8080".to_owned(),
            target: "localhost:80".to_owned(),
        }];
        cfg.upsert_remote_host(prod).expect("ssh row books");
        cfg.upsert_remote_host(wsl_row("wsl-main", "Ubuntu"))
            .expect("wsl row books");
        cfg.save_to_in(&binding(&home), &path).expect("save");

        let saved = std::fs::read_to_string(&path).expect("read back");
        assert!(saved.contains("[remote]"), "no [remote] section in\n{saved}");
        assert!(
            saved.contains("name = \"prod\""),
            "no prod row in\n{saved}"
        );
        assert!(
            saved.contains("provider = \"remote\""),
            "the credential source was dropped:\n{saved}"
        );
        assert!(
            saved.contains("type = \"local\""),
            "the forward rule was dropped:\n{saved}"
        );
        assert!(
            !saved.contains("kind = \"ssh\""),
            "the default kind is not written down:\n{saved}"
        );
        let reloaded = Config::load_for_edit(&path);
        assert_eq!(reloaded.remote.hosts, cfg.remote.hosts);
    }

    #[test]
    fn a_save_of_an_unrelated_key_keeps_the_book_and_its_note() {
        let home = scratch(".remotekeep");
        let path = home.join("config.toml");
        std::fs::write(
            &path,
            "# my own note\nfuture_key = 7\n\n[remote]\nimport_ssh_config = true\n[[remote.hosts]]\n\
             name = \"prod\"\nhost = \"example.com\"\n[[remote.hosts.forwards]]\n\
             type = \"remote\"\nbind = \"9090\"\ntarget = \"localhost:5432\"\n",
        )
        .expect("seed the book");
        let mut cfg = Config::load_for_edit(&path);
        cfg.language = "zh".to_owned();
        cfg.save_to_in(&binding(&home), &path).expect("save");

        let saved = std::fs::read_to_string(&path).expect("read back");
        assert!(saved.contains("# my own note"), "comment lost:\n{saved}");
        assert!(saved.contains("future_key = 7"), "unknown key lost:\n{saved}");
        assert!(
            saved.contains("name = \"prod\""),
            "host lost:\n{saved}"
        );
        assert!(
            saved.contains("type = \"remote\""),
            "forward lost its type:\n{saved}"
        );
        let reloaded = Config::load_for_edit(&path);
        assert!(reloaded.remote.import_ssh_config);
        assert_eq!(reloaded.remote.hosts.len(), 1);
        assert_eq!(reloaded.remote.hosts[0].forwards[0].bind, "9090");
    }

    #[test]
    fn a_replacement_keeps_its_place_in_the_book() {
        let mut cfg = Config::default();
        cfg.upsert_remote_host(ssh_row("a", "1.1.1.1")).unwrap();
        cfg.upsert_remote_host(ssh_row("b", "2.2.2.2")).unwrap();
        let mut moved = ssh_row("a", "3.3.3.3");
        moved.user = "root".to_owned();
        cfg.upsert_remote_host(moved).unwrap();
        assert_eq!(order(&cfg), vec!["a", "b"]);
        assert_eq!(cfg.remote_host("a").unwrap().host, "3.3.3.3");
        assert_eq!(cfg.remote_host("a").unwrap().user, "root");
    }

    #[test]
    fn a_saved_folder_list_leaves_the_default_field_no_duplicate() {
        let mut row = ssh_row("a", "1");
        row.workspace = "/srv/a".to_owned();
        row.workspaces = vec!["/srv/a".to_owned(), "/srv/b".to_owned()];
        assert_eq!(row.workspace_list(), vec!["/srv/a", "/srv/b"]);
        let mut cfg = Config::default();
        cfg.upsert_remote_host(row).unwrap();
        let kept = cfg.remote_host("a").unwrap();
        assert_eq!(kept.workspace, "/srv/a");
        assert_eq!(kept.workspaces, vec!["/srv/b".to_owned()]);
        assert_eq!(kept.default_workspace(), "/srv/a");
    }

    #[test]
    fn placing_a_row_moves_it_before_another_or_to_the_end() {
        let mut cfg = Config::default();
        for (name, host) in [("a", "1"), ("b", "2"), ("c", "3")] {
            cfg.upsert_remote_host(ssh_row(name, host)).unwrap();
        }
        assert!(cfg.place_remote_host("c", "a"));
        assert_eq!(order(&cfg), vec!["c", "a", "b"]);
        assert!(
            !cfg.place_remote_host("c", "a"),
            "a row already there does not move"
        );
        assert!(cfg.place_remote_host("c", ""));
        assert_eq!(order(&cfg), vec!["a", "b", "c"]);
        assert!(!cfg.place_remote_host("zzz", "a"));
        assert!(!cfg.place_remote_host("a", "zzz"));
        assert!(!cfg.place_remote_host("a", "a"));
    }

    #[test]
    fn a_folder_added_stays_behind_the_default_and_a_removed_one_promotes_the_next() {
        let mut cfg = Config::default();
        let mut row = ssh_row("a", "1");
        row.workspace = "/srv/a".to_owned();
        cfg.upsert_remote_host(row).unwrap();
        assert!(cfg.add_remote_workspace("a", " /srv/b "));
        assert!(
            !cfg.add_remote_workspace("a", "/srv/a"),
            "a booked folder is not booked twice"
        );
        assert_eq!(
            cfg.remote_host("a").unwrap().workspace_list(),
            vec!["/srv/a", "/srv/b"]
        );
        assert!(!cfg.add_remote_workspace("nothere", "/srv/x"));
        assert!(!cfg.add_remote_workspace("a", "  "));
        assert!(cfg.remove_remote_workspace("a", "/srv/a"));
        let after = cfg.remote_host("a").unwrap();
        assert_eq!(after.workspace, "/srv/b");
        assert!(after.workspaces.is_empty());
        assert!(!cfg.remove_remote_workspace("a", "/nope"));
        assert!(!cfg.remove_remote_workspace("nothere", "/srv/b"));
        assert!(cfg.remove_remote_host("a"));
        assert!(!cfg.remove_remote_host("a"));
    }

    #[test]
    fn a_plain_host_and_a_plain_distro_are_bookable() {
        assert_eq!(ssh_row("prod", "example.com").validate(), Ok(()));
        assert_eq!(wsl_row("wsl-main", "Ubuntu-24.04").validate(), Ok(()));
    }

    #[test]
    fn every_book_rule_has_an_identity_of_its_own() {
        let mut blank_name = RemoteHostEntry::default();
        blank_name.host = "h".to_owned();
        let cases: Vec<(RemoteHostEntry, RemoteHostError)> = vec![
            (blank_name, RemoteHostError::NameRequired),
            (
                ssh_row("a b", "h"),
                RemoteHostError::NameInvalid {
                    name: "a b".to_owned(),
                },
            ),
            (
                ssh_row("a@b", "h"),
                RemoteHostError::NameInvalid {
                    name: "a@b".to_owned(),
                },
            ),
            (
                RemoteHostEntry {
                    distro: "Ubuntu".to_owned(),
                    ..ssh_row("a", "h")
                },
                RemoteHostError::SshCarriesDistro {
                    name: "a".to_owned(),
                },
            ),
            (
                ssh_row("a", " "),
                RemoteHostError::HostRequired {
                    name: "a".to_owned(),
                },
            ),
            (
                RemoteHostEntry {
                    port: 70000,
                    ..ssh_row("a", "h")
                },
                RemoteHostError::PortOutOfRange {
                    name: "a".to_owned(),
                    port: 70000,
                },
            ),
            (
                RemoteHostEntry {
                    kind: "ipcu".to_owned(),
                    ..ssh_row("a", "h")
                },
                RemoteHostError::KindInvalid {
                    name: "a".to_owned(),
                },
            ),
            (
                wsl_row("a", ""),
                RemoteHostError::DistroInvalid {
                    name: "a".to_owned(),
                },
            ),
            (
                wsl_row("a", "-exec"),
                RemoteHostError::DistroInvalid {
                    name: "a".to_owned(),
                },
            ),
            (
                RemoteHostEntry {
                    host: "h".to_owned(),
                    ..wsl_row("a", "Ubuntu")
                },
                RemoteHostError::WslCarriesSshFields {
                    name: "a".to_owned(),
                },
            ),
            (
                RemoteHostEntry {
                    serve_install: "scp".to_owned(),
                    ..ssh_row("a", "h")
                },
                RemoteHostError::ServeInstallInvalid {
                    name: "a".to_owned(),
                },
            ),
            (
                forwarded("a", "dynamic", "8080", "localhost:80"),
                RemoteHostError::ForwardTypeInvalid {
                    name: "a".to_owned(),
                },
            ),
            (
                forwarded("a", "local", "", "localhost:80"),
                RemoteHostError::ForwardIncomplete {
                    name: "a".to_owned(),
                },
            ),
            (
                forwarded("a", "local", "127.0.0.1", "localhost:80"),
                RemoteHostError::ForwardBindInvalid {
                    name: "a".to_owned(),
                    bind: "127.0.0.1".to_owned(),
                    reason: "port out of range".to_owned(),
                },
            ),
            (
                forwarded("a", "local", "8080", "noport"),
                RemoteHostError::ForwardTargetInvalid {
                    name: "a".to_owned(),
                    target: "noport".to_owned(),
                    reason: "address noport: missing port in address".to_owned(),
                },
            ),
            (
                RemoteHostEntry {
                    forwards: vec![
                        forward("local", "8080", "localhost:80"),
                        forward("local", "8080", "localhost:90"),
                    ],
                    ..ssh_row("a", "h")
                },
                RemoteHostError::ForwardBindDuplicate {
                    name: "a".to_owned(),
                    kind: "local".to_owned(),
                    bind: "8080".to_owned(),
                },
            ),
        ];
        for (entry, want) in cases {
            let error = entry.validate().expect_err("row refused");
            assert_eq!(error, want, "{:?} answered {error}", entry.name);
        }
    }

    fn forward(kind: &str, bind: &str, target: &str) -> RemoteForwardEntry {
        RemoteForwardEntry {
            r#type: kind.to_owned(),
            bind: bind.to_owned(),
            target: target.to_owned(),
        }
    }

    fn forwarded(name: &str, kind: &str, bind: &str, target: &str) -> RemoteHostEntry {
        RemoteHostEntry {
            forwards: vec![forward(kind, bind, target)],
            ..ssh_row(name, "h")
        }
    }

    #[test]
    fn a_row_reads_back_as_the_way_a_person_would_type_it() {
        let mut row = ssh_row("prod", "example.com");
        assert_eq!(row.host_kind(), REMOTE_KIND_SSH);
        assert_eq!(row.target(), "example.com");
        assert_eq!(row.port_or_default(), 22);
        assert_eq!(row.serve_install_mode(), "auto");
        assert_eq!(row.provider_mode(), crate::remote::REMOTE_PROVIDER_LOCAL);
        assert!(row.is_enabled());
        row.user = "deploy".to_owned();
        row.port = 2222;
        assert_eq!(row.target(), "deploy@example.com:2222");
        row.disabled = true;
        assert!(!row.is_enabled());
        let plain = RemoteHostEntry {
            port: 22,
            ..ssh_row("p22", "example.com")
        };
        assert_eq!(plain.target(), "example.com");
        let wsl = RemoteHostEntry {
            provider: crate::remote::REMOTE_PROVIDER_LOCAL.to_owned(),
            ..wsl_row("w", " WSL ")
        };
        assert_eq!(wsl.host_kind(), REMOTE_KIND_WSL);
        assert_eq!(wsl.provider_mode(), crate::remote::REMOTE_PROVIDER_REMOTE);
        assert_eq!(wsl_row("w", "Ubuntu").target(), "wsl:Ubuntu");
    }
}
