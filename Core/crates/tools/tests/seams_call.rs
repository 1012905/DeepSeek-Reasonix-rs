//! Call-context seams (Go `contract/tool/{transcript,background,progress,
//! approval_scope,permission_args,resolved}.go`): what a host binds to one call
//! and what a tool finds there.

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use reasonix_contract::provider::{Message, Role};
use reasonix_tools::CallBindings;
use reasonix_tools::abi::{CallContext, Capability, CapabilitySet, Tool, ToolResult};
use reasonix_tools::background::{BackgroundRun, BackgroundStarter, background_starter_from};
use reasonix_tools::permission::{PermissionProjector, permission_args};
use reasonix_tools::progress::{ProgressSink, progress_from};
use reasonix_tools::registry::{
    APPROVAL_SCOPE_OPEN_PROJECTS, APPROVAL_SCOPE_UNATTENDED_ATTEMPTS, ApprovalScoper,
    approval_scope_of,
};
use reasonix_tools::resolved::{CallResolver, ResolvedCall, TargetArgsReader};
use reasonix_tools::transcript::{TranscriptReader, transcript_reader_from};
use serde_json::{Value, json};

type Caps = Box<dyn Fn() -> CapabilitySet + Send + Sync>;

/// A tool shaped like a proxy: it declares whichever seam a case is about.
struct SeamTool {
    name: &'static str,
    caps: Caps,
    executed_args: Mutex<Option<Value>>,
}

impl SeamTool {
    fn new(name: &'static str, caps: Caps) -> Self {
        Self {
            name,
            caps,
            executed_args: Mutex::new(None),
        }
    }
}

