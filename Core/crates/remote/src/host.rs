//! Dial-target resolution (host.go): the book entry layered over ssh_config
//! over defaults, plus the jump-chain walk.
//!
//! Precedence is the reference's: an explicit book value wins, unset fields
//! fall through to `~/.ssh/config` only when the entry sets `use_ssh_config`,
//! and what still has no value takes the default. The persisted `host` field is
//! always the ssh_config lookup key — `name` is a user-facing label and must
//! never redirect an older saved Host alias.

use reasonix_config::remote::{RemoteBook, RemoteForwardEntry, RemoteHostEntry};

use crate::error::{ResolveError, TargetError};
use crate::sshconfig::SshConfigSource;
use crate::target::{ParsedTarget, join_host_port, parse_target};

/// A fully resolved dial target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedHost {
    /// The book entry name, or the raw target for an ad-hoc dial.
    pub name: String,
    /// The network address to dial.
    pub host_name: String,
    pub port: u16,
    pub user: String,
    /// The explicit key path; empty means agent or default identities.
    pub identity_file: String,
    /// The ordered effective ssh_config identities.
    pub identity_files: Vec<String>,
    /// ssh_config explicitly suppresses the default identity files.
    pub identity_file_none: bool,
    /// ssh_config IdentitiesOnly: never offer unrelated agent keys.
    pub identities_only: bool,
    /// Credential env var NAME for the key passphrase; never a value.
    pub passphrase_env: String,
    /// Credential env var NAME for password auth; never a value.
    pub password_env: String,
    /// The jump chain in dial order.
    pub proxy_jump: Vec<String>,
    /// The default remote workspace directory.
    pub workspace: String,
    /// auto|npm|upload|never.
    pub serve_install: String,
    pub forwards: Vec<RemoteForwardEntry>,
}

impl ResolvedHost {
    /// The `host:port` dial string, bracketing an IPv6 literal.
    pub fn addr(&self) -> String {
        join_host_port(&self.host_name, self.port)
    }

    /// The display form `user@host:port`, the port only when not 22.
    pub fn label(&self) -> String {
        let mut label = self.host_name.clone();
        if !self.user.is_empty() {
            label = format!("{}@{label}", self.user);
        }
        if self.port != 0 && self.port != 22 {
            label = format!("{label}:{}", self.port);
        }
        label
    }
}

/// Resolves a configured host name or an ad-hoc `[user@]host[:port]` target.
pub fn resolve_host(
    book: &RemoteBook,
    name_or_target: &str,
    ssh_cfg: Option<&SshConfigSource>,
) -> Result<ResolvedHost, ResolveError> {
    if let Some(entry) = book.find(name_or_target) {
        return resolve_entry(entry, ssh_cfg);
    }
    let parsed = parse_target(name_or_target)?;
    let lookup_key = parsed.host.clone();
    let mut resolved = ResolvedHost {
        name: name_or_target.to_owned(),
        host_name: parsed.host,
        port: parsed.port,
        user: parsed.user,
        ..ResolvedHost::default()
    };
    apply_ssh_config(&mut resolved, &lookup_key, ssh_cfg)?;
    apply_host_defaults(&mut resolved);
    Ok(resolved)
}

/// Resolves every ProxyJump token through the same book and ssh_config layers
/// as the final target. A hop's own `proxy_jump` is cleared: the caller's chain
/// is already the complete left-to-right route, and expanding nested chains
/// would make ordering and credential ownership ambiguous.
pub fn resolve_jump_hosts(
    book: &RemoteBook,
    chain: &[String],
    ssh_cfg: Option<&SshConfigSource>,
) -> Result<Vec<ResolvedHost>, ResolveError> {
    let mut out = Vec::with_capacity(chain.len());
    for (index, raw) in chain.iter().enumerate() {
        let hop = resolve_host(book, raw, ssh_cfg).map_err(|source| ResolveError::Jump {
            index: index + 1,
            label: raw.clone(),
            source: Box::new(source),
        })?;
        out.push(ResolvedHost {
            proxy_jump: Vec::new(),
            ..hop
        });
    }
    Ok(out)
}

