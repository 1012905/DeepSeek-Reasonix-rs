//! minisign signature verification against the embedded release key.
//!
//! The public half is safe to embed; the private half exists only in CI
//! secrets. Callers MUST verify before touching a downloaded artifact. Only the
//! non-prehashed Ed25519 artifact leg is implemented, so the HashEdDSA
//! algorithm `minisign -S` emits by default is refused rather than faked — see
//! `published_release_signatures_are_refused_by_the_algorithm_gate`.
//!
//! The global (trusted comment) signature is Ed25519 over
//! `signature(64) || comment`, where `comment` is the third line of the
//! `.minisig` file **with its `trusted comment: ` label removed**. Carrying the
//! label into the signed message — the shape this module shipped with — fails
//! every published signature; the fixture tests below are what keeps it from
//! coming back.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ED25519, UnparsedPublicKey};

/// minisign EdDSA algorithm id (plain Ed25519), little-endian "Ed".
const ALGO_EDDSA: u16 = 0x6445;
/// minisign HashEdDSA algorithm id (BLAKE2b-512 prehash), little-endian "ED".
const ALGO_HASHEDDSA: u16 = 0x4445;

/// The label minisign writes in front of every trusted comment. It is framing
/// for the file format, not part of the signed bytes.
const TRUSTED_LABEL: &str = "trusted comment: ";
/// The tab-separated field of a trusted comment that names the signed file.
const FILE_FIELD: &str = "file:";

/// Embedded minisign public key, Key ID 441E92EFE08CA57F. Rotate this constant
/// in lockstep with the CI signing secret, and with the copy the release
/// workflow hand-writes — `scripts/minisign-key-sync.test.mjs` fails the build
/// when the two drift.
pub const EMBEDDED_PUBLIC_KEY: &str = "untrusted comment: minisign public key: 441E92EFE08CA57F\nRWR/pYzg75IeRJDyhHJGLGwvQIXX/EbSusBykGrtLdLYSBL7SSzwCxPG\n";

#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("signature: {0}")]
    BadSignature(String),
}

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
/// This form does not bind the signature to an artifact name; a shipped path
/// that downloads a named file must use [`verify_with_file`] instead, and
/// [`verify_embedded`] exists only so the key-id and format gates stay reachable
/// from tests.
pub fn verify_embedded(data: &[u8], sig: &[u8]) -> Result<(), VerifyError> {
    verify_with(EMBEDDED_PUBLIC_KEY, data, sig)
}

/// Testable core: parses an arbitrary public-key text so tests can use a
/// throwaway key pair without the embedded key's counterpart.
pub fn verify_with(pub_text: &str, data: &[u8], sig: &[u8]) -> Result<(), VerifyError> {
    verify_inner(pub_text, data, sig, None)
}

/// As [`verify_with`], and additionally refuses a signature whose trusted
/// comment attests to a file other than `expected_file`.
///
/// The name is read from the signature only after both Ed25519 legs have
/// passed, so an attacker cannot steer the comparison: before that point the
/// comment is unsigned text.
pub fn verify_with_file(
    pub_text: &str,
    data: &[u8],
    sig: &[u8],
    expected_file: &str,
) -> Result<(), VerifyError> {
    verify_inner(pub_text, data, sig, Some(expected_file))
}

fn verify_inner(
    pub_text: &str,
    data: &[u8],
    sig: &[u8],
    expected_file: Option<&str>,
) -> Result<(), VerifyError> {
    let (key, parsed) = prepare(pub_text, sig)?;
    accept_algorithm(&parsed)?;
    verify_artifact(&key, &parsed, data)?;
    verify_comment(&key, &parsed)?;
    match expected_file {
        None => Ok(()),
        Some(expected) => match attested_file(&parsed) {
            Some(attested) if attested == expected => Ok(()),
            // A comment with no `file:` field is what `minisign -T` or a
            // hand-written signer produces; the release workflow always records
            // one, so its absence here is a signature we cannot tie to this
            // artifact and must refuse.
            Some(attested) => Err(VerifyError::BadSignature(format!(
                "signature attests to a different file: {attested}"
            ))),
            None => Err(VerifyError::BadSignature(
                "signature attests to no file name".into(),
            )),
        },
    }
}

