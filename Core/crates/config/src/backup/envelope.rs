//! The sealed envelope: Go's `internal/ext/configbackup/envelope.go`.
//!
//! Layout is `RXCB`, one version byte, a big-endian `uint16`, the JSON header,
//! then XChaCha20-Poly1305 over the gzipped snapshot. The header is authenticated
//! as associated data, so a lowered KDF cost fails the tag rather than weakening
//! the key in silence.

use std::sync::{Mutex, MutexGuard, PoisonError};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead as _, KeyInit as _, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};

use crate::backup::items::b64;
use crate::backup::snapshot::{self, BackupError, HeaderError, Snapshot};

/// Go `MaxEnvelopeBytes` (envelope.go:18): the largest backup this build produces
/// or reads. The accounts service enforces the same bound on what it stores.
pub const MAX_ENVELOPE_BYTES: usize = 4 << 20;

/// Go `MinPassphraseRunes` (envelope.go:22). Argon2id slows a guess down; it
/// cannot make a four-letter word safe. Counted in runes, not bytes.
pub const MIN_PASSPHRASE_RUNES: usize = 10;

/// The literal KDF and AEAD names in the header (envelope.go:65,143).
pub const KDF_ARGON2ID: &str = "argon2id";
pub const AEAD_XCHACHA: &str = "xchacha20poly1305";

/// Go `envelopeMagic` (envelope.go:24).
const MAGIC: &[u8] = b"RXCB";
/// Go `envelopeVersion` (envelope.go:26).
const ENVELOPE_VERSION: u8 = 1;

/// RFC 9106's second recommended profile: 64 MiB, three passes (envelope.go:31-36).
const KDF_TIME: u32 = 3;
const KDF_MEMORY: u32 = 64 * 1024;
const KDF_THREADS: u32 = 4;
const SALT_BYTES: usize = 16;
/// `chacha20poly1305.NonceSizeX` (envelope.go:66) and `KeySize` (envelope.go:111).
const NONCE_BYTES: usize = 24;
const KEY_BYTES: usize = 32;

/// The range `open` accepts (envelope.go:146-147). Bounded on both sides so a
/// later build may raise the cost without orphaning old backups, while a hostile
/// header cannot make the reader allocate gigabytes.
const KDF_TIME_RANGE: std::ops::RangeInclusive<u32> = 1..=10;
const KDF_MEMORY_RANGE: std::ops::RangeInclusive<u32> = 8 * 1024..=256 * 1024;
const KDF_THREADS_RANGE: std::ops::RangeInclusive<u32> = 1..=16;
const SALT_RANGE: std::ops::RangeInclusive<usize> = 16..=64;

/// Go's `envelopeHeader` (envelope.go:45), field order included: the header bytes
/// are the AEAD's associated data, so they are part of the format. A missing field
/// reads as Go's zero value, which the validation arms then refuse.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct EnvelopeHeader {
    kdf: String,
    #[serde(rename = "t")]
    time: u32,
    #[serde(rename = "m")]
    memory: u32,
    #[serde(rename = "p")]
    threads: u8,
    #[serde(with = "b64")]
    salt: Vec<u8>,
    aead: String,
    #[serde(with = "b64")]
    nonce: Vec<u8>,
}

/// One Argon2id derivation at a time: each takes 64 MiB, and a loop of guesses at
/// an import must not be able to stack them. Go holds this lock in the HTTP layer
/// (backup_file.go:32); it lives here so `seal` and `open` cannot be bypassed.
static KDF: Mutex<()> = Mutex::new(());

fn kdf_turn() -> MutexGuard<'static, ()> {
    KDF.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Go `Seal` (envelope.go:56).
pub fn seal(snapshot: &Snapshot, passphrase: &str) -> Result<Vec<u8>, BackupError> {
    seal_at(
        snapshot,
        passphrase,
        KDF_TIME,
        KDF_MEMORY,
        KDF_THREADS as u8,
    )
}

