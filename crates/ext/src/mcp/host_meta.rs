//! Host context metadata for local servers (MCP-023).
//!
//! Oracle: `internal/ext/plugin/host_meta.go`. A stdio server the host
//! launched may know the workspace base, whether writes are refused right
//! now, and which folders beside the workspace it may write. A remote server
//! is told nothing: the workspace path would leave the machine.

use serde_json::{Map, Value};

use super::lifecycle::{Spec, canonical_mcp_runtime_transport};

/// The key a tool call uses to tell a local server the workspace base.
pub const META_CWD_KEY: &str = "io.reasonix/cwd";

/// The key that tells a local server the host is refusing writes right now.
pub const META_READ_ONLY_KEY: &str = "io.reasonix/readOnly";

/// The key carrying the folders the user allowed beside the workspace.
pub const META_WRITABLE_ROOTS_KEY: &str = "io.reasonix/writableRoots";

/// How many extra roots one call may name. The list is configuration a person
/// typed, so a long one is a mistake and not something to forward whole.
pub const MAX_META_WRITABLE_ROOTS: usize = 32;

/// The absolute, de-duplicated folders of roots other than the workspace, in
/// the order they were configured.
pub fn meta_writable_roots(workspace: &str, roots: &[String]) -> Vec<String> {
    let mut skip: Vec<String> = Vec::new();
    let workspace = workspace.trim();
    if !workspace.is_empty() {
        skip.push(clean_path(workspace));
    }
    let mut out: Vec<String> = Vec::new();
    for root in roots {
        let root = root.trim();
        if root.is_empty() || !is_absolute(root) {
            continue;
        }
        let root = clean_path(root);
        if skip.iter().any(|seen| seen == &root) || out.iter().any(|seen| seen == &root) {
            continue;
        }
        out.push(root);
        if out.len() == MAX_META_WRITABLE_ROOTS {
            break;
        }
    }
    out
}

/// Adds what a local stdio server may know about the host to a tool call.
///
/// The caller's own `_meta` is preserved, and a key the call already carries
/// is never overwritten.
pub fn with_host_context(spec: &Spec, method: &str, params: &Value, plan_read_only: bool) -> Value {
    if method != "tools/call" || canonical_mcp_runtime_transport(&spec.transport) != "stdio" {
        return params.clone();
    }
    let Some(call) = params.as_object() else {
        return params.clone();
    };
    let mut next: Map<String, Value> = call.clone();
    let mut meta: Map<String, Value> = match call.get("_meta") {
        Some(Value::Object(existing)) => existing.clone(),
        _ => Map::new(),
    };
    if !meta.contains_key(META_CWD_KEY) && !spec.workspace_root.trim().is_empty() {
        meta.insert(
            META_CWD_KEY.to_owned(),
            Value::String(spec.workspace_root.clone()),
        );
    }
    if !meta.contains_key(META_WRITABLE_ROOTS_KEY) {
        let roots = meta_writable_roots(&spec.workspace_root, &spec.writable_roots);
        if !roots.is_empty() {
            meta.insert(
                META_WRITABLE_ROOTS_KEY.to_owned(),
                Value::Array(roots.into_iter().map(Value::String).collect()),
            );
        }
    }
    if !meta.contains_key(META_READ_ONLY_KEY) {
        meta.insert(META_READ_ONLY_KEY.to_owned(), Value::Bool(plan_read_only));
    }
    next.insert("_meta".to_owned(), Value::Object(meta));
    Value::Object(next)
}

fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.first() == Some(&b'/') {
        return true;
    }
    // A Windows path: drive letter, then a separator.
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn clean_path(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return path.to_owned();
    }
    trimmed.to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn stdio_spec() -> Spec {
        let mut spec = Spec::new("m");
        spec.transport = "stdio".to_owned();
        spec.workspace_root = "/work/project".to_owned();
        spec.writable_roots = vec!["/work/extra".to_owned(), "/work/project".to_owned()];
        spec
    }

    #[test]
    fn a_stdio_tool_call_carries_the_workspace_and_the_read_only_flag() {
        let params = json!({"name": "tool", "arguments": {}});
        let out = with_host_context(&stdio_spec(), "tools/call", &params, true);
        let meta = out.get("_meta").expect("meta");
        assert_eq!(meta.get(META_CWD_KEY), Some(&json!("/work/project")));
        assert_eq!(meta.get(META_READ_ONLY_KEY), Some(&json!(true)));
        assert_eq!(
            meta.get(META_WRITABLE_ROOTS_KEY),
            Some(&json!(["/work/extra"]))
        );
    }

    #[test]
    fn a_remote_server_is_told_nothing() {
        let mut spec = stdio_spec();
        spec.transport = "http".to_owned();
        let params = json!({"name": "tool"});
        let out = with_host_context(&spec, "tools/call", &params, false);
        assert_eq!(out, params);
    }

    #[test]
    fn another_method_is_left_alone() {
        let params = json!({"name": "tool"});
        let out = with_host_context(&stdio_spec(), "tools/list", &params, false);
        assert_eq!(out, params);
    }

    #[test]
    fn an_existing_meta_key_is_never_overwritten() {
        let params = json!({"_meta": {META_CWD_KEY: "/caller", META_READ_ONLY_KEY: false}});
        let out = with_host_context(&stdio_spec(), "tools/call", &params, true);
        let meta = out.get("_meta").expect("meta");
        assert_eq!(meta.get(META_CWD_KEY), Some(&json!("/caller")));
        assert_eq!(meta.get(META_READ_ONLY_KEY), Some(&json!(false)));
    }

    #[test]
    fn the_writable_root_list_is_absolute_deduplicated_and_bounded() {
        let mut roots: Vec<String> = (0..40).map(|i| format!("/root/{i}")).collect();
        roots.push("/root/0".to_owned());
        roots.push("relative".to_owned());
        let out = meta_writable_roots("/work", &roots);
        assert_eq!(out.len(), MAX_META_WRITABLE_ROOTS);
        assert_eq!(out[0], "/root/0");
        assert!(!out.iter().any(|root| root == "relative"));
    }

    #[test]
    fn the_workspace_itself_is_never_named_as_an_extra_root() {
        let roots = vec!["/work/project".to_owned(), "/work/project/".to_owned()];
        assert!(meta_writable_roots("/work/project", &roots).is_empty());
    }
}
