//! The `[remote]` section: SSH hosts the remote module may connect to
//! (remote.go:16-20).
//!
//! Like `[secrets]` this is a user-global security control: after the project
//! merge the pinned-back value comes from the user config, so a cloned
//! repository's `reasonix.toml` can never inject hosts, jump chains, or
//! forwards.
//!
//! The book is writable, which is why its bytes have exactly one author:
//! `render_scope::render_remote_section` emits the section and
//! `preserve::patch_user_config` diffs that render against the file on disk. No
//! path here serializes an entry straight to TOML, because a second writer would
//! decide the file's shape twice.

use serde::Deserialize;

/// The kind an entry carries when it names none.
pub const REMOTE_KIND_SSH: &str = "ssh";
/// A distribution on this machine, reached without a network hop.
pub const REMOTE_KIND_WSL: &str = "wsl";
/// Model credentials come from this machine, over the tunnel.
pub const REMOTE_PROVIDER_LOCAL: &str = "local";
/// Model credentials are the far host's own.
pub const REMOTE_PROVIDER_REMOTE: &str = "remote";
/// The port an SSH entry means when it names none.
const DEFAULT_SSH_PORT: i64 = 22;
/// This package's own bound on a distribution name, well above any name a store
/// image or `wsl --import` produces.
const MAX_WSL_DISTRO_NAME: usize = 64;
/// The install strategies `[remote]` accepts.
const SERVE_INSTALL_MODES: [&str; 4] = ["auto", "npm", "upload", "never"];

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
pub struct RemoteBook {
    /// Surface `~/.ssh/config` aliases in `reasonix remote import`.
    pub import_ssh_config: bool,
    pub hosts: Vec<RemoteHostEntry>,
}

/// One hop of a `proxy_jump` chain: an address and at most a login name. The
/// type has no field that could hold a credential, so a target's secret cannot
/// ride upstream with the chain that names its way out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHop {
    /// The hop as written, kept for the `unknown host` message it can produce.
    pub label: String,
    /// The login to present there, empty when the chain names none.
    pub user: String,
    pub host: String,
    /// `None` until a hop is dialed, when the entry's own port answers.
    pub port: Option<i64>,
}

