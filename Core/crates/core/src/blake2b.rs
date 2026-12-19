//! BLAKE2b-512, unkeyed (RFC 7693) — the prehash minisign's HashEdDSA format signs.
//!
//! Written here because no crate in the graph offers BLAKE2b: `ring`'s public
//! digest API is SHA-1 and SHA-2 only, and a dependency added for one hash
//! function is supply chain `cargo deny` would have to keep auditing. It lives in
//! the layer every crate may reach because two signature gates consume it, and a
//! digest they compute differently is a client that installs what its sibling refuses.
//!
//! [`blake2b_512`] is the only entry point. The test below pins it to the
//! specification's vectors and to inputs at a published artifact's length.

/// The unkeyed BLAKE2b-512 digest of `data` — the 64-byte `sc` a HashEdDSA
/// sidecar signs. Unkeyed on purpose: a keyed prehash would not be what the
/// signer wrote, and nothing else in the tree needs a key here.
pub fn blake2b_512(data: &[u8]) -> [u8; 64] {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A release gate trusts this digest with whether an update is authentic, so it
    /// has to be the digest `minisign` computed. These are RFC 7693's vectors, plus
    /// long inputs at the published artifact's own length — 502,272 is exactly 3,924
    /// blocks, so the pair pins both the exact-multiple path and the one byte past it.
    /// Re-derive any of them with `b2sum -l 512`.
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
    }
}
