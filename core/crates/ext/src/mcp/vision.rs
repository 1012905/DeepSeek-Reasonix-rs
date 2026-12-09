//! Production vision-image judgement: bytes-decided mime, header dimensions,
//! and provider-bounds fit (Go `internal/model/visionimage`).
//!
//! A tool-result image rides to a vision model as a base64 data URL, so the
//! host must prove the bytes are an accepted image before it forwards them.
//! The declared `mimeType` is a claim; the bytes decide. This module reads the
//! format signature and the header canvas — no pixel decode is required to
//! refuse a bomb or an unrenderable payload — and answers the [`ImageJudge`]
//! seam the tool-result parser owns.
//!
//! Residual: the Go `Fit` path decodes pixels, scales the oversized canvas to
//! [`MAX_DIM`], and re-encodes. This lane has no pixel codec, so an oversized
//! image below the decode bomb limit is refused rather than downscaled; the
//! downscale/re-encode step stays with the ported vision slice.

use super::toolresult::ImageJudge;

/// Longest image side sent to a model (Go `visionimage.MaxDim`).
pub const MAX_DIM: u32 = 1568;

/// Guards against decompression bombs: a tiny file can declare an enormous
/// canvas. Past this the image is refused rather than scaled (Go
/// `visionimage.maxDecodePixels`).
const MAX_DECODE_PIXELS: u64 = 50_000_000;

/// Mime types a provider request may carry (mirrors the tool-result allow
/// list; the judge never accepts a format outside this set).
const ACCEPTED: [&str; 4] = ["image/jpeg", "image/png", "image/gif", "image/webp"];

/// Names the media type the bytes actually are, or `""` when they are not one
/// of the four accepted formats. It reads the content signature, never the
/// claimed file name or extension (Go `visionimage.DetectMime`/`Sniff`).
pub fn detect_mime(raw: &[u8]) -> &'static str {
    if raw.len() >= 8 && raw[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return "image/png";
    }
    if raw.len() >= 3 && raw[0] == 0xFF && raw[1] == 0xD8 && raw[2] == 0xFF {
        return "image/jpeg";
    }
    if raw.len() >= 6
        && &raw[..3] == b"GIF"
        && (raw[3] == b'8' && raw[4] == b'7' || raw[4] == b'9')
        && raw[5] == b'a'
    {
        return "image/gif";
    }
    if raw.len() >= 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        return "image/webp";
    }
    ""
}

/// Reads the canvas dimensions out of the format header, without decoding
/// pixels. Returns `None` when the header is truncated or claims a structure
/// this reader cannot size.
pub fn header_dimensions(raw: &[u8], mime: &str) -> Option<(u32, u32)> {
    match mime {
        "image/png" => png_dimensions(raw),
        "image/jpeg" => jpeg_dimensions(raw),
        "image/gif" => gif_dimensions(raw),
        "image/webp" => webp_dimensions(raw),
        _ => None,
    }
}

fn png_dimensions(raw: &[u8]) -> Option<(u32, u32)> {
    // Signature (8) + IHDR length (4) + "IHDR" (4) + width (4) + height (4).
    if raw.len() < 24 {
        return None;
    }
    let width = u32::from_be_bytes([raw[16], raw[17], raw[18], raw[19]]);
    let height = u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]);
    Some((width, height))
}

fn gif_dimensions(raw: &[u8]) -> Option<(u32, u32)> {
    // Signature (6) + logical screen width (2 LE) + height (2 LE).
    if raw.len() < 10 {
        return None;
    }
    let width = u16::from_le_bytes([raw[6], raw[7]]) as u32;
    let height = u16::from_le_bytes([raw[8], raw[9]]) as u32;
    Some((width, height))
}

const JPEG_SOF: [u8; 12] = [
    0xC0, 0xC1, 0xC2, 0xC3, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCD, 0xCE,
];

