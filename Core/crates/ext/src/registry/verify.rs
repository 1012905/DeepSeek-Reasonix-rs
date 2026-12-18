//! minisign verification against the embedded release key.
//!
//! Parity target: `internal/platform/update/verify.go`, which the registry
//! reuses as its signature gate. The public half is safe to embed; the
//! private half exists only in CI secrets. Callers MUST verify before
//! touching any registry bytes that have not checked out.
//!
//! This is a deliberate copy of `serve/src/updater/verify.rs` rather than a
//! shared module, because the two crates sit on opposite sides of the layering.
//! The duplication is why both carry the same published-signature fixture under
//! their `testdata/minisig/` and the same comment-leg assertion: a change here
//! that diverges from minisign fails there as well as in the updater.
//!
//! The global (trusted comment) signature is Ed25519 over
//! `signature(64) || comment`, where `comment` is the third line of the
//! `.minisig` file **with its `trusted comment: ` label removed**.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};

use crate::registry::RegistryError;

/// Embedded minisign public key, Key ID 441E92EFE08CA57F. Rotate this
/// constant in lockstep with the CI signing secret (Go `update.publicKey`), and
/// with the copy the release workflow hand-writes —
/// `scripts/minisign-key-sync.test.mjs` fails the build when the two drift.
const EMBEDDED_PUBLIC_KEY: &str = "untrusted comment: minisign public key: 441E92EFE08CA57F\nRWR/pYzg75IeRJDyhHJGLGwvQIXX/EbSusBykGrtLdLYSBL7SSzwCxPG\n";

/// minisign EdDSA algorithm id (plain Ed25519), little-endian "Ed".
const ALGO_EDDSA: u16 = 0x6445;
/// minisign HashEdDSA algorithm id (BLAKE2b-512 prehash), little-endian "ED".
const ALGO_HASHEDDSA: u16 = 0x4445;

/// The label minisign writes in front of every trusted comment. It is framing
/// for the file format, not part of the signed bytes.
const TRUSTED_LABEL: &str = "trusted comment: ";
/// The tab-separated field of a trusted comment that names the signed file.
const FILE_FIELD: &str = "file:";

struct PublicKey {
    key_id: u64,
    bytes: [u8; 32],
}

struct ParsedSignature {
    algo: u16,
    key_id: u64,
    signature: [u8; 64],
    comment_signature: [u8; 64],
    trusted_comment: String,
}

/// Verifies `sig` (the contents of a `.minisig` file) against the embedded
/// release key. Any error means do not trust the artifact.
///
/// The registry deliberately does not bind the signature to a `file:` name the
/// way the updater does. The index this gate protects is an asset of a different
/// repository's release (`reasonix-registry`), whose signer is not in this tree,
/// so no checked-in evidence says what it records in the trusted comment. Binding
/// to a guessed name would refuse good indexes; [`attested_file_name`] exposes the
/// field so the publisher can be confirmed before the gate is tightened.
pub fn verify_embedded(data: &[u8], sig: &[u8]) -> Result<(), RegistryError> {
    verify_with(EMBEDDED_PUBLIC_KEY, data, sig)
}

/// Testable core: parses an arbitrary public-key text and verifies the
/// signature, letting tests use a throwaway key pair without the embedded
/// key's (secret) counterpart (Go `verifyWith`).
pub(crate) fn verify_with(pub_text: &str, data: &[u8], sig: &[u8]) -> Result<(), RegistryError> {
    let (key, parsed) = prepare(pub_text, sig)?;
    match parsed.algo {
        ALGO_EDDSA => {}
        ALGO_HASHEDDSA => {
            // The BLAKE2b-512 prehash path is not ported, so it is refused
            // rather than faked. The updater's `published_release_signatures_are_`
            // test records that this branch is the one our own release artifacts
            // land on; the registry's signer lives in another repository and is
            // not covered by that evidence.
            return Err(RegistryError::BadSignature(
                "prehashed (HashEdDSA) signature unsupported".into(),
            ));
        }
        _ => {
            return Err(RegistryError::BadSignature(
                "unknown signature algorithm".into(),
            ));
        }
    }
    verify_artifact(&key, &parsed, data)?;
    verify_comment(&key, &parsed)
}

/// Parses both halves and checks that the signature was made by the key it is
/// being verified against, so a key rotation that updates one constant and not
/// the other fails closed.
fn prepare(pub_text: &str, sig: &[u8]) -> Result<(PublicKey, ParsedSignature), RegistryError> {
    let key = parse_public_key(pub_text)?;
    let parsed = parse_signature(sig)?;
    if parsed.key_id != key.key_id {
        return Err(RegistryError::BadSignature("key id mismatch".into()));
    }
    Ok((key, parsed))
}