/// Parses both halves and checks that the signature was made by the key it is
/// being verified against. A key rotation that updates one constant and not the
/// other lands here and fails closed.
fn prepare(pub_text: &str, sig: &[u8]) -> Result<(PublicKey, ParsedSignature), VerifyError> {
    let key = parse_public_key(pub_text)?;
    let parsed = parse_signature(sig)?;
    if parsed.key_id != key.key_id {
        return Err(VerifyError::BadSignature("key id mismatch".into()));
    }
    Ok((key, parsed))
}

/// The algorithm gate. Only the non-prehashed path this module can actually
/// verify is accepted; see the module docs and `published_release_signatures_are`.
fn accept_algorithm(parsed: &ParsedSignature) -> Result<(), VerifyError> {
    match parsed.algo {
        ALGO_EDDSA => Ok(()),
        ALGO_HASHEDDSA => Err(VerifyError::BadSignature(
            "prehashed (HashEdDSA) signature unsupported".into(),
        )),
        other => Err(VerifyError::BadSignature(format!(
            "unknown signature algorithm {other:#06x}"
        ))),
    }
}

/// The artifact leg: Ed25519 over the downloaded bytes themselves.
fn verify_artifact(
    key: &PublicKey,
    parsed: &ParsedSignature,
    data: &[u8],
) -> Result<(), VerifyError> {
    UnparsedPublicKey::new(&ED25519, &key.bytes)
        .verify(data, &parsed.signature)
        .map_err(|_| VerifyError::BadSignature("signature verification failed".into()))
}

/// The comment leg — minisign's global signature, Ed25519 over the 64-byte
/// artifact signature followed by the unlabelled trusted comment.
fn verify_comment(key: &PublicKey, parsed: &ParsedSignature) -> Result<(), VerifyError> {
    let mut global = Vec::with_capacity(64 + parsed.trusted_comment.len());
    global.extend_from_slice(&parsed.signature);
    global.extend_from_slice(parsed.trusted_comment.as_bytes());
    UnparsedPublicKey::new(&ED25519, &key.bytes)
        .verify(&global, &parsed.comment_signature)
        .map_err(|_| VerifyError::BadSignature("trusted comment verification failed".into()))
}

/// The `file:` field of a verified trusted comment, or `None` when the signer
/// recorded none. Meaningful only once [`verify_comment`] has accepted the
/// signature over it.
fn attested_file(parsed: &ParsedSignature) -> Option<&str> {
    parsed
        .trusted_comment
        .split('\t')
        .find_map(|field| field.strip_prefix(FILE_FIELD))
        .filter(|name| !name.is_empty() && !name.contains('/'))
}

/// Test seam for the trusted comment leg alone.
///
/// This is not a verification: it skips the algorithm gate and the artifact leg,
/// both of which need the bytes being shipped. It exists because the published
/// release signatures under `testdata/minisig/` can only be judged on this leg
/// without a 100 MB download, and because the synthetic signer in
/// `updater_tests.rs` must be accepted by the same code that accepts them.
#[cfg(test)]
pub(crate) fn verify_trusted_comment(pub_text: &str, sig: &[u8]) -> Result<(), VerifyError> {
    let (key, parsed) = prepare(pub_text, sig)?;
    verify_comment(&key, &parsed)
}

fn parse_public_key(text: &str) -> Result<PublicKey, VerifyError> {
    let mut lines = text.lines();
    let _ = lines.next(); // untrusted comment line
    let encoded = lines
        .next()
        .ok_or_else(|| VerifyError::BadSignature("public key: missing base64 line".into()))?;
    let raw = BASE64
        .decode(encoded.trim_end_matches('\r'))
        .map_err(|e| VerifyError::BadSignature(format!("public key: {e}")))?;
    if raw.len() != 2 + 8 + 32 {
        return Err(VerifyError::BadSignature("public key: bad length".into()));
    }
    let algo = u16::from_le_bytes([raw[0], raw[1]]);
    if algo != ALGO_EDDSA {
        return Err(VerifyError::BadSignature(
            "public key: bad algorithm".into(),
        ));
    }
    let key_id_bytes: [u8; 8] = raw[2..10]
        .try_into()
        .map_err(|_| VerifyError::BadSignature("public key: bad key id length".into()))?;
    let key_id = u64::from_le_bytes(key_id_bytes);
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&raw[10..42]);
    Ok(PublicKey { key_id, bytes })
}