fn jpeg_dimensions(raw: &[u8]) -> Option<(u32, u32)> {
    if raw.len() < 4 || raw[0] != 0xFF || raw[1] != 0xD8 {
        return None;
    }
    let mut cursor = 2;
    while cursor + 1 < raw.len() {
        if raw[cursor] != 0xFF {
            return None;
        }
        let mut marker = raw[cursor + 1];
        // Pad bytes between markers are FF; skip them.
        while marker == 0xFF && cursor + 2 < raw.len() {
            cursor += 1;
            marker = raw[cursor + 1];
        }
        cursor += 2;
        match marker {
            // Standalone markers carry no length segment.
            0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7 => continue,
            _ => {}
        }
        if cursor + 2 > raw.len() {
            return None;
        }
        let segment_len = u16::from_be_bytes([raw[cursor], raw[cursor + 1]]) as usize;
        if segment_len < 2 || cursor + segment_len > raw.len() {
            return None;
        }
        if JPEG_SOF.contains(&marker) {
            // Precision (1) + height (2 BE) + width (2 BE) after the length.
            let data = cursor + 2;
            if data + 5 > raw.len() {
                return None;
            }
            let height = u16::from_be_bytes([raw[data + 1], raw[data + 2]]) as u32;
            let width = u16::from_be_bytes([raw[data + 3], raw[data + 4]]) as u32;
            return Some((width, height));
        }
        cursor += segment_len;
    }
    None
}

fn webp_dimensions(raw: &[u8]) -> Option<(u32, u32)> {
    if raw.len() < 16 || &raw[..4] != b"RIFF" || &raw[8..12] != b"WEBP" {
        return None;
    }
    let fourcc = &raw[12..16];
    let data = 16;
    match fourcc {
        // VP8 lossy: frame tag (1) + start code (3), then width/height LE u16
        // (14 bits each).
        b"VP8 " => {
            if data + 8 > raw.len() {
                return None;
            }
            let width = u16::from_le_bytes([raw[data + 4], raw[data + 5]]) & 0x3FFF;
            let height = u16::from_le_bytes([raw[data + 6], raw[data + 7]]) & 0x3FFF;
            Some((width as u32, height as u32))
        }
        // VP8X: canvas width/height are 24-bit LE, stored as one less.
        b"VP8X" => {
            if data + 13 > raw.len() {
                return None;
            }
            let width = u32::from_le_bytes([raw[data + 8], raw[data + 9], raw[data + 10], 0]) + 1;
            let height =
                u32::from_le_bytes([raw[data + 11], raw[data + 12], raw[data + 13], 0]) + 1;
            Some((width, height))
        }
        // VP8L lossless packs width/height into 14-bit LE words; the lossless
        // decoder is not ported in this lane, so refuse rather than guess.
        b"VP8L" => None,
        _ => None,
    }
}

/// The production [`ImageJudge`]: bytes-decided mime, header bounds, and the
/// vision pixel/side budget. In-budget images pass through verbatim; anything
/// the lane cannot prove fit leaves behind a fit-failure phrase.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProductionImageJudge;

