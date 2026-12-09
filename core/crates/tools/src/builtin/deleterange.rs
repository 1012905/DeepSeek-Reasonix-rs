//! The delete_range tool (delete_range.go): delete a contiguous line range
//! addressed by two unique line anchors, with the shared read policy, the
//! workspace confinement, the edit-source write route, and the post-write
//! file view. The brace-completeness guard keeps the deletion from cutting a
//! code block in half.

#![forbid(unsafe_code)]

use std::sync::Arc;

use serde_json::Value;

use super::bracescan::{
    deletion_line_interval, find_unique_line, line_match_summary,
    should_validate_brace_complete_deletion, validate_brace_complete_deletion,
};
use super::confine::{
    ManagedConfigHook, SessionDataGuardHook, SessionTempSource, WriteHooks, confine_write,
};
use super::editsource::{
    EditReadPolicy, FileOverlay, FileViewsHook, wrap_read_error, wrap_write_error,
};
use super::writepaths::{resolve_in, resolve_session_temp};
use reasonix_core::diff_build;

use crate::abi::{
    CallContext, Capability, CapabilitySet, PathWriter, PreviewChange, Previewer, Tool, ToolResult,
    WritePathResolver,
};
use crate::roots::{RootUser, WorkDirRoots};

/// delete_range.go `deleteRange`. roots confines the target to the workspace
/// when non-empty; guard rejects Reasonix session-data targets; workDir, when
/// non-empty, is the directory a relative path resolves against.
#[derive(Default, Clone)]
pub struct DeleteRangeTool {
    pub read_policy: EditReadPolicy,
    pub roots: Vec<String>,
    pub guard: Option<Arc<dyn SessionDataGuardHook>>,
    pub managed: Option<Arc<dyn ManagedConfigHook>>,
    pub session_temp: Option<Arc<dyn SessionTempSource>>,
    pub work_dir: String,
    pub overlay: Option<Arc<dyn FileOverlay>>,
    pub views: Option<Arc<dyn FileViewsHook>>,
}

/// Pure deletion: anchor-match the lines, brace-validate, and rebuild the
/// kept content. Returns the replacement text.
fn compute_new_content(
    original: &str,
    start_anchor: &str,
    end_anchor: &str,
    inclusive: bool,
    path: &str,
) -> Result<String, String> {
    // Detect the line ending style so the rewrite preserves it.
    let line_sep = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    // Strip \r for matching: split on \n after removing \r.
    let lines: Vec<String> = original
        .replace('\r', "")
        .split('\n')
        .map(str::to_owned)
        .collect();

    let start_line = find_unique_line(&lines, start_anchor);
    if start_line == -2 {
        return Err(format!(
            "start_anchor is not unique in {path}{}; add nearby unique code, \
             not just repeated separator lines",
            line_match_summary(&lines, start_anchor, 5)
        ));
    }
    if start_line == -1 {
        return Err(format!("start_anchor not found in {path}"));
    }
    let end_line = find_unique_line(&lines, end_anchor);
    if end_line == -2 {
        return Err(format!(
            "end_anchor is not unique in {path}{}; add nearby unique code, \
             not just repeated separator lines",
            line_match_summary(&lines, end_anchor, 5)
        ));
    }
    if end_line == -1 {
        return Err(format!("end_anchor not found in {path}"));
    }
    if start_line > end_line {
        return Err(format!(
            "start_anchor appears after end_anchor (lines {} and {})",
            start_line + 1,
            end_line + 1
        ));
    }

    let (delete_start, delete_end, deletes_lines) =
        deletion_line_interval(start_line, end_line, inclusive, path)?;
    if deletes_lines && should_validate_brace_complete_deletion(path) {
        validate_brace_complete_deletion(&lines, delete_start, delete_end, path)?;
    }

    // Build the kept content.
    let mut keep: Vec<String> = Vec::new();
    if inclusive {
        keep.extend(lines[..start_line as usize].iter().cloned());
        keep.extend(lines[end_line as usize + 1..].iter().cloned());
    } else {
        if start_line == end_line {
            return Err(format!(
                "start_anchor and end_anchor match the same line in {path}; \
                 with inclusive=false there is nothing between them to delete"
            ));
        }
        keep.extend(lines[..=start_line as usize].iter().cloned());
        keep.extend(lines[end_line as usize..].iter().cloned());
    }
    let mut new_content = keep.join(line_sep);
    // Preserve the trailing newline if the original had one.
    if !new_content.is_empty() && original.ends_with(line_sep) && !new_content.ends_with(line_sep) {
        new_content.push_str(line_sep);
    }
    Ok(new_content)
}

impl DeleteRangeTool {
    /// `BindFileViews`: replace the shared views record, copying the rest of
    /// the bound configuration.
    pub fn with_views(&self, views: Option<Arc<dyn FileViewsHook>>) -> Self {
        Self {
            read_policy: self.read_policy.clone(),
            roots: self.roots.clone(),
            guard: self.guard.clone(),
            managed: self.managed.clone(),
            session_temp: self.session_temp.clone(),
            work_dir: self.work_dir.clone(),
            overlay: self.overlay.clone(),
            views,
        }
    }

