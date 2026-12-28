//! minisign signature verification against the embedded release key.
//!
//! The public half is safe to embed; the private half exists only in CI
//! secrets. Callers MUST verify before touching a downloaded artifact. Both
//! artifact formats are verified: the classic `Ed25519` leg signs the artifact
//! bytes, and the `HashEdDSA` leg — what `minisign -S` writes by default — signs
//! the artifact's 64-byte unkeyed BLAKE2b-512 digest. Nothing else is accepted.
//!
//! The two formats differ ONLY in the artifact leg's message. The global
//! (trusted comment) signature is plain Ed25519 over `signature(64) || comment`
//! in both, where `comment` is the third line of the `.minisig` file **with its
//! `trusted comment: ` label removed**. Carrying the label into the signed
//! message — the shape this module shipped with — fails every published
//! signature; the fixture tests below are what keeps it from coming back.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use reasonix_core::blake2b::blake2b_512;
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

/// The algorithm gate: the two Ed25519 formats minisign writes. An unknown code
/// is refused rather than guessed at, so a future format lands as a refusal.
fn accept_algorithm(parsed: &ParsedSignature) -> Result<(), VerifyError> {
    match parsed.algo {
        ALGO_EDDSA | ALGO_HASHEDDSA => Ok(()),
        other => Err(VerifyError::BadSignature(format!(
            "unknown signature algorithm {other:#06x}"
        ))),
    }
}

/// The artifact leg: plain Ed25519 over the downloaded bytes for the classic
/// format, and over their BLAKE2b-512 digest for HashEdDSA. The algorithm field
/// alone picks the message, so the two never stand in for each other.
fn verify_artifact(
    key: &PublicKey,
    parsed: &ParsedSignature,
    data: &[u8],
) -> Result<(), VerifyError> {
    match parsed.algo {
        ALGO_HASHEDDSA => verify_over(&key.bytes, parsed, &blake2b_512(data)),
        _ => verify_over(&key.bytes, parsed, data),
    }
}

/// The Ed25519 check the artifact leg ends in, over whichever message the
/// algorithm field named. Split out because a `4445` signature is judged on the
/// 64-byte prehash and nothing else, so the published fixture carries that digest
/// rather than the several-hundred-KB artifact it was taken over.
fn verify_over(
    pub_bytes: &[u8; 32],
    parsed: &ParsedSignature,
    message: &[u8],
) -> Result<(), VerifyError> {
    UnparsedPublicKey::new(&ED25519, pub_bytes)
        .verify(message, &parsed.signature)
        .map_err(|_| VerifyError::BadSignature("signature verification failed".into()))
}