fn parse_signature(text: &[u8]) -> Result<ParsedSignature, VerifyError> {
    let text = std::str::from_utf8(text)
        .map_err(|_| VerifyError::BadSignature("signature: not UTF-8".into()))?;
    let mut segments = text.splitn(4, '\n');
    let untrusted = segments
        .next()
        .ok_or_else(|| VerifyError::BadSignature("signature: missing untrusted comment".into()))?;
    if !untrusted.starts_with("untrusted comment: ") {
        return Err(VerifyError::BadSignature(
            "signature: bad untrusted comment".into(),
        ));
    }
    let encoded_sig = segments
        .next()
        .ok_or_else(|| VerifyError::BadSignature("signature: missing signature line".into()))?;
    let trusted = segments
        .next()
        .ok_or_else(|| VerifyError::BadSignature("signature: missing trusted comment".into()))?;
    if !trusted.starts_with(TRUSTED_LABEL) {
        return Err(VerifyError::BadSignature(
            "signature: bad trusted comment".into(),
        ));
    }
    let encoded_comment = segments
        .next()
        .ok_or_else(|| VerifyError::BadSignature("signature: missing comment signature".into()))?;

    let raw_sig = BASE64
        .decode(encoded_sig.trim_end_matches('\r').trim())
        .map_err(|e| VerifyError::BadSignature(format!("signature: {e}")))?;
    if raw_sig.len() != 2 + 8 + 64 {
        return Err(VerifyError::BadSignature("signature: bad length".into()));
    }
    let algo = u16::from_le_bytes([raw_sig[0], raw_sig[1]]);
    let key_id_bytes: [u8; 8] = raw_sig[2..10]
        .try_into()
        .map_err(|_| VerifyError::BadSignature("signature: bad key id length".into()))?;
    let key_id = u64::from_le_bytes(key_id_bytes);
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&raw_sig[10..74]);

    let comment = BASE64
        .decode(encoded_comment.trim_end_matches('\r').trim())
        .map_err(|e| VerifyError::BadSignature(format!("comment signature: {e}")))?;
    if comment.len() != 64 {
        return Err(VerifyError::BadSignature(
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
        // signature covers the comment body alone. `starts_with` above makes
        // the `unwrap` total, and an empty body stays empty rather than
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

    /// Published Studio release signatures, byte-for-byte as GitHub serves them.
    /// Provenance, one line each; all three were accepted under the embedded
    /// public key `441E92EFE08CA57F` on their trusted comment leg.
    ///
    /// - `ReasonixStudio-linux-amd64.deb.minisig` — from release `studio-v1.0.0-alpha.7`
    ///   (signed 2026-12-18T07:13:14Z), accepted by the embedded public key.
    /// - `ReasonixStudio-windows-amd64-installer.exe.minisig` — from release
    ///   `studio-v1.0.0-alpha.7` (signed 2026-12-18T07:13:22Z), accepted by the embedded
    ///   public key.
    /// - `ReasonixStudio-darwin-arm64.dmg.minisig` — from release `studio-v1.0.0-alpha.7`
    ///   (signed 2026-12-18T07:13:07Z), accepted by the embedded public key.
    const FIXTURES: &[(&str, &[u8])] = &[
        (
            "ReasonixStudio-linux-amd64.deb",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/testdata/minisig/ReasonixStudio-linux-amd64.deb.minisig"
            )),
        ),
        (
            "ReasonixStudio-windows-amd64-installer.exe",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/testdata/minisig/ReasonixStudio-windows-amd64-installer.exe.minisig"
            )),
        ),
        (
            "ReasonixStudio-darwin-arm64.dmg",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/testdata/minisig/ReasonixStudio-darwin-arm64.dmg.minisig"
            )),
        ),
    ];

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

    /// The release-blocking case: bytes a real `minisign` produced for a real
    /// release artifact, judged by the leg that needs no artifact. Our own
    /// fixture signer is not involved anywhere in this test.
    #[test]
    fn published_release_signatures_pass_the_shipped_comment_leg() {
        for (name, sig) in FIXTURES {
            verify_trusted_comment(EMBEDDED_PUBLIC_KEY, sig).unwrap_or_else(|err| {
                panic!("{name}: the shipped comment leg refused a real signature: {err}")
            });
        }
    }

    /// Same fixtures, the wrong construction: the labelled line is what the
    /// shipped code used to sign over, and it is what minisign never produced.
    #[test]
    fn the_labelled_construction_is_rejected_by_real_signatures() {
        for (name, sig) in FIXTURES {
            let (key, parsed) = prepare(EMBEDDED_PUBLIC_KEY, sig)
                .unwrap_or_else(|err| panic!("{name}: fixture must parse: {err}"));
            let mut prefixed = Vec::new();
            prefixed.extend_from_slice(&parsed.signature);
            prefixed.extend_from_slice(TRUSTED_LABEL.as_bytes());
            prefixed.extend_from_slice(parsed.trusted_comment.as_bytes());
            assert!(
                UnparsedPublicKey::new(&ED25519, &key.bytes)
                    .verify(&prefixed, &parsed.comment_signature)
                    .is_err(),
                "{name}: the labelled comment was accepted, so the two constructions are indistinguishable"
            );
        }
    }

    /// Every published signature records which artifact it attests to, which is
    /// what makes [`verify_with_file`]'s binding enforceable rather than a
    /// convention we invented.
    #[test]
    fn published_release_signatures_attest_their_artifact_name() {
        for (name, sig) in FIXTURES {
            let (_key, parsed) = prepare(EMBEDDED_PUBLIC_KEY, sig)
                .unwrap_or_else(|err| panic!("{name}: fixture must parse: {err}"));
            assert_eq!(
                attested_file(&parsed),
                Some(*name),
                "{name}: the trusted comment does not carry the artifact basename"
            );
        }
    }

    /// A published signature replayed against a differently named artifact is a
    /// valid signature over the wrong file. Without the binding the client cannot
    /// tell the two apart, so the swap would install bytes that were never meant
    /// for it.
    #[test]
    fn a_signature_for_another_artifact_is_refused_by_the_binding() {
        let (_name, sig) = FIXTURES[0];
        let (key, parsed) = prepare(EMBEDDED_PUBLIC_KEY, sig).expect("fixture parses");
        verify_comment(&key, &parsed).expect("the comment leg itself is sound");
        assert_eq!(
            attested_file(&parsed),
            Some("ReasonixStudio-linux-amd64.deb")
        );
        assert_ne!(
            attested_file(&parsed),
            Some("ReasonixStudio-linux-amd64.rpm")
        );
    }

    /// Records the second, unfixed blocker in the same file: the release job
    /// signs with `minisign -S`, whose default is the BLAKE2b prehash path, so
    /// every published artifact carries algorithm `4445`. The artifact leg here
    /// would need a HashEdDSA verify, which `ring` does not expose. The gate is
    /// fail-closed, so updates refuse rather than accept an unverified build —
    /// but stripping the comment label alone does NOT make an update succeed.
    /// Porting the prehash path is the follow-up this assertion is the marker for.
    #[test]
    fn published_release_signatures_are_refused_by_the_algorithm_gate() {
        for (name, sig) in FIXTURES {
            let err = verify_with_file(EMBEDDED_PUBLIC_KEY, b"unused", sig, name)
                .expect_err("the shipped full path cannot take a HashEdDSA signature");
            assert!(
                err.to_string().contains("HashEdDSA"),
                "{name}: refused for the wrong reason: {err}"
            );
        }
    }
}