/// `seal` with the KDF cost the archive should carry. Production always seals at the
/// constants above; an arm that must be reached without paying 64 MiB asks for a
/// legitimate cheaper one, so the caps and the layout below stay the real path.
fn seal_at(
    snapshot: &Snapshot,
    passphrase: &str,
    time: u32,
    memory: u32,
    threads: u8,
) -> Result<Vec<u8>, BackupError> {
    if passphrase.chars().count() < MIN_PASSPHRASE_RUNES {
        return Err(BackupError::WeakPassphrase);
    }
    let plain = snapshot::encode(snapshot)?;
    let mut salt = [0u8; SALT_BYTES];
    let mut nonce = [0u8; NONCE_BYTES];
    getrandom::fill(&mut salt).map_err(|err| BackupError::Io(err.to_string()))?;
    getrandom::fill(&mut nonce).map_err(|err| BackupError::Io(err.to_string()))?;
    let header = EnvelopeHeader {
        kdf: KDF_ARGON2ID.to_owned(),
        time,
        memory,
        threads,
        salt: salt.to_vec(),
        aead: AEAD_XCHACHA.to_owned(),
        nonce: nonce.to_vec(),
    };
    let prefix = envelope_prefix(&header)?;
    let cipher = cipher(&header, passphrase)?;
    let nonce = nonce_of(&nonce)?;
    let body = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: &plain,
                aad: &prefix,
            },
        )
        .map_err(|_| BackupError::Io("configbackup: the cipher refused its own key".to_owned()))?;
    let mut out = prefix;
    out.extend_from_slice(&body);
    if out.len() > MAX_ENVELOPE_BYTES {
        return Err(BackupError::TooLarge);
    }
    Ok(out)
}

/// Go `Open` (envelope.go:90). The size bound is checked first, so an oversized
/// envelope is turned away before anything is allocated or derived.
pub fn open(envelope: &[u8], passphrase: &str) -> Result<Snapshot, BackupError> {
    if envelope.len() > MAX_ENVELOPE_BYTES {
        return Err(BackupError::TooLarge);
    }
    let (header, prefix_len) = parse_header(envelope)?;
    let nonce = nonce_of(&header.nonce)?;
    let cipher = cipher(&header, passphrase)?;
    let plain = cipher
        .decrypt(
            &nonce,
            Payload {
                msg: &envelope[prefix_len..],
                aad: &envelope[..prefix_len],
            },
        )
        .map_err(|_| BackupError::CannotDecrypt)?;
    snapshot::decode(&plain)
}

/// The nonce as the AEAD wants it: `parse_header` already bounded the length, so a
/// refusal here would be the library contradicting its own `NonceSizeX`.
fn nonce_of(raw: &[u8]) -> Result<XNonce, BackupError> {
    XNonce::try_from(raw).map_err(|_| BackupError::Io("configbackup: nonce length".to_owned()))
}

fn cipher(header: &EnvelopeHeader, passphrase: &str) -> Result<XChaCha20Poly1305, BackupError> {
    let key = derive_key(passphrase, header)?;
    XChaCha20Poly1305::new_from_slice(&key)
        .map_err(|_| BackupError::Io("configbackup: unusable key length".to_owned()))
}

/// Go `deriveKey` (envelope.go:110): `argon2.IDKey` with the header's own
/// parameters and a 32-byte output.
fn derive_key(passphrase: &str, header: &EnvelopeHeader) -> Result<Vec<u8>, BackupError> {
    let _turn = kdf_turn();
    watch_derivation();
    let derived = derive(passphrase, header);
    release_derivation();
    derived
}

