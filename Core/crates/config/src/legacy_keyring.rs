//! Legacy credential import and the keyring-migration marker bookkeeping
//! (migrate.go: `migrateLegacyCredentialsIfNeededForRoot`,
//! `legacyKeyringMigrationMarkerPath`, `markLegacyKeyringMigrationDone`;
//! credentials_keyring_helper.go).
//!
//! A legacy install's secrets may live in an old credential file or in the
//! platform keyring. The file half is deterministic and runs first; the
//! keyring half probes each declared env name under a shared one-second
//! budget and records a per-key marker only when the probe confirms the key
//! is absent. An error, a timeout, or an unknown status leaves the key
//! unmarked so the next launch retries — a refusal never silently proceeds.
//!
//! The probe itself is a seam. `reasonix-platform` owns the per-OS backend: the
//! Windows Credential Manager, the macOS keychain and the Linux Secret Service.
//! Where no backend is compiled in, the probe answers Unavailable, so nothing is
//! marked absent and the next launch retries.

use base64::Engine as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::credentials::{
    env_file_has_cleared_key, env_file_has_value, parse_credential_lines,
    read_credential_file_lines, store_credentials_in_file,
};
use crate::model::Config;
use crate::paths::clean_path;
use crate::roots::{RootEnv, RootId, same_path};

/// The shared probe budget per batch, mirroring `legacyKeyringLookupTimeout`
/// (one second). The seam runs in-process; the budget bounds a real platform
/// probe once one supplies it.
pub const LEGACY_KEYRING_LOOKUP_TIMEOUT: Duration = Duration::from_secs(1);

/// One probe's four-state outcome (credentials_keyring_helper.go). Only
/// `Absent` may write a migration-done marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStatus {
    Found,
    Absent,
    Error,
    Timeout,
}

/// The four-state result for one env key. `value` is populated only for a
/// `Found` probe and is scrubbed before the outcome leaves the store step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOutcome {
    pub status: ProbeStatus,
    pub value: String,
}

/// The test seam for a platform keyring lookup.
pub trait KeyringProbe: Send + Sync {
    /// Looks up one legacy env key.
    fn probe(&self, key: &str) -> ProbeOutcome;
}

/// Default probe: no backend available. An unavailable probe reports `Error`
/// rather than `Absent`, so the key stays unmarked and retries next launch.
pub struct UnavailableProbe;

impl KeyringProbe for UnavailableProbe {
    fn probe(&self, _key: &str) -> ProbeOutcome {
        ProbeOutcome {
            status: ProbeStatus::Error,
            value: String::new(),
        }
    }
}

/// Adapts a closure to the probe seam, so a platform-backed backend can hand
/// its outcomes to migration without config depending on the platform crate.
pub struct FnProbe<F>(pub F)
where
    F: Fn(&str) -> ProbeOutcome + Send + Sync;

impl<F> KeyringProbe for FnProbe<F>
where
    F: Fn(&str) -> ProbeOutcome + Send + Sync,
{
    fn probe(&self, key: &str) -> ProbeOutcome {
        (self.0)(key)
    }
}

/// Why the credential import could not finish. Each variant names the step
/// the disk refused, never a sentence a caller has to read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum KeyringMigrationError {
    /// The missing assignments could not reach the credentials store.
    #[error("write credentials: {message}")]
    Store { message: String },
}

/// Imports legacy credential files, then probes the keyring for the declared
/// env names. Mirrors `Roots.migrateLegacyCredentialsIfNeededForRoot`.
///
/// Markers filter keyring probes only: a marker never skips a legacy
/// credential file. A pinned (isolated) home skips the whole step.
///
/// This entry uses the process working directory for the project layer, which
/// is what the CLI lane has always meant by its root. A caller holding a
/// different workspace root calls [`migrate_legacy_credentials_at_root`].
pub fn migrate_legacy_credentials_for_root(
    binding: &RootEnv,
    probe: &dyn KeyringProbe,
) -> Result<(), KeyringMigrationError> {
    migrate_legacy_credentials_at_root(binding, Path::new("."), probe)
}

