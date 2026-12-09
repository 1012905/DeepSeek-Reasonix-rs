//! Native video (Go `contract/tool/video.go` and its `video_test.go`):
//! the limit that binds, the plan a call carries, the addresses a user wrote,
//! and the result a video-capable tool hands back.

use std::any::Any;
use std::sync::Arc;

use reasonix_contract::provider::VideoRef;
use reasonix_tools::CallBindings;
use reasonix_tools::abi::{CallContext, Capability, CapabilitySet, Tool, ToolResult};
use reasonix_tools::video::{
    NativeVideo, NativeVideoSource, UserAddresses, VideoLimit, VideoOutcome, VideoTool,
    addresses_in, native_video_from, user_addresses_from,
};
use serde_json::{Value, json};

struct Source(NativeVideo);

impl Capability for Source {}

impl NativeVideoSource for Source {
    fn native_video(&self) -> NativeVideo {
        self.0.clone()
    }
}

struct Written(Vec<String>);

impl Capability for Written {}

impl UserAddresses for Written {
    fn user_addresses(&self) -> Vec<String> {
        self.0.clone()
    }
}

struct VideoProbe;

impl Capability for VideoProbe {}

impl VideoTool for VideoProbe {
    fn execute_with_video(
        &self,
        _ctx: &CallContext,
        _args: &Value,
    ) -> Result<VideoOutcome, Box<dyn std::error::Error + Send + Sync>> {
        Ok(VideoOutcome {
            text: "video clip.mp4: 12 bytes".to_owned(),
            images: Vec::new(),
            videos: vec![VideoRef {
                path: "/tmp/clip.mp4".to_owned(),
                name: "clip.mp4".to_owned(),
                ..VideoRef::default()
            }],
        })
    }
}

struct ProbeTool;

impl Tool for ProbeTool {
    fn name(&self) -> &str {
        "read_video"
    }

    fn description(&self) -> &str {
        "Look at a video: native if the model watches video, else ffmpeg frames."
    }

    fn schema(&self) -> Value {
        json!({"type":"object"})
    }

    fn execute(&self, ctx: &CallContext, args: &Value) -> ToolResult {
        let out = self
            .capabilities()
            .get::<dyn VideoTool>()
            .expect("the tool declares video")
            .execute_with_video(ctx, args)?;
        Ok(out.text)
    }

    fn read_only(&self) -> bool {
        true
    }

    fn capabilities(&self) -> CapabilitySet {
        CapabilitySet::default().with("video", Arc::new(VideoProbe) as Arc<dyn VideoTool>)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[test]
fn tightest_video_limit_names_the_source_that_binds() {
    let plan = NativeVideo {
        protocol: "inline_data_url".to_owned(),
        limits: vec![
            VideoLimit {
                source: "inline_data_url".to_owned(),
                bytes: 7_500_000,
            },
            VideoLimit {
                source: "tools.video_native_max_bytes".to_owned(),
                bytes: 5_000_000,
            },
            VideoLimit {
                source: "other".to_owned(),
                bytes: 9_000_000,
            },
        ],
        ..NativeVideo::default()
    };
    let tightest = plan.tightest().expect("a binding limit");
    assert_eq!(tightest.source, "tools.video_native_max_bytes");
    assert_eq!(tightest.bytes, 5_000_000);

    // No limits must read as none, not as zero bytes allowed.
    assert_eq!(NativeVideo::default().tightest(), None);
    let zero = NativeVideo {
        limits: vec![VideoLimit {
            source: "zero".to_owned(),
            bytes: 0,
        }],
        ..NativeVideo::default()
    };
    assert_eq!(zero.tightest(), None);
}

#[test]
fn native_video_travels_with_the_call_context() {
    let (plan, ok) = native_video_from(&CallContext::new());
    assert!(!ok);
    assert_eq!(plan.unavailable, "");

    let ctx = CallBindings {
        native_video: Some(Arc::new(Source(NativeVideo {
            protocol: "moonshot_file".to_owned(),
            model: "kimi-k2".to_owned(),
            ..NativeVideo::default()
        }))),
        ..CallBindings::default()
    }
    .into_context();
    let (plan, ok) = native_video_from(&ctx);
    assert!(ok);
    assert_eq!(plan.protocol, "moonshot_file");
    assert_eq!(plan.model, "kimi-k2");

    // A source that declines reads as not offered, and the reason survives.
    let declined = CallBindings {
        native_video: Some(Arc::new(Source(NativeVideo {
            unavailable: "video.native_unsupported_model".to_owned(),
            ..NativeVideo::default()
        }))),
        ..CallBindings::default()
    }
    .into_context();
    let (plan, ok) = native_video_from(&declined);
    assert!(!ok);
    assert_eq!(plan.unavailable, "video.native_unsupported_model");
}

#[test]
fn addresses_in_lists_https_addresses_without_sentence_punctuation() {
    assert_eq!(
        addresses_in("watch https://example.com/a.mp4, then https://example.com/b.mp4."),
        ["https://example.com/a.mp4", "https://example.com/b.mp4"]
    );
    assert_eq!(
        addresses_in("query https://example.com/x?a=1&b=2 (see docs)"),
        ["https://example.com/x?a=1&b=2"]
    );
    assert_eq!(
        addresses_in("quoted `https://example.com/q` and <https://example.com/r>"),
        ["https://example.com/q", "https://example.com/r"]
    );
    // http is not an address the vendor may be asked to visit.
    assert!(addresses_in("plain http://example.com/a").is_empty());
    assert!(addresses_in("https://").is_empty());
}

#[test]
fn user_addresses_lists_what_the_source_returns_or_none() {
    assert!(user_addresses_from(&CallContext::new()).is_empty());
    let ctx = CallBindings {
        user_addresses: Some(Arc::new(Written(vec!["https://example.com/a".to_owned()]))),
        ..CallBindings::default()
    }
    .into_context();
    assert_eq!(user_addresses_from(&ctx), ["https://example.com/a"]);
}

#[test]
fn a_video_tool_hands_back_text_images_and_references() {
    let tool = ProbeTool;
    let out = tool
        .capabilities()
        .get::<dyn VideoTool>()
        .expect("video capability")
        .execute_with_video(&CallContext::new(), &json!({"path": "/tmp/clip.mp4"}))
        .expect("video read");
    assert_eq!(out.text, "video clip.mp4: 12 bytes");
    assert_eq!(out.videos.len(), 1);
    assert_eq!(out.videos[0].name, "clip.mp4");
    assert!(out.images.is_empty());
    // The plain tool surface still works and returns the text.
    assert_eq!(
        tool.execute(&CallContext::new(), &json!({}))
            .expect("execute"),
        "video clip.mp4: 12 bytes"
    );
}