fn derive(passphrase: &str, header: &EnvelopeHeader) -> Result<Vec<u8>, BackupError> {
    let params = Params::new(
        header.memory,
        header.time,
        u32::from(header.threads),
        Some(KEY_BYTES),
    )
    .map_err(|err| BackupError::Io(format!("configbackup: rejected KDF parameters: {err}")))?;
    let mut key = vec![0u8; KEY_BYTES];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), &header.salt, &mut key)
        .map_err(|err| BackupError::Io(format!("configbackup: KDF failed: {err}")))?;
    Ok(key)
}

/// Go `envelopePrefix` (envelope.go:114).
fn envelope_prefix(header: &EnvelopeHeader) -> Result<Vec<u8>, BackupError> {
    let raw = serde_json::to_vec(header)
        .map_err(|err| BackupError::Io(format!("configbackup: encode header: {err}")))?;
    let mut buf = Vec::with_capacity(MAGIC.len() + 3 + raw.len());
    buf.extend_from_slice(MAGIC);
    buf.push(ENVELOPE_VERSION);
    buf.extend_from_slice(&(raw.len() as u16).to_be_bytes());
    buf.extend_from_slice(&raw);
    Ok(buf)
}

/// Go `parseHeader` (envelope.go:127): the arms that separate a backup from a
/// hostile byte stream, all of them answered before a single derivation.
fn parse_header(envelope: &[u8]) -> Result<(EnvelopeHeader, usize), BackupError> {
    let fixed = MAGIC.len() + 3;
    if envelope.len() < fixed || envelope[..MAGIC.len()] != *MAGIC {
        return Err(HeaderError::NotABackup.into());
    }
    if envelope[MAGIC.len()] != ENVELOPE_VERSION {
        return Err(BackupError::UnsupportedFormat);
    }
    let declared =
        u16::from_be_bytes([envelope[MAGIC.len() + 1], envelope[MAGIC.len() + 2]]) as usize;
    if envelope.len() < fixed + declared {
        return Err(HeaderError::Truncated.into());
    }
    let header: EnvelopeHeader = serde_json::from_slice(&envelope[fixed..fixed + declared])
        .map_err(|_| HeaderError::Unreadable)?;
    if header.kdf != KDF_ARGON2ID || header.aead != AEAD_XCHACHA {
        return Err(BackupError::UnsupportedFormat);
    }
    let out_of_range = !KDF_TIME_RANGE.contains(&header.time)
        || !KDF_MEMORY_RANGE.contains(&header.memory)
        || !KDF_THREADS_RANGE.contains(&u32::from(header.threads))
        || !SALT_RANGE.contains(&header.salt.len())
        || header.nonce.len() != NONCE_BYTES;
    if out_of_range {
        return Err(HeaderError::OutOfRange.into());
    }
    Ok((header, fixed + declared))
}

