//! The environment names whose values the credential store can hold, so a
//! child process never inherits one whatever `[secrets]` says.
//!
//! Parity target: `internal/contract/config/credentials.go`
//! (`credentialEnvNamesFromConfig`, `CredentialEnvNames`) and
//! `internal/contract/config/passthrough.go` (`passthroughCredentialEnvNames`).

use std::collections::BTreeSet;

use crate::credentials::is_credential_key;
use crate::dotenv::read_dot_env_file;
use crate::model::Config;
use crate::roots::RootEnv;

/// The credential variables a `[bot]` table names, at any depth (Go
/// `passthroughCredentialEnvNames`). The gateway does not run here, but its
/// secrets still stay out of the environments a model can spawn into.
fn passthrough_table<'a>(
    entries: impl Iterator<Item = (&'a String, &'a toml::Value)>,
    out: &mut BTreeSet<String>,
) {
    for (key, inner) in entries {
        if let toml::Value::String(name) = inner
            && (key == "app_secret_env" || key == "token_env")
        {
            let name = name.trim();
            if !name.is_empty() {
                out.insert(name.to_owned());
            }
            continue;
        }
        passthrough_value(inner, out);
    }
}

fn passthrough_value(value: &toml::Value, out: &mut BTreeSet<String>) {
    match value {
        toml::Value::Table(table) => passthrough_table(table.iter(), out),
        toml::Value::Array(items) => {
            for inner in items {
                passthrough_value(inner, out);
            }
        }
        _ => {}
    }
}

fn insert_trimmed(names: &mut BTreeSet<String>, name: &str) {
    let name = name.trim();
    if !name.is_empty() {
        names.insert(name.to_owned());
    }
}

/// The names one config declares (Go `credentialEnvNamesFromConfig`): provider
/// slots, the bot table, and the remote host book's passphrase/password slots.
pub fn credential_env_names_from_config(config: &Config) -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for provider in &config.providers {
        insert_trimmed(&mut names, &provider.api_key_env);
    }
    passthrough_table(config.bot.iter(), &mut names);
    for host in &config.remote.hosts {
        insert_trimmed(&mut names, &host.passphrase_env);
        insert_trimmed(&mut names, &host.password_env);
    }
    names.into_iter().collect()
}

impl Config {
    /// Every name whose value can come from the credential store (Go
    /// `CredentialEnvNames`). Stored keys no provider references ride along:
    /// the whole store file is loaded, so a stale entry must stay out of a
    /// child too.
    pub fn credential_env_names(&self, binding: &RootEnv) -> Vec<String> {
        let mut names = credential_env_names_from_config(self);
        let declared: BTreeSet<String> = names.iter().cloned().collect();
        if let Some(file) = read_dot_env_file(&binding.user_credentials_path()) {
            for name in file.values.keys() {
                let name = name.trim();
                if is_credential_key(name) && !declared.contains(name) {
                    names.push(name.to_owned());
                }
            }
        }
        names.sort();
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderEntry;
    use crate::remote::RemoteHostEntry;

    fn provider(name: &str, slot: &str) -> ProviderEntry {
        ProviderEntry {
            name: name.to_owned(),
            api_key_env: slot.to_owned(),
            ..ProviderEntry::default()
        }
    }

    /// A store-shaped name the config never mentions: `isCredentialKey` decides,
    /// so a name with no credential alphabet is not the store's to hold.
    #[test]
    fn a_stored_key_the_config_dropped_stays_registered() {
        let home = tempfile::tempdir().expect("home");
        std::fs::write(
            home.path().join(".env"),
            "CONFIGURED_PROVIDER_KEY=configured\nSTALE_PROVIDER_KEY=stale\n",
        )
        .expect("write the store");
        let binding = RootEnv::for_home(&home.path().to_string_lossy());
        let config = Config {
            providers: vec![provider("acme", "CONFIGURED_PROVIDER_KEY")],
            ..Config::default()
        };
        let names = config.credential_env_names(&binding);
        for want in ["CONFIGURED_PROVIDER_KEY", "STALE_PROVIDER_KEY"] {
            assert!(names.contains(&want.to_owned()), "{names:?} lacks {want}");
        }
    }

    // Go's `isCredentialKey` is the store's name alphabet, not a sensitivity
    // test, so `PATH` is a store name the child loses; a leading digit is not.
    #[test]
    fn a_store_name_outside_the_key_alphabet_is_not_a_credential() {
        let home = tempfile::tempdir().expect("home");
        std::fs::write(
            home.path().join(".env"),
            "PATH=/bin\n9LIVES=x\nlower_case=y\n",
        )
        .expect("write the store");
        let binding = RootEnv::for_home(&home.path().to_string_lossy());
        let names = Config::default().credential_env_names(&binding);
        assert_eq!(names, vec!["PATH".to_owned(), "lower_case".to_owned()]);
    }

    #[test]
    fn a_missing_store_leaves_the_declared_names() {
        let home = tempfile::tempdir().expect("home");
        let binding = RootEnv::for_home(&home.path().to_string_lossy());
        let config = Config {
            providers: vec![provider("acme", "  ACME_API_KEY  ")],
            ..Config::default()
        };
        assert_eq!(
            config.credential_env_names(&binding),
            vec!["ACME_API_KEY".to_owned()]
        );
    }

    #[test]
    fn the_remote_host_slots_and_bot_tables_flow_in() {
        let mut config = Config {
            providers: vec![provider("acme", "ACME_API_KEY"), provider("b", "")],
            remote: crate::remote::RemoteBook {
                hosts: vec![
                    RemoteHostEntry {
                        name: "a".to_owned(),
                        passphrase_env: "REMOTE_A_PASSPHRASE".to_owned(),
                        ..RemoteHostEntry::default()
                    },
                    RemoteHostEntry {
                        name: "b".to_owned(),
                        password_env: "REMOTE_B_PASSWORD".to_owned(),
                        ..RemoteHostEntry::default()
                    },
                ],
                ..Default::default()
            },
            ..Config::default()
        };
        let bot: std::collections::BTreeMap<String, toml::Value> = toml::from_str(
            "token_env = \"BOT_TOKEN\"\n[list]\nnested = { app_secret_env = \" BOT_SECRET \" }\n",
        )
        .expect("bot table");
        config.bot = bot;
        let names = credential_env_names_from_config(&config);
        let expected = [
            "ACME_API_KEY",
            "BOT_SECRET",
            "BOT_TOKEN",
            "REMOTE_A_PASSPHRASE",
            "REMOTE_B_PASSWORD",
        ];
        assert_eq!(
            names,
            expected.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn declared_names_are_trimmed_and_deduplicated() {
        let config = Config {
            providers: vec![provider("a", " SHARED "), provider("b", "SHARED")],
            ..Config::default()
        };
        assert_eq!(
            credential_env_names_from_config(&config),
            vec!["SHARED".to_owned()]
        );
    }
}