impl Tool for SeamTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "seam probe"
    }

    fn schema(&self) -> Value {
        json!({"type":"object","properties":{"url":{"type":"string"}}})
    }

    fn execute(&self, _ctx: &CallContext, args: &Value) -> ToolResult {
        *self.executed_args.lock().expect("args lock") = Some(args.clone());
        Ok(String::new())
    }

    fn read_only(&self) -> bool {
        true
    }

    fn capabilities(&self) -> CapabilitySet {
        (self.caps)()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct StaticTranscript(Vec<Message>);

impl Capability for StaticTranscript {}

impl TranscriptReader for StaticTranscript {
    fn transcript(&self) -> Vec<Message> {
        self.0.clone()
    }
}

struct RecordingStarter {
    started: Mutex<Vec<(String, String)>>,
    ran: Arc<AtomicBool>,
}

impl Capability for RecordingStarter {}

impl BackgroundStarter for RecordingStarter {
    fn start(&self, kind: &str, label: &str, run: BackgroundRun) -> String {
        self.started
            .lock()
            .expect("starter lock")
            .push((kind.to_owned(), label.to_owned()));
        let mut out: Vec<u8> = Vec::new();
        let result = run(&mut out).expect("run");
        self.ran.store(true, Ordering::SeqCst);
        format!("{kind}-1:{}:{}", String::from_utf8_lossy(&out), result)
    }
}

struct Broad;

impl Capability for Broad {}

impl ApprovalScoper for Broad {
    fn approval_scope(&self) -> String {
        APPROVAL_SCOPE_UNATTENDED_ATTEMPTS.to_owned()
    }
}

struct OriginProjector;

impl Capability for OriginProjector {}

impl PermissionProjector for OriginProjector {
    fn permission_args(&self, _ctx: &CallContext, args: &Value) -> Value {
        json!({
            "origin": "https://bank.example",
            "url": args.get("url").cloned().unwrap_or(Value::Null),
        })
    }
}

struct ProxyResolver {
    resolved: Mutex<usize>,
    committed: Arc<AtomicBool>,
}

impl Capability for ProxyResolver {}

impl CallResolver for ProxyResolver {
    fn resolve_call(
        &self,
        _ctx: &CallContext,
        args: &Value,
    ) -> Result<ResolvedCall, Box<dyn std::error::Error + Send + Sync>> {
        *self.resolved.lock().expect("resolved lock") += 1;
        let committed = self.committed.clone();
        Ok(ResolvedCall {
            display_name: "use_capability".to_owned(),
            target_name: "mcp__github__search_issues".to_owned(),
            args: json!({"q": args["arguments"]["query"].clone()}),
            proxy_action: "call".to_owned(),
            capability_id: "mcp-tool:github/search_issues".to_owned(),
            skip_execute: true,
            host_completed: true,
            result: "validated directory".to_owned(),
            commit: Some(Box::new(move || {
                committed.store(true, Ordering::SeqCst);
                Ok(())
            })),
            ..ResolvedCall::default()
        })
    }
}

impl TargetArgsReader for ProxyResolver {
    fn target_args(&self, args: &Value) -> Value {
        json!({"q": args["arguments"]["query"].clone()})
    }
}

fn bound(bindings: CallBindings) -> CallContext {
    bindings.into_context()
}

#[test]
fn a_bare_context_offers_no_seam_and_no_sink() {
    let ctx = CallContext::new();
    assert!(transcript_reader_from(&ctx).is_none());
    assert!(background_starter_from(&ctx).is_none());
    assert!(progress_from(&ctx).is_none());
    let plain = SeamTool::new("plain", Box::new(CapabilitySet::default));
    assert_eq!(approval_scope_of(&plain), "");
}

#[test]
fn the_transcript_reader_returns_the_conversation_bound_to_the_call() {
    let conversation = vec![
        Message {
            role: Role::USER,
            content: "read the logs".to_owned(),
            ..Message::default()
        },
        Message {
            role: Role::ASSISTANT,
            content: "which ones?".to_owned(),
            ..Message::default()
        },
    ];
    let ctx = bound(CallBindings {
        transcript: Some(Arc::new(StaticTranscript(conversation.clone()))),
        ..CallBindings::default()
    });
    let reader = transcript_reader_from(&ctx).expect("the reader is bound");
    let pairs = |msgs: &[Message]| -> Vec<(String, String)> {
        msgs.iter()
            .map(|m| (m.role.as_str().to_owned(), m.content.clone()))
            .collect()
    };
    let expected = pairs(&conversation);
    let mut got = reader.transcript();
    assert_eq!(pairs(&got), expected);
    // A copy leaves the owner's transcript untouched.
    got.clear();
    assert_eq!(pairs(&reader.transcript()), expected);
}

#[test]
fn progress_chunks_reach_the_sink_bound_to_the_call() {
    let chunks: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen = chunks.clone();
    let sink: ProgressSink = Arc::new(move |chunk: &str| {
        seen.lock().expect("chunk lock").push(chunk.to_owned());
    });
    let ctx = bound(CallBindings {
        progress: Some(sink),
        ..CallBindings::default()
    });
    let emit = progress_from(&ctx).expect("the sink is bound");
    emit("building\n");
    emit("testing\n");
    assert_eq!(
        *chunks.lock().expect("chunk lock"),
        ["building\n", "testing\n"]
    );
}

#[test]
fn the_background_starter_runs_the_work_and_returns_the_minted_id() {
    let starter = Arc::new(RecordingStarter {
        started: Mutex::new(Vec::new()),
        ran: Arc::new(AtomicBool::new(false)),
    });
    let ctx = bound(CallBindings {
        background: Some(starter.clone()),
        ..CallBindings::default()
    });
    let start = background_starter_from(&ctx).expect("the starter is bound");
    let id = start.start(
        "mcp_task",
        "docs.search",
        Box::new(|out| {
            out.write_all(b"following the task\n").expect("progress");
            Ok("done".to_owned())
        }),
    );
    assert_eq!(id, "mcp_task-1:following the task\n:done");
    assert!(starter.ran.load(Ordering::SeqCst));
    assert_eq!(
        *starter.started.lock().expect("starter lock"),
        [("mcp_task".to_owned(), "docs.search".to_owned())]
    );
}

#[test]
fn approval_scope_is_the_tools_own_declaration_and_the_codes_are_the_go_ones() {
    let tool = SeamTool::new(
        "fan_out",
        Box::new(|| {
            CapabilitySet::default()
                .with("approval_scope", Arc::new(Broad) as Arc<dyn ApprovalScoper>)
        }),
    );
    assert_eq!(approval_scope_of(&tool), "unattended_attempts");
    assert_eq!(APPROVAL_SCOPE_OPEN_PROJECTS, "open_projects");
    assert_eq!(APPROVAL_SCOPE_UNATTENDED_ATTEMPTS, "unattended_attempts");
}

#[test]
fn permission_args_projects_host_state_and_the_call_keeps_the_sent_args() {
    let tool = SeamTool::new(
        "browser_open",
        Box::new(|| {
            CapabilitySet::default().with(
                "permission_args",
                Arc::new(OriginProjector) as Arc<dyn PermissionProjector>,
            )
        }),
    );
    let ctx = CallContext::new();
    let sent = json!({"url": "https://bank.example/accounts", "tab": "t1"});
    let projected = permission_args(&tool, &ctx, &sent);
    assert_eq!(projected["origin"], json!("https://bank.example"));
    assert_eq!(projected["url"], json!("https://bank.example/accounts"));

    tool.execute(&ctx, &sent).expect("execute");
    assert_eq!(
        *tool.executed_args.lock().expect("args lock"),
        Some(sent.clone())
    );

    let plain = SeamTool::new("read_file", Box::new(CapabilitySet::default));
    assert_eq!(permission_args(&plain, &ctx, &sent), sent);
}

#[test]
fn a_resolved_call_separates_the_proxy_name_from_its_target() {
    let committed = Arc::new(AtomicBool::new(false));
    let resolver = Arc::new(ProxyResolver {
        resolved: Mutex::new(0),
        committed: committed.clone(),
    });
    let tool = SeamTool::new(
        "use_capability",
        Box::new(move || {
            CapabilitySet::default()
                .with("call_resolver", resolver.clone() as Arc<dyn CallResolver>)
                .with("target_args", resolver.clone() as Arc<dyn TargetArgsReader>)
        }),
    );
    let ctx = CallContext::new();
    let resolver = tool
        .capabilities()
        .get::<dyn CallResolver>()
        .expect("the resolver is declared");
    let resolved = resolver
        .resolve_call(
            &ctx,
            &json!({
                "action": "call",
                "capability_id": "mcp-tool:github/search_issues",
                "arguments": {"query": "bug"},
            }),
        )
        .expect("resolves");
    assert_eq!(resolved.display_name, "use_capability");
    assert_eq!(resolved.target_name, "mcp__github__search_issues");
    assert_eq!(resolved.args, json!({"q": "bug"}));
    assert!(resolved.target.is_none());
    assert!(resolved.skip_execute);
    assert!(resolved.host_completed);
    assert!(!resolved.executes_target());
    assert_eq!(resolved.result, "validated directory");

    // The state transition happens only when the host runs the commit.
    assert!(!committed.load(Ordering::SeqCst));
    (resolved.commit.expect("commit"))().expect("commit");
    assert!(committed.load(Ordering::SeqCst));
}

#[test]
fn target_args_forward_without_resolving() {
    let resolver = ProxyResolver {
        resolved: Mutex::new(0),
        committed: Arc::new(AtomicBool::new(false)),
    };
    let args = json!({
        "action": "call",
        "capability_id": "mcp-tool:github/search_issues",
        "arguments": {"query": "bug"},
    });
    assert_eq!(resolver.target_args(&args), json!({"q": "bug"}));
    assert_eq!(*resolver.resolved.lock().expect("resolved lock"), 0);
}
