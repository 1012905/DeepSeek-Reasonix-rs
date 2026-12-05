//! minisign verification against the embedded release key.
//!
//! Parity target: `internal/platform/update/verify.go`, which the registry
//! reuses as its signature gate. The public half is safe to embed; the
//! private half exists only in CI secrets. Callers MUST verify before
//! touching any registry bytes that have not checked out.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};

use crate::registry::RegistryError;

/// Embedded minisign public key, Key ID 441E92EFE08CA57F. Rotate this
/// constant in lockstep with the CI signing secret (Go `update.publicKey`).
const EMBEDDED_PUBLIC_KEY: &str = "untrusted comment: minisign public key: 441E92EFE08CA57F\nRWR/pYzg75IeRJDyhHJGLGwvQIXX/EbSusBykGrtLdLYSBL7SSzwCxPG\n";

/// minisign EdDSA algorithm id (plain Ed25519), little-endian "Ed".
const ALGO_EDDSA: u16 = 0x6445;
/// minisign HashEdDSA algorithm id (BLAKE2b-512 prehash), little-endian "ED".
const ALGO_HASHEDDSA: u16 = 0x4445;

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
pub fn verify_embedded(data: &[u8], sig: &[u8]) -> Result<(), RegistryError> {
    verify_with(EMBEDDED_PUBLIC_KEY, data, sig)
}

/// Testable core: parses an arbitrary public-key text and verifies the
/// signature, letting tests use a throwaway key pair without the embedded
/// key's (secret) counterpart (Go `verifyWith`).
pub(crate) fn verify_with(pub_text: &str, data: &[u8], sig: &[u8]) -> Result<(), RegistryError> {
    let key = parse_public_key(pub_text)?;
    let sig = parse_signature(sig)?;
    if sig.key_id != key.key_id {
        return Err(RegistryError::BadSignature("key id mismatch".into()));
    }
    match sig.algo {
        ALGO_EDDSA => {}
        ALGO_HASHEDDSA => {
            // The CI signer emits plain EdDSA (Go `minisign.Sign`); the
            // BLAKE2b-512 prehash path is not ported. Recorded as a ledger
            // residual: no production signature takes this branch.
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
    UnparsedPublicKey::new(&ED25519, &key.bytes)
        .verify(data, &sig.signature)
        .map_err(|_| RegistryError::BadSignature("signature verification failed".into()))?;

    // The comment signature covers the message signature and the trusted
    // comment together (minisign global signature).
    let mut global = Vec::with_capacity(64 + sig.trusted_comment.len());
    global.extend_from_slice(&sig.signature);
    global.extend_from_slice(sig.trusted_comment.as_bytes());
    UnparsedPublicKey::new(&ED25519, &key.bytes)
        .verify(&global, &sig.comment_signature)
        .map_err(|_| RegistryError::BadSignature("trusted comment verification failed".into()))?;
    Ok(())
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
    if !trusted.starts_with("trusted comment: ") {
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
        trusted_comment: trusted.trim_end_matches('\r').to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
