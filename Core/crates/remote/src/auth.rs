//! Credential resolution for one dial: stored resolvers, the one-shot secret
//! prompt, and the in-memory cache that lets reconnects stay silent. The
//! target's resolvers never reach a jump host through `hop_auth_for`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::error::AuthError;

/// Which interactive secret is being requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    Passphrase,
    Password,
}

impl SecretKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SecretKind::Passphrase => "passphrase",
            SecretKind::Password => "password",
        }
    }
}

impl std::fmt::Display for SecretKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Obtains a one-shot credential without persisting or publishing it. Called
/// on the first connect only; reconnects read the in-memory cache.
pub trait SecretPrompt: Send + Sync {
    fn prompt(&self, kind: SecretKind, host: &str, identity_file: &str) -> Result<String, String>;
}

/// Reads an already-resolved credential-store value ("" when none is set).
pub type SecretResolver = Arc<dyn Fn() -> Result<String, String> + Send + Sync>;

#[derive(Default)]
struct SecretCache {
    passphrases: HashMap<String, String>,
    password: Option<String>,
}

/// Supplies credential resolution for a dial. Clone shares one cache, so a
/// reconnect never prompts twice for the same secret.
#[derive(Clone, Default)]
pub struct AuthOptions {
    passphrase: Option<SecretResolver>,
    password: Option<SecretResolver>,
    secret_prompt: Option<Arc<dyn SecretPrompt>>,
    disable_agent: bool,
    cache: Arc<Mutex<SecretCache>>,
}

impl std::fmt::Debug for AuthOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthOptions")
            .field("passphrase", &self.passphrase.is_some())
            .field("password", &self.password.is_some())
            .field("secret_prompt", &self.secret_prompt.is_some())
            .field("disable_agent", &self.disable_agent)
            .finish_non_exhaustive()
    }
}

impl AuthOptions {
    pub fn with_passphrase(mut self, resolver: SecretResolver) -> Self {
        self.passphrase = Some(resolver);
        self
    }

    pub fn with_password(mut self, resolver: SecretResolver) -> Self {
        self.password = Some(resolver);
        self
    }

    pub fn with_secret_prompt(mut self, prompt: Arc<dyn SecretPrompt>) -> Self {
        self.secret_prompt = Some(prompt);
        self
    }

    pub fn with_disable_agent(mut self, disable_agent: bool) -> Self {
        self.disable_agent = disable_agent;
        self
    }

    pub fn disable_agent(&self) -> bool {
        self.disable_agent
    }

    pub(crate) fn password_resolver(&self) -> Option<&SecretResolver> {
        self.password.as_ref()
    }

    /// Test-only view used by the dial invariant test; the lib target has no
    /// caller for it.
    #[cfg(test)]
    pub(crate) fn passphrase_resolver(&self) -> Option<&SecretResolver> {
        self.passphrase.as_ref()
    }

    pub(crate) fn secret_prompt(&self) -> Option<&Arc<dyn SecretPrompt>> {
        self.secret_prompt.as_ref()
    }

    /// The auth for a jump host. The target's Password and Passphrase
    /// resolvers never cross this call, so a jump host is never authenticated
    /// with the target's stored credentials, and each hop owns a fresh cache
    /// so one hop's typed secret is never reused for another.
    pub fn hop_auth_for(&self) -> Self {
        Self {
            passphrase: None,
            password: None,
            secret_prompt: self.secret_prompt.clone(),
            disable_agent: self.disable_agent,
            cache: Arc::new(Mutex::new(SecretCache::default())),
        }
    }

    /// Resolves the password for `host`: cache, then the stored resolver,
    /// then the prompt. Without any source the failure is typed, never
    /// inferred from text.
    pub fn resolve_password(&self, host: &str) -> Result<String, AuthError> {
        if let Ok(cache) = self.cache.lock()
            && let Some(password) = cache.password.as_ref()
        {
            return Ok(password.clone());
        }
        if let Some(resolver) = &self.password {
            match resolver().map_err(AuthError::Prompt) {
                Ok(value) if !value.is_empty() => {
                    if let Ok(mut cache) = self.cache.lock() {
                        cache.password = Some(value.clone());
                    }
                    return Ok(value);
                }
                Ok(_) => {}
                Err(error) => return Err(error),
            }
        }
        let Some(prompt) = &self.secret_prompt else {
            return Err(AuthError::NoPrompt {
                host: host.to_string(),
                kind: SecretKind::Password,
            });
        };
        let value = prompt
            .prompt(SecretKind::Password, host, "")
            .map_err(AuthError::Prompt)?;
        if let Ok(mut cache) = self.cache.lock() {
            cache.password = Some(value.clone());
        }
        Ok(value)
    }