/// The root-explicit credential migration (`MigrateLegacyCredentialsForRoot(root)`).
/// The project layer is read at `root`, so a frontend serving another workspace
/// resolves its own declared env names rather than this process's directory.
pub fn migrate_legacy_credentials_at_root(
    binding: &RootEnv,
    root: &Path,
    probe: &dyn KeyringProbe,
) -> Result<(), KeyringMigrationError> {
    if !binding.pinned_home_dir().as_os_str().is_empty() {
        return Ok(());
    }

    let cred_path = binding.user_credentials_path();
    let skip_store = |key: &str| {
        env_file_has_value(&cred_path, key) || env_file_has_cleared_key(&cred_path, key)
    };

    // File import first, so a healthy file import does not depend on the
    // platform keyring (migrate.go:365-381).
    let mut missing: BTreeMap<String, String> = BTreeMap::new();
    for src in legacy_credentials_paths(binding) {
        let Ok(lines) = read_credential_file_lines(&src) else {
            continue;
        };
        for (key, value) in parse_credential_lines(&lines) {
            if !missing.contains_key(&key) && !skip_store(&key) {
                missing.insert(key, value);
            }
        }
    }

    let mut need_keyring: Vec<String> = Vec::new();
    for key in credential_env_names(binding, root) {
        if skip_store(&key) {
            continue;
        }
        if missing.contains_key(&key) {
            continue;
        }
        if legacy_keyring_migration_done(binding, &key) {
            continue;
        }
        need_keyring.push(key);
    }

    if !need_keyring.is_empty() {
        let start = std::time::Instant::now();
        let outcomes = lookup_batch(binding, probe, &need_keyring, &|| start.elapsed());
        for key in &need_keyring {
            let Some(outcome) = outcomes.get(key) else {
                continue;
            };
            match outcome.status {
                // Secret was stored by the probe path; do not re-probe.
                ProbeStatus::Found => {}
                // Confirmed empty probe only — never on error/timeout.
                ProbeStatus::Absent => {
                    let _ = mark_legacy_keyring_migration_done(binding, key);
                }
                // Leave unmarked so the next launch retries.
                ProbeStatus::Error | ProbeStatus::Timeout => {}
            }
        }
    }

    if missing.is_empty() {
        return Ok(());
    }
    store_credentials_in_file(&cred_path, &missing).map_err(|error| {
        KeyringMigrationError::Store {
            message: error.to_string(),
        }
    })?;
    Ok(())
}

/// Probes one batch under the shared budget, storing any found secret
/// in-process (credentials_keyring_helper.go `lookupLegacyKeyringBatch`).
///
/// `elapsed` reports time since the batch started; once it reaches the
/// one-second budget the remaining keys answer `Timeout` without reaching the
/// probe, so a slow backend cannot stall the launch. The clock is injected so
/// tests advance it without sleeping.
fn lookup_batch(
    binding: &RootEnv,
    probe: &dyn KeyringProbe,
    keys: &[String],
    elapsed: &dyn Fn() -> Duration,
) -> BTreeMap<String, ProbeOutcome> {
    let mut out: BTreeMap<String, ProbeOutcome> = BTreeMap::new();
    for key in keys {
        if elapsed() >= LEGACY_KEYRING_LOOKUP_TIMEOUT {
            out.insert(
                key.clone(),
                ProbeOutcome {
                    status: ProbeStatus::Timeout,
                    value: String::new(),
                },
            );
            continue;
        }
        let outcome = probe.probe(key);
        match outcome.status {
            ProbeStatus::Found => {
                if outcome.value.trim().is_empty() {
                    out.insert(
                        key.clone(),
                        ProbeOutcome {
                            status: ProbeStatus::Absent,
                            value: String::new(),
                        },
                    );
                    continue;
                }
                match store_if_absent_and_not_cleared(binding, key, &outcome.value) {
                    // Already held or tombstoned: report found so migration does
                    // not re-probe endlessly without writing an absent marker.
                    Ok(_) => {
                        out.insert(
                            key.clone(),
                            ProbeOutcome {
                                status: ProbeStatus::Found,
                                value: String::new(),
                            },
                        );
                    }
                    Err(_) => {
                        out.insert(
                            key.clone(),
                            ProbeOutcome {
                                status: ProbeStatus::Error,
                                value: String::new(),
                            },
                        );
                    }
                }
            }
            ProbeStatus::Absent | ProbeStatus::Error | ProbeStatus::Timeout => {
                out.insert(key.clone(), outcome);
            }
        }
    }
    out
}

/// Writes one key only when the store still lacks a value and a cleared
/// tombstone for it (`storeCredentialIfAbsentAndNotCleared`).
fn store_if_absent_and_not_cleared(
    binding: &RootEnv,
    key: &str,
    value: &str,
) -> Result<bool, crate::credentials::CredentialError> {
    let path = binding.user_credentials_path();
    if env_file_has_value(&path, key) || env_file_has_cleared_key(&path, key) {
        return Ok(false);
    }
    let mut assignments = BTreeMap::new();
    assignments.insert(key.to_owned(), value.to_owned());
    store_credentials_in_file(&path, &assignments)?;
    Ok(true)
}

