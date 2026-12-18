//! Tool result parsing and image budget ladder (§26; Go
//! `toolresult.go`, `toolresult_image.go`).
//!
//! A `tools/call` result mixes text, audio, resource references, links and
//! images. The model takes plain text plus the image data URLs it can attach;
//! every block it cannot take directly leaves a short marker at its position, so
//! a text-only reader still learns the block was returned. A result carrying
//! only `structuredContent` is given as its compact JSON.
//!
//! The image bytes are decided by decoding and fitting against provider bounds
//! (`visionimage.Fit`/`DetectMime` in Go). The production [`ImageJudge`]
//! implementation lives in [`super::vision`]: it sniffs the format signature,
//! reads the header canvas, and enforces the vision side/pixel budget. The
//! fit step still rides this seam so tests and a host-provided judge can swap
//! it; everything up to the judge — the count cap, the mime allow-list, the
//! whitespace normalization, the byte budget and the base64 validation — is
//! proven against the Go oracle here.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;

/// Base64 length budget per image; stays under provider per-image and request
/// caps (Go `maxToolResultImageBytes`).
pub const MAX_TOOL_RESULT_IMAGE_BYTES: usize = 4 << 20;
/// Images carried by one tool result at most (Go `maxToolResultImages`).
pub const MAX_TOOL_RESULT_IMAGES: usize = 5;

/// Mime types a provider request may carry (Go `toolResultImageMimes`).
const IMAGE_MIMES: [&str; 4] = ["image/jpeg", "image/png", "image/gif", "image/webp"];

/// The fit seam: the vision slice decodes the declared image, checks the bytes
/// against provider bounds and decides the mime the request attaches.
///
/// `Err` carries a short fit-failure phrase; it is wrapped in the image
/// placeholder the same way Go wraps `visionimage.Fit`'s error.
pub trait ImageJudge: Send + Sync {
    /// Decodes and fits `raw`; returns the bytes to forward and their decided
    /// mime, or a fit-failure phrase.
    fn fit(&self, raw: &[u8], declared_mime: &str) -> Result<(Vec<u8>, String), String>;
}

/// One parsed `tools/call` result: the model-facing text, the image data URLs,
/// and the `isError` flag the call site still reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedToolResult {
    pub text: String,
    pub images: Vec<String>,
    pub is_error: bool,
}

/// Failure classes a tool result parser tells apart.
#[derive(Debug, Error)]
pub enum ToolResultError {
    /// The result body is not a decodable JSON object.
    #[error("decode tool result: {0}")]
    Decode(#[from] serde_json::Error),
    /// The server reported the call as an error; the carried text and images
    /// are still returned through [`ReportedError::result`].
    #[error("plugin tool reported error: {0}")]
    ReportedError(ReportedError),
}

/// The error a failed call carries, with the text and images preserved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportedError {
    pub result: ParsedToolResult,
}

impl std::fmt::Display for ReportedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "plugin tool reported error: {}", self.result.text)
    }
}

