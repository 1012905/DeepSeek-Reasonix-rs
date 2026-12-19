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

/// BLAKE2b-512, unkeyed — the digest minisign signs in the HashEdDSA format
/// (RFC 7693). Written here because no crate in the graph offers BLAKE2b; the test
/// named below pins it to the specification, up to the published artifact's length.
fn blake2b_512(data: &[u8]) -> [u8; 64] {
    let mut h = BLAKE2B_IV;
    // Parameter block: 64 output bytes, key length 0, version 4.
    h[0] ^= 0x0101_0040;
    let mut counter: u64 = 0;
    let mut rest = data;
    while rest.len() > 128 {
        let (block, tail) = rest.split_at(128);
        counter = counter.wrapping_add(128);
        blake2b_compress(&mut h, block, counter, 0);
        rest = tail;
    }
    // The final block is zero-padded, and its counter carries only the bytes
    // actually consumed, so a padded tail cannot impersonate a longer input.
    let mut last = [0u8; 128];
    last[..rest.len()].copy_from_slice(rest);
    counter = counter.wrapping_add(rest.len() as u64);
    blake2b_compress(&mut h, &last, counter, u64::MAX);
    let mut out = [0u8; 64];
    for (i, word) in h.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// One compression: the state, a 128-byte block, the byte counter, and the
/// final-block flag XORed into word 14.
fn blake2b_compress(h: &mut [u64; 8], block: &[u8], counter: u64, flag: u64) {
    let mut m = [0u64; 16];
    for (i, word) in block.as_chunks::<8>().0.iter().enumerate() {
        m[i] = u64::from_le_bytes(*word);
    }
    let mut v = [0u64; 16];
    v[..8].copy_from_slice(h);
    v[8..].copy_from_slice(&BLAKE2B_IV);
    v[12] ^= counter;
    v[14] ^= flag;
    for round in 0..12 {
        let s = BLAKE2B_SIGMA[round % 10];
        blake2b_g(&mut v, 0, 4, 8, 12, m[s[0]], m[s[1]]);
        blake2b_g(&mut v, 1, 5, 9, 13, m[s[2]], m[s[3]]);
        blake2b_g(&mut v, 2, 6, 10, 14, m[s[4]], m[s[5]]);
        blake2b_g(&mut v, 3, 7, 11, 15, m[s[6]], m[s[7]]);
        blake2b_g(&mut v, 0, 5, 10, 15, m[s[8]], m[s[9]]);
        blake2b_g(&mut v, 1, 6, 11, 12, m[s[10]], m[s[11]]);
        blake2b_g(&mut v, 2, 7, 8, 13, m[s[12]], m[s[13]]);
        blake2b_g(&mut v, 3, 4, 9, 14, m[s[14]], m[s[15]]);
    }
    for i in 0..8 {
        h[i] ^= v[i] ^ v[i + 8];
    }
}

/// RFC 7693's mixing function over the four state lanes `a, b, c, d`, with the
/// rotations 32, 24, 16 and 63 that make BLAKE2b distinct from BLAKE2s.
fn blake2b_g(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

/// BLAKE2b's IV: SHA-512's, the fractional parts of the square roots of 2..31.
const BLAKE2B_IV: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

/// The twelve rounds read these ten message schedules, cycling as RFC 7693 says.
const BLAKE2B_SIGMA: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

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
    /// with `b2sum -l 512` over the downloaded asset.
    const PUBLISHED_ARTIFACT: &str = "ReasonixStudio-windows-amd64-bootstrap.exe";
    /// `sc`, the prehash the published artifact leg signs, as hex.
    const PUBLISHED_SC_HEX: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/minisig/ReasonixStudio-windows-amd64-bootstrap.exe.blake2b-512.txt"
    ));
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
    /// different file. The prehash itself is pinned to RFC 7693 by
    /// [`blake2b_512_matches_the_specification`].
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

    /// The prehash a release gate trusts has to be the prehash minisign used. These are
    /// RFC 7693's vectors, plus long inputs at the published artifact's own length —
    /// 502,272 is exactly 3,924 blocks, so the pair pins both the exact-multiple path
    /// and the one byte past it. Re-derive any of them with `b2sum -l 512`.
    #[test]
    fn blake2b_512_matches_the_specification() {
        let hex = |d: &[u8; 64]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        for (input, expected) in [
            (
                &b""[..],
                "786a02f742015903c6c6fd852552d272912f4740e15847618a86e217f71f5419\
                 d25e1031afee585313896444934eb04b903a685b1448b755d56f701afe9be2ce",
            ),
            (
                &b"abc"[..],
                "ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d1\
                 7d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923",
            ),
            (
                vec![b'a'; 128].as_slice(),
                "fc6c71f688f43ea7d60817478808f3cac753e61571865c95adbc2d9122c943a7\
                 6b92c2cb1047ef3fe7bf6e436ec1d0a99a9e5b216780bf7fed9d7ca91d3a8f3b",
            ),
            (
                vec![b'a'; 129].as_slice(),
                "55e6e0eb418149a8af92fd9ddc99254781b2f522a131b4f4d984404b71a00e11\
                 67b8124d5dcddd4c6977b299392335d6edd303da6d344d74bbef2d38101b232b",
            ),
            (
                vec![b'x'; 140].as_slice(),
                "89197ad2252ab9710a98d88a1ec592747bf71cbd366d75f54150bba57b0911fd\
                 15abb1dfc320cdf4a0fc60a4484367c3c9fc5c214e6913e6de717145bf9f2bd2",
            ),
            (
                vec![b'y'; 400].as_slice(),
                "4013576edd8d1f4eb120b2dd8e0e10aaf9dbecc7c25f7bc02c7d41a4d848bf95\
                 d8cb62a96130a65326164c935355fa090e446efd8c1f6a7f99fcd9aa464d3308",
            ),
            (
                vec![0x41u8; 502_272].as_slice(),
                "f08cfc405510540d5e697a3eb66901c02382b9f8fed6c82e826bfe524da98393\
                 702e608cd3d294209062c5284c370455b020f5cc21c12d09cb892a2c7c4633bd",
            ),
            (
                vec![0x5au8; 502_273].as_slice(),
                "0e27bdb99631fe56b2591183be12ebcddebf8ab09432cb129acfa7f5aa0e121e\
                 e94fd4f26fdff3f3451ec951d41392a09989f827c41d1f17c1778ef583e70f60",
            ),
            (
                vec![0u8; 300_000].as_slice(),
                "aac3a972ef93fba06b1120cf6d7e119ae9e2ace078fd0288f532af6c679faaf4\
                 174b7d7be0681bb19f84d9a670992d68b4cc08c4d1a365d6191593b04b120b55",
            ),
        ] {
            assert_eq!(
                hex(&blake2b_512(input)),
                expected,
                "{}-byte input",
                input.len()
            );
        }
        // The committed fixture reaches the artifact leg unchanged: the bytes the
        // acceptance test hands the shipped call are these 128 characters, parsed,
        // with nothing dropped or reordered.
        assert_eq!(hex(&published_sc()), PUBLISHED_SC_HEX.trim());
    }

    /// The published pair, paired and parsed the way the install path does it, so each
    /// test below names the single leg it judges.
    fn published() -> (PublicKey, ParsedSignature) {
        prepare(EMBEDDED_PUBLIC_KEY, PUBLISHED_SIG)
            .expect("the published sidecar parses and carries the embedded key id")
    }

    /// `sc` as bytes. A fixture that is not 64 bytes of hex fails here rather than
    /// masquerading as a refused signature.
    fn published_sc() -> [u8; 64] {
        let hex = PUBLISHED_SC_HEX.trim();
        assert_eq!(hex.len(), 128, "the digest fixture is 64 bytes, in hex");
        let mut out = [0u8; 64];
        for (byte, pair) in out.iter_mut().zip(hex.as_bytes().chunks(2)) {
            let pair = std::str::from_utf8(pair).expect("hex is ASCII");
            *byte = u8::from_str_radix(pair, 16).expect("the digest fixture is hex");
        }
        out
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
