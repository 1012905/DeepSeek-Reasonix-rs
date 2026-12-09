//! The `[attachments]` section: the inbound stream safety ceiling
//! (attachment_config.go:8-12).
//!
//! User/global only: a malformed safety setting must not silently fall back to
//! a larger limit, and a workspace cannot supply this authority.

use serde::Deserialize;

/// Built-in stream ceiling: 1 GiB (DefaultAttachmentStreamBytes).
pub const DEFAULT_ATTACHMENT_STREAM_BYTES: i64 = 1 << 30;

/// `[attachments]`: the optional per-stream byte ceiling.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct AttachmentsSection {
    /// Omitted/negative keeps the 1 GiB default; explicit 0 disables the
    /// ceiling.
    pub max_stream_bytes: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::{AttachmentsSection, DEFAULT_ATTACHMENT_STREAM_BYTES};

    #[test]
    fn omitted_keeps_the_one_gib_default() {
        let section = AttachmentsSection::default();
        assert!(section.max_stream_bytes.is_none());
        assert_eq!(DEFAULT_ATTACHMENT_STREAM_BYTES, 1 << 30);
    }

    #[test]
    fn the_limit_decodes() {
        let section: AttachmentsSection =
            toml::from_str("max_stream_bytes = 1048576\n").expect("attachments document decodes");
        assert_eq!(section.max_stream_bytes, Some(1_048_576));
    }
}