/// The comment leg — minisign's global signature: plain Ed25519 over the 64-byte
/// artifact signature followed by the unlabelled trusted comment, in both formats.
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
/// both of which need the bytes being shipped. It exists because three published
/// signatures under `testdata/minisig/` cover artifacts too large to commit — they
/// are judged one step short of the accept path there — and because the synthetic
/// signer in `updater_tests.rs` must be accepted by the same code that accepts them.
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
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::path::{Path, PathBuf};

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

    /// One published release pair. GitHub serves `ReasonixStudio-windows-amd64-bootstrap.exe`
    /// — 502,272 bytes — under release `studio-v1.0.0-alpha.7`, signed
    /// 2026-12-18T07:13:19Z with algorithm `4445`, and the sidecar beside it is
    /// committed whole. Of the artifact itself only its BLAKE2b-512 digest is kept:
    /// that 64-byte prehash is all a `4445` signature ever sees of the download, and
    /// a build product of that size is permanent history weight for one test leg.
    /// Nothing here re-signed anything; re-derive the fixture from the public release
    /// with `b2sum -l 512` over the downloaded asset, and record it under that
    /// release's tag in the manifest below.
    const PUBLISHED_ARTIFACT: &str = "ReasonixStudio-windows-amd64-bootstrap.exe";
    /// The prehash manifest: each committed `sc` is keyed to the release tag it was
    /// measured from, so a moved pin has no digest to keep. Entries are append-only.
    const PUBLISHED_SC_FILE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/minisig/published-sc.json"
    ));
    /// The release [`PUBLISHED_SIG`] was published under, which is the manifest key
    /// its paired digest lives at.
    const PUBLISHED_SIG_TAG: &str = "studio-v1.0.0-alpha.7";
    const PUBLISHED_SIG: &[u8] = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/minisig/ReasonixStudio-windows-amd64-bootstrap.exe.minisig"
    ));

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

    /// Records what the algorithm gate used to do: refuse every published release
    /// before either leg ran. The three artifacts above are too large to commit, so
    /// they are judged one step short of the accept path — the refusal must come
    /// from the artifact leg, which means the gate let them through.
    #[test]
    fn published_signatures_now_reach_the_artifact_leg() {
        for (name, sig) in FIXTURES {
            let err = verify_with_file(EMBEDDED_PUBLIC_KEY, b"not the artifact", sig, name)
                .expect_err("the bytes are wrong, so no signature can cover them");
            assert!(
                err.to_string().contains("signature verification failed"),
                "{name}: stopped before the artifact leg: {err}"
            );
        }
    }

    /// The release-blocking assertion: the sidecar GitHub publishes for a real Studio
    /// artifact, through the shipped legs in the shipped order, with the committed
    /// prehash standing in for the download. Nothing in this tree signed what is
    /// accepted here, and a digest minisign did not produce cannot verify.
    #[test]
    fn a_published_hashed_signature_verifies_every_leg() {
        let (key, parsed) = published();
        assert_eq!(
            parsed.algo, ALGO_HASHEDDSA,
            "the fixture stopped being the format `minisign -S` writes"
        );
        accept_algorithm(&parsed).expect("the gate takes the format releases are in");
        verify_over(&key.bytes, &parsed, &published_sc())
            .expect("a published HashEdDSA release must verify over its prehash");
        verify_comment(&key, &parsed).expect("the comment leg of the same sidecar holds");
        assert_eq!(
            attested_file(&parsed),
            Some(PUBLISHED_ARTIFACT),
            "the published comment no longer names the asset this fixture pair is for"
        );
    }

    /// `sc` is the whole artifact leg for a `4445` signature, so a wrong digest is a
    /// wrong signature. This is the assertion the removed 502 KB fixture carried as a
    /// flipped byte in the artifact itself.
    #[test]
    fn a_corrupted_prehash_is_refused() {
        let (key, parsed) = published();
        let mut one_bit = published_sc();
        one_bit[0] ^= 0x01;
        let err = verify_over(&key.bytes, &parsed, &one_bit)
            .expect_err("one flipped digest bit must not verify");
        assert!(
            err.to_string().contains("signature verification failed"),
            "refused for the wrong reason: {err}"
        );
        let someone_elses = blake2b_512(b"not the artifact");
        let err = verify_over(&key.bytes, &parsed, &someone_elses)
            .expect_err("another input's digest must not pass either");
        assert!(
            err.to_string().contains("signature verification failed"),
            "refused for the wrong reason: {err}"
        );
    }

    /// Where `sc` comes from in production: the artifact leg hashes the bytes it is
    /// handed, so a sidecar built over one file's digest is refused for a same-length
    /// different file. The prehash itself is pinned to RFC 7693 beside its
    /// definition, in `reasonix_core::blake2b`.
    #[test]
    fn the_artifact_leg_hashes_the_file_it_is_handed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("app.bin");
        let (pub_text, kp) = throwaway_keypair();
        let comment = "timestamp:1700000000\tfile:app.bin";
        std::fs::write(&path, b"abc").expect("write the artifact");
        let data = std::fs::read(&path).expect("read it back");
        verify_with_file(
            &pub_text,
            &data,
            &sidecar(&kp, ALGO_HASHEDDSA, &blake2b_512(&data), comment),
            "app.bin",
        )
        .expect("a sidecar over BLAKE2b-512(file) verifies against that file");
        std::fs::write(&path, b"abd").expect("rewrite the artifact");
        let swapped = std::fs::read(&path).expect("read it back");
        assert_eq!(swapped.len(), data.len(), "only the content may differ");
        let err = verify_with_file(
            &pub_text,
            &swapped,
            &sidecar(&kp, ALGO_HASHEDDSA, &blake2b_512(&data), comment),
            "app.bin",
        )
        .expect_err("the digest of other bytes must not pass for these");
        assert!(
            err.to_string().contains("signature verification failed"),
            "refused for the wrong reason: {err}"
        );
    }

    /// The `file:` binding on the hashed format: both legs hold over the bytes, and the
    /// install still refuses because the signer attested a different asset name.
    #[test]
    fn a_hashed_signature_under_another_attested_name_is_refused() {
        let (pub_text, kp) = throwaway_keypair();
        let data = b"installer bytes";
        let other = "ReasonixStudio-windows-amd64-bootstrap.exe";
        let err = verify_with_file(
            &pub_text,
            data,
            &sidecar(
                &kp,
                ALGO_HASHEDDSA,
                &blake2b_512(data),
                &format!("timestamp:1700000000\tfile:{other}"),
            ),
            "ReasonixStudio-windows-amd64-installer.exe",
        )
        .expect_err("a signature recorded for another asset must not install this one");
        assert!(
            err.to_string()
                .contains(&format!("attests to a different file: {other}")),
            "refused for the wrong reason: {err}"
        );
    }

    /// A bit flipped inside the artifact signature is caught by the artifact leg, so
    /// the acceptance above is the Ed25519 check and not a parse that stopped.
    #[test]
    fn a_tampered_byte_in_a_published_signature_is_refused() {
        let (key, _parsed) = published();
        let sig = tampered_signature_byte(PUBLISHED_SIG, 8);
        let (_key, mutated) = prepare(EMBEDDED_PUBLIC_KEY, &sig)
            .expect("only the signature bits changed, not the framing");
        let err = verify_over(&key.bytes, &mutated, &published_sc())
            .expect_err("a mutated signature must not verify");
        assert!(
            err.to_string().contains("signature verification failed"),
            "refused for the wrong reason: {err}"
        );
    }

    /// A trusted comment rewritten to attest another name fails the comment leg, which
    /// is the leg whose ordering ahead of the name binding keeps unsigned text from
    /// steering the comparison. Only line three changes, so the artifact leg holds.
    #[test]
    fn a_tampered_trusted_comment_is_refused_by_the_comment_leg() {
        let (key, original) = published();
        let text = std::str::from_utf8(PUBLISHED_SIG).expect("a published sidecar is UTF-8");
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        lines[2] = lines[2].replace("bootstrap", "installer");
        let tampered = lines.join("\n").into_bytes();
        let (_key, mutated) = prepare(EMBEDDED_PUBLIC_KEY, &tampered)
            .expect("the rewritten sidecar still parses and pairs");
        assert_eq!(
            mutated.signature, original.signature,
            "the comment rewrite changed the artifact signature too"
        );
        verify_over(&key.bytes, &mutated, &published_sc())
            .expect("the artifact leg is untouched, so the refusal below is the comment's");
        let err =
            verify_comment(&key, &mutated).expect_err("an unsigned comment is not an attestation");
        assert!(
            err.to_string()
                .contains("trusted comment verification failed"),
            "refused for the wrong reason: {err}"
        );
    }

    /// The key-id pairing runs ahead of the algorithm gate, so a signature from some
    /// other key cannot even reach the format it is written in — and never reads the
    /// artifact, which is why a placeholder stands here.
    #[test]
    fn a_published_signature_under_a_foreign_key_id_is_refused() {
        let key = parse_public_key(EMBEDDED_PUBLIC_KEY).expect("the embedded key parses");
        let mut raw = Vec::new();
        raw.extend_from_slice(&ALGO_EDDSA.to_le_bytes());
        raw.extend_from_slice(&(key.key_id ^ 1).to_le_bytes());
        raw.extend_from_slice(&key.bytes);
        let pub_text = format!(
            "untrusted comment: minisign public key: {:X}\n{}\n",
            key.key_id ^ 1,
            BASE64.encode(&raw)
        );
        let err = verify_with_file(
            &pub_text,
            b"never consulted",
            PUBLISHED_SIG,
            PUBLISHED_ARTIFACT,
        )
        .expect_err("a rotated key must not verify the old signatures");
        assert!(
            err.to_string().contains("key id mismatch"),
            "refused for the wrong reason: {err}"
        );
    }

    /// The gate still refuses a code it does not know, and refuses before either leg
    /// runs: only the two algorithm bytes of a real sidecar were rewritten, and the
    /// artifact is never read.
    #[test]
    fn an_unknown_algorithm_code_is_still_refused() {
        const ALGO_UNLISTED: u16 = 0x5a5a;
        let sig = with_algorithm(PUBLISHED_SIG, ALGO_UNLISTED);
        let err = verify_with_file(
            EMBEDDED_PUBLIC_KEY,
            b"never consulted",
            &sig,
            PUBLISHED_ARTIFACT,
        )
        .expect_err("an algorithm this module does not implement must not pass");
        assert!(
            err.to_string()
                .contains("unknown signature algorithm 0x5a5a"),
            "refused for the wrong reason: {err}"
        );
    }

    /// The two formats differ only in what the artifact leg signs, and the
    /// algorithm field is what picks it. Crossing them must fail both ways, or the
    /// hashed path is a free pass for anyone who can get a digest signed.
    #[test]
    fn the_algorithm_field_selects_the_signed_message() {
        let (pub_text, kp) = throwaway_keypair();
        let data = b"reasonix studio artifact bytes";
        let digest = blake2b_512(data);
        let comment = "timestamp:1700000000\tfile:app.bin";
        verify_with_file(
            &pub_text,
            data,
            &sidecar(&kp, ALGO_HASHEDDSA, &digest, comment),
            "app.bin",
        )
        .expect("a HashEdDSA signature over the digest verifies");
        verify_with_file(
            &pub_text,
            data,
            &sidecar(&kp, ALGO_EDDSA, data, comment),
            "app.bin",
        )
        .expect("the classic format still verifies");
        assert!(
            verify_with_file(
                &pub_text,
                data,
                &sidecar(&kp, ALGO_HASHEDDSA, data, comment),
                "app.bin"
            )
            .is_err(),
            "a hashed-labelled signature over the raw bytes was accepted"
        );
        assert!(
            verify_with_file(
                &pub_text,
                data,
                &sidecar(&kp, ALGO_EDDSA, &digest, comment),
                "app.bin"
            )
            .is_err(),
            "a classic-labelled signature over the digest was accepted"
        );
    }

    /// The committed `sc` fixture reaches the artifact leg unchanged: these 128 hex
    /// characters parse, in order, back to the bytes the acceptance test hands the
    /// shipped call. The hash itself is pinned to RFC 7693 beside its definition, in
    /// `reasonix_core::blake2b`.
    #[test]
    fn the_committed_prehash_fixture_parses_as_the_digest_it_claims() {
        let (asset, claimed) = published_fields(PUBLISHED_SIG_TAG)
            .unwrap_or_else(|fault| panic!("the committed prehash entry is unusable: {fault}"));
        assert_eq!(asset, PUBLISHED_ARTIFACT, "the entry names another asset");
        assert_eq!(claimed.len(), 128, "the digest fixture is 64 bytes, in hex");
        assert!(
            claimed
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "the fixture is lowercase hex, the form a digest renders to"
        );
        let rendered = published_sc()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert_eq!(rendered, claimed, "parsing the fixture reordered its bytes");
    }

    /// The scoping that keeps a moved release pin from keeping an old digest: each
    /// published release is its own manifest key, the committed pair reads only its
    /// own, and an unlisted tag is a refusal rather than a nearest match.
    #[test]
    fn each_published_prehash_is_keyed_to_its_release_tag() {
        let older = published_fields(PUBLISHED_SIG_TAG).expect("alpha.7 entry");
        let newer = published_fields("studio-v1.0.0-alpha.8").expect("alpha.8 entry");
        assert_eq!(older.0, newer.0, "both entries describe the same asset");
        assert_ne!(
            older.1, newer.1,
            "two releases share a bootstrap digest, so the scoping reads as decoration"
        );
        assert_eq!(
            published_fields("studio-v1.0.0-alpha.99"),
            Err(ScFault::Absent("studio-v1.0.0-alpha.99".into())),
            "an unlisted tag fell back instead of refusing"
        );
    }

    /// The published pair, paired and parsed the way the install path does it, so each
    /// test below names the single leg it judges.
    fn published() -> (PublicKey, ParsedSignature) {
        prepare(EMBEDDED_PUBLIC_KEY, PUBLISHED_SIG)
            .expect("the published sidecar parses and carries the embedded key id")
    }

    /// The env the live CI leg fills in, each naming one downloaded file. An unset
    /// name is a leg that fetched nothing, so it fails rather than skipping.
    const LIVE_ARTIFACT: &str = "REASONIX_LIVE_ARTIFACT";
    const LIVE_SIDECAR: &str = "REASONIX_LIVE_SIDECAR";
    const LIVE_FIXTURE: &str = "REASONIX_LIVE_FIXTURE_ARTIFACT";
    /// The release the leg was dispatched against. It is the leg's own job environment
    /// — the same value its download URLs interpolate — so the expected digest is
    /// keyed to the tag the bytes arrived from, not to a second copy of the pin.
    const STUDIO_TAG: &str = "STUDIO_TAG";

    /// The shipped verifier against the bytes and the sidecar GitHub publishes today,
    /// as one pair: the same public call the install path makes, with the artifact it
    /// binds read from a live download instead of a committed digest.
    ///
    /// What this accepts is a published signature over published bytes. It is not a
    /// claim that those bytes are safe to run, and nothing here inspects them.
    #[test]
    #[ignore = "consumes a live download; run as `cargo test -p reasonix-serve --lib -- --ignored live_published`"]
    fn the_shipped_verifier_accepts_a_live_published_sidecar() {
        let (artifact_path, artifact) = live_pair(LIVE_ARTIFACT);
        let (_sidecar_path, sidecar) = live_pair(LIVE_SIDECAR);
        let attested = attested_name(&artifact_path);
        verify_with_file(EMBEDDED_PUBLIC_KEY, &artifact, &sidecar, attested).unwrap_or_else(|err| {
            panic!("{attested}: the shipped verifier refused a signature GitHub published over bytes GitHub published: {err}")
        });
    }

    /// The committed prehash's provenance, against the published file it claims to be
    /// the digest of — read under the tag this leg was dispatched with, so a moved pin
    /// resolves to its own entry or refuses rather than keeping the old digest. No gate
    /// had run the `b2sum -l 512` the note beside that fixture cites.
    #[test]
    #[ignore = "consumes a live download; run in the same CI leg as the live published sidecar test"]
    fn the_committed_prehash_fixture_matches_the_live_published_bytes() {
        let tag = match std::env::var(STUDIO_TAG) {
            Ok(tag) if !tag.is_empty() => tag,
            _ => panic!("{}", ScFault::Unpinned(STUDIO_TAG)),
        };
        let (asset, hex) = published_fields(&tag).unwrap_or_else(|fault| panic!("{tag}: {fault}"));
        let (path, bytes) = live_pair(LIVE_FIXTURE);
        assert_eq!(
            attested_name(&path),
            PUBLISHED_ARTIFACT,
            "the live download is not the asset the committed digest names"
        );
        assert_eq!(
            asset,
            PUBLISHED_ARTIFACT,
            "{}",
            ScFault::Malformed(tag.clone(), "asset")
        );
        assert_eq!(
            blake2b_512(&bytes),
            digest_hex(&tag, &hex),
            "{}",
            ScFault::Stale(tag)
        );
    }

    /// A path the live leg was told about, and the bytes under it. An empty file is
    /// refused here; a truncated one is refused by the caller that hashes it, because
    /// a `4445` leg signs the whole download.
    fn live_pair(var: &str) -> (PathBuf, Vec<u8>) {
        let path = PathBuf::from(std::env::var_os(var).unwrap_or_else(|| {
            panic!(
                "{var} is unset: this leg proves nothing without the download CI was told to fetch"
            )
        }));
        let bytes =
            std::fs::read(&path).unwrap_or_else(|err| panic!("read {var} at {path:?}: {err}"));
        assert!(!bytes.is_empty(), "{var} names an empty file: {path:?}");
        (path, bytes)
    }

    /// The name the install path binds to: `artifact_name` takes it from the catalog
    /// URL, and the leg saves each download under that same basename.
    fn attested_name(path: &Path) -> &str {
        path.file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| panic!("the live download has no usable basename: {path:?}"))
    }

    /// `sc` as bytes: 128 lowercase hex characters, or a typed refusal naming the tag
    /// and field, so a malformed entry never masquerades as a refused signature.
    fn digest_hex(tag: &str, hex: &str) -> [u8; 64] {
        let lowercase_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        assert!(
            hex.len() == 128 && hex.bytes().all(lowercase_hex),
            "{}",
            ScFault::Malformed(tag.to_string(), "blake2b_512_hex")
        );
        let mut out = [0u8; 64];
        for (byte, pair) in out.iter_mut().zip(hex.as_bytes().chunks(2)) {
            let pair = std::str::from_utf8(pair).expect("checked hex is ASCII");
            *byte = u8::from_str_radix(pair, 16).expect("checked pairs are hex");
        }
        out
    }

    /// Why a release's recorded prehash could not be read, or did not hold: an
    /// unlisted tag is a bump that left the fixture behind, a malformed field is a
    /// manifest that stopped being one, a stale digest is a release whose asset
    /// changed under its own tag, and a pending entry is a release that has not
    /// published yet. Each is a different thing to fix.
    #[derive(Debug, PartialEq, Eq, thiserror::Error)]
    enum ScFault {
        #[error("{0} is unset: no release tag pins which prehash to check")]
        Unpinned(&'static str),
        #[error("published-sc.json carries no prehash entry for {0}")]
        Absent(String),
        #[error("published-sc.json entry {0} has no usable {1}")]
        Malformed(String, &'static str),
        #[error("the prehash recorded for {0} is not this published file's digest")]
        Stale(String),
        #[error(
            "published-sc.json declares {0} pending — measure the digest after the release publishes"
        )]
        Pending(String),
    }

    /// The key an entry carries in place of a digest: its own tag, so a declaration
    /// cannot be copied to another entry and a non-string is no declaration.
    const PENDING_KEY: &str = "pending_publish";

    /// The manifest entry recorded for `tag`: the asset name its digest was measured
    /// over, and the hex itself.
    fn published_fields(tag: &str) -> Result<(String, String), ScFault> {
        entry_fields(PUBLISHED_SC_FILE, tag)
    }

    /// One entry of one manifest text. A declared-pending entry has no digest to hand
    /// back, so it refuses with its own cause instead of a missing-field fault.
    fn entry_fields(manifest: &str, tag: &str) -> Result<(String, String), ScFault> {
        let root =
            serde_json::from_str::<serde_json::Value>(manifest).expect("the manifest is JSON");
        let Some(entries) = root.get("entries") else {
            return Err(ScFault::Malformed(tag.to_string(), "entries"));
        };
        let Some(entry) = entries.get(tag) else {
            return Err(ScFault::Absent(tag.to_string()));
        };
        let asset = entry
            .get("asset")
            .and_then(|value| value.as_str())
            .ok_or_else(|| ScFault::Malformed(tag.to_string(), "asset"))?;
        let hex = entry
            .get("blake2b_512_hex")
            .and_then(|value| value.as_str());
        if entry.get(PENDING_KEY).and_then(|value| value.as_str()) != Some(tag) {
            let hex = hex.ok_or_else(|| ScFault::Malformed(tag.to_string(), "blake2b_512_hex"))?;
            return Ok((asset.to_string(), hex.to_string()));
        }
        Err(match hex {
            Some(_) => ScFault::Malformed(tag.to_string(), PENDING_KEY),
            None => ScFault::Pending(tag.to_string()),
        })
    }

    /// A one-entry manifest, so the declared shapes are judged without a second
    /// committed fixture.
    fn sc_manifest(tag: &str, entry: serde_json::Value) -> String {
        serde_json::json!({
            "schema": "reasonix-published-prehash-v1",
            "entries": { tag: entry },
        })
        .to_string()
    }

    #[test]
    fn a_declared_pending_release_names_its_own_cause() {
        let tag = "studio-v9.9.9";
        let manifest = sc_manifest(
            tag,
            serde_json::json!({"asset": PUBLISHED_ARTIFACT, PENDING_KEY: tag}),
        );
        assert_eq!(
            entry_fields(&manifest, tag),
            Err(ScFault::Pending(tag.into())),
            "a pending release read as a field it does not carry"
        );
    }

    #[test]
    fn a_pending_declaration_says_so_and_not_that_the_field_is_missing() {
        let tag = "studio-v9.9.9";
        let manifest = sc_manifest(
            tag,
            serde_json::json!({"asset": PUBLISHED_ARTIFACT, PENDING_KEY: tag}),
        );
        let fault = entry_fields(&manifest, tag).expect_err("the pending entry has no digest");
        let said = fault.to_string();
        assert!(said.contains("pending"), "{said}");
        assert!(
            said.contains("after the release publishes"),
            "{said} does not say when the digest exists"
        );
        assert!(
            !said.contains("no usable"),
            "{said} reuses the malformed-field cause"
        );
    }

    #[test]
    fn a_declaration_beside_a_digest_is_no_declaration() {
        let tag = "studio-v9.9.9";
        let manifest = sc_manifest(
            tag,
            serde_json::json!({
                "asset": PUBLISHED_ARTIFACT,
                "blake2b_512_hex": digest('a'),
                PENDING_KEY: tag,
            }),
        );
        assert_eq!(
            entry_fields(&manifest, tag),
            Err(ScFault::Malformed(tag.into(), PENDING_KEY)),
            "one entry carried two states and read as the easier one"
        );
    }

    #[test]
    fn a_declaration_naming_another_tag_or_no_string_is_no_declaration() {
        let tag = "studio-v9.9.9";
        let borrowed = sc_manifest(
            tag,
            serde_json::json!({"asset": PUBLISHED_ARTIFACT, PENDING_KEY: "studio-v9.9.8"}),
        );
        let flag = sc_manifest(
            tag,
            serde_json::json!({"asset": PUBLISHED_ARTIFACT, PENDING_KEY: true}),
        );
        for manifest in [&borrowed, &flag] {
            assert_eq!(
                entry_fields(manifest, tag),
                Err(ScFault::Malformed(tag.into(), "blake2b_512_hex")),
                "a marker that does not name its own entry was read as one: {manifest}"
            );
        }
    }

    /// A whole BLAKE2b-512 digest in the recorded form, so a test varies one property
    /// of it rather than carrying a 128-character literal.
    fn digest(byte: char) -> String {
        byte.to_string().repeat(128)
    }

    /// The committed pair's `sc`, read from the manifest under the tag its sidecar was
    /// published under — the same lookup the live leg runs against its own tag.
    fn published_sc() -> [u8; 64] {
        let (_, hex) = published_fields(PUBLISHED_SIG_TAG)
            .unwrap_or_else(|fault| panic!("the committed prehash entry is unusable: {fault}"));
        digest_hex(PUBLISHED_SIG_TAG, &hex)
    }

    /// A throwaway pair, so the two formats can be crossed on purpose without the
    /// release secret, which this crate never holds.
    fn throwaway_keypair() -> (String, Ed25519KeyPair) {
        let kp = Ed25519KeyPair::from_seed_unchecked(&[7u8; 32]).expect("test keypair");
        let public = kp.public_key().as_ref().to_vec();
        let key_id = u64::from_le_bytes(public[..8].try_into().unwrap());
        let mut raw = Vec::new();
        raw.extend_from_slice(&ALGO_EDDSA.to_le_bytes());
        raw.extend_from_slice(&key_id.to_le_bytes());
        raw.extend_from_slice(&public);
        (
            format!(
                "untrusted comment: test public key\n{}\n",
                BASE64.encode(&raw)
            ),
            kp,
        )
    }

    /// Builds a sidecar in the format `algo` names, signing `message` however the
    /// caller chose to build it — the artifact bytes, or their digest.
    fn sidecar(kp: &Ed25519KeyPair, algo: u16, message: &[u8], comment: &str) -> Vec<u8> {
        let public = kp.public_key().as_ref().to_vec();
        let key_id = u64::from_le_bytes(public[..8].try_into().unwrap());
        let mut raw = Vec::new();
        raw.extend_from_slice(&algo.to_le_bytes());
        raw.extend_from_slice(&key_id.to_le_bytes());
        raw.extend_from_slice(kp.sign(message).as_ref());
        let mut global = raw[10..].to_vec();
        global.extend_from_slice(comment.as_bytes());
        format!(
            "untrusted comment: test signature\n{}\ntrusted comment: {comment}\n{}",
            BASE64.encode(&raw),
            BASE64.encode(kp.sign(&global).as_ref())
        )
        .into_bytes()
    }

    /// Rewrites the algorithm code inside a real sidecar, leaving both signature
    /// halves alone, so a refusal there can only have come from the gate.
    fn with_algorithm(sig: &[u8], algo: u16) -> Vec<u8> {
        let mut raw = published_sig_line(sig);
        raw[..2].copy_from_slice(&algo.to_le_bytes());
        rebuild(sig, &raw)
    }

    /// Flips one bit at `index` inside the 64-byte signature of a real sidecar,
    /// keeping the file's four-line shape intact.
    fn tampered_signature_byte(sig: &[u8], index: usize) -> Vec<u8> {
        let mut raw = published_sig_line(sig);
        raw[10 + index] ^= 0x01;
        rebuild(sig, &raw)
    }

    fn published_sig_line(sig: &[u8]) -> Vec<u8> {
        let line = std::str::from_utf8(sig)
            .expect("a published sidecar is UTF-8")
            .lines()
            .nth(1)
            .expect("the signature line")
            .to_owned();
        BASE64.decode(line).expect("published base64").to_vec()
    }

    /// Swaps the decoded signature line back in and re-encodes it, so the mutated
    /// sidecar differs from the published one in the signature bytes only.
    fn rebuild(sig: &[u8], raw: &[u8]) -> Vec<u8> {
        let mut lines: Vec<String> = std::str::from_utf8(sig)
            .expect("a published sidecar is UTF-8")
            .lines()
            .map(str::to_owned)
            .collect();
        lines[1] = BASE64.encode(raw);
        lines.join("\n").into_bytes()
    }
}
