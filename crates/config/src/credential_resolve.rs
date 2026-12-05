//! Root-load credential resolution for provider entries.
//!
//! Parity target: `internal/contract/config/credentials.go`
//! (`resolveProviderCredentialsForRoot`:199, `resolveProviderCredentialWithResolver`:209)
//! and `load.go:213` (`resolveProviderCredentialsForRoot` called after the
//! expansion env is mounted).
//!
//! A resolver is scoped to one caller-owned config view and resolves each
//! `api_key_env` through Reasonix's global credential store first
//! (`ResolveGlobalFirst`). The reference's global-first lookup reads the global
//! credentials `.env` file; the platform keychain half is a seam the workspace
//! still supplies no real OS backend for, so it stays an explicit residual
//! (see `legacy_keyring::KeyringProbe`), never a reported success.

use std::path::{Path, PathBuf};

use crate::credential_source::{
    CredentialResolution, CredentialSource, CredentialSourceKind, credential_source_candidates,
    env_file_value, shadowed_credential_sources,
};
use crate::model::Config;
use crate::roots::{RootEnv, RootId};

/// Repeatedly resolves credential slots for one config build. The candidate
/// stores are computed once at construction so multiple provider entries
/// sharing an `api_key_env` read a consistent precedence.
#[derive(Debug, Clone)]
pub struct CredentialResolver {
    /// Reasonix global credentials store path, when one is bound.
    store: Option<PathBuf>,
    /// All candidate stores in the reference order.
    candidates: Vec<CredentialSource>,
}

impl CredentialResolver {
    /// Builds a resolver bound to the given global store and workspace root.
    /// `home_env` is the home `.env` directory (no file name), mirrored by the
    /// reference's `credentialSourceCandidates`.
    pub fn new(store: Option<PathBuf>, root: &Path, home_env: Option<&Path>) -> Self {
        let candidates =
            credential_source_candidates(root, store.as_deref().unwrap_or(Path::new("")), home_env);
        Self { store, candidates }
    }

    /// Builds the resolver bound to a root's global credentials store. The
    /// root workspace supplies the project `.env` candidate; an empty root
    /// resolves through the store only.
    pub fn for_root(binding: &RootEnv) -> Self {
        let store = binding.user_credentials_path();
        let store = if store.as_os_str().is_empty() {
            None
        } else {
            Some(store)
        };
        let root = binding.auto_workspace_dir();
        let home_env = binding.dir(RootId::Home);
        let home_env = if home_env.as_os_str().is_empty() {
            None
        } else {
            Some(home_env)
        };
        Self::new(store, &root, home_env.as_deref())
    }

    /// Resolves `key` from the global credential store only
    /// (`ResolveGlobalFirst`, credentials.go:96). A missing or empty value
    /// yields an unset resolution; the project `.env` and process environment
    /// are not consulted on this path.
    pub fn resolve_global_first(&self, key: &str) -> CredentialResolution {
        let key = key.trim();
        if key.is_empty() {
            return CredentialResolution::unset(key);
        }
        let Some(store) = self.store.as_deref() else {
            return CredentialResolution::unset(key);
        };
        let Some(value) = env_file_value(store, key) else {
            return CredentialResolution::unset(key);
        };
        if value.trim().is_empty() {
            return CredentialResolution::unset(key);
        }
        let source = CredentialSource {
            kind: CredentialSourceKind::Credentials,
            path: Some(store.to_path_buf()),
        };
        let shadowed = shadowed_credential_sources(&self.candidates, key, &value, Some(&source));
        CredentialResolution {
            name: key.to_owned(),
            set: true,
            value,
            source: Some(source),
            shadowed,
        }
    }
}

/// Resolves every provider entry's credential against the resolver and writes
/// the result back onto the entries (credentials.go:199-207, load.go:213).
///
/// The order is fixed: the resolver's resolution for one `api_key_env` is the
/// direct input to that entry's `resolved_api_key` / `resolved_source`; an
/// entry declaring no `api_key_env` is cleared rather than left holding a
/// stale value from a prior build.
pub fn resolve_provider_credentials(cfg: &mut Config, resolver: &CredentialResolver) {
    for entry in &mut cfg.providers {
        let key = entry.api_key_env.trim();
        if key.is_empty() {
            entry.resolved_api_key.clear();
            entry.resolved_source = None;
            continue;
        }
        let resolution = resolver.resolve_global_first(key);
        if !resolution.set || resolution.value.is_empty() {
            entry.resolved_api_key.clear();
            entry.resolved_source = None;
            continue;
        }
        entry.resolved_api_key = resolution.value;
        entry.resolved_source = resolution.source;
    }
}

/// Builds the root-bound resolver and resolves every provider entry against it
/// (load.go:213: the resolver is constructed once per boot, after the layered
/// config load, before any provider launches).
pub fn resolve_root_provider_credentials(binding: &RootEnv, cfg: &mut Config) {
    let resolver = CredentialResolver::for_root(binding);
    resolve_provider_credentials(cfg, &resolver);
}

