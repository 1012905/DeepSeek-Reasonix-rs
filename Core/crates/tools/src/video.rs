//! Native video (tools.md §1.23; Go `contract/tool/video.go`).
//!
//! A tool result can carry video files beside text and images; the files
//! travel as references and the provider reads the bytes only when it builds
//! the request that needs them. What the selected model offers — protocol,
//! model, limits, and whether the user lets an address through — is asked per
//! call, because the model can change between calls.

use std::sync::{Arc, LazyLock};

use reasonix_contract::provider::VideoRef;
use regex::Regex;
use serde_json::Value;

use crate::abi::{CallContext, Capability};

/// A tool result that carries video beside its text and images.
pub trait VideoTool: Capability {
    fn execute_with_video(
        &self,
        ctx: &CallContext,
        args: &Value,
    ) -> Result<VideoOutcome, Box<dyn std::error::Error + Send + Sync>>;
}

/// What one call produced, in the three media a request can carry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoOutcome {
    pub text: String,
    pub images: Vec<String>,
    pub videos: Vec<VideoRef>,
}

/// One named ceiling on a file sent natively. The name travels with the number
/// so a refusal can say which of them stopped it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoLimit {
    pub source: String,
    pub bytes: i64,
}

/// What the selected model offers for watching a file natively.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeVideo {
    pub protocol: String,
    pub model: String,
    pub limits: Vec<VideoLimit>,
    /// Identity of why the selected model takes no video natively, set when
    /// `protocol` is empty.
    pub unavailable: String,
    /// Whether the user lets the model hand a public address to the vendor.
    pub addresses: bool,
}

impl NativeVideo {
    /// The limit that binds: the smallest positive one. No limits reads as no
    /// ceiling, never as zero bytes allowed (Go `Tightest`).
    pub fn tightest(&self) -> Option<VideoLimit> {
        let mut best: Option<VideoLimit> = None;
        for limit in &self.limits {
            if limit.bytes > 0 && best.as_ref().is_none_or(|b| limit.bytes < b.bytes) {
                best = Some(limit.clone());
            }
        }
        best
    }
}

/// Answers, at the moment a tool runs, whether the selected model takes video
/// natively. An empty protocol is the same answer as Go's `ok == false`, and
/// `unavailable` says why.
pub trait NativeVideoSource: Send + Sync {
    fn native_video(&self) -> NativeVideo;
}

/// Asks the source carried by this call. `ok` is false when there is none or
/// the model does not take video natively; the value still says why.
pub fn native_video_from(ctx: &CallContext) -> (NativeVideo, bool) {
    let Some(value) = ctx.value() else {
        return (NativeVideo::default(), false);
    };
    let plan = if let Some(bindings) = value.downcast_ref::<crate::bindings::CallBindings>() {
        bindings.native_video.as_ref().map(|s| s.native_video())
    } else {
        value
            .downcast_ref::<Arc<dyn NativeVideoSource>>()
            .map(|s| s.native_video())
    };
    match plan {
        Some(plan) if !plan.protocol.is_empty() => (plan, true),
        Some(plan) => (plan, false),
        None => (NativeVideo::default(), false),
    }
}

/// Lists the https addresses the user wrote in this conversation.
pub trait UserAddresses: Send + Sync {
    fn user_addresses(&self) -> Vec<String>;
}

/// The addresses the user wrote, or none when the call carries no source.
pub fn user_addresses_from(ctx: &CallContext) -> Vec<String> {
    let Some(value) = ctx.value() else {
        return Vec::new();
    };
    if let Some(bindings) = value.downcast_ref::<crate::bindings::CallBindings>() {
        return bindings
            .user_addresses
            .as_ref()
            .map(|s| s.user_addresses())
            .unwrap_or_default();
    }
    value
        .downcast_ref::<Arc<dyn UserAddresses>>()
        .map(|s| s.user_addresses())
        .unwrap_or_default()
}

static ADDRESS_IN_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"https://[^\t\n\f\r <>\x22'\x60\])]+"#).expect("video address regex")
});

/// Lists the https addresses in a user's text, without the sentence
/// punctuation that follows one (Go `AddressesIn`).
pub fn addresses_in(text: &str) -> Vec<String> {
    ADDRESS_IN_TEXT
        .find_iter(text)
        .map(|m| {
            m.as_str()
                .trim_end_matches(['.', ',', ';', ':', '!', '?'])
                .to_owned()
        })
        .collect()
}