/// Witnesses for the KDF serialization guard. `PEAK` is the highest number of
/// derivations ever in flight, which must be one; `TOTAL` only ever grows and backs
/// the positive control that a test really derived something.
#[cfg(test)]
pub(crate) static KDF_PEAK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
static KDF_ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
static KDF_TOTAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
// A per-thread count, so an assertion that a refusal derived nothing is not polluted
// by another test running at the same time.
thread_local! {
    static HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn watch_derivation() {
    use std::sync::atomic::Ordering::SeqCst;

    let active = KDF_ACTIVE.fetch_add(1, SeqCst) + 1;
    KDF_PEAK.fetch_max(active, SeqCst);
    KDF_TOTAL.fetch_add(1, SeqCst);
    HERE.with(|cell| cell.set(cell.get() + 1));
}

#[cfg(test)]
fn release_derivation() {
    KDF_ACTIVE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
}

/// How many derivations this thread has run since the last read.
#[cfg(test)]
fn derived_here() -> usize {
    HERE.with(|cell| {
        let seen = cell.get();
        cell.set(0);
        seen
    })
}

#[cfg(test)]
fn total_derivations() -> usize {
    KDF_TOTAL.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(not(test))]
fn watch_derivation() {}

#[cfg(not(test))]
fn release_derivation() {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::snapshot::{kind, sample};
    use base64::Engine as _;
    use std::sync::atomic::Ordering::SeqCst;

    const PASSPHRASE: &str = "a passphrase of ten runes or more";
    /// The cheapest header the accepted ranges allow (envelope.go:146-147), so a test
    /// can reach an arm without paying 64 MiB for it.
    const CHEAP: (u32, u32, u8) = (1, 8 * 1024, 1);

    fn cheap_seal(snapshot: &Snapshot) -> Vec<u8> {
        seal_at(snapshot, PASSPHRASE, CHEAP.0, CHEAP.1, CHEAP.2).expect("seal")
    }

    fn header_bounds(envelope: &[u8]) -> (usize, usize) {
        let fixed = MAGIC.len() + 3;
        let declared = u16::from_be_bytes([envelope[5], envelope[6]]) as usize;
        (fixed, declared)
    }

    fn header_text(envelope: &[u8]) -> String {
        let (fixed, declared) = header_bounds(envelope);
        String::from_utf8_lossy(&envelope[fixed..fixed + declared]).into_owned()
    }

    fn parsed_header(envelope: &[u8]) -> EnvelopeHeader {
        let (fixed, declared) = header_bounds(envelope);
        serde_json::from_slice(&envelope[fixed..fixed + declared]).expect("header")
    }

    /// The same ciphertext under a different header, which is what a hostile archive
    /// or a KDF downgrade looks like on the wire.
    fn rewrite(envelope: &[u8], header: &str) -> Vec<u8> {
        let (fixed, declared) = header_bounds(envelope);
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(ENVELOPE_VERSION);
        out.extend_from_slice(&(header.len() as u16).to_be_bytes());
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(&envelope[fixed + declared..]);
        out
    }

    fn header_json(
        kdf: &str,
        time: u32,
        memory: u32,
        threads: u32,
        salt: &[u8],
        nonce: &[u8],
    ) -> String {
        let engine = base64::engine::general_purpose::STANDARD;
        format!(
            r#"{{"kdf":"{kdf}","t":{time},"m":{memory},"p":{threads},"salt":"{}","aead":"xchacha20poly1305","nonce":"{}"}}"#,
            engine.encode(salt),
            engine.encode(nonce)
        )
    }

    #[test]
    fn round_trips_at_the_production_cost() {
        let sealed = seal(&sample(), PASSPHRASE).expect("seal");
        let opened = open(&sealed, PASSPHRASE).expect("open");
        assert_eq!(opened, sample());
        assert_eq!(
            opened.created_at.offset().local_minus_utc(),
            2 * 3600,
            "the stored UTC offset must survive the round trip"
        );
        let header = parsed_header(&sealed);
        assert_eq!(header.time, KDF_TIME);
        assert_eq!(header.memory, KDF_MEMORY);
        assert_eq!(header.threads, KDF_THREADS as u8);
        assert_eq!(header.salt.len(), SALT_BYTES);
        assert_eq!(header.nonce.len(), NONCE_BYTES);
    }

    #[test]
    fn header_layout_matches_go() {
        let sealed = cheap_seal(&sample());
        assert_eq!(&sealed[..4], b"RXCB");
        assert_eq!(sealed[4], ENVELOPE_VERSION);
        let (fixed, declared) = header_bounds(&sealed);
        assert_eq!(declared, header_text(&sealed).len());
        assert_eq!(fixed, MAGIC.len() + 3);
        // Go marshals the header struct in declaration order, and those bytes are the
        // AEAD's associated data, so the order is part of the format.
        let header = header_text(&sealed);
        assert!(
            header.starts_with(r#"{"kdf":"argon2id","t":1,"m":8192,"p":1,"salt":"#),
            "{header}"
        );
        assert!(
            header.contains(r#"","aead":"xchacha20poly1305","nonce":"#),
            "{header}"
        );
        assert!(header.ends_with(r#""}"#), "{header}");
    }

    #[test]
    fn wrong_passphrase_and_tampering_are_cannot_decrypt() {
        derived_here();
        let sealed = cheap_seal(&sample());
        assert_eq!(derived_here(), 1, "the seal derived once");
        let mut flipped_tag = sealed.clone();
        let last = flipped_tag.len() - 1;
        flipped_tag[last] ^= 0xff;
        let mut flipped_body = sealed.clone();
        let (fixed, declared) = header_bounds(&sealed);
        flipped_body[fixed + declared + 1] ^= 0x01;
        let outcomes = [
            open(&sealed, "the wrong passphrase entirely"),
            open(&flipped_tag, PASSPHRASE),
            open(&flipped_body, PASSPHRASE),
        ];
        for outcome in outcomes {
            assert!(
                matches!(outcome, Err(BackupError::CannotDecrypt)),
                "{outcome:?}"
            );
        }
        assert_eq!(derived_here(), 3, "each attempt derived its own key");
    }

    #[test]
    fn a_lowered_kdf_cost_in_the_header_fails_the_tag() {
        let sealed = cheap_seal(&sample());
        let weaker = header_text(&sealed).replace(r#""t":1,"#, r#""t":2,"#);
        assert_eq!(weaker.len(), header_text(&sealed).len());
        let forged = rewrite(&sealed, &weaker);
        assert!(
            matches!(open(&forged, PASSPHRASE), Err(BackupError::CannotDecrypt)),
            "a cheaper KDF was accepted"
        );
    }

    #[test]
    fn hostile_header_parameters_are_refused_without_deriving() {
        let sealed = cheap_seal(&sample());
        derived_here();
        let salt = vec![7u8; SALT_BYTES];
        let nonce = vec![9u8; NONCE_BYTES];
        let cases = [
            (false, header_json("argon2id", 0, 8192, 1, &salt, &nonce)),
            (false, header_json("argon2id", 11, 8192, 1, &salt, &nonce)),
            (
                false,
                header_json("argon2id", 1, 8 * 1024 - 1, 1, &salt, &nonce),
            ),
            (
                false,
                header_json("argon2id", 1, 256 * 1024 + 1024, 1, &salt, &nonce),
            ),
            (false, header_json("argon2id", 1, 8192, 0, &salt, &nonce)),
            (false, header_json("argon2id", 1, 8192, 17, &salt, &nonce)),
            (
                false,
                header_json("argon2id", 1, 8192, 1, &[7u8; 8], &nonce),
            ),
            (
                false,
                header_json("argon2id", 1, 8192, 1, &salt, &[9u8; 23]),
            ),
            (true, header_json("argon2d", 1, 8192, 1, &salt, &nonce)),
        ];
        for (unsupported, case) in cases {
            let forged = rewrite(&sealed, &case);
            let outcome = open(&forged, PASSPHRASE);
            if unsupported {
                assert!(
                    matches!(outcome, Err(BackupError::UnsupportedFormat)),
                    "{case} read as {outcome:?}"
                );
            } else {
                assert!(
                    matches!(&outcome, Err(err) if err.is_malformed()),
                    "{case} read as {outcome:?}"
                );
            }
        }
        assert_eq!(
            derived_here(),
            0,
            "a refused header must not buy a derivation"
        );
    }

    #[test]
    fn unreadable_headers_are_malformed_without_deriving() {
        let sealed = cheap_seal(&sample());
        derived_here();
        let (fixed, declared) = header_bounds(&sealed);
        let truncated = sealed[..fixed + declared - 4].to_vec();
        let mut wrong_magic = sealed.clone();
        wrong_magic[..4].copy_from_slice(b"RXCC");
        let mut wrong_version = sealed.clone();
        wrong_version[4] = 2;
        let not_json = rewrite(&sealed, "not json at all");
        let cases = [
            (
                "stub",
                open(&sealed[..3], PASSPHRASE),
                "not a Reasonix backup",
            ),
            (
                "magic",
                open(&wrong_magic, PASSPHRASE),
                "not a Reasonix backup",
            ),
            ("header", open(&truncated, PASSPHRASE), "truncated"),
            ("json", open(&not_json, PASSPHRASE), "unreadable"),
        ];
        for (label, outcome, phrase) in cases {
            let err = outcome.expect_err(label);
            assert!(err.is_malformed(), "{label} read as {err}");
            assert!(err.to_string().contains(phrase), "{label}: {err}");
        }
        // A newer envelope version is a capability gap, not a corrupt archive; the
        // caller's copy of it stays importable by whatever sealed it.
        assert!(matches!(
            open(&wrong_version, PASSPHRASE),
            Err(BackupError::UnsupportedFormat)
        ));
        assert_eq!(derived_here(), 0);
    }

    #[test]
    fn oversize_envelope_is_refused_before_parsing() {
        derived_here();
        let mut huge = MAGIC.to_vec();
        huge.resize(MAX_ENVELOPE_BYTES + 1, b'x');
        assert!(matches!(
            open(&huge, PASSPHRASE),
            Err(BackupError::TooLarge)
        ));
        assert_eq!(derived_here(), 0);
    }

    #[test]
    fn oversize_seal_is_too_large() {
        derived_here();
        let mut big = sample();
        // Ten megabytes of six-bit-per-character noise gzip far below the 32 MiB
        // plaintext bound but well above the 4 MiB envelope the reader accepts, so
        // the refusal is the seal's own cap rather than an earlier one.
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let mut body = String::from(r#"{"command":""#);
        let mut state = 0x1234_5678u32;
        while body.len() < 10 << 20 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            body.push(ALPHABET[(state >> 16) as usize % ALPHABET.len()] as char);
        }
        body.push_str(r#""}"#);
        big.items.push(crate::backup::snapshot::item(
            kind::STATUSLINE,
            "loud",
            &body,
        ));
        assert!(matches!(
            seal_at(&big, PASSPHRASE, CHEAP.0, CHEAP.1, CHEAP.2),
            Err(BackupError::TooLarge)
        ));
        assert_eq!(derived_here(), 1, "the cap is on the sealed output");
    }

    #[test]
    fn the_plaintext_never_appears_in_the_envelope() {
        let sealed = cheap_seal(&sample());
        for secret in [
            b"sk-injected-token".as_slice(),
            br#"createdAt"#,
            br#""items":"#,
            b"cargo fmt --all".as_slice(),
        ] {
            assert!(
                !sealed.windows(secret.len()).any(|w| w == secret),
                "the archive carries {secret:?} in the clear"
            );
        }
    }

    #[test]
    fn weak_passphrase_is_refused_before_anything_else() {
        derived_here();
        let nine_runes = "12345678\u{e9}";
        assert_eq!(nine_runes.chars().count(), MIN_PASSPHRASE_RUNES - 1);
        assert!(matches!(
            seal(&sample(), nine_runes),
            Err(BackupError::WeakPassphrase)
        ));
        assert_eq!(derived_here(), 0);
        // Runes, not bytes: ten accented characters clear a ten-rune threshold.
        let ten_runes = "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}";
        assert_eq!(ten_runes.chars().count(), MIN_PASSPHRASE_RUNES);
        assert!(seal_at(&sample(), ten_runes, CHEAP.0, CHEAP.1, CHEAP.2).is_ok());
    }

    #[test]
    fn kdf_guard_serializes_derivations() {
        let sealed = cheap_seal(&sample());
        let before = total_derivations();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    open(&sealed, PASSPHRASE).expect("open");
                });
            }
        });
        let total = total_derivations();
        assert!(
            total >= before + 4,
            "the witness saw {} of the four derivations",
            total - before
        );
        assert_eq!(KDF_PEAK.load(SeqCst), 1, "two derivations were in flight");
    }
}