    /// Resolves the passphrase for one identity file: cache, then the stored
    /// resolver, then the prompt.
    pub fn resolve_passphrase(&self, host: &str, identity_file: &str) -> Result<String, AuthError> {
        if let Ok(cache) = self.cache.lock()
            && let Some(passphrase) = cache.passphrases.get(identity_file)
        {
            return Ok(passphrase.clone());
        }
        if let Some(resolver) = &self.passphrase {
            match resolver().map_err(AuthError::Prompt) {
                Ok(value) if !value.is_empty() => {
                    if let Ok(mut cache) = self.cache.lock() {
                        cache
                            .passphrases
                            .insert(identity_file.to_string(), value.clone());
                    }
                    return Ok(value);
                }
                Ok(_) => {}
                Err(error) => return Err(error),
            }
        }
        let Some(prompt) = &self.secret_prompt else {
            return Err(AuthError::NoPrompt {
                host: host.to_string(),
                kind: SecretKind::Passphrase,
            });
        };
        let value = prompt
            .prompt(SecretKind::Passphrase, host, identity_file)
            .map_err(AuthError::Prompt)?;
        if let Ok(mut cache) = self.cache.lock() {
            cache
                .passphrases
                .insert(identity_file.to_string(), value.clone());
        }
        Ok(value)
    }

    /// A failed decryption invalidates the cached passphrase so a later
    /// attempt can ask again instead of replaying a wrong secret.
    pub fn forget_passphrase(&self, identity_file: &str) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.passphrases.remove(identity_file);
        }
    }

    /// A failed password attempt invalidates the cached password the same way.
    pub fn forget_password(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.password = None;
        }
    }
}

/// The identity files one dial authenticates with: the OpenSSH identity list,
/// else the single explicit file, else the default names. `identity_file_none`
/// records the user's choice to offer none.
pub fn identity_files_for(host: &crate::host::ResolvedHost) -> Vec<String> {
    if !host.identity_files.is_empty() {
        return host.identity_files.clone();
    }
    if !host.identity_file.is_empty() {
        return vec![host.identity_file.clone()];
    }
    if !host.identity_file_none {
        return default_identity_files();
    }
    Vec::new()
}

/// OpenSSH's default identity names, in its order.
pub fn default_identity_files() -> Vec<String> {
    let Some(home) = crate::sshconfig::home_dir() else {
        return Vec::new();
    };
    let ssh = home.join(".ssh");
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .into_iter()
        .map(|name| ssh.join(name).display().to_string())
        .collect()
}

/// The transport-agnostic authentication plan: what a connector lowers to its
/// protocol's methods, in OpenSSH-like order (agent, identities, password, then
/// keyboard-interactive). Password plans are only offered when a stored
/// resolver or a prompt exists, so a rejected public key stays a public-key
/// failure instead of being masked by a missing-prompt error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthMethodPlan {
    /// An agent that is named, with what it may be asked for.
    Agent {
        target: crate::agent::Target,
    },
    PrivateKey {
        path: String,
        encrypted: bool,
    },
    Password,
    KeyboardInteractivePassword,
}

/// Builds the plan for one dial. A key file that does not exist yields no
/// method, and a file that is a public key yields no method of its own: its
/// private half is what the agent holds. With several identities a key that
/// cannot be used is skipped so the remaining candidates are still attempted; a
/// single explicit key aborts the dial.
pub fn build_auth_plan(
    host: &crate::host::ResolvedHost,
    opts: &AuthOptions,
    agent: Option<crate::agent::Target>,
) -> Result<Vec<AuthMethodPlan>, AuthError> {
    let identity_files = identity_files_for(host);
    let mut plan = Vec::new();
    if let Some(target) = agent {
        plan.push(AuthMethodPlan::Agent { target });
    }
    let single = identity_files.len() == 1;
    for path in &identity_files {
        match load_key_plan(path) {
            Ok(Some(method)) => plan.push(method),
            Ok(None) => {}
            Err(error) => {
                if single {
                    return Err(error);
                }
            }
        }
    }
    if opts.password_resolver().is_some() || opts.secret_prompt().is_some() {
        plan.push(AuthMethodPlan::Password);
        plan.push(AuthMethodPlan::KeyboardInteractivePassword);
    }
    Ok(plan)
}