/// The book refused an entry. Each variant is what a caller tells apart: the
/// settings page turns the first five into the refusal it shows, and the rest
/// are a hand-written file the loader will not overwrite.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteHostError {
    #[error("remote host: name is required")]
    NameRequired,
    #[error("remote host {0:?}: name must not contain spaces, '/', ':' or '@'")]
    BadName(String),
    #[error("remote host {0:?}: distro belongs to kind \"wsl\"")]
    DistroOnSshHost(String),
    #[error("remote host {0:?}: host is required")]
    HostRequired(String),
    #[error("remote host {0:?}: port {1} out of range")]
    PortOutOfRange(String, i64),
    #[error(
        "remote host {0:?}: distro must be 1 to 64 letters, digits, '.', '_' or '-', not starting with '-'"
    )]
    DistroInvalid(String),
    #[error(
        "remote host {0:?}: host, port, user, identity_file, passphrase_env, password_env, proxy_jump, use_ssh_config and forwards apply to ssh hosts only"
    )]
    SshFieldsOnWsl(String),
    #[error("remote host {0:?}: kind must be \"ssh\" or \"wsl\"")]
    KindUnsupported(String),
    #[error("remote host {0:?}: serve_install must be one of auto|npm|upload|never")]
    ServeInstallMode(String),
    #[error("remote host {0:?}: {1} must name an environment variable, never hold a value")]
    SecretNotAnEnvName(String, &'static str),
    #[error("remote host {0:?}: forward type must be \"local\" or \"remote\"")]
    ForwardType(String),
    #[error("remote host {0:?}: forward needs both bind and target")]
    ForwardIncomplete(String),
    #[error("remote host {0:?}: invalid forward bind {1:?}: {2}")]
    ForwardBind(String, String, &'static str),
    #[error("remote host {0:?}: invalid forward target {1:?}: {2}")]
    ForwardTarget(String, String, &'static str),
    #[error("remote host {0:?}: duplicate {1} forward bind {2:?}")]
    DuplicateForward(String, String, String),
}

impl RemoteHostEntry {
    /// A row kept in the book but not dialed.
    pub fn is_enabled(&self) -> bool {
        !self.disabled
    }

    /// The normalized kind. An unrecognized value is kept as written so a
    /// validator can name it, never read as ssh.
    pub fn host_kind(&self) -> String {
        let kind = self.kind.trim().to_ascii_lowercase();
        if kind.is_empty() {
            return REMOTE_KIND_SSH.to_owned();
        }
        kind
    }

    /// The machine as a person would type it: `user@host[:port]` for ssh, the
    /// port only when it is not 22, and `wsl:<distro>` for a distribution.
    pub fn target(&self) -> String {
        if self.host_kind() == REMOTE_KIND_WSL {
            return format!("wsl:{}", self.distro);
        }
        let mut target = self.host.clone();
        if !self.user.is_empty() {
            target = format!("{}@{target}", self.user);
        }
        if self.port > 0 && self.port != DEFAULT_SSH_PORT {
            target = format!("{target}:{}", self.port);
        }
        target
    }

    /// The normalized install strategy, defaulting to auto.
    pub fn serve_install_mode(&self) -> String {
        let mode = self.serve_install.trim().to_ascii_lowercase();
        if mode.is_empty() {
            return "auto".to_owned();
        }
        mode
    }

    /// Where this host's model credentials come from. An unrecognized value
    /// reads as the default, which is also what an entry written by a newer
    /// build looks like to an older one. A distribution always reads its own:
    /// it cannot be handed this machine's credentials.
    pub fn provider_mode(&self) -> String {
        if self.host_kind() == REMOTE_KIND_WSL {
            return REMOTE_PROVIDER_REMOTE.to_owned();
        }
        if self
            .provider
            .trim()
            .eq_ignore_ascii_case(REMOTE_PROVIDER_REMOTE)
        {
            return REMOTE_PROVIDER_REMOTE.to_owned();
        }
        REMOTE_PROVIDER_LOCAL.to_owned()
    }

    /// Every folder this host is worked in, default first and no duplicates.
    pub fn workspace_list(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(self.workspaces.len() + 1);
        for dir in std::iter::once(&self.workspace).chain(self.workspaces.iter()) {
            let dir = dir.trim();
            if dir.is_empty() || out.iter().any(|seen| seen == dir) {
                continue;
            }
            out.push(dir.to_owned());
        }
        out
    }

    /// The folder a bare connect lands in, preferring the declared default.
    pub fn default_workspace(&self) -> String {
        let declared = self.workspace.trim();
        if !declared.is_empty() {
            return declared.to_owned();
        }
        self.workspace_list().into_iter().next().unwrap_or_default()
    }

    /// Rewrites both folder fields from one list, so the pair can never disagree
    /// about which one a bare connect lands in: the head is the default.
    pub fn with_workspace_list(mut self, dirs: Vec<String>) -> Self {
        self.workspace = String::new();
        self.workspaces = dirs;
        let normalized = self.workspace_list();
        self.workspaces = Vec::new();
        if !normalized.is_empty() {
            self.workspace = normalized[0].clone();
            self.workspaces = normalized[1..].to_vec();
        }
        if self.workspaces.is_empty() {
            self.workspaces = Vec::new();
        }
        self
    }

    /// The configured port, defaulting to 22.
    pub fn port_or_default(&self) -> i64 {
        if self.port > 0 {
            self.port
        } else {
            DEFAULT_SSH_PORT
        }
    }

    /// The hops this entry is reached through, outermost first. An entry with no
    /// `proxy_jump` has none, and a hop that names no port carries no opinion
    /// about one.
    pub fn jump_chain(&self) -> Vec<RemoteHop> {
        self.proxy_jump
            .split(',')
            .map(str::trim)
            .filter(|hop| !hop.is_empty())
            .map(|hop| {
                let (user, hostport) = match hop.split_once('@') {
                    Some((user, hostport)) => (user.to_owned(), hostport),
                    None => (String::new(), hop),
                };
                let (host, port) = match hostport.rsplit_once(':') {
                    Some((host, port)) if !host.is_empty() => {
                        (host.to_owned(), port.parse::<i64>().ok())
                    }
                    _ => (hostport.to_owned(), None),
                };
                RemoteHop {
                    label: hop.to_owned(),
                    user,
                    host,
                    port,
                }
            })
            .collect()
    }

    /// Holds the reference's `validateRemoteHost`: the fields a row may carry
    /// depend on its kind, and a row that mixes them reads as configuration
    /// that is in force when nothing about it is.
    pub fn validate(&self) -> Result<(), RemoteHostError> {
        if self.name.trim().is_empty() {
            return Err(RemoteHostError::NameRequired);
        }
        if self.name.contains([' ', '\t', '/', ':', '@']) {
            return Err(RemoteHostError::BadName(self.name.clone()));
        }
        match self.host_kind().as_str() {
            REMOTE_KIND_SSH => {
                if !self.distro.trim().is_empty() {
                    return Err(RemoteHostError::DistroOnSshHost(self.name.clone()));
                }
                if self.host.trim().is_empty() {
                    return Err(RemoteHostError::HostRequired(self.name.clone()));
                }
                if !(0..=65535).contains(&self.port) {
                    return Err(RemoteHostError::PortOutOfRange(
                        self.name.clone(),
                        self.port,
                    ));
                }
            }
            REMOTE_KIND_WSL => self.validate_wsl()?,
            _ => return Err(RemoteHostError::KindUnsupported(self.name.clone())),
        }
        if !SERVE_INSTALL_MODES.contains(&self.serve_install_mode().as_str()) {
            return Err(RemoteHostError::ServeInstallMode(self.name.clone()));
        }
        for (field, value) in [
            ("passphrase_env", &self.passphrase_env),
            ("password_env", &self.password_env),
        ] {
            if !value.is_empty() && !is_env_var_name(value) {
                return Err(RemoteHostError::SecretNotAnEnvName(
                    self.name.clone(),
                    field,
                ));
            }
        }
        self.validate_forwards()
    }

    /// Holds a distribution to the fields that mean something for it: a
    /// distribution reached without a network hop has no address, login, key or
    /// tunnel.
    fn validate_wsl(&self) -> Result<(), RemoteHostError> {
        if !valid_wsl_distro_name(&self.distro) {
            return Err(RemoteHostError::DistroInvalid(self.name.clone()));
        }
        let ssh_carried = !self.host.is_empty()
            || self.port != 0
            || !self.user.is_empty()
            || !self.identity_file.is_empty()
            || !self.passphrase_env.is_empty()
            || !self.password_env.is_empty()
            || !self.proxy_jump.is_empty()
            || self.use_ssh_config
            || !self.forwards.is_empty();
        if ssh_carried {
            return Err(RemoteHostError::SshFieldsOnWsl(self.name.clone()));
        }
        Ok(())
    }

    fn validate_forwards(&self) -> Result<(), RemoteHostError> {
        let mut seen: Vec<(String, String)> = Vec::new();
        for forward in &self.forwards {
            let kind = forward.r#type.trim().to_ascii_lowercase();
            if kind != "local" && kind != "remote" {
                return Err(RemoteHostError::ForwardType(self.name.clone()));
            }
            if forward.bind.trim().is_empty() || forward.target.trim().is_empty() {
                return Err(RemoteHostError::ForwardIncomplete(self.name.clone()));
            }
            let bind = match forward_address(&forward.bind, true) {
                Ok(bind) => bind,
                Err(reason) => {
                    return Err(RemoteHostError::ForwardBind(
                        self.name.clone(),
                        forward.bind.clone(),
                        reason,
                    ));
                }
            };
            forward_address(&forward.target, false).map_err(|reason| {
                RemoteHostError::ForwardTarget(self.name.clone(), forward.target.clone(), reason)
            })?;
            let key = (kind.clone(), bind);
            if seen.contains(&key) {
                return Err(RemoteHostError::DuplicateForward(
                    self.name.clone(),
                    kind,
                    forward.bind.clone(),
                ));
            }
            seen.push(key);
        }
        Ok(())
    }
}

/// The stored text of a secret field is the NAME of a variable. A value that
/// could only have come from a password prompt — a space, an assignment, an
/// expansion, a path — names nothing and is refused rather than stored.
fn is_env_var_name(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty()
        && !text.starts_with('-')
        && !text.contains([' ', '=', '$', '/', '\\', '@', ':'])
        && text
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Whether `name` is spelled the way a distribution is: one argument to
/// `wsl.exe -d`, never readable as an option.
pub fn valid_wsl_distro_name(name: &str) -> bool {
    matches!(name.len(), 1..=MAX_WSL_DISTRO_NAME)
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Normalizes one forward address (`host:port`, or a bare port on loopback).
fn forward_address(text: &str, bind: bool) -> Result<String, &'static str> {
    let text = text.trim();
    let text = if text.contains(':') {
        text.to_owned()
    } else {
        format!("127.0.0.1:{text}")
    };
    let Some((host, port)) = text.rsplit_once(':') else {
        return Err("port out of range");
    };
    if !bind && host.trim().is_empty() {
        return Err("host is required");
    }
    let Ok(port) = port.parse::<i64>() else {
        return Err("port out of range");
    };
    if !(0..=65535).contains(&port) || (!bind && port == 0) {
        return Err("port out of range");
    }
    Ok(format!("{host}:{port}"))
}

/// What `RemoteBook::upsert` did to the order of the book.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteUpsert {
    /// The name was new; the row went to the end.
    Appended,
    /// The name was there; the row took its place at its index.
    Replaced(usize),
}

impl RemoteBook {
    /// The row written down under `name`.
    pub fn find(&self, name: &str) -> Option<&RemoteHostEntry> {
        self.hosts.iter().find(|host| host.name == name)
    }

    /// Adds `entry`, or replaces the row with the same name where it stands.
    /// The folder fields are rewritten from one list on the way in, so a row
    /// never disagrees with itself about the default.
    pub fn upsert(&mut self, entry: RemoteHostEntry) -> Result<RemoteUpsert, RemoteHostError> {
        let list = entry.workspace_list();
        let entry = entry.with_workspace_list(list);
        entry.validate()?;
        if let Some(index) = self.hosts.iter().position(|host| host.name == entry.name) {
            self.hosts[index] = entry;
            return Ok(RemoteUpsert::Replaced(index));
        }
        self.hosts.push(entry);
        Ok(RemoteUpsert::Appended)
    }

    /// Deletes the named row, reporting whether it was present.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.hosts.len();
        self.hosts.retain(|host| host.name != name);
        self.hosts.len() != before
    }

    /// Puts the named row immediately before `before`, or last when `before` is
    /// empty: the order the sidebar lists machines in. Naming the neighbour
    /// rather than a step keeps the move right when some rows are hidden.
    pub fn place(&mut self, name: &str, before: &str) -> bool {
        let Some(from) = self.hosts.iter().position(|host| host.name == name) else {
            return false;
        };
        if name == before {
            return false;
        }
        let order: Vec<String> = self.hosts.iter().map(|host| host.name.clone()).collect();
        let moved = self.hosts.remove(from);
        let at = if before.is_empty() {
            self.hosts.len()
        } else {
            match self.hosts.iter().position(|host| host.name == before) {
                Some(index) => index,
                None => {
                    self.hosts.insert(from, moved);
                    return false;
                }
            }
        };
        self.hosts.insert(at, moved);
        !self
            .hosts
            .iter()
            .map(|host| host.name.as_str())
            .eq(order.iter().map(String::as_str))
    }

    /// Records `dir` among the folders worked on over there, keeping the row's
    /// default at the head. Reports whether the book changed.
    pub fn add_workspace(&mut self, name: &str, dir: &str) -> bool {
        let dir = dir.trim();
        let Some(entry) = self.find(name) else {
            return false;
        };
        if dir.is_empty() || entry.workspace_list().iter().any(|seen| seen == dir) {
            return false;
        }
        let list = entry.workspace_list();
        let updated = entry
            .clone()
            .with_workspace_list(list.into_iter().chain([dir.to_owned()]).collect());
        self.upsert(updated).is_ok()
    }

    /// Drops `dir` from the row. Nothing on the far machine is touched; dropping
    /// the head promotes the next one, because a list with no head is a machine
    /// that forgot where a bare connect lands.
    pub fn remove_workspace(&mut self, name: &str, dir: &str) -> bool {
        let dir = dir.trim();
        let Some(entry) = self.find(name) else {
            return false;
        };
        if dir.is_empty() {
            return false;
        }
        let list: Vec<String> = entry
            .workspace_list()
            .into_iter()
            .filter(|kept| kept != dir)
            .collect();
        if list.len() == entry.workspace_list().len() {
            return false;
        }
        self.upsert(entry.clone().with_workspace_list(list)).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RemoteBook, RemoteForwardEntry, RemoteHostEntry, RemoteHostError, RemoteUpsert,
        valid_wsl_distro_name,
    };
    use crate::model::Config;
    use crate::render_scope::{RenderScope, render_toml_for_scope};

    fn ssh_host(name: &str) -> RemoteHostEntry {
        RemoteHostEntry {
            name: name.to_owned(),
            host: format!("{name}.example.com"),
            ..RemoteHostEntry::default()
        }
    }

    fn wsl_host(name: &str, distro: &str) -> RemoteHostEntry {
        RemoteHostEntry {
            name: name.to_owned(),
            kind: "wsl".to_owned(),
            distro: distro.to_owned(),
            ..RemoteHostEntry::default()
        }
    }

    /// The section as the writer would have put it in the user's file, read back
    /// through the same decoder a cold start uses.
    fn reload(config: &Config) -> RemoteBook {
        let text = render_toml_for_scope(config, RenderScope::User, "");
        let document: toml::Value = text.parse().expect("rendered config parses");
        let section = document
            .get("remote")
            .cloned()
            .unwrap_or_else(|| toml::Value::Table(toml::Table::new()));
        section.try_into().expect("rendered [remote] decodes")
    }

    #[test]
    fn defaults_are_no_import_and_no_hosts() {
        let remote = RemoteBook::default();
        assert!(!remote.import_ssh_config);
        assert!(remote.hosts.is_empty());
    }

    #[test]
    fn hosts_and_forwards_decode_in_order() {
        let remote: RemoteBook = toml::from_str(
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

    #[test]
    fn an_empty_book_lists_nothing_and_writes_no_section() {
        let book = RemoteBook::default();
        assert_eq!(book.hosts.len(), 0);
        assert!(book.find("prod").is_none());
        let config = Config::default();
        let text = render_toml_for_scope(&config, RenderScope::User, "");
        assert!(
            !text.contains("[remote]"),
            "an untouched book must not appear in the file: {text}"
        );
    }

    #[test]
    fn a_saved_host_round_trips_through_the_file_and_reloads_equal() {
        let mut config = Config::default();
        let entry = RemoteHostEntry {
            name: "prod".to_owned(),
            kind: "ssh".to_owned(),
            host: "example.com".to_owned(),
            port: 2222,
            user: "deploy".to_owned(),
            identity_file: "/home/me/.ssh/id_ed25519".to_owned(),
            passphrase_env: "PROD_SSH_PASSPHRASE".to_owned(),
            proxy_jump: "bastion".to_owned(),
            workspace: "/srv/api".to_owned(),
            workspaces: vec!["/srv/worker".to_owned()],
            serve_install: "npm".to_owned(),
            provider: "remote".to_owned(),
            use_ssh_config: true,
            forwards: vec![RemoteForwardEntry {
                r#type: "local".to_owned(),
                bind: "127.0.0.1:8080".to_owned(),
                target: "localhost:80".to_owned(),
            }],
            ..RemoteHostEntry::default()
        };
        config.remote.upsert(entry.clone()).expect("accepted");
        let reloaded = reload(&config);
        assert_eq!(reloaded.hosts, vec![entry], "every field survives the file");
    }

    #[test]
    fn a_removed_host_is_gone_after_reload() {
        let mut config = Config::default();
        config
            .remote
            .upsert(ssh_host("keep"))
            .expect("first host accepted");
        config
            .remote
            .upsert(ssh_host("drop"))
            .expect("second host accepted");
        assert!(config.remote.remove("drop"));
        let reloaded = reload(&config);
        assert_eq!(
            reloaded
                .hosts
                .iter()
                .map(|h| h.name.as_str())
                .collect::<Vec<_>>(),
            vec!["keep"]
        );
        assert!(
            !config.remote.remove("drop"),
            "twice is not a second change"
        );
    }

    #[test]
    fn a_duplicate_name_replaces_in_place_rather_than_appending() {
        let mut book = RemoteBook::default();
        book.upsert(ssh_host("a")).expect("a accepted");
        book.upsert(ssh_host("b")).expect("b accepted");
        book.upsert(ssh_host("c")).expect("c accepted");
        let edited = RemoteHostEntry {
            port: 2200,
            ..ssh_host("b")
        };
        assert_eq!(
            book.upsert(edited).expect("edit accepted"),
            RemoteUpsert::Replaced(1)
        );
        assert_eq!(book.hosts.len(), 3);
        assert_eq!(book.hosts[1].name, "b");
        assert_eq!(book.hosts[1].port, 2200);
        assert_eq!(book.hosts[0].name, "a");
        assert_eq!(book.hosts[2].name, "c");
    }

    #[test]
    fn a_secret_field_holds_a_name_and_a_literal_is_refused() {
        let mut book = RemoteBook::default();
        let named = RemoteHostEntry {
            passphrase_env: "BOX_PASSPHRASE".to_owned(),
            password_env: "BOX_PASSWORD".to_owned(),
            ..ssh_host("box")
        };
        book.upsert(named.clone())
            .expect("an env var name is stored");
        assert_eq!(book.find("box").expect("row").password_env, "BOX_PASSWORD");

        for literal in ["hunter2 with a space", "p@ss=word", "$BOX_PASSWORD"] {
            let refusal = RemoteHostEntry {
                password_env: literal.to_owned(),
                ..ssh_host("box")
            }
            .validate()
            .expect_err("a literal is not a variable name");
            assert_eq!(
                refusal,
                RemoteHostError::SecretNotAnEnvName("box".to_owned(), "password_env")
            );
            // The bytes any log line would carry: the host and the field name,
            // never the rejected value.
            let shown = refusal.to_string();
            assert!(
                shown.contains("\"box\"") && shown.contains("password_env"),
                "the refusal must name the host and the field"
            );
            assert!(
                !shown.contains(literal),
                "the refusal carries the value itself"
            );
        }
    }

    #[test]
    fn the_schema_has_nowhere_to_put_a_password() {
        // The only credential-shaped keys a row can decode are the two env-var
        // names, so a hand-written file cannot carry a secret either: what is
        // not a field cannot be persisted, echoed back, or logged.
        let book: RemoteBook = toml::from_str(
            r#"
[[hosts]]
name = "box"
host = "box.example.com"
password = "hunter2"
passphrase = "opensesame"
private_key = "-----BEGIN OPENSSH PRIVATE KEY-----"
"#,
        )
        .expect("an entry with retired keys still decodes");
        assert_eq!(book.hosts[0].password_env, "");
        assert_eq!(book.hosts[0].passphrase_env, "");
        let config = Config {
            remote: book,
            ..Config::default()
        };
        let text = render_toml_for_scope(&config, RenderScope::User, "");
        for secret in ["hunter2", "opensesame", "BEGIN OPENSSH PRIVATE KEY"] {
            assert!(!text.contains(secret), "a literal reached the file: {text}");
        }
    }

    #[test]
    fn a_jump_chain_carries_addresses_and_never_a_credential() {
        let entry = RemoteHostEntry {
            proxy_jump: "root@bastion:2222, gateway ".to_owned(),
            password_env: "TARGET_PASSWORD".to_owned(),
            ..ssh_host("target")
        };
        let chain = entry.jump_chain();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].user, "root");
        assert_eq!(chain[0].host, "bastion");
        assert_eq!(chain[0].port, Some(2222));
        assert_eq!(chain[1].host, "gateway");
        assert_eq!(chain[1].port, None);
        assert_eq!(chain[1].label, "gateway");
        // The target's own secret names stay on the target row: a hop is resolved
        // by looking its name up in the book, and the hop type cannot hold one.
        let mut book = RemoteBook::default();
        book.upsert(entry.clone()).expect("target accepted");
        let bastion = RemoteHostEntry {
            password_env: String::new(),
            ..ssh_host("bastion")
        };
        book.upsert(bastion.clone()).expect("bastion accepted");
        let hop = book.find("bastion").expect("hop row");
        assert_eq!(hop.password_env, "");
        assert_ne!(hop.password_env, entry.password_env);
    }

    #[test]
    fn a_wsl_row_refuses_the_fields_an_ssh_entry_means() {
        let clean = wsl_host("wsl-main", "Ubuntu-24.04");
        clean.validate().expect("a bare distribution row is legal");
        let with_address = RemoteHostEntry {
            host: "somewhere.example".to_owned(),
            ..clean.clone()
        };
        assert_eq!(
            with_address.validate().expect_err("address on a distro"),
            RemoteHostError::SshFieldsOnWsl("wsl-main".to_owned())
        );
        for distro in ["", "-list", "Ubuntu 24", &"x".repeat(65), "ünix"] {
            let row = wsl_host("wsl-main", distro);
            assert!(
                !valid_wsl_distro_name(distro),
                "{distro:?} is not a distribution name"
            );
            assert_eq!(
                row.validate().expect_err("bad distro"),
                RemoteHostError::DistroInvalid("wsl-main".to_owned())
            );
        }
        assert_eq!(
            clean.provider_mode(),
            "remote",
            "a distribution never reads this machine's credentials"
        );
    }

    #[test]
    fn an_unknown_kind_is_named_not_read_as_ssh() {
        let row = RemoteHostEntry {
            name: "box".to_owned(),
            kind: "telnet".to_owned(),
            host: "box.example.com".to_owned(),
            ..RemoteHostEntry::default()
        };
        assert_eq!(
            row.validate().expect_err("bad kind"),
            RemoteHostError::KindUnsupported("box".to_owned())
        );
        assert_eq!(row.host_kind(), "telnet");
    }

    #[test]
    fn the_workspaces_pair_rewrites_from_one_list() {
        let entry = RemoteHostEntry {
            workspace: "/srv/api".to_owned(),
            workspaces: vec!["/srv/api".to_owned(), "/srv/worker".to_owned()],
            ..ssh_host("box")
        };
        assert_eq!(
            entry.workspace_list(),
            vec!["/srv/api".to_owned(), "/srv/worker".to_owned()]
        );
        let normalized = entry
            .clone()
            .with_workspace_list(vec!["/srv/worker".to_owned(), "/srv/api".to_owned()]);
        assert_eq!(normalized.workspace, "/srv/worker");
        assert_eq!(normalized.workspaces, vec!["/srv/api".to_owned()]);
        assert_eq!(normalized.default_workspace(), "/srv/worker");
        let empty = entry.with_workspace_list(Vec::new());
        assert_eq!(empty.workspace, "");
        assert!(empty.workspaces.is_empty());
    }

    #[test]
    fn adding_and_dropping_a_workspace_reports_whether_the_book_changed() {
        let mut book = RemoteBook::default();
        book.upsert(ssh_host("box")).expect("host accepted");
        assert!(book.add_workspace("box", "/srv/one"));
        assert!(
            !book.add_workspace("box", "  /srv/one  "),
            "a repeat writes nothing"
        );
        assert!(
            !book.add_workspace("missing", "/srv/two"),
            "no row, no change"
        );
        assert!(book.add_workspace("box", "/srv/two"));
        assert_eq!(book.find("box").expect("row").workspace, "/srv/one");
        assert!(book.remove_workspace("box", "/srv/one"));
        assert_eq!(
            book.find("box").expect("row").default_workspace(),
            "/srv/two",
            "dropping the head promotes the next"
        );
        assert!(!book.remove_workspace("box", "/srv/three"));
    }

    #[test]
    fn placing_a_host_names_its_neighbour_and_not_a_step() {
        let mut book = RemoteBook::default();
        for name in ["a", "b", "c"] {
            book.upsert(ssh_host(name)).expect("host accepted");
        }
        assert!(book.place("c", "a"));
        assert_eq!(names(&book), vec!["c", "a", "b"]);
        assert!(!book.place("c", "c"), "beside itself is no move");
        assert!(!book.place("missing", "a"));
        assert!(
            !book.place("c", "missing"),
            "an unknown neighbour is refused"
        );
        assert_eq!(names(&book), vec!["c", "a", "b"]);
        assert!(book.place("c", ""));
        assert_eq!(names(&book), vec!["a", "b", "c"]);
    }

    fn names(book: &RemoteBook) -> Vec<&str> {
        book.hosts.iter().map(|h| h.name.as_str()).collect()
    }

    #[test]
    fn a_target_spells_the_machine_the_way_a_person_types_it() {
        let plain = ssh_host("box");
        assert_eq!(plain.target(), "box.example.com");
        let login = RemoteHostEntry {
            user: "deploy".to_owned(),
            port: 22,
            ..plain.clone()
        };
        assert_eq!(login.target(), "deploy@box.example.com");
        let odd = RemoteHostEntry {
            port: 2222,
            ..login
        };
        assert_eq!(odd.target(), "deploy@box.example.com:2222");
        assert_eq!(odd.port_or_default(), 2222);
        assert_eq!(plain.port_or_default(), 22);
        assert_eq!(wsl_host("wsl-main", "Ubuntu").target(), "wsl:Ubuntu");
    }

    #[test]
    fn a_forward_is_an_address_pair_or_nothing() {
        let forward = |kind: &str, bind: &str, target: &str| RemoteForwardEntry {
            r#type: kind.to_owned(),
            bind: bind.to_owned(),
            target: target.to_owned(),
        };
        let bad = RemoteHostEntry {
            forwards: vec![forward("socks", "127.0.0.1:1080", "localhost:80")],
            ..ssh_host("box")
        };
        assert_eq!(
            bad.validate().expect_err("bad type"),
            RemoteHostError::ForwardType("box".to_owned())
        );
        let half = RemoteHostEntry {
            forwards: vec![forward("local", "127.0.0.1:1080", "")],
            ..ssh_host("box")
        };
        assert_eq!(
            half.validate().expect_err("missing target"),
            RemoteHostError::ForwardIncomplete("box".to_owned())
        );
        let dup = RemoteHostEntry {
            forwards: vec![
                forward("local", "1080", "localhost:80"),
                forward("local", "127.0.0.1:1080", "localhost:81"),
            ],
            ..ssh_host("box")
        };
        assert_eq!(
            dup.validate().expect_err("same bind twice"),
            RemoteHostError::DuplicateForward(
                "box".to_owned(),
                "local".to_owned(),
                "127.0.0.1:1080".to_owned()
            )
        );
        let portless = RemoteHostEntry {
            forwards: vec![forward("remote", "1080", ":80")],
            ..ssh_host("box")
        };
        assert_eq!(
            portless.validate().expect_err("a target needs a host"),
            RemoteHostError::ForwardTarget("box".to_owned(), ":80".to_owned(), "host is required")
        );
        let both_kinds = RemoteHostEntry {
            forwards: vec![
                forward("local", "1080", "localhost:80"),
                forward("remote", "1080", "localhost:81"),
            ],
            ..ssh_host("box")
        };
        both_kinds
            .validate()
            .expect("the same bind under two kinds is two forwards");
    }

    #[test]
    fn serve_install_modes_are_a_closed_set() {
        for mode in ["auto", "npm", "upload", "never", ""] {
            let row = RemoteHostEntry {
                serve_install: mode.to_owned(),
                ..ssh_host("box")
            };
            // The panic names the mode, never the refusal: CodeQL's
            // cleartext-logging rule reads the Secret-named refusal variant
            // as secret bytes reaching a log.
            row.validate()
                .unwrap_or_else(|_| panic!("{mode:?} is legal but the book refused it"));
            assert_eq!(
                row.serve_install_mode(),
                if mode.is_empty() { "auto" } else { mode }
            );
        }
        let row = RemoteHostEntry {
            serve_install: "scp".to_owned(),
            ..ssh_host("box")
        };
        assert_eq!(
            row.validate().expect_err("bad mode"),
            RemoteHostError::ServeInstallMode("box".to_owned())
        );
    }
}