impl std::error::Error for ReportedError {}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ToolContent {
    #[serde(rename = "type")]
    kind: String,
    text: String,
    data: String,
    #[serde(rename = "mimeType")]
    mime_type: String,
    uri: String,
    name: String,
    title: String,
    resource: Option<ResourceContent>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ResourceContent {
    uri: String,
    #[serde(rename = "mimeType")]
    mime_type: String,
    text: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawResult {
    content: Vec<ToolContent>,
    #[serde(rename = "structuredContent")]
    structured_content: Value,
    #[serde(rename = "isError")]
    is_error: bool,
}

/// Flattens one result body into text plus image data URLs, mirroring Go
/// `parseToolResult`. `judge` owns the bytes-decided fit; see [`ImageJudge`].
///
/// When the server set `isError`, the returned error carries the preserved
/// text and images, as Go still returns both beside its error.
pub fn parse_tool_result(
    raw: &[u8],
    judge: &dyn ImageJudge,
) -> Result<ParsedToolResult, ToolResultError> {
    let out: RawResult = serde_json::from_slice(raw)?;
    let mut text = String::new();
    let mut images: Vec<String> = Vec::new();

    for block in &out.content {
        match block.kind.as_str() {
            "text" => text.push_str(&block.text),
            "image" => {
                let (placeholder, url) =
                    tool_result_image(&block.mime_type, &block.data, images.len(), judge);
                text.push_str(&placeholder);
                if let Some(url) = url {
                    images.push(url);
                }
            }
            "audio" => push_audio(&mut text, &block.mime_type),
            "resource_link" => push_resource_link(&mut text, block),
            "resource" => push_resource(&mut text, block),
            _ => {}
        }
    }

    if text.trim().is_empty()
        && has_structured(&out.structured_content)
        && let Ok(compact) = serde_json::to_string(&out.structured_content)
    {
        text = compact;
    }

    let result = ParsedToolResult {
        text,
        images,
        is_error: out.is_error,
    };
    if out.is_error {
        return Err(ToolResultError::ReportedError(ReportedError { result }));
    }
    Ok(result)
}

/// Flattens one result body with the production [`ProductionImageJudge`].
///
/// This is the production entry point; [`parse_tool_result`] accepts an
/// injected judge for tests and host overrides.
pub fn parse_tool_result_default(raw: &[u8]) -> Result<ParsedToolResult, ToolResultError> {
    parse_tool_result(raw, &super::vision::ProductionImageJudge)
}

fn push_audio(text: &mut String, mime: &str) {
    let mime = or_default(mime, "audio");
    text.push_str(&format!("[audio: {mime}, not shown]"));
}

fn push_resource_link(text: &mut String, block: &ToolContent) {
    let label = or_default(&block.title, &or_default(&block.name, &block.uri));
    text.push_str(&format!("[resource: {label} <{}>]", block.uri));
}

fn push_resource(text: &mut String, block: &ToolContent) {
    let Some(resource) = &block.resource else {
        return;
    };
    if !resource.text.is_empty() {
        text.push_str(&format!("[resource <{}>]\n{}", resource.uri, resource.text));
    } else {
        let mime = or_default(&resource.mime_type, "");
        text.push_str(&format!(
            "[resource: <{}> {mime}, binary, not shown]",
            resource.uri
        ));
    }
}

/// Whether the structured content is a present, non-null document. Go trims the
/// raw bytes and rejects `null`; an absent field decodes to JSON null here.
fn has_structured(value: &Value) -> bool {
    !value.is_null() && !value.as_str().is_some_and(|s| s.trim() == "null")
}

fn or_default(value: &str, fallback: &str) -> String {
    if value.trim().is_empty() {
        fallback.to_owned()
    } else {
        value.to_owned()
    }
}

/// Validates one image block and returns its placeholder plus the data URL to
/// forward (`None` when the item is dropped). Mirrors Go `toolResultImage`.
fn tool_result_image(
    mime: &str,
    data: &str,
    kept: usize,
    judge: &dyn ImageJudge,
) -> (String, Option<String>) {
    if kept >= MAX_TOOL_RESULT_IMAGES {
        return (
            String::from("[image omitted: per-result image limit reached]"),
            None,
        );
    }

    let mime = {
        let trimmed = mime.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            "image/png".to_owned()
        } else {
            trimmed
        }
    };
    if !IMAGE_MIMES.contains(&mime.as_str()) {
        return (format!("[image omitted: unsupported type {mime}]"), None);
    }

    // Some servers wrap base64 in whitespace; vision APIs reject non-canonical
    // payloads, so normalize before validating.
    let data: String = data
        .chars()
        .filter(|c| !matches!(c, '\n' | '\r' | '\t' | ' '))
        .collect();
    if data.is_empty() {
        return (String::from("[image omitted: no data]"), None);
    }
    if data.len() > MAX_TOOL_RESULT_IMAGE_BYTES {
        return (
            format!(
                "[image omitted: {} bytes exceeds the {MAX_TOOL_RESULT_IMAGE_BYTES}-byte limit]",
                data.len()
            ),
            None,
        );
    }
    let raw = match STANDARD.decode(&data) {
        Ok(raw) => raw,
        Err(_) => return (String::from("[image omitted: invalid base64]"), None),
    };

    // The declared type is a claim; the bytes decide through the judge.
    let (fitted, fitted_mime) = match judge.fit(&raw, &mime) {
        Ok(pair) => pair,
        Err(failure) => return (format!("[image omitted: {failure}]"), None),
    };

    if fitted_mime == mime && fitted.len() == raw.len() {
        return (
            format!("[image: {mime}]"),
            Some(format!("data:{mime};base64,{data}")),
        );
    }
    let encoded = STANDARD.encode(&fitted);
    (
        format!("[image: {fitted_mime}]"),
        Some(format!("data:{fitted_mime};base64,{encoded}")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A judge that trusts the decoded bytes and the declared mime, mirroring
    /// Go's `visionimage.Fit` on an already-accepted image.
    struct PassJudge;

    impl ImageJudge for PassJudge {
        fn fit(&self, raw: &[u8], declared_mime: &str) -> Result<(Vec<u8>, String), String> {
            Ok((raw.to_vec(), declared_mime.to_owned()))
        }
    }

    struct FailJudge;

    impl ImageJudge for FailJudge {
        fn fit(&self, _raw: &[u8], _mime: &str) -> Result<(Vec<u8>, String), String> {
            Err("decoded image is not renderable".to_owned())
        }
    }

    fn image_item(mime: &str, data: &str) -> String {
        serde_json::json!({"type": "image", "data": data, "mimeType": mime}).to_string()
    }

    #[test]
    fn keeps_every_content_type_the_server_may_return() {
        let res = serde_json::json!({
            "content": [
                {"type": "text", "text": "found 2 files. "},
                {"type": "resource_link", "uri": "file:///repo/a.go", "name": "a.go", "title": "Handler"},
                {"type": "resource", "resource": {"uri": "file:///repo/b.txt", "mimeType": "text/plain", "text": "b body"}},
                {"type": "resource", "resource": {"uri": "file:///repo/c.bin", "mimeType": "application/octet-stream", "blob": "AAAA"}},
                {"type": "audio", "data": "AAAA", "mimeType": "audio/wav"}
            ]
        });
        let result = parse_tool_result(res.to_string().as_bytes(), &PassJudge).expect("parses");
        for want in [
            "found 2 files.",
            "[resource: Handler <file:///repo/a.go>]",
            "[resource <file:///repo/b.txt>]\nb body",
            "[resource: <file:///repo/c.bin> application/octet-stream, binary, not shown]",
            "[audio: audio/wav, not shown]",
        ] {
            assert!(
                result.text.contains(want),
                "missing {want:?} in {:?}",
                result.text
            );
        }
    }

    #[test]
    fn falls_back_to_structured_content_when_text_is_empty() {
        let res = serde_json::json!({
            "content": [],
            "structuredContent": {"temperature": 22.5, "unit": "C"}
        });
        let result = parse_tool_result(res.to_string().as_bytes(), &PassJudge).expect("parses");
        assert_eq!(result.text, r#"{"temperature":22.5,"unit":"C"}"#);

        // A server that also wrote the text block is read from the text.
        let res = serde_json::json!({
            "content": [{"type": "text", "text": "22.5 C"}],
            "structuredContent": {"temperature": 22.5}
        });
        let result = parse_tool_result(res.to_string().as_bytes(), &PassJudge).expect("parses");
        assert_eq!(result.text, "22.5 C");
    }

    /// The decodable 1x1 PNG from the Go oracle (`tinyPNGB64`).
    const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    #[test]
    fn image_item_kept_by_the_passing_judge() {
        let res = format!(
            r#"{{"content":[{{"type":"text","text":"before "}},{item},{{"type":"text","text":" after"}}]}}"#,
            item = image_item("image/png", TINY_PNG)
        );
        let result = parse_tool_result(res.as_bytes(), &PassJudge).expect("parses");
        assert_eq!(result.text, "before [image: image/png] after");
        assert_eq!(
            result.images,
            vec![format!("data:image/png;base64,{TINY_PNG}")]
        );
    }

    #[test]
    fn production_judge_path_keeps_the_real_png_and_drops_undecodable() {
        use super::super::vision::ProductionImageJudge;

        let judge = ProductionImageJudge;
        let res = format!(
            r#"{{"content":[{item}]}}"#,
            item = image_item("image/png", TINY_PNG)
        );
        let result = parse_tool_result(res.as_bytes(), &judge).expect("parses");
        assert_eq!(
            result.images,
            vec![format!("data:image/png;base64,{TINY_PNG}")]
        );

        // An SVG payload claimed as PNG: the bytes are refused, not trusted.
        let garbage = STANDARD.encode(b"<svg xmlns='...'></svg>");
        let res = format!(r#"{{"content":[{}]}}"#, image_item("image/png", &garbage));
        let result = parse_tool_result(res.as_bytes(), &judge).expect("parses");
        assert!(result.images.is_empty());
        assert!(
            result.text.contains("accepted image format"),
            "{:?}",
            result.text
        );
    }

    #[test]
    fn image_without_a_declared_mime_defaults_to_png() {
        let res = format!(r#"{{"content":[{{"type":"image","data":"{TINY_PNG}"}}]}}"#);
        let result = parse_tool_result(res.as_bytes(), &PassJudge).expect("parses");
        assert_eq!(result.text, "[image: image/png]");
        assert!(result.images[0].starts_with("data:image/png;base64,"));
    }

    #[test]
    fn wrapped_base64_whitespace_is_stripped() {
        let wrapped = format!(
            "{}{}\n{} {}",
            &TINY_PNG[..4],
            &TINY_PNG[4..8],
            &TINY_PNG[8..12],
            &TINY_PNG[12..]
        );
        let res = format!(r#"{{"content":[{}]}}"#, image_item("image/png", &wrapped));
        let result = parse_tool_result(res.as_bytes(), &PassJudge).expect("parses");
        assert_eq!(
            result.images,
            vec![format!("data:image/png;base64,{TINY_PNG}")]
        );
    }

    #[test]
    fn invalid_base64_is_omitted_with_a_placeholder() {
        let res = format!(
            r#"{{"content":[{}]}}"#,
            image_item("image/png", "not-base64!!")
        );
        let result = parse_tool_result(res.as_bytes(), &PassJudge).expect("parses");
        assert!(result.images.is_empty());
        assert!(result.text.contains("invalid base64"));
    }

    #[test]
    fn unsupported_mime_is_omitted_with_a_placeholder() {
        let payload = STANDARD.encode(b"bmp");
        let res = format!(r#"{{"content":[{}]}}"#, image_item("image/bmp", &payload));
        let result = parse_tool_result(res.as_bytes(), &PassJudge).expect("parses");
        assert!(result.images.is_empty());
        assert!(result.text.contains("unsupported type image/bmp"));
    }

    #[test]
    fn oversized_payload_is_omitted_with_a_placeholder() {
        let big = "QUFB".repeat(MAX_TOOL_RESULT_IMAGE_BYTES / 4 + 1);
        let res = format!(r#"{{"content":[{}]}}"#, image_item("image/png", &big));
        let result = parse_tool_result(res.as_bytes(), &PassJudge).expect("parses");
        assert!(result.images.is_empty());
        assert!(result.text.contains("exceeds"));
    }

    #[test]
    fn image_count_is_capped_and_the_overflow_is_a_placeholder() {
        let items: Vec<String> = (0..MAX_TOOL_RESULT_IMAGES + 1)
            .map(|_| image_item("image/png", TINY_PNG))
            .collect();
        let res = format!(r#"{{"content":[{}]}}"#, items.join(","));
        let result = parse_tool_result(res.as_bytes(), &PassJudge).expect("parses");
        assert_eq!(result.images.len(), MAX_TOOL_RESULT_IMAGES);
        assert!(result.text.contains("image limit reached"));
    }

    #[test]
    fn the_failing_judge_drops_the_item_behind_a_placeholder() {
        let res = format!(r#"{{"content":[{}]}}"#, image_item("image/png", TINY_PNG));
        let result = parse_tool_result(res.as_bytes(), &FailJudge).expect("parses");
        assert!(result.images.is_empty());
        assert!(result.text.contains("decoded image is not renderable"));
    }

    #[test]
    fn an_error_result_still_returns_text_and_images() {
        let res = format!(
            r#"{{"content":[{{"type":"text","text":"boom "}},{}],"isError":true}}"#,
            image_item("image/png", TINY_PNG)
        );
        let err = parse_tool_result(res.as_bytes(), &PassJudge).expect_err("is an error");
        let ToolResultError::ReportedError(reported) = err else {
            panic!("want the reported-error identity");
        };
        assert!(reported.result.text.contains("boom"));
        assert!(reported.result.text.contains("[image: image/png]"));
        assert_eq!(reported.result.images.len(), 1);
    }

    #[test]
    fn an_unreadable_body_is_a_decode_failure() {
        let err = parse_tool_result(b"not json", &PassJudge).expect_err("decode fails");
        assert!(matches!(err, ToolResultError::Decode(_)));
    }
}