fn load_key_plan(path: &str) -> Result<Option<AuthMethodPlan>, AuthError> {
    let expanded =
        crate::sshconfig::expand_home(path, &crate::sshconfig::home_dir().unwrap_or_default());
    let pem = match std::fs::read_to_string(&expanded) {
        Ok(pem) => pem,
        // A missing identity file is not an error; a set of identities is
        // expected to contain files that do not exist everywhere.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(AuthError::KeyLoad {
                path: expanded,
                message: format!("{error}"),
            });
        }
    };
    let _ = &pem;
    match russh::keys::load_secret_key(&expanded, None) {
        Ok(_) => Ok(Some(AuthMethodPlan::PrivateKey {
            path: expanded,
            encrypted: false,
        })),
        Err(russh::keys::Error::KeyIsEncrypted) => Ok(Some(AuthMethodPlan::PrivateKey {
            path: expanded,
            encrypted: true,
        })),
        // OpenSSH permits IdentityFile to name a public key; its private half
        // lives in an agent this slice does not drive.
        Err(_) if russh::keys::load_public_key(&expanded).is_ok() => Ok(None),
        Err(error) => Err(AuthError::KeyLoad {
            path: expanded,
            message: format!("{error}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::ResolvedHost;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct RecordingPrompt {
        calls: Mutex<Vec<(SecretKind, String, String)>>,
        value: String,
        fail: bool,
    }

    impl SecretPrompt for RecordingPrompt {
        fn prompt(
            &self,
            kind: SecretKind,
            host: &str,
            identity_file: &str,
        ) -> Result<String, String> {
            self.calls
                .lock()
                .unwrap()
                .push((kind, host.to_string(), identity_file.to_string()));
            if self.fail {
                Err("prompt unavailable".to_string())
            } else {
                Ok(self.value.clone())
            }
        }
    }

    struct CountingResolver {
        calls: AtomicUsize,
        value: String,
    }

    impl CountingResolver {
        fn resolver(self) -> SecretResolver {
            Arc::new(move || {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(self.value.clone())
            })
        }
    }

    fn bare_host() -> ResolvedHost {
        ResolvedHost {
            name: "target".to_string(),
            host_name: "target.example".to_string(),
            port: 22,
            user: "me".to_string(),
            identity_file: String::new(),
            identity_files: Vec::new(),
            identity_file_none: true,
            identities_only: false,
            passphrase_env: String::new(),
            password_env: String::new(),
            proxy_jump: Vec::new(),
            workspace: String::new(),
            serve_install: String::new(),
            forwards: Vec::new(),
        }
    }

    #[test]
    fn hop_auth_for_carries_neither_resolver_nor_cache() {
        let opts = AuthOptions::default()
            .with_passphrase(
                CountingResolver {
                    calls: AtomicUsize::new(0),
                    value: "k".into(),
                }
                .resolver(),
            )
            .with_password(
                CountingResolver {
                    calls: AtomicUsize::new(0),
                    value: "p".into(),
                }
                .resolver(),
            )
            .with_secret_prompt(Arc::new(RecordingPrompt {
                calls: Mutex::new(Vec::new()),
                value: "typed".to_string(),
                fail: false,
            }))
            .with_disable_agent(true);
        let hop = opts.hop_auth_for();
        assert!(hop.passphrase_resolver().is_none());
        assert!(hop.password_resolver().is_none());
        assert!(hop.secret_prompt().is_some());
        assert!(hop.disable_agent());
        // The hop's cache is fresh: the target's password is never in it.
        hop.resolve_password("hop.example").unwrap();
        assert_eq!(hop.resolve_password("hop.example").unwrap(), "typed");
    }

    #[test]
    fn resolve_password_uses_cache_then_resolver_then_prompt() {
        let prompt = Arc::new(RecordingPrompt {
            calls: Mutex::new(Vec::new()),
            value: "typed".to_string(),
            fail: false,
        });
        let resolver = CountingResolver {
            calls: AtomicUsize::new(0),
            value: "stored".to_string(),
        }
        .resolver();
        let opts = AuthOptions::default()
            .with_password(resolver.clone())
            .with_secret_prompt(prompt.clone());
        assert_eq!(opts.resolve_password("h").unwrap(), "stored");
        assert_eq!(opts.resolve_password("h").unwrap(), "stored");
        let prompt_calls = prompt.calls.lock().unwrap().len();
        assert_eq!(prompt_calls, 0);
        let no_resolver = AuthOptions::default().with_secret_prompt(prompt.clone());
        assert_eq!(no_resolver.resolve_password("h").unwrap(), "typed");
        assert_eq!(
            no_resolver.resolve_password("h").unwrap(),
            "typed",
            "the prompt answered once; the second read is the cache"
        );
        assert_eq!(prompt.calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_missing_prompt_is_a_typed_failure() {
        let opts = AuthOptions::default().with_password(
            CountingResolver {
                calls: AtomicUsize::new(0),
                value: String::new(),
            }
            .resolver(),
        );
        let error = opts.resolve_password("h").unwrap_err();
        assert_eq!(
            error,
            AuthError::NoPrompt {
                host: "h".to_string(),
                kind: SecretKind::Password
            }
        );
        let bare = AuthOptions::default();
        assert!(matches!(
            bare.resolve_passphrase("h", "id"),
            Err(AuthError::NoPrompt {
                kind: SecretKind::Passphrase,
                ..
            })
        ));
    }

    #[test]
    fn a_failed_prompt_aborts_with_its_own_identity() {
        let opts = AuthOptions::default().with_secret_prompt(Arc::new(RecordingPrompt {
            calls: Mutex::new(Vec::new()),
            value: String::new(),
            fail: true,
        }));
        let error = opts.resolve_password("h").unwrap_err();
        assert!(matches!(error, AuthError::Prompt(_)));
    }

    #[test]
    fn forgetting_allows_the_prompt_to_answer_again() {
        let prompt = Arc::new(RecordingPrompt {
            calls: Mutex::new(Vec::new()),
            value: "first".to_string(),
            fail: false,
        });
        let opts = AuthOptions::default().with_secret_prompt(prompt.clone());
        assert_eq!(opts.resolve_passphrase("h", "id").unwrap(), "first");
        opts.forget_passphrase("id");
        assert_eq!(opts.resolve_passphrase("h", "id").unwrap(), "first");
        assert_eq!(prompt.calls.lock().unwrap().len(), 2);
    }

    #[test]
    fn the_plan_orders_identities_then_password_then_interactive() {
        let host = bare_host();
        let opts = AuthOptions::default().with_password(
            CountingResolver {
                calls: AtomicUsize::new(0),
                value: "p".into(),
            }
            .resolver(),
        );
        let plan = build_auth_plan(&host, &opts, None).unwrap();
        assert_eq!(
            plan,
            vec![
                AuthMethodPlan::Password,
                AuthMethodPlan::KeyboardInteractivePassword
            ]
        );
        let strict = AuthOptions::default();
        assert!(build_auth_plan(&host, &strict, None).unwrap().is_empty());
    }

    #[test]
    fn a_named_agent_is_asked_before_every_other_public_key_source() {
        let target = crate::agent::Target {
            endpoint: crate::agent::Endpoint("/run/user/1000/ssh-agent.sock".into()),
            identity_files: Vec::new(),
            identities_only: false,
        };
        let host = bare_host();
        let opts = AuthOptions::default().with_password(
            CountingResolver {
                calls: AtomicUsize::new(0),
                value: "p".into(),
            }
            .resolver(),
        );
        assert_eq!(
            build_auth_plan(&host, &opts, Some(target.clone())).unwrap(),
            vec![
                AuthMethodPlan::Agent {
                    target: target.clone()
                },
                AuthMethodPlan::Password,
                AuthMethodPlan::KeyboardInteractivePassword
            ],
            "the agent is tried while the server still takes publickey"
        );
        assert_eq!(
            build_auth_plan(&host, &AuthOptions::default(), Some(target.clone())).unwrap(),
            vec![AuthMethodPlan::Agent { target }]
        );
    }

    #[test]
    fn a_missing_or_public_identity_file_yields_no_method() {
        // A synthetic key generated in this test, never a real one; the PEM
        // goes through the same decode path the connector uses.
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64_STANDARD.encode(pkcs8.as_ref())
        );
        let key = russh::keys::decode_secret_key(&pem, None).unwrap();
        let openssh_public = key.public_key().to_openssh().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let public_file = dir.path().join("id_test.pub");
        std::fs::write(&public_file, format!("{openssh_public}\n")).unwrap();
        let missing = dir.path().join("missing").display().to_string();
        let mut host = bare_host();
        host.identity_files = vec![missing.clone(), public_file.display().to_string()];
        let plan = build_auth_plan(&host, &AuthOptions::default(), None).unwrap();
        assert!(
            plan.is_empty(),
            "no key method from a missing file or a public key"
        );
        host.identity_files = vec![missing.clone()];
        assert!(
            build_auth_plan(&host, &AuthOptions::default(), None)
                .unwrap()
                .is_empty()
        );
        host.identity_files = Vec::new();
        host.identity_file = missing;
        assert!(
            build_auth_plan(&host, &AuthOptions::default(), None)
                .unwrap()
                .is_empty()
        );
        host.identity_file_none = true;
        host.identity_file = String::new();
        assert!(identity_files_for(&host).is_empty());
    }

    #[test]
    fn default_identities_follow_openssh_names() {
        let files = default_identity_files();
        assert!(files.iter().any(|p| p.ends_with("id_ed25519")));
        assert!(files.iter().any(|p| p.ends_with("id_ecdsa")));
        assert!(files.iter().any(|p| p.ends_with("id_rsa")));
    }
}