/// Layers a book entry into a dial target.
pub fn resolve_entry(
    entry: &RemoteHostEntry,
    ssh_cfg: Option<&SshConfigSource>,
) -> Result<ResolvedHost, ResolveError> {
    let kind = entry.host_kind();
    if kind != reasonix_config::remote::REMOTE_KIND_SSH {
        return Err(ResolveError::NotSshHost {
            name: entry.name.clone(),
            kind,
        });
    }
    let mut resolved = ResolvedHost {
        name: entry.name.clone(),
        host_name: entry.host.trim().to_owned(),
        // 0 keeps "unset" distinguishable from 22 so ssh_config can answer;
        // apply_host_defaults supplies the reference's default later.
        port: if entry.port > 0 && entry.port <= i64::from(u16::MAX) {
            entry.port as u16
        } else {
            0
        },
        user: entry.user.trim().to_owned(),
        identity_file: entry.identity_file.trim().to_owned(),
        passphrase_env: entry.passphrase_env.trim().to_owned(),
        password_env: entry.password_env.trim().to_owned(),
        workspace: entry.workspace.trim().to_owned(),
        serve_install: entry.serve_install_mode(),
        forwards: entry.forwards.clone(),
        ..ResolvedHost::default()
    };
    let chain = entry
        .proxy_jump
        .split(',')
        .map(str::trim)
        .filter(|hop| !hop.is_empty() && !hop.eq_ignore_ascii_case("none"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    resolved.proxy_jump = chain;
    if entry.use_ssh_config {
        let lookup_key = resolved.host_name.clone();
        apply_ssh_config(&mut resolved, &lookup_key, ssh_cfg)?;
    }
    apply_host_defaults(&mut resolved);
    if resolved.host_name.is_empty() {
        return Err(ResolveError::EmptyAfterResolution {
            name: entry.name.clone(),
        });
    }
    Ok(resolved)
}

/// Fills unset fields from ssh_config for `alias`.
fn apply_ssh_config(
    resolved: &mut ResolvedHost,
    alias: &str,
    ssh_cfg: Option<&SshConfigSource>,
) -> Result<(), ResolveError> {
    let Some(ssh_cfg) = ssh_cfg else {
        return Ok(());
    };
    if alias.is_empty() {
        return Ok(());
    }
    let effective = ssh_cfg.effective_with_error(alias)?;
    if !effective.host_name.is_empty() && effective.host_name != alias {
        // An explicit book host that matched an alias keeps the alias only as
        // the lookup key; the network target comes from ssh_config.
        resolved.host_name = effective.host_name;
    }
    if resolved.port == 0 {
        resolved.port = effective.port;
    }
    if resolved.user.is_empty() {
        resolved.user = effective.user;
    }
    if resolved.identity_file.is_empty() {
        resolved.identity_files = effective.identity_files.clone();
        resolved.identity_file_none = effective.identity_file_none;
        if let Some(first) = resolved.identity_files.first() {
            resolved.identity_file = first.clone();
        }
    } else if resolved.identity_files.is_empty() {
        resolved.identity_files = vec![resolved.identity_file.clone()];
        resolved.identity_file_none = false;
    }
    if resolved.proxy_jump.is_empty() && !effective.proxy_jump.is_empty() {
        resolved.proxy_jump = effective
            .proxy_jump
            .split(',')
            .map(str::trim)
            .filter(|hop| !hop.is_empty() && !hop.eq_ignore_ascii_case("none"))
            .map(str::to_owned)
            .collect();
    }
    resolved.identities_only = effective.identities_only;
    Ok(())
}

/// What still has no value takes the reference's defaults: port 22, the OS
/// login, install strategy auto.
fn apply_host_defaults(resolved: &mut ResolvedHost) {
    if resolved.port == 0 {
        resolved.port = 22;
    }
    if resolved.user.is_empty() {
        resolved.user = os_user();
    }
    if resolved.serve_install.is_empty() {
        resolved.serve_install = "auto".to_owned();
    }
}

/// The current OS login, read the way Go's `user.Current` falls back to `USER`.
fn os_user() -> String {
    #[cfg(windows)]
    {
        use std::path::PathBuf;
        std::env::var_os("USERPROFILE")
            .and_then(|home| {
                PathBuf::from(home)
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
            })
            .filter(|name| !name.is_empty())
            .or_else(|| std::env::var("USERNAME").ok())
            .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        std::env::var("USER").unwrap_or_default()
    }
}

/// The hops a dial walks, outermost first: the jump chain, then the target.
pub fn dial_order(
    book: &RemoteBook,
    host: &ResolvedHost,
    ssh_cfg: Option<&SshConfigSource>,
) -> Result<Vec<ResolvedHost>, ResolveError> {
    let mut hops = resolve_jump_hosts(book, &host.proxy_jump, ssh_cfg)?;
    hops.push(host.clone());
    Ok(hops)
}

/// Re-exports the parsed ad-hoc target for callers that need the pieces.
pub fn parse_adhoc_target(text: &str) -> Result<ParsedTarget, TargetError> {
    parse_target(text)
}

#[cfg(test)]
mod tests {
    use super::{ResolvedHost, dial_order, resolve_host, resolve_jump_hosts};
    use crate::error::{ResolveError, ResolverError};
    use crate::sshconfig::SshConfigSource;
    use reasonix_config::model::Config;
    use reasonix_config::remote::{RemoteBook, RemoteHostEntry};
    use std::sync::Arc;

    struct StubResolver {
        output: &'static str,
        error: Option<ResolverError>,
    }

    impl crate::sshconfig::EffectiveResolver for StubResolver {
        fn resolve(&self, _path: &str, _alias: &str) -> Result<Vec<u8>, ResolverError> {
            match &self.error {
                Some(error) => Err(error.clone()),
                None => Ok(self.output.as_bytes().to_vec()),
            }
        }
    }

    const SAMPLE: &str = r#"
Host gpu
    HostName 203.0.113.9
    User dev
    Port 2222
    IdentityFile ~/.ssh/gpu_ed25519

Host bastion-*
    User jump

Host viajump
    HostName 10.1.1.1
    ProxyJump bastion-1

Match host somehost
    User shouldbeignored
"#;

    fn sample_source() -> SshConfigSource {
        let temp = std::env::temp_dir().join(format!(
            "reasonix-remote-host-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&temp).expect("temp dir");
        let path = temp.join("config");
        std::fs::write(&path, SAMPLE).expect("sample written");
        crate::sshconfig::load_ssh_config(&path).with_resolver(None)
    }

    fn book_with(entry: RemoteHostEntry) -> RemoteBook {
        let mut book = RemoteBook::default();
        book.upsert(entry).expect("entry accepted");
        book
    }

    fn entry(name: &str, host: &str) -> RemoteHostEntry {
        RemoteHostEntry {
            name: name.to_owned(),
            host: host.to_owned(),
            ..RemoteHostEntry::default()
        }
    }

    #[test]
    fn an_explicit_field_wins_and_unset_fields_fall_to_ssh_config() {
        let source = sample_source();
        let mut config = Config::default();
        config
            .remote
            .upsert(RemoteHostEntry {
                user: "override".to_owned(),
                use_ssh_config: true,
                ..entry("gpu", "gpu")
            })
            .expect("saved");
        let host = resolve_host(&config.remote, "gpu", Some(&source)).expect("resolved");
        assert_eq!(host.host_name, "203.0.113.9", "hostname from ssh_config");
        assert_eq!(host.user, "override", "explicit TOML user wins");
        assert_eq!(host.port, 2222, "port from ssh_config");
    }

    #[test]
    fn the_persisted_host_stays_the_ssh_config_lookup_key() {
        let source = sample_source();
        // A legacy import keeps its resolved snapshot.
        let legacy = book_with(RemoteHostEntry {
            user: "legacy-user".to_owned(),
            port: 2201,
            identity_file: "/legacy/id".to_owned(),
            use_ssh_config: true,
            ..entry("gpu", "203.0.113.9")
        });
        let host = resolve_host(&legacy, "gpu", Some(&source)).expect("resolved");
        assert_eq!(host.host_name, "203.0.113.9");
        assert_eq!(host.user, "legacy-user");
        assert_eq!(host.port, 2201);
        assert_eq!(host.identity_file, "/legacy/id");

        // A display label does not replace the saved lookup key.
        let labelled = book_with(RemoteHostEntry {
            use_ssh_config: true,
            ..entry("my-gpu-label", "gpu")
        });
        let host = resolve_host(&labelled, "my-gpu-label", Some(&source)).expect("resolved");
        assert_eq!(host.host_name, "203.0.113.9");
        assert_eq!(host.user, "dev");

        // A display label collision cannot redirect the saved alias.
        let colliding = book_with(RemoteHostEntry {
            use_ssh_config: true,
            ..entry("gpu", "viajump")
        });
        let host = resolve_host(&colliding, "gpu", Some(&source)).expect("resolved");
        assert_eq!(host.host_name, "10.1.1.1");
        assert_eq!(host.proxy_jump, vec!["bastion-1".to_owned()]);
    }

    #[test]
    fn a_use_ssh_config_entry_keeps_explicit_fields_when_the_alias_is_unknown() {
        let source = sample_source();
        let saved = book_with(RemoteHostEntry {
            user: "ops".to_owned(),
            port: 2202,
            identity_file: "/keys/id".to_owned(),
            use_ssh_config: true,
            ..entry("box", "10.0.0.9")
        });
        let host = resolve_host(&saved, "box", Some(&source)).expect("resolved");
        assert_eq!(host.host_name, "10.0.0.9");
        assert_eq!(host.user, "ops");
        assert_eq!(host.port, 2202);
        assert_eq!(host.identity_files, vec!["/keys/id".to_owned()]);
        assert_eq!(host.identity_file, "/keys/id");
    }

    #[test]
    fn a_jump_hop_is_resolved_through_the_same_layers_and_loses_its_own_chain() {
        let source = sample_source();
        let config = Config::default();
        let hops = resolve_jump_hosts(&config.remote, &["bastion-1".to_owned()], Some(&source))
            .expect("resolved");
        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].host_name, "bastion-1");
        assert_eq!(hops[0].user, "jump");
        assert!(
            hops[0].proxy_jump.is_empty(),
            "nested chains are not expanded"
        );
    }

    #[test]
    fn a_configured_hop_keeps_its_credential_names_and_clears_nested_chains() {
        let source = sample_source();
        let mut config = Config::default();
        config
            .remote
            .upsert(RemoteHostEntry {
                password_env: "SECOND_PASSWORD".to_owned(),
                proxy_jump: "ignored-nested-hop".to_owned(),
                ..entry("second", "10.0.0.9")
            })
            .expect("saved");
        let hops = resolve_jump_hosts(
            &config.remote,
            &["bastion-1".to_owned(), "second".to_owned()],
            Some(&source),
        )
        .expect("resolved");
        assert_eq!(hops[0].user, "jump");
        assert_eq!(hops[1].password_env, "SECOND_PASSWORD");
        assert!(hops[1].proxy_jump.is_empty());
    }

    #[test]
    fn the_dial_order_walks_the_chain_then_the_target() {
        let source = sample_source();
        let mut config = Config::default();
        config
            .remote
            .upsert(RemoteHostEntry {
                use_ssh_config: true,
                ..entry("target", "viajump")
            })
            .expect("saved");
        let host = resolve_host(&config.remote, "target", Some(&source)).expect("resolved");
        assert_eq!(host.proxy_jump, vec!["bastion-1".to_owned()]);
        let order = dial_order(&config.remote, &host, Some(&source)).expect("order");
        assert_eq!(order.len(), 2);
        assert_eq!(order[0].host_name, "bastion-1");
        assert_eq!(order[1].host_name, "10.1.1.1");
    }

    #[test]
    fn a_wsl_or_unknown_kind_never_resolves_to_an_ssh_target() {
        let mut book = RemoteBook::default();
        book.upsert(RemoteHostEntry {
            kind: "wsl".to_owned(),
            distro: "Ubuntu".to_owned(),
            ..entry("wsl-main", "")
        })
        .expect("saved");
        let error = resolve_host(&book, "wsl-main", None).expect_err("not an ssh host");
        assert_eq!(
            error,
            ResolveError::NotSshHost {
                name: "wsl-main".to_owned(),
                kind: "wsl".to_owned()
            }
        );
    }

    #[test]
    fn a_resolver_failure_fails_the_whole_resolution() {
        let source = sample_source();
        let failing = source.with_resolver(Some(Arc::new(StubResolver {
            output: "",
            error: Some(ResolverError::Failed {
                alias: "gpu".into(),
                message: "deadline".into(),
            }),
        })));
        let mut config = Config::default();
        config
            .remote
            .upsert(RemoteHostEntry {
                use_ssh_config: true,
                ..entry("gpu", "gpu")
            })
            .expect("saved");
        let error = resolve_host(&config.remote, "gpu", Some(&failing))
            .expect_err("resolver failure propagates");
        assert!(matches!(error, ResolveError::SshConfig(_)), "{error}");
    }

    #[test]
    fn an_adhoc_target_takes_the_defaults_and_the_alias_layers() {
        let source = sample_source();
        let host =
            resolve_host(&RemoteBook::default(), "ops@10.0.0.9:2202", None).expect("resolved");
        assert_eq!(host.host_name, "10.0.0.9");
        assert_eq!(host.port, 2202);
        assert_eq!(host.user, "ops");
        assert_eq!(host.serve_install, "auto");

        let aliased = resolve_host(&RemoteBook::default(), "gpu", Some(&source))
            .expect("adhoc alias resolves");
        assert_eq!(aliased.host_name, "203.0.113.9");
        assert_eq!(aliased.user, "dev");
    }

    #[test]
    fn addr_and_label_spell_the_machine() {
        let mut host = ResolvedHost {
            host_name: "example.test".to_owned(),
            port: 22,
            user: "dev".to_owned(),
            ..ResolvedHost::default()
        };
        assert_eq!(host.addr(), "example.test:22");
        assert_eq!(host.label(), "dev@example.test");
        host.port = 2222;
        assert_eq!(host.label(), "dev@example.test:2222");
        host.host_name = "2001:db8::1".to_owned();
        assert_eq!(host.addr(), "[2001:db8::1]:2222");
    }

    #[test]
    fn a_userless_target_takes_the_os_login() {
        let host = resolve_host(&RemoteBook::default(), "10.0.0.9", None).expect("resolved");
        assert_eq!(host.port, 22);
        assert!(!host.user.is_empty(), "an OS login is the default user");
    }
}