/// The artifact leg: Ed25519 over the bytes being trusted.
fn verify_artifact(
    key: &PublicKey,
    parsed: &ParsedSignature,
    data: &[u8],
) -> Result<(), RegistryError> {
    UnparsedPublicKey::new(&ED25519, &key.bytes)
        .verify(data, &parsed.signature)
        .map_err(|_| RegistryError::BadSignature("signature verification failed".into()))
}

/// The comment leg — minisign's global signature, Ed25519 over the 64-byte
/// artifact signature followed by the unlabelled trusted comment.
fn verify_comment(key: &PublicKey, parsed: &ParsedSignature) -> Result<(), RegistryError> {
    let mut global = Vec::with_capacity(64 + parsed.trusted_comment.len());
    global.extend_from_slice(&parsed.signature);
    global.extend_from_slice(parsed.trusted_comment.as_bytes());
    UnparsedPublicKey::new(&ED25519, &key.bytes)
        .verify(&global, &parsed.comment_signature)
        .map_err(|_| RegistryError::BadSignature("trusted comment verification failed".into()))
}

/// Test seam for the trusted comment leg alone. Not a verification: it skips the
/// algorithm gate and the artifact leg, both of which need bytes a comment-only
/// check does not have. It exists so the published signatures under
/// `testdata/minisig/`, and the throwaway signer in the registry tests, are
/// judged by one construction.
#[cfg(test)]
pub(crate) fn verify_trusted_comment(pub_text: &str, sig: &[u8]) -> Result<(), RegistryError> {
    let (key, parsed) = prepare(pub_text, sig)?;
    verify_comment(&key, &parsed)
}

/// The `file:` field of a trusted comment, or `None` when the signer recorded
/// none, an empty one, or one that is not a bare basename. Meaningful only once
/// the comment leg has accepted the signature over it.
pub fn attested_file_name(sig: &[u8]) -> Result<Option<String>, RegistryError> {
    let parsed = parse_signature(sig)?;
    Ok(parsed
        .trusted_comment
        .split('\t')
        .find_map(|field| field.strip_prefix(FILE_FIELD))
        .filter(|name| !name.is_empty() && !name.contains('/'))
        .map(str::to_owned))
}

fn parse_public_key(text: &str) -> Result<PublicKey, RegistryError> {
    let mut lines = text.lines();
    let _ = lines.next(); // untrusted comment line
    let encoded = lines
        .next()
        .ok_or_else(|| RegistryError::BadSignature("public key: missing base64 line".into()))?;
    let raw = BASE64
        .decode(encoded.trim_end_matches('\r'))
        .map_err(|e| RegistryError::BadSignature(format!("public key: {e}")))?;
    if raw.len() != 2 + 8 + 32 {
        return Err(RegistryError::BadSignature("public key: bad length".into()));
    }
    let algo = u16::from_le_bytes([raw[0], raw[1]]);
    if algo != ALGO_EDDSA {
        return Err(RegistryError::BadSignature(
            "public key: bad algorithm".into(),
        ));
    }
    let key_id = u64::from_le_bytes(raw[2..10].try_into().unwrap());
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&raw[10..42]);
    Ok(PublicKey { key_id, bytes })
}