/// The marker file for one env key: `<home>/state/legacy-keyring-checked/
/// <base64url RawURL of the key>`. Env names are identifiers, not secrets;
/// RawURL base64 is collision-free and filesystem-safe without hashing secret
/// material (migrate.go:422-432).
pub fn legacy_keyring_migration_marker_path(binding: &RootEnv, key: &str) -> PathBuf {
    let home = binding.dir(RootId::Home);
    let key = key.trim();
    if home.as_os_str().is_empty() || key.is_empty() {
        return PathBuf::new();
    }
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key.as_bytes());
    home.join("state")
        .join("legacy-keyring-checked")
        .join(encoded)
}

/// Whether the keyring probe for this env key already confirmed absence.
pub fn legacy_keyring_migration_done(binding: &RootEnv, key: &str) -> bool {
    let path = legacy_keyring_migration_marker_path(binding, key);
    !path.as_os_str().is_empty() && std::fs::metadata(&path).is_ok()
}

/// Records that the probe confirmed this env key is absent
/// (`markLegacyKeyringMigrationDone`).
pub fn mark_legacy_keyring_migration_done(
    binding: &RootEnv,
    key: &str,
) -> Result<(), KeyringMigrationError> {
    let path = legacy_keyring_migration_marker_path(binding, key);
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    let parent = path.parent().ok_or_else(|| KeyringMigrationError::Store {
        message: "marker path has no parent".to_owned(),
    })?;
    std::fs::create_dir_all(parent).map_err(|error| KeyringMigrationError::Store {
        message: error.to_string(),
    })?;
    std::fs::write(&path, b"v1\n").map_err(|error| KeyringMigrationError::Store {
        message: error.to_string(),
    })?;
    Ok(())
}

/// The legacy credential files to read, excluding the current store
/// (`Roots.legacyCredentialsPaths`).
fn legacy_credentials_paths(binding: &RootEnv) -> Vec<PathBuf> {
    let current = binding.user_credentials_path();
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut add = |path: PathBuf| {
        if path.as_os_str().is_empty() {
            return;
        }
        let path = clean_path(&path);
        if !current.as_os_str().is_empty() && same_path(&path, &current) {
            return;
        }
        if !paths.iter().any(|seen| same_path(seen, &path)) {
            paths.push(path);
        }
    };

    let os_dir = binding.legacy_os_support_dir();
    if !os_dir.as_os_str().is_empty() {
        add(os_dir.join("credentials"));
        add(os_dir.join(".env"));
    }
    let state = binding.dir(RootId::State);
    if !state.as_os_str().is_empty() {
        add(state.join("credentials"));
        add(state.join(".env"));
    }
    for cfg in binding.legacy_xdg_config_paths() {
        if let Some(parent) = cfg.parent() {
            add(parent.join("credentials"));
        }
    }
    paths
}

