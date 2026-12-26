//! Why an item needs its own consent before it is written, and the shape a
//! snapshot must have to be restorable at all: Go's
//! `internal/ext/configbackup/consent.go`.

use crate::apikey_env::is_private_credential_slot;
use crate::backup::items::{MemoryData, SecretData, decode_composition_item, decode_toml};
use crate::backup::plan::{LocalState, executes};
use crate::backup::snapshot::{BackupError, Category, Item, Snapshot, kind};
use crate::plugin::PluginEntry;
use crate::provider::ProviderEntry;

/// Go `ConsentExecutes` (plan.go:29): the item runs something on this machine.
pub const CONSENT_EXECUTES: &str = "executes";
/// Go `ConsentEndpoint` (plan.go:32): a provider, or a default model, that would
/// send conversations and a stored key to an endpoint this machine does not use.
pub const CONSENT_ENDPOINT: &str = "endpoint";
/// Go `ConsentReplacesSecret` (plan.go:34): overwrites a key already stored here.
pub const CONSENT_REPLACES_SECRET: &str = "replaces_secret";
/// Go `ConsentImports` (plan.go:36): a standing-instruction file that imports
/// other files, so it pulls in text nobody read.
pub const CONSENT_IMPORTS: &str = "imports";

/// Go `consentFor` (consent.go:15): recomputed at apply time against the machine
/// as it is then; the preview's answer is only what the person was shown.
pub fn consent_for(item: &Item, snapshot: &Snapshot, local: &LocalState) -> Option<&'static str> {
    if executes(&item.kind) {
        return Some(CONSENT_EXECUTES);
    }
    match item.kind.as_str() {
        kind::PROVIDER => {
            let Some(incoming) = decode_toml::<ProviderEntry>(item) else {
                return Some(CONSENT_ENDPOINT);
            };
            match local.providers.get(&item.name) {
                Some(have) if endpoints(have) == endpoints(&incoming) => None,
                _ => Some(CONSENT_ENDPOINT),
            }
        }
        kind::GENERAL => general_consent(item, snapshot, local),
        kind::SECRET => {
            let Some(data) = item.decode_data::<SecretData>() else {
                return Some(CONSENT_REPLACES_SECRET);
            };
            local
                .credentials
                .get(&data.key)
                .filter(|held| held.as_str() != data.value)
                .map(|_| CONSENT_REPLACES_SECRET)
        }
        kind::MEMORY => item
            .decode_data::<MemoryData>()
            .map(|_| ())
            .filter(|_| local.imports.contains(&item.id))
            .map(|_| CONSENT_IMPORTS),
        _ => None,
    }
}

/// Go `generalConsent` (consent.go:51): pointing the default model at a provider
/// this machine does not already reach at the same endpoint sends every
/// conversation there, whether or not any key goes with it.
fn general_consent(item: &Item, snapshot: &Snapshot, local: &LocalState) -> Option<&'static str> {
    use crate::backup::items::GeneralData;

    let Some(data) = item.decode_data::<GeneralData>() else {
        return Some(CONSENT_ENDPOINT);
    };
    let (name, _) = data.default_model.split_once('/')?;
    if name.is_empty() {
        return None;
    }
    let Some(have) = local.providers.get(name) else {
        return Some(CONSENT_ENDPOINT);
    };
    for other in &snapshot.items {
        if other.kind != kind::PROVIDER || other.name != name {
            continue;
        }
        let Some(incoming) = decode_toml::<ProviderEntry>(other) else {
            return Some(CONSENT_ENDPOINT);
        };
        if endpoints(have) != endpoints(&incoming) {
            return Some(CONSENT_ENDPOINT);
        }
    }
    None
}

/// Go `endpoints` (consent.go:76): the whole of where a provider sends traffic and
/// where it reads its key, as one comparable value.
pub fn endpoints(entry: &ProviderEntry) -> String {
    [
        entry.base_url.as_str(),
        entry.chat_url.as_str(),
        entry.request_url.as_str(),
        entry.models_url.as_str(),
        entry.balance_url.as_str(),
        entry.api_key_env.as_str(),
    ]
    .join("\0")
}

/// Go `deniedKeyNames` (consent.go:83-89): environment names a restored key may
/// never take, and a restored provider may never read its key from. Setting one
/// rewrites how this process reaches the network or loads code, and the account
/// token is this machine's login.
pub const DENIED_KEY_NAMES: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "SHELL",
    "COMSPEC",
    "TMPDIR",
    "TEMP",
    "TMP",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_OPTIONS",
    "NODE_EXTRA_CA_CERTS",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "GIT_SSH_COMMAND",
    "GIT_CONFIG_GLOBAL",
    "BASH_ENV",
    "ENV",
];

/// Go `deniedKeyPrefixes` (consent.go:91).
pub const DENIED_KEY_PREFIXES: &[&str] = &["REASONIX_", "LD_", "DYLD_", "GIT_"];

/// Go `deniedKey` (consent.go:93): a slot this product minted for one provider is
/// not a name the writer chose, so it is not denied.
pub fn denied_key(key: &str) -> bool {
    let trimmed = key.trim();
    if is_private_credential_slot(trimmed) {
        return false;
    }
    let upper = trimmed.to_uppercase();
    DENIED_KEY_NAMES.contains(&upper.as_str())
        || DENIED_KEY_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
}

/// Go `validateRestorable` (consent.go:107): rejects a snapshot this build would
/// never have written — a unit whose payload names something other than its item,
/// a key no carried provider reads, or a key name that steers the host rather
/// than a model.
pub fn validate_restorable(snapshot: &Snapshot) -> Result<(), BackupError> {
    let mut readers: Vec<String> = Vec::new();
    for item in &snapshot.items {
        match item.kind.as_str() {
            kind::AGENT_PRESET => {
                if decode_composition_item(item).is_err() || snapshot.format < 3 {
                    return Err(BackupError::Malformed("Agent preset".to_owned()));
                }
            }
            kind::PROVIDER => {
                let Some(entry) = decode_toml::<ProviderEntry>(item) else {
                    return Err(BackupError::Malformed(format!("provider {:?}", item.name)));
                };
                if entry.name != item.name {
                    return Err(BackupError::Malformed(format!("provider {:?}", item.name)));
                }
                let key = entry.api_key_env.trim().to_owned();
                if !key.is_empty() {
                    if denied_key(&key) {
                        return Err(BackupError::Malformed(format!(
                            "provider {:?} reads {key}",
                            item.name
                        )));
                    }
                    if !readers.contains(&key) {
                        readers.push(key);
                    }
                }
            }
            kind::MCP => {
                let Some(entry) = decode_toml::<PluginEntry>(item) else {
                    return Err(BackupError::Malformed(format!(
                        "MCP server {:?}",
                        item.name
                    )));
                };
                if entry.name != item.name {
                    return Err(BackupError::Malformed(format!(
                        "MCP server {:?}",
                        item.name
                    )));
                }
            }
            _ => {}
        }
    }
    let carries_secrets = snapshot.categories.contains(&Category::SECRETS);
    for item in &snapshot.items {
        if item.kind != kind::SECRET {
            continue;
        }
        let known = item.decode_data::<SecretData>().is_some_and(|d| {
            d.key == item.name && readers.iter().any(|read| read == &d.key) && !denied_key(&d.key)
        });
        if !known || !carries_secrets {
            return Err(BackupError::Malformed(format!("key {:?}", item.name)));
        }
    }
    Ok(())
}