fn parse_signature(text: &[u8]) -> Result<ParsedSignature, RegistryError> {
    let text = std::str::from_utf8(text)
        .map_err(|_| RegistryError::BadSignature("signature: not UTF-8".into()))?;
    let mut segments = text.splitn(4, '\n');
    let untrusted = segments.next().ok_or_else(|| {
        RegistryError::BadSignature("signature: missing untrusted comment".into())
    })?;
    if !untrusted.starts_with("untrusted comment: ") {
        return Err(RegistryError::BadSignature(
            "signature: bad untrusted comment".into(),
        ));
    }
    let encoded_sig = segments
        .next()
        .ok_or_else(|| RegistryError::BadSignature("signature: missing signature line".into()))?;
    let trusted = segments
        .next()
        .ok_or_else(|| RegistryError::BadSignature("signature: missing trusted comment".into()))?;
    if !trusted.starts_with(TRUSTED_LABEL) {
        return Err(RegistryError::BadSignature(
            "signature: bad trusted comment".into(),
        ));
    }
    let encoded_comment = segments.next().ok_or_else(|| {
        RegistryError::BadSignature("signature: missing comment signature".into())
    })?;

    let raw_sig = BASE64
        .decode(encoded_sig.trim_end_matches('\r').trim())
        .map_err(|e| RegistryError::BadSignature(format!("signature: {e}")))?;
    if raw_sig.len() != 2 + 8 + 64 {
        return Err(RegistryError::BadSignature("signature: bad length".into()));
    }
    let algo = u16::from_le_bytes([raw_sig[0], raw_sig[1]]);
    let key_id = u64::from_le_bytes(raw_sig[2..10].try_into().unwrap());
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&raw_sig[10..74]);

    let comment = BASE64
        .decode(encoded_comment.trim_end_matches('\r').trim())
        .map_err(|e| RegistryError::BadSignature(format!("comment signature: {e}")))?;
    if comment.len() != 64 {
        return Err(RegistryError::BadSignature(
            "comment signature: bad length".into(),
        ));
    }
    let mut comment_signature = [0u8; 64];
    comment_signature.copy_from_slice(&comment);

    Ok(ParsedSignature {
        algo,
        key_id,
        signature,
        comment_signature,
        // The label is file format, not signed content: minisign's global
        // signature covers the comment body alone. `starts_with` above makes the
        // `unwrap_or_default` a no-op, and an empty body stays empty rather than
        // falling back to the labelled line.
        trusted_comment: trusted
            .trim_end_matches('\r')
            .strip_prefix(TRUSTED_LABEL)
            .unwrap_or_default()
            .to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Byte-for-byte as GitHub serves it. Provenance:
    /// - `ReasonixStudio-linux-amd64.deb.minisig` — from release
    ///   `studio-v1.0.0-alpha.7` (signed 2026-12-18T07:13:14Z), accepted by the
    ///   embedded public key `441E92EFE08CA57F` on its trusted comment leg.
    ///
    /// The same file the updater crate carries, so a change to either copy of
    /// this verifier is judged by one real-world input.
    const RELEASE_SIG: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/minisig/ReasonixStudio-linux-amd64.deb.minisig"
    ));
    const RELEASE_NAME: &str = "ReasonixStudio-linux-amd64.deb";

    #[test]
    fn embedded_public_key_parses() {
        let key = parse_public_key(EMBEDDED_PUBLIC_KEY).expect("embedded key must parse");
        assert_eq!(key.key_id, 0x441E_92EF_E08C_A57F);
    }

    #[test]
    fn tampered_signature_is_rejected() {
        let data = b"index bytes";
        let sig = b"untrusted comment: tampered\nRWR/pYzg75IeRJDyhHJGLGwvQIXX/EbSusBykGrtLdLYSBL7SSzwCxPG\ntrusted comment: timestamp:0\nRWR/pYzg75IeRJDyhHJGLGwvQIXX/EbSusBykGrtLdLYSBL7SSzwCxPG";
        assert!(verify_embedded(data, sig).is_err());
    }

    /// The release-blocking case, and the one this copy of the verifier was
    /// never checked against: bytes a real `minisign` produced, judged on the leg
    /// that needs no artifact. The throwaway signer in `registry/mod.rs` is not
    /// involved here.
    #[test]
    fn a_published_release_signature_passes_the_shipped_comment_leg() {
        verify_trusted_comment(EMBEDDED_PUBLIC_KEY, RELEASE_SIG)
            .expect("the shipped comment leg refused a real signature");
    }

    /// The construction this module shipped with, and which no published
    /// signature satisfies: the labelled line inside the signed message.
    #[test]
    fn the_labelled_construction_is_rejected_by_a_real_signature() {
        let (key, parsed) = prepare(EMBEDDED_PUBLIC_KEY, RELEASE_SIG).expect("fixture parses");
        let mut prefixed = Vec::new();
        prefixed.extend_from_slice(&parsed.signature);
        prefixed.extend_from_slice(TRUSTED_LABEL.as_bytes());
        prefixed.extend_from_slice(parsed.trusted_comment.as_bytes());
        assert!(
            UnparsedPublicKey::new(&ED25519, &key.bytes)
                .verify(&prefixed, &parsed.comment_signature)
                .is_err(),
            "the labelled comment was accepted, so the two constructions are indistinguishable"
        );
    }

    /// A comment signature flipped one bit away from a real release signature is
    /// refused, so the acceptance above is the Ed25519 check and not a parse that
    /// stopped looking.
    #[test]
    fn a_bit_flipped_in_a_release_comment_signature_is_rejected() {
        let mut sig = RELEASE_SIG.to_vec();
        // The comment signature is the fourth line; flip inside it, away from any
        // trailing newline, so the failure can only come from the leg itself.
        let mut start = 0;
        for _ in 0..3 {
            let nl = sig[start..]
                .iter()
                .position(|b| *b == b'\n')
                .expect("the fixture carries four lines");
            start += nl + 1;
        }
        sig[start + 4] ^= 0x01;
        assert_ne!(sig.as_slice(), RELEASE_SIG, "the fixture was not modified");
        assert!(verify_trusted_comment(EMBEDDED_PUBLIC_KEY, &sig).is_err());
    }

    /// What the updater binds against, recorded here because the registry does
    /// not yet bind: the field exists in the published format.
    #[test]
    fn a_published_release_signature_attests_its_artifact_name() {
        assert_eq!(
            attested_file_name(RELEASE_SIG).expect("parses").as_deref(),
            Some(RELEASE_NAME)
        );
    }
}
