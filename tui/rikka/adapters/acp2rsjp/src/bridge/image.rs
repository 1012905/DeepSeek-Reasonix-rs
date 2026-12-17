//! ACP 内联图片 → 可下载的 blob

use agent_client_protocol_schema::v1::ImageContent;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use sha2::{Digest, Sha256};

#[derive(Debug)]
pub(crate) struct Decoded {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeError {
    Empty,
    TooLarge,
    InvalidBase64,
    MissingMime,
}

pub(crate) fn decode(image: &ImageContent, max_bytes: u64) -> Result<Decoded, DecodeError> {
    if image.data.is_empty() {
        return Err(DecodeError::Empty);
    }
    // 去掉换行与可选的 data URI 前缀；有些 agent 不做 trim
    let compact: String = image
        .data
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    let payload = compact
        .split_once(";base64,")
        .map(|(_, rest)| rest)
        .unwrap_or(&compact);
    // base64 四字符对应三字节；先按编码长度粗筛，避免为超大图先分配
    if (payload.len() as u64).saturating_mul(3) / 4 > max_bytes.saturating_add(3) {
        return Err(DecodeError::TooLarge);
    }
    let bytes = STANDARD
        .decode(payload)
        .or_else(|_| STANDARD_NO_PAD.decode(payload))
        .map_err(|_| DecodeError::InvalidBase64)?;
    if bytes.is_empty() {
        return Err(DecodeError::Empty);
    }
    if bytes.len() as u64 > max_bytes {
        return Err(DecodeError::TooLarge);
    }
    let mime = image.mime_type.trim().to_ascii_lowercase();
    if mime.is_empty() {
        return Err(DecodeError::MissingMime);
    }
    Ok(Decoded {
        bytes,
        mime,
        name: image.uri.as_deref().and_then(file_name),
    })
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn file_name(uri: &str) -> Option<String> {
    let path = uri.split(['?', '#']).next().unwrap_or(uri);
    let last = path.rsplit(['/', '\\']).next()?.trim();
    (!last.is_empty()).then(|| last.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    fn image(data: &str, mime: &str) -> ImageContent {
        ImageContent::new(data, mime)
    }

    #[test]
    fn decodes_png_and_keeps_uri_name() {
        let mut image = image(PIXEL, "image/png");
        image.uri = Some("file:///tmp/shot.png?token=1".to_owned());
        let decoded = decode(&image, 1024).expect("decode");
        assert_eq!(decoded.mime, "image/png");
        assert_eq!(decoded.name.as_deref(), Some("shot.png"));
        assert_eq!(decoded.bytes.len(), 70);
        assert_eq!(sha256_hex(&decoded.bytes).len(), 64);
    }

    #[test]
    fn tolerates_whitespace_data_uri_and_missing_padding() {
        let image = image(
            &format!(
                "data:image/png;base64,\n  {}  ",
                PIXEL.trim_end_matches('=')
            ),
            "image/png",
        );
        let decoded = decode(&image, 1024).expect("decode");
        assert_eq!(decoded.bytes.len(), 70);
    }

    #[test]
    fn rejects_oversized_and_broken_payloads() {
        assert_eq!(
            decode(&image(PIXEL, "image/png"), 10).err(),
            Some(DecodeError::TooLarge)
        );
        assert_eq!(
            decode(&image("***", "image/png"), 1024).err(),
            Some(DecodeError::InvalidBase64)
        );
        assert_eq!(
            decode(&image("", "image/png"), 1024).err(),
            Some(DecodeError::Empty)
        );
        assert_eq!(
            decode(&image(PIXEL, " "), 1024).err(),
            Some(DecodeError::MissingMime)
        );
    }
}