/// The env vars the user's and workspace's configuration declare
/// (`credentialEnvNamesForRoot(root)`). Provider `api_key_env` and remote host
/// `passphrase_env` / `password_env` ride along; bot passthrough env names
/// remain a residual until that section surfaces in the Rust config model.
fn credential_env_names(binding: &RootEnv, root: &Path) -> Vec<String> {
    let mut sources: Vec<PathBuf> = Vec::new();
    let user = binding.user_config_load_path();
    if !user.as_os_str().is_empty() {
        sources.push(user);
    }
    sources.push(crate::mcp::project_config_path(root));

    let cfg = Config::load(&sources).unwrap_or_else(|_| Config::builtin_defaults());
    let mut names: BTreeSet<String> = BTreeSet::new();
    for provider in &cfg.providers {
        let env = provider.api_key_env.trim();
        if !env.is_empty() {
            names.insert(env.to_owned());
        }
    }
    for host in &cfg.remote.hosts {
        for env in [&host.passphrase_env, &host.password_env] {
            let env = env.trim();
            if !env.is_empty() {
                names.insert(env.to_owned());
            }
        }
    }
    names.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::env_file_has_value;
    use crate::paths::DirEnv;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    fn setup() -> (RootEnv, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let config = tmp.path().join("config");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert(
                "USERPROFILE".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert("APPDATA".to_owned(), config.to_string_lossy().into_owned());
            vars.insert(
                "LOCALAPPDATA".to_owned(),
                config.join("cache").to_string_lossy().into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                config.to_string_lossy().into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                config.join("cache").to_string_lossy().into_owned(),
            );
        }
        let binding = RootEnv {
            env: DirEnv::with_vars(vars, home.clone()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        };
        (binding, tmp)
    }

    fn write_global_provider(binding: &RootEnv, env_name: &str) {
        std::fs::create_dir_all(binding.user_config_path().parent().unwrap()).unwrap();
        std::fs::write(
            binding.user_config_path(),
            format!(
                "[[providers]]\nname = \"relay\"\nkind = \"openai\"\n\
                 base_url = \"https://relay.example.com/v1\"\nmodels = [\"m\"]\n\
                 api_key_env = \"{env_name}\"\n"
            ),
        )
        .unwrap();
    }

    struct RecordingProbe {
        outcomes: BTreeMap<String, ProbeOutcome>,
        calls: Mutex<Vec<String>>,
    }

    impl RecordingProbe {
        fn new(outcomes: BTreeMap<String, ProbeOutcome>) -> Self {
            Self {
                outcomes,
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl KeyringProbe for RecordingProbe {
        fn probe(&self, key: &str) -> ProbeOutcome {
            self.calls.lock().unwrap().push(key.to_owned());
            self.outcomes.get(key).cloned().unwrap_or(ProbeOutcome {
                status: ProbeStatus::Absent,
                value: String::new(),
            })
        }
    }

    #[test]
    fn legacy_file_import_lands_keys_missing_from_the_store() {
        let (binding, _keep) = setup();
        let home = binding.dir(RootId::Home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("credentials"), "FILE_KEY=file-value\n").unwrap();

        migrate_legacy_credentials_for_root(&binding, &UnavailableProbe).unwrap();
        assert!(env_file_has_value(
            &binding.user_credentials_path(),
            "FILE_KEY"
        ));
    }

    #[test]
    fn a_legacy_go_home_env_file_lands_keys_missing_from_the_store() {
        let (binding, _keep) = setup();
        let os_dir = binding.legacy_os_support_dir();
        assert!(
            !os_dir.as_os_str().is_empty(),
            "an unpinned binding probes the OS support dir"
        );
        std::fs::create_dir_all(&os_dir).unwrap();
        std::fs::write(os_dir.join(".env"), "GO_HOME_KEY=go-home-value\n").unwrap();

        migrate_legacy_credentials_for_root(&binding, &UnavailableProbe).unwrap();

        assert!(env_file_has_value(
            &binding.user_credentials_path(),
            "GO_HOME_KEY"
        ));
    }

    #[test]
    fn found_secret_is_stored_without_writing_a_marker() {
        let (binding, _keep) = setup();
        write_global_provider(&binding, "RELAY_KEY");
        let mut outcomes = BTreeMap::new();
        outcomes.insert(
            "RELAY_KEY".to_owned(),
            ProbeOutcome {
                status: ProbeStatus::Found,
                value: "relay-secret".to_owned(),
            },
        );
        let probe = RecordingProbe::new(outcomes);

        migrate_legacy_credentials_for_root(&binding, &probe).unwrap();
        assert!(env_file_has_value(
            &binding.user_credentials_path(),
            "RELAY_KEY"
        ));
        assert!(!legacy_keyring_migration_done(&binding, "RELAY_KEY"));
    }

    #[test]
    fn absent_probe_marks_done_and_the_retry_skips_probing() {
        let (binding, _keep) = setup();
        write_global_provider(&binding, "RELAY_KEY");
        let mut outcomes = BTreeMap::new();
        outcomes.insert(
            "RELAY_KEY".to_owned(),
            ProbeOutcome {
                status: ProbeStatus::Absent,
                value: String::new(),
            },
        );
        let probe = RecordingProbe::new(outcomes);

        migrate_legacy_credentials_for_root(&binding, &probe).unwrap();
        assert!(legacy_keyring_migration_done(&binding, "RELAY_KEY"));

        // The marker keeps the next launch from re-probing the same key: the
        // second migrate adds no new probe call.
        migrate_legacy_credentials_for_root(&binding, &probe).unwrap();
        assert_eq!(probe.calls(), vec!["RELAY_KEY".to_owned()]);
    }

    #[test]
    fn error_and_timeout_states_leave_the_key_unmarked_for_retry() {
        for status in [ProbeStatus::Error, ProbeStatus::Timeout] {
            let (binding, _keep) = setup();
            write_global_provider(&binding, "RELAY_KEY");
            let mut outcomes = BTreeMap::new();
            outcomes.insert(
                "RELAY_KEY".to_owned(),
                ProbeOutcome {
                    status,
                    value: String::new(),
                },
            );
            let probe = RecordingProbe::new(outcomes);

            migrate_legacy_credentials_for_root(&binding, &probe).unwrap();
            // No marker: the next launch must probe again rather than trust a
            // refused or timed-out lookup.
            assert!(!legacy_keyring_migration_done(&binding, "RELAY_KEY"));
            assert!(!env_file_has_value(
                &binding.user_credentials_path(),
                "RELAY_KEY"
            ));

            // The retry reaches the probe a second time.
            migrate_legacy_credentials_for_root(&binding, &probe).unwrap();
            assert_eq!(
                probe.calls(),
                vec!["RELAY_KEY".to_owned(), "RELAY_KEY".to_owned()]
            );
        }
    }

    #[test]
    fn an_empty_found_value_counts_as_absent() {
        let (binding, _keep) = setup();
        write_global_provider(&binding, "RELAY_KEY");
        let mut outcomes = BTreeMap::new();
        outcomes.insert(
            "RELAY_KEY".to_owned(),
            ProbeOutcome {
                status: ProbeStatus::Found,
                value: "   ".to_owned(),
            },
        );
        let probe = RecordingProbe::new(outcomes);

        migrate_legacy_credentials_for_root(&binding, &probe).unwrap();
        assert!(legacy_keyring_migration_done(&binding, "RELAY_KEY"));
    }

    #[test]
    fn the_default_unavailable_probe_refuses_to_mark_absent() {
        let (binding, _keep) = setup();
        write_global_provider(&binding, "RELAY_KEY");

        migrate_legacy_credentials_for_root(&binding, &UnavailableProbe).unwrap();
        assert!(!legacy_keyring_migration_done(&binding, "RELAY_KEY"));
    }

    #[test]
    fn keys_after_the_one_second_budget_answer_timeout_without_probing() {
        let (binding, _keep) = setup();
        let elapsed = std::sync::Arc::new(Mutex::new(Duration::ZERO));
        let calls = std::sync::Arc::new(Mutex::new(Vec::new()));

        struct BudgetProbe {
            calls: std::sync::Arc<Mutex<Vec<String>>>,
            elapsed: std::sync::Arc<Mutex<Duration>>,
        }
        impl KeyringProbe for BudgetProbe {
            fn probe(&self, key: &str) -> ProbeOutcome {
                self.calls.lock().unwrap().push(key.to_owned());
                *self.elapsed.lock().unwrap() =
                    LEGACY_KEYRING_LOOKUP_TIMEOUT + Duration::from_millis(1);
                ProbeOutcome {
                    status: ProbeStatus::Absent,
                    value: String::new(),
                }
            }
        }
        let probe = BudgetProbe {
            calls: calls.clone(),
            elapsed: elapsed.clone(),
        };
        let keys: Vec<String> = ["KEY_A", "KEY_B"]
            .iter()
            .map(|key| key.to_string())
            .collect();

        let outcomes = lookup_batch(&binding, &probe, &keys, &|| *elapsed.lock().unwrap());

        assert_eq!(*calls.lock().unwrap(), vec!["KEY_A".to_owned()]);
        assert_eq!(outcomes["KEY_A"].status, ProbeStatus::Absent);
        assert_eq!(outcomes["KEY_B"].status, ProbeStatus::Timeout);
    }

    #[test]
    fn a_pinned_home_skips_the_whole_step() {
        let home = tempfile::tempdir().unwrap();
        let binding = RootEnv::for_home(&home.path().to_string_lossy());

        migrate_legacy_credentials_for_root(&binding, &UnavailableProbe).unwrap();
        assert!(!binding.user_credentials_path().exists());
    }

    #[test]
    fn the_file_import_is_idempotent() {
        let (binding, _keep) = setup();
        let home = binding.dir(RootId::Home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("credentials"), "FILE_KEY=file-value\n").unwrap();

        migrate_legacy_credentials_for_root(&binding, &UnavailableProbe).unwrap();
        let after_first = std::fs::read(binding.user_credentials_path()).unwrap();
        migrate_legacy_credentials_for_root(&binding, &UnavailableProbe).unwrap();
        let after_second = std::fs::read(binding.user_credentials_path()).unwrap();
        assert_eq!(after_first, after_second);
    }
}