    fn hooks(&self) -> WriteHooks {
        WriteHooks {
            guard: self.guard.clone(),
            managed: self.managed.clone(),
            session_temp: self.session_temp.clone(),
        }
    }

    fn resolve(&self, args: &Value) -> Result<(String, String, String, bool), String> {
        let path_arg = args.get("path").and_then(Value::as_str).unwrap_or("");
        let start_anchor = args
            .get("start_anchor")
            .and_then(Value::as_str)
            .unwrap_or("");
        let end_anchor = args.get("end_anchor").and_then(Value::as_str).unwrap_or("");
        if path_arg.is_empty() {
            return Err("path is required".to_owned());
        }
        if start_anchor.is_empty() {
            return Err("start_anchor is required".to_owned());
        }
        if end_anchor.is_empty() {
            return Err("end_anchor is required".to_owned());
        }
        let inclusive = args
            .get("inclusive")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let path = resolve_in(
            &self.work_dir,
            &resolve_session_temp(self.session_temp.as_deref(), path_arg),
        );
        Ok((
            path,
            start_anchor.to_owned(),
            end_anchor.to_owned(),
            inclusive,
        ))
    }

    fn preview_change(&self, args: &Value) -> Result<PreviewChange, String> {
        let (path, start_anchor, end_anchor, inclusive) = self.resolve(args)?;
        confine_write(&self.roots, &self.hooks(), &path).map_err(|e| e.to_string())?;

        let src = self
            .read_policy
            .source(self.overlay.as_deref(), &path)
            .map_err(|e| e.to_string())?;
        let original = String::from_utf8_lossy(&src.content).into_owned();
        let new_content =
            compute_new_content(&original, &start_anchor, &end_anchor, inclusive, &path)?;

        let built = diff_build::build_change(&path, &original, &new_content);
        Ok(PreviewChange {
            path,
            kind: "modify".to_owned(),
            old_text: original,
            new_text: new_content,
            added: built.added,
            removed: built.removed,
            diff: built.diff,
            binary: built.binary,
        })
    }

    fn execute(&self, ctx: &CallContext, args: &Value) -> ToolResult {
        let (path, start_anchor, end_anchor, inclusive) = match self.resolve(args) {
            Ok(v) => v,
            Err(e) => return Err(Box::new(std::io::Error::other(e))),
        };
        confine_write(&self.roots, &self.hooks(), &path)?;

        let src = self
            .read_policy
            .source(self.overlay.as_deref(), &path)
            .map_err(|e| wrap_read_error(&path, e))?;
        let original = String::from_utf8_lossy(&src.content).into_owned();
        let new_content =
            compute_new_content(&original, &start_anchor, &end_anchor, inclusive, &path).map_err(
                |e| Box::new(std::io::Error::other(e)) as Box<dyn std::error::Error + Send + Sync>,
            )?;

        src.write(self.overlay.as_deref(), &path, new_content.as_bytes())
            .map_err(|e| wrap_write_error(&path, e))?;
        if let Some(v) = self.views.as_ref() {
            v.saw(&path, new_content.as_bytes());
        }
        let built = diff_build::build_change(&path, &original, &new_content);
        let _ = ctx;
        Ok(built.diff)
    }
}

struct PathWriterCap;

impl Capability for PathWriterCap {}

impl PathWriter for PathWriterCap {
    fn writes_named_paths(&self) -> bool {
        true
    }
}

impl Capability for DeleteRangeTool {}

impl Previewer for DeleteRangeTool {
    fn preview(&self, _ctx: &CallContext, args: &Value) -> Result<PreviewChange, String> {
        Self::preview_change(self, args)
    }
}

impl Tool for DeleteRangeTool {
    fn name(&self) -> &str {
        "delete_range"
    }

    fn description(&self) -> &str {
        "Delete a contiguous text range from a file using exact start/end text anchors. Each anchor must match exactly one line. Returns unified diff on success. Use for large deletions — smaller changes should use edit_file."
    }

    fn schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path"},
                "start_anchor": {"type": "string", "description": "Exact text of the first line to delete (must be unique in the file)"},
                "end_anchor": {"type": "string", "description": "Exact text of the last line to delete (must be unique in the file)"},
                "inclusive": {"type": "boolean", "description": "Whether to include the anchor lines in the deletion (default true)"}
            },
            "required": ["path", "start_anchor", "end_anchor"]
        })
    }

    fn execute(&self, ctx: &CallContext, args: &Value) -> ToolResult {
        Self::execute(self, ctx, args)
    }

    fn read_only(&self) -> bool {
        false
    }

    fn capabilities(&self) -> CapabilitySet {
        CapabilitySet::default()
            .with::<dyn PathWriter>(
                "path_writer",
                Arc::new(PathWriterCap) as Arc<dyn PathWriter>,
            )
            .with::<dyn Previewer>("previewer", Arc::new(self.clone()) as Arc<dyn Previewer>)
            .with::<dyn RootUser>(
                "roots",
                Arc::new(WorkDirRoots::exact(&self.work_dir, "path")) as Arc<dyn RootUser>,
            )
            .with::<dyn WritePathResolver>(
                "write_paths",
                Arc::new(super::writepaths::WriterPaths::single(
                    &self.work_dir,
                    &self.roots,
                    self.session_temp.clone(),
                )) as Arc<dyn WritePathResolver>,
            )
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
