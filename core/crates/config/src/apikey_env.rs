//! Where a provider's credential slot lives, derived from the provider name.
//!
//! Parity target: `internal/contract/config/apikeyenv.go`
//! (docs/contracts/config.md §10.32, docs/contracts/paths.md §4.1).

use crate::provider::ProviderEntry;

/// The prefix a private slot carries.
pub const PRIVATE_SLOT_PREFIX: &str = "REASONIX_CONNECTION_";
/// The suffix a private slot carries.
pub const PRIVATE_SLOT_SUFFIX: &str = "_KEY";
/// The hex digits between prefix and suffix.
const PRIVATE_SLOT_ID_HEX: usize = 32;

/// The slot allocation could not produce a free name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CredentialSlotError {
    /// The random source failed.
    #[error("allocate credential slot: {0}")]
    Allocate(String),
}

/// The credential slot a provider's key lives in, derived from its name so two
/// providers never share one.
pub fn api_key_env_for(name: &str) -> String {
    let stem: String = name
        .trim()
        .chars()
        .map(uppercase_rune)
        .map(|ch| {
            if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let stem = stem.trim_matches('_');
    if stem.is_empty() {
        return format!("CUSTOM_{}_API_KEY", fnv1a32_hex(name));
    }
    // An environment variable may not open with a digit, and a name that does
    // is ordinary for a self-hosted relay.
    if stem.starts_with(|ch: char| ch.is_ascii_digit()) {
        return format!("CUSTOM_{stem}_API_KEY");
    }
    format!("{stem}_API_KEY")
}

/// The slot for a new provider among `providers`.
///
/// Names fold (case, punctuation), and a removed provider leaves its credential
/// stored, so the name's own slot is used only while no entry holds it and
/// nothing is stored there; otherwise the key gets a private slot of its own.
pub fn free_api_key_env_for<F>(
    name: &str,
    providers: &[ProviderEntry],
    credential_stored: F,
) -> Result<String, CredentialSlotError>
where
    F: Fn(&str) -> bool,
{
    let free = |slot: &str| -> bool {
        let held = providers
            .iter()
            .any(|entry| entry.api_key_env.trim() == slot);
        !held && !credential_stored(slot)
    };
    let own = api_key_env_for(name);
    if free(&own) {
        return Ok(own);
    }
    loop {
        let mut id = [0u8; 16];
        getrandom::fill(&mut id).map_err(|err| CredentialSlotError::Allocate(err.to_string()))?;
        let slot = format!(
            "{PRIVATE_SLOT_PREFIX}{}{PRIVATE_SLOT_SUFFIX}",
            hex_upper(&id)
        );
        if free(&slot) {
            return Ok(slot);
        }
    }
}

/// Whether the key is exactly a slot `free_api_key_env_for` allocates.
pub fn is_private_credential_slot(key: &str) -> bool {
    let Some(rest) = key.strip_prefix(PRIVATE_SLOT_PREFIX) else {
        return false;
    };
    let Some(id) = rest.strip_suffix(PRIVATE_SLOT_SUFFIX) else {
        return false;
    };
    id.len() == PRIVATE_SLOT_ID_HEX
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
}

/// The FNV-1a 32-bit hash of the value, over its UTF-16 code units.
pub fn fnv1a32_hex(value: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in value.trim().encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

/// The uppercase form of one rune, as the reference maps it: a rune whose
/// uppercase is more than one character keeps its own spelling.
fn uppercase_rune(ch: char) -> char {
    let mut upper = ch.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(single), None) => single,
        _ => ch,
    }
}

/// The uppercase hex of the bytes, without separators.
fn hex_upper(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(
            char::from_digit(u32::from(byte >> 4), 16)
                .unwrap_or('0')
                .to_ascii_uppercase(),
        );
        out.push(
            char::from_digit(u32::from(byte & 0x0f), 16)
                .unwrap_or('0')
                .to_ascii_uppercase(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        CredentialSlotError, PRIVATE_SLOT_PREFIX, api_key_env_for, fnv1a32_hex,
        free_api_key_env_for, is_private_credential_slot,
    };
    use crate::provider::{ProviderEntry, is_valid_credential_key};

    fn entry(name: &str, slot: &str) -> ProviderEntry {
        ProviderEntry {
            name: name.to_owned(),
            api_key_env: slot.to_owned(),
            ..ProviderEntry::default()
        }
    }

    #[test]
    fn a_plain_name_becomes_an_upper_snake_slot() {
        assert_eq!(api_key_env_for("deepseek"), "DEEPSEEK_API_KEY");
        assert_eq!(api_key_env_for("My Relay"), "MY_RELAY_API_KEY");
    }

    #[test]
    fn punctuation_folds_to_underscores_and_the_edges_are_trimmed() {
        assert_eq!(api_key_env_for("acme-corp"), "ACME_CORP_API_KEY");
        assert_eq!(api_key_env_for("  acme  "), "ACME_API_KEY");
        assert_eq!(api_key_env_for("acme corp!"), "ACME_CORP_API_KEY");
    }

    #[test]
    fn a_name_that_sanitizes_to_nothing_gets_the_hashed_slot() {
        let slot = api_key_env_for("日本");
        assert!(slot.starts_with("CUSTOM_"), "{slot}");
        assert!(slot.ends_with("_API_KEY"), "{slot}");
        assert_eq!(slot, format!("CUSTOM_{}_API_KEY", fnv1a32_hex("日本")));
    }

    #[test]
    fn a_leading_digit_gets_the_custom_prefix() {
        assert_eq!(api_key_env_for("129"), "CUSTOM_129_API_KEY");
    }

    #[test]
    fn the_hash_is_the_fnv1a_of_the_trimmed_utf16_units() {
        assert_eq!(fnv1a32_hex(""), fnv1a32_hex("  "));
        assert_eq!(fnv1a32_hex("a"), "e40c292c");
        assert_eq!(fnv1a32_hex("foobar"), "bf9cf968");
    }

    #[test]
    fn a_free_name_keeps_its_own_slot() {
        let providers = [entry("other", "OTHER_API_KEY")];
        let slot = free_api_key_env_for("acme", &providers, |_| false).unwrap();
        assert_eq!(slot, "ACME_API_KEY");
    }

    #[test]
    fn a_taken_slot_becomes_a_private_one() {
        let providers = [entry("acme", "ACME_API_KEY")];
        let slot = free_api_key_env_for("acme", &providers, |_| false).unwrap();
        assert!(is_private_credential_slot(&slot), "{slot}");
        assert!(slot.starts_with(PRIVATE_SLOT_PREFIX), "{slot}");
        assert_eq!(slot.len(), PRIVATE_SLOT_PREFIX.len() + 32 + "_KEY".len());
    }

    #[test]
    fn a_stored_credential_keeps_its_own_slot_out_of_reuse() {
        let providers: [ProviderEntry; 0] = [];
        let slot = free_api_key_env_for("acme", &providers, |key| key == "ACME_API_KEY").unwrap();
        assert!(is_private_credential_slot(&slot), "{slot}");
    }

    #[test]
    fn the_private_slot_shape_is_exact() {
        let id = "0123456789ABCDEF0123456789ABCDEF";
        assert!(is_private_credential_slot(&format!(
            "{PRIVATE_SLOT_PREFIX}{id}_KEY"
        )));
        assert!(!is_private_credential_slot(&format!(
            "{PRIVATE_SLOT_PREFIX}0123456789abcdef0123456789ABCDEF_KEY"
        )));
        assert!(!is_private_credential_slot(&format!(
            "{PRIVATE_SLOT_PREFIX}0123456789ABCDEF_KEY"
        )));
        assert!(!is_private_credential_slot("ACME_API_KEY"));
    }

    #[test]
    fn every_derived_slot_is_one_the_store_accepts() {
        for name in [
            "129",
            "8080-relay",
            "deepseek",
            "中转站",
            "  ",
            "!!!",
            "my relay",
        ] {
            let slot = api_key_env_for(name);
            assert!(
                is_valid_credential_key(&slot),
                "name = {name:?}, slot = {slot:?}"
            );
        }
    }

    #[test]
    fn two_relays_never_land_in_the_same_slot() {
        assert_ne!(api_key_env_for("129"), api_key_env_for("130"));
        assert_eq!(api_key_env_for("deepseek"), "DEEPSEEK_API_KEY");
    }

    #[test]
    fn a_random_source_failure_keeps_its_identity() {
        let err = CredentialSlotError::Allocate("no entropy".to_owned());
        assert_eq!(err.to_string(), "allocate credential slot: no entropy");
    }
}