impl ImageJudge for ProductionImageJudge {
    fn fit(&self, raw: &[u8], _declared_mime: &str) -> Result<(Vec<u8>, String), String> {
        let mime = detect_mime(raw);
        if mime.is_empty() {
            return Err(
                "image does not fit the vision budget: bytes are not an accepted image format"
                    .to_owned(),
            );
        }
        if !ACCEPTED.contains(&mime) {
            return Err(format!(
                "image does not fit the vision budget: no decoder for {mime} here"
            ));
        }
        let Some((width, height)) = header_dimensions(raw, mime) else {
            return Err(format!(
                "image does not fit the vision budget: the bytes do not decode as {mime}, so its dimensions cannot be checked"
            ));
        };
        let pixels = u64::from(width) * u64::from(height);
        if pixels > MAX_DECODE_PIXELS {
            return Err(format!(
                "image does not fit the vision budget: {width}x{height} is past the {MAX_DECODE_PIXELS}-pixel decode limit, so it cannot be downscaled"
            ));
        }
        if width <= MAX_DIM && height <= MAX_DIM {
            return Ok((raw.to_vec(), mime.to_owned()));
        }
        // Oversized but below the bomb limit: Go decodes, scales to MAX_DIM and
        // re-encodes; this lane has no pixel codec, so refuse instead of
        // forwarding a budget breach.
        Err(format!(
            "image does not fit the vision budget: {width}x{height} exceeds the {MAX_DIM}-side vision budget; downscale/re-encode is not ported in this lane"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    /// The decodable 1x1 PNG from the Go oracle (`tinyPNGB64`).
    const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn tiny_png() -> Vec<u8> {
        STANDARD.decode(TINY_PNG).expect("oracle vector decodes")
    }

    #[test]
    fn mime_is_decided_by_bytes_not_by_the_declared_claim() {
        let png = tiny_png();
        // A JPEG SOI masquerading as a PNG claim must still read as JPEG by
        // signature; construct a minimal JPEG header below.
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];
        assert_eq!(detect_mime(&png), "image/png");
        assert_eq!(detect_mime(&jpeg), "image/jpeg");
        assert_eq!(detect_mime(b"GIF89a\x01\x00\x01\x00"), "image/gif");
        assert_eq!(detect_mime(b"RIFF\x00\x00\x00\x00WEBPVP8 "), "image/webp");
        assert_eq!(detect_mime(b"<svg></svg>"), "");
        assert_eq!(detect_mime(&[]), "");
    }

    #[test]
    fn png_header_dimensions_read_the_ihdr() {
        let (w, h) = header_dimensions(&tiny_png(), "image/png").expect("ihdr parses");
        assert_eq!((w, h), (1, 1));
    }

    #[test]
    fn gif_and_jpeg_headers_read_their_canvas() {
        let gif = [b'G', b'I', b'F', b'8', b'9', b'a', 0x20, 0x03, 0x40, 0x02];
        assert_eq!(header_dimensions(&gif, "image/gif"), Some((0x0320, 0x0240)));

        // SOF0: marker C0, segment len 7 (length + precision + height + width),
        // precision 8, height 64, width 96.
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x07, 0x08, 0x00, 0x40, 0x00, 0x60,
        ];
        assert_eq!(header_dimensions(&jpeg, "image/jpeg"), Some((96, 64)));
    }

    #[test]
    fn in_budget_image_passes_through_verbatim_with_sniffed_mime() {
        let raw = tiny_png();
        let judge = ProductionImageJudge;
        let (fitted, mime) = judge.fit(&raw, "image/jpeg").expect("fits");
        assert_eq!(mime, "image/png");
        assert_eq!(fitted, raw);
    }

    #[test]
    fn garbage_bytes_are_refused_behind_a_failure_phrase() {
        let judge = ProductionImageJudge;
        let err = judge
            .fit(b"not an image at all", "image/png")
            .expect_err("refused");
        assert!(err.contains("accepted image format"), "{err}");
    }

    #[test]
    fn truncated_header_is_refused_even_with_a_valid_signature() {
        let judge = ProductionImageJudge;
        let truncated = &tiny_png()[..12];
        let err = judge.fit(truncated, "image/png").expect_err("refused");
        assert!(err.contains("dimensions cannot be checked"), "{err}");
    }

    #[test]
    fn bomb_declared_in_the_header_is_refused_before_scaling() {
        let mut raw = tiny_png();
        // IHDR width/height live at bytes 16..23; claim 40000x40000.
        raw[16..24].copy_from_slice(&[0, 0, 0x9C, 0x40, 0, 0, 0x9C, 0x40]);
        let judge = ProductionImageJudge;
        let err = judge.fit(&raw, "image/png").expect_err("refused");
        assert!(err.contains("decode limit"), "{err}");
    }

    #[test]
    fn oversized_canvas_is_refused_not_forwarded_above_budget() {
        let mut raw = tiny_png();
        // Claim 3000x1500: past MAX_DIM, below the bomb limit.
        raw[16..20].copy_from_slice(&3000u32.to_be_bytes());
        raw[20..24].copy_from_slice(&1500u32.to_be_bytes());
        let judge = ProductionImageJudge;
        let err = judge.fit(&raw, "image/png").expect_err("refused");
        assert!(err.contains("vision budget"), "{err}");
    }
}