#[cfg(test)]
mod tests {
    use super::{CredentialResolver, resolve_provider_credentials};
    use crate::credential_source::CredentialSourceKind;
    use crate::model::Config;
    use crate::provider::ProviderEntry;
    use crate::roots::RootEnv;
    use std::path::PathBuf;

    fn provider(name: &str, api_key_env: &str) -> ProviderEntry {
        ProviderEntry {
            name: name.to_owned(),
            kind: "openai".to_owned(),
            base_url: "https://relay.example.com/v1".to_owned(),
            api_key_env: api_key_env.to_owned(),
            ..ProviderEntry::default()
        }
    }

    #[test]
    fn the_root_bound_resolver_reads_the_home_credentials_store() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".env"), "RELAY_KEY=from-home-store\n").unwrap();
        let binding = RootEnv::for_home(&dir.path().to_string_lossy());

        let resolver = CredentialResolver::for_root(&binding);
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![provider("relay", "RELAY_KEY")];

        resolve_provider_credentials(&mut cfg, &resolver);

        assert_eq!(cfg.providers[0].resolved_api_key, "from-home-store");
        let source = cfg.providers[0]
            .resolved_source
            .as_ref()
            .expect("source tagged");
        assert_eq!(source.kind, CredentialSourceKind::Credentials);
    }

    #[test]
    fn store_value_reaches_the_entry_through_the_resolver() {
        // Order pin: the resolver's resolution is the write-back input. A store
        // value must land on `resolved_api_key` tagged with the credentials
        // source, and a second provider sharing the same env reads it too.
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("credentials");
        std::fs::write(&store, "RELAY_KEY=from-global-store\n").unwrap();

        let resolver = CredentialResolver::new(Some(store.clone()), dir.path(), None);
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![
            provider("relay-a", "RELAY_KEY"),
            provider("relay-b", "RELAY_KEY"),
        ];

        resolve_provider_credentials(&mut cfg, &resolver);

        for entry in &cfg.providers {
            assert_eq!(entry.resolved_api_key, "from-global-store");
            let source = entry.resolved_source.as_ref().expect("source tagged");
            assert_eq!(source.kind, CredentialSourceKind::Credentials);
            assert_eq!(source.path, Some(store.clone()));
        }
    }

    #[test]
    fn an_entry_without_an_env_is_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("credentials");
        std::fs::write(&store, "RELAY_KEY=secret\n").unwrap();
        let resolver = CredentialResolver::new(Some(store), dir.path(), None);

        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![provider("local", "")];
        resolve_provider_credentials(&mut cfg, &resolver);

        let entry = &cfg.providers[0];
        assert!(entry.resolved_api_key.is_empty());
        assert!(entry.resolved_source.is_none());
    }

    #[test]
    fn an_unresolved_env_leaves_the_entry_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("credentials");
        std::fs::write(&store, "OTHER=present\n").unwrap();
        let resolver = CredentialResolver::new(Some(store), dir.path(), None);

        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![provider("relay", "RELAY_KEY")];
        resolve_provider_credentials(&mut cfg, &resolver);

        let entry = &cfg.providers[0];
        assert!(entry.resolved_api_key.is_empty());
        assert!(entry.resolved_source.is_none());
    }

    #[test]
    fn project_env_does_not_populate_the_global_first_resolution() {
        // Isolation: GlobalFirst reads the global store only. A workspace `.env`
        // holding the same key must not leak into `resolved_api_key`, and a
        // differing project value is reported as shadowed only when the store
        // itself held the active value.
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("credentials");
        std::fs::write(&store, "RELAY_KEY=from-store\n").unwrap();
        std::fs::write(dir.path().join(".env"), "RELAY_KEY=from-project\n").unwrap();

        let resolver = CredentialResolver::new(Some(store), dir.path(), None);
        let resolution = resolver.resolve_global_first("RELAY_KEY");
        assert!(resolution.set);
        assert_eq!(resolution.value, "from-store");
        // The project `.env` holds a different value and is shadowed.
        assert_eq!(resolution.shadowed.len(), 1);
        assert_eq!(
            resolution.shadowed[0].kind,
            CredentialSourceKind::ProjectEnv
        );

        // A store that holds nothing: project `.env` alone must not resolve.
        let empty_store = dir.path().join("empty-credentials");
        std::fs::write(&empty_store, "\n").unwrap();
        let resolver = CredentialResolver::new(Some(empty_store), dir.path(), None);
        let missing = resolver.resolve_global_first("RELAY_KEY");
        assert!(!missing.set);
        assert!(missing.value.is_empty());
    }

    #[test]
    fn an_empty_key_resolves_unset() {
        let resolver = CredentialResolver::new(None::<PathBuf>, PathBuf::new().as_path(), None);
        assert!(!resolver.resolve_global_first("").set);
        assert!(!resolver.resolve_global_first("   ").set);
    }
}
