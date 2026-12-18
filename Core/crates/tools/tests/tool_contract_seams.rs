//! Contract capability seams mirrored from Go `contract/tool`: the per-call
//! root declarer (`roots.go` `RootUser`/`RootsOf`) and the MCP annotation and
//! server-authorization probes (`mcp_server.go` `MCPAnnotations`,
//! `MCPServerAuthorization`). The host gate that consumes them stays behind
//! its own turn-loop seam; this slice pins the declaration and the probe.

use std::sync::Arc;

use reasonix_tools::abi::{CallContext, Capability, CapabilitySet, Tool, ToolResult};
use reasonix_tools::registry::{
    McpDestructiveHint, McpServerAuthorized, mcp_destructive_hint_of, mcp_server_authorized_of,
};
use reasonix_tools::roots::{Root, RootKind, RootUser, roots_of};
use serde_json::{Value, json};

struct PlainTool {
    name: String,
}

impl PlainTool {
    fn new(name: &str) -> Arc<Self> {
        Arc::new(Self {
            name: name.to_owned(),
        })
    }
}

impl Tool for PlainTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "stub"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn execute(&self, _ctx: &CallContext, _args: &Value) -> ToolResult {
        Ok(String::new())
    }
    fn read_only(&self) -> bool {
        true
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[test]
fn roots_of_is_empty_until_the_tool_declares_them() {
    let tool = PlainTool::new("read_file");
    assert!(
        roots_of(tool.as_ref(), &json!({"path": "a.txt"})).is_empty(),
        "a tool with no RootUser capability names no roots"
    );
}

struct RootingTool {
    roots: Vec<Root>,
}

struct DeclaredRoots(Vec<Root>);

impl Capability for DeclaredRoots {}

impl RootUser for DeclaredRoots {
    fn roots_for(&self, args: &Value) -> Vec<Root> {
        // The probe hands the sent arguments to the declarer; an empty `path`
        // leaves the declaration empty, mirroring Go's per-call resolution.
        if args.get("path").and_then(Value::as_str).is_some() {
            self.0.clone()
        } else {
            Vec::new()
        }
    }
}

impl Tool for RootingTool {
    fn name(&self) -> &str {
        "read_file"
    }
    fn description(&self) -> &str {
        "stub"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn execute(&self, _ctx: &CallContext, _args: &Value) -> ToolResult {
        Ok(String::new())
    }
    fn read_only(&self) -> bool {
        true
    }
    fn capabilities(&self) -> CapabilitySet {
        let roots: Arc<dyn RootUser> = Arc::new(DeclaredRoots(self.roots.clone()));
        CapabilitySet::default().with("roots", roots)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[test]
fn roots_of_passes_args_to_the_declarer_and_returns_the_declared_roots() {
    let root = Root {
        kind: RootKind::Workspace,
        path: "/ws".to_owned(),
        display: "/ws".to_owned(),
    };
    let tool = RootingTool {
        roots: vec![root.clone()],
    };

    let with_path = roots_of(&tool, &json!({"path": "a.txt"}));
    assert_eq!(
        with_path,
        vec![root],
        "the declarer names the workspace root"
    );

    let without_path = roots_of(&tool, &json!({}));
    assert!(
        without_path.is_empty(),
        "an arg with no target names no root"
    );
}

#[test]
fn mcp_probes_are_false_until_the_tool_declares_the_hint_or_authority() {
    let tool = PlainTool::new("bash");
    assert!(!mcp_destructive_hint_of(tool.as_ref()));
    assert!(!mcp_server_authorized_of(tool.as_ref()));
}

struct AnnotatedTool {
    destructive: bool,
    authorized: bool,
}

impl Capability for DeclaredAnnotation {}
struct DeclaredAnnotation(bool);
impl McpDestructiveHint for DeclaredAnnotation {
    fn mcp_destructive_hint(&self) -> bool {
        self.0
    }
}

impl Capability for DeclaredAuthorization {}
struct DeclaredAuthorization(bool);
impl McpServerAuthorized for DeclaredAuthorization {
    fn mcp_server_authorized(&self) -> bool {
        self.0
    }
}

impl Tool for AnnotatedTool {
    fn name(&self) -> &str {
        "mcp__server__write"
    }
    fn description(&self) -> &str {
        "stub"
    }
    fn schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn execute(&self, _ctx: &CallContext, _args: &Value) -> ToolResult {
        Ok(String::new())
    }
    fn read_only(&self) -> bool {
        false
    }
    fn capabilities(&self) -> CapabilitySet {
        let hint: Arc<dyn McpDestructiveHint> = Arc::new(DeclaredAnnotation(self.destructive));
        let authority: Arc<dyn McpServerAuthorized> =
            Arc::new(DeclaredAuthorization(self.authorized));
        CapabilitySet::default()
            .with("mcp-annotation", hint)
            .with("mcp-authorization", authority)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[test]
fn mcp_probes_read_the_declared_hint_and_authority_independently() {
    let destructive = AnnotatedTool {
        destructive: true,
        authorized: false,
    };
    assert!(mcp_destructive_hint_of(&destructive));
    assert!(!mcp_server_authorized_of(&destructive));

    let authorized = AnnotatedTool {
        destructive: false,
        authorized: true,
    };
    assert!(!mcp_destructive_hint_of(&authorized));
    assert!(mcp_server_authorized_of(&authorized));
}
