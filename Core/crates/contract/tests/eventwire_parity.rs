//! Parity between the Rust wire types and `eventwire_manifest.json`, the Go
//! side's reflection-time view of the wire. Two directions per type: a
//! default instance must serialize to exactly the non-omitempty fields, and a
//! probe carrying every manifest field must deserialize — which is what
//! `deny_unknown_fields` on the wire types is there to make visible.

use std::collections::HashSet;

use reasonix_contract::agentgraph;
use reasonix_contract::delivery;
use reasonix_contract::eventwire;
use reasonix_contract::pricing;
use reasonix_contract::surfacespec;
use serde::Serialize;
use serde::de::DeserializeOwned;

fn manifest() -> &'static serde_json::Value {
    use std::sync::OnceLock;
    static M: OnceLock<serde_json::Value> = OnceLock::new();
    M.get_or_init(|| serde_json::from_str(eventwire::MANIFEST).expect("manifest parses as JSON"))
}

fn entry(m: &serde_json::Value, key: &str) -> (Vec<String>, HashSet<String>) {
    let t = &m["types"][key];
    assert!(t.is_object(), "manifest is missing {key}");
    let fields: Vec<String> = t["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let omitted: HashSet<String> = t["omitted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    (fields, omitted)
}

fn check_serialize<T: Serialize + Default>(
    key: &str,
    fields: &[String],
    omitted: &HashSet<String>,
) {
    let required: HashSet<&String> = fields.iter().filter(|f| !omitted.contains(*f)).collect();
    let v = serde_json::to_value(T::default())
        .unwrap_or_else(|e| panic!("{key}: default instance failed to serialize: {e}"));
    let obj = v
        .as_object()
        .unwrap_or_else(|| panic!("{key}: default instance did not serialize to an object"));
    let actual: HashSet<&String> = obj.keys().collect();
    assert_eq!(
        actual, required,
        "{key}: a default instance must serialize to exactly the non-omitempty fields"
    );
}

fn check_deserialize<T: DeserializeOwned>(key: &str, fields: &[String]) {
    let mut probe = serde_json::Map::new();
    for f in fields {
        probe.insert(f.clone(), serde_json::Value::Null);
    }
    match serde_json::from_value::<T>(serde_json::Value::Object(probe)) {
        Ok(_) => {}
        Err(e) => {
            // serde has no structured classification for an unknown field, so
            // inside this one probe the message is the only signal it emits.
            let msg = e.to_string();
            assert!(
                !msg.contains("unknown field"),
                "{key}: manifest fields not accepted by the Rust side: {msg}"
            );
        }
    }
}

macro_rules! check {
    ($registered:expr, $key:literal => $ty:path) => {{
        $registered.push($key);
        let (fields, omitted) = entry(manifest(), $key);
        check_serialize::<$ty>($key, &fields, &omitted);
        check_deserialize::<$ty>($key, &fields);
    }};
}

/// Go `event.Kind` iota order (`event.go:30-167`) mapped to wire names in
/// `eventwire/kinds.go:26-61`. Frozen independently here so a Rust reorder or
/// a missing/extra kind fails this guard. New kinds append above `KindCount`;
/// they are never inserted in the middle.
const GO_KIND_ORDER: &[&str] = &[
    "turn_started",
    "reasoning",
    "text",
    "message",
    "tool_dispatch",
    "tool_result",
    "usage",
    "notice",
    "phase",
    "approval_request",
    "ask_request",
    "turn_done",
    "compaction_started",
    "compaction_done",
    "tool_progress",
    "mcp_surface_ready",
    "retrying",
    "steer",
    "guardian_assessment",
    "extension_surface",
    "extension_status",
    "stream_attempt",
    "context_maintenance",
    "todo_progress",
    "workspace_lease",
    "workspace_changed",
    "turn_phase",
    "completion_summary",
    "compaction_progress",
    "inbox_changed",
    "graph_delta",
    "adjudications_changed",
    "browser_tabs_changed",
    "progress_watch",
    "rewind_changed",
    "ask_engaged",
];

#[test]
fn kind_order_and_numbering_match_the_go_constant_table() {
    assert_eq!(
        eventwire::KIND_NAMES,
        GO_KIND_ORDER,
        "KIND_NAMES must follow the Go event.Kind iota order and numbering"
    );
    assert_eq!(
        eventwire::KIND_NAMES.len(),
        GO_KIND_ORDER.len(),
        "no wire kind may repeat"
    );
    let manifest_kinds: HashSet<&str> = manifest()["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let go_kinds: HashSet<&str> = GO_KIND_ORDER.iter().copied().collect();
    assert_eq!(
        manifest_kinds, go_kinds,
        "the manifest kind set must match the Go constant table in both directions"
    );
}

#[test]
fn kind_names_match_manifest() {
    let m = manifest();
    let manifest_kinds: HashSet<&str> = m["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let rust_kinds: HashSet<&str> = eventwire::KIND_NAMES.iter().copied().collect();
    assert_eq!(manifest_kinds, rust_kinds, "kind sets must match");
    assert_eq!(
        rust_kinds.len(),
        eventwire::KIND_NAMES.len(),
        "KIND_NAMES must not repeat a kind"
    );
}

#[test]
fn wire_types_match_manifest_both_ways() {
    let mut registered: Vec<&str> = Vec::new();
    check!(registered, "agentgraph.Delta" => agentgraph::Delta);
    check!(registered, "agentgraph.Edge" => agentgraph::Edge);
    check!(registered, "agentgraph.Graph" => agentgraph::Graph);
    check!(registered, "agentgraph.Node" => agentgraph::Node);
    check!(registered, "delivery.File" => delivery::File);
    check!(registered, "event.ContextComposition" => eventwire::event::ContextComposition);
    check!(registered, "event.ContextItem" => eventwire::event::ContextItem);
    check!(registered, "event.ContextPart" => eventwire::event::ContextPart);
    check!(registered, "eventwire.Approval" => eventwire::approval::Approval);
    check!(registered, "eventwire.RecoveryApproval" => eventwire::approval::RecoveryApproval);
    check!(registered, "eventwire.Ask" => eventwire::ask::Ask);
    check!(registered, "eventwire.AskOption" => eventwire::ask::AskOption);
    check!(registered, "eventwire.AskOrigin" => eventwire::ask::AskOrigin);
    check!(registered, "eventwire.AskQuestion" => eventwire::ask::AskQuestion);
    check!(registered, "eventwire.Attachment" => eventwire::lease::Attachment);
    check!(registered, "eventwire.Bound" => eventwire::tool::Bound);
    check!(registered, "eventwire.CacheDiagnostics" => eventwire::usage::CacheDiagnostics);
    check!(registered, "eventwire.Compaction" => eventwire::event::Compaction);
    check!(registered, "eventwire.CompletionReceipt" => eventwire::receipt::CompletionReceipt);
    check!(registered, "eventwire.CompletionSummary" => eventwire::event::CompletionSummary);
    check!(registered, "eventwire.ContextMaintenance" => eventwire::event::ContextMaintenance);
    check!(registered, "eventwire.DecisionReceipt" => eventwire::event::DecisionReceipt);
    check!(registered, "eventwire.Event" => eventwire::event::Event);
    check!(registered, "eventwire.ExtensionActionRef" => eventwire::extension::ExtensionActionRef);
    check!(registered, "eventwire.ExtensionCard" => eventwire::extension::ExtensionCard);
    check!(registered, "eventwire.ExtensionForm" => eventwire::extension::ExtensionForm);
    check!(registered, "eventwire.ExtensionFormField" => eventwire::extension::ExtensionFormField);
    check!(registered, "eventwire.ExtensionKeyValue" => eventwire::extension::ExtensionKeyValue);
    check!(registered, "eventwire.ExtensionNotification" => eventwire::extension::ExtensionNotification);
    check!(registered, "eventwire.ExtensionPanel" => eventwire::extension::ExtensionPanel);
    check!(registered, "eventwire.ExtensionStatus" => eventwire::extension::ExtensionStatus);
    check!(registered, "eventwire.ExtensionSurface" => eventwire::extension::ExtensionSurface);
    check!(registered, "eventwire.ExtensionView" => eventwire::extension::ExtensionView);
    check!(registered, "eventwire.ExtensionViewNode" => eventwire::extension::ExtensionViewNode);
    check!(registered, "eventwire.Guardian" => eventwire::guardian::Guardian);
    check!(registered, "eventwire.MemoryCitation" => eventwire::event::MemoryCitation);
    check!(registered, "eventwire.Profile" => eventwire::tool::Profile);
    check!(registered, "eventwire.ProgressWatch" => eventwire::event::ProgressWatch);
    check!(registered, "eventwire.ReceiptChange" => eventwire::receipt::ReceiptChange);
    check!(registered, "eventwire.ReceiptGap" => eventwire::receipt::ReceiptGap);
    check!(registered, "eventwire.ReceiptVerification" => eventwire::receipt::ReceiptVerification);
    check!(registered, "eventwire.ShellExecution" => eventwire::tool::ShellExecution);
    check!(registered, "eventwire.StreamAttempt" => eventwire::event::StreamAttempt);
    check!(registered, "eventwire.Tool" => eventwire::tool::Tool);
    check!(registered, "eventwire.TodoProgress" => eventwire::event::TodoProgress);
    check!(registered, "eventwire.Usage" => eventwire::usage::Usage);
    check!(registered, "eventwire.Via" => eventwire::event::Via);
    check!(registered, "eventwire.VideoShown" => eventwire::tool::VideoShown);
    check!(registered, "eventwire.WorkspaceChanged" => eventwire::event::WorkspaceChanged);
    check!(registered, "eventwire.WorkspaceLease" => eventwire::lease::WorkspaceLease);
    check!(registered, "eventwire.WorkspacePathChange" => eventwire::event::WorkspacePathChange);
    check!(registered, "eventwire.WorkspaceRevision" => eventwire::event::WorkspaceRevision);
    check!(registered, "pricing.CostQuote" => pricing::CostQuote);
    check!(registered, "pricing.Money" => pricing::Money);
    check!(registered, "pricing.RateSnapshot" => pricing::RateSnapshot);
    check!(registered, "pricing.Valuation" => pricing::Valuation);
    check!(registered, "provider.ArgumentNormalization" => eventwire::tool::ArgumentNormalization);
    check!(registered, "surfacespec.Dataset" => surfacespec::Dataset);
    check!(registered, "surfacespec.Diff" => surfacespec::Diff);
    check!(registered, "surfacespec.Fact" => surfacespec::Fact);
    check!(registered, "surfacespec.Field" => surfacespec::Field);
    check!(registered, "surfacespec.Image" => surfacespec::Image);
    check!(registered, "surfacespec.Location" => surfacespec::Location);
    check!(registered, "surfacespec.Node" => surfacespec::Node);
    check!(registered, "surfacespec.Option" => surfacespec::SpecOption);
    check!(registered, "surfacespec.Series" => surfacespec::Series);
    check!(registered, "surfacespec.Spec" => surfacespec::Spec);

    // Every manifest wire type must have a Rust counterpart held by a check
    // above, and no registered type may name something the Go reflection view
    // does not know. This is the per-type payload-field completeness guard
    // behind SSE-001.
    let manifest_types: HashSet<&str> = manifest()["types"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let registered_types: HashSet<&str> = registered.iter().copied().collect();
    assert_eq!(
        manifest_types, registered_types,
        "manifest wire types and registered Rust wire types must match in both directions"
    );
}
