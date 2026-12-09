//! The delete_symbol tool (delete_symbol.go): removes one named top-level Go
//! declaration — function, method, type, interface, const or var — by matching
//! it through the shared read policy, workspace confinement, edit-source
//! write route and post-write file view. The declaration set comes from the
//! hand-written [`super::goscan`] scanner; non-Go files are refused outright.

#![forbid(unsafe_code)]

use std::sync::Arc;

use serde_json::Value;

use super::confine::{
    ManagedConfigHook, SessionDataGuardHook, SessionTempSource, WriteHooks, confine_write,
};
use super::editsource::{
    EditReadPolicy, FileOverlay, FileViewsHook, wrap_read_error, wrap_write_error,
};
use super::goscan::{self, Symbol};
use super::writepaths::{resolve_in, resolve_session_temp};
use reasonix_core::diff_build;

use crate::abi::{
    CallContext, Capability, CapabilitySet, PathWriter, PreviewChange, Previewer, Tool, ToolResult,
    WritePathResolver,
};
use crate::roots::{RootUser, WorkDirRoots};

/// delete_symbol.go `deleteSymbol`. roots confines the target to the workspace
/// when non-empty; guard rejects Reasonix session-data targets; workDir, when
/// non-empty, is the directory a relative path resolves against.
#[derive(Default, Clone)]
pub struct DeleteSymbolTool {
    pub read_policy: EditReadPolicy,
    pub roots: Vec<String>,
    pub guard: Option<Arc<dyn SessionDataGuardHook>>,
    pub managed: Option<Arc<dyn ManagedConfigHook>>,
    pub session_temp: Option<Arc<dyn SessionTempSource>>,
    pub work_dir: String,
    pub overlay: Option<Arc<dyn FileOverlay>>,
    pub views: Option<Arc<dyn FileViewsHook>>,
}

impl DeleteSymbolTool {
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

    fn resolve(&self, args: &Value) -> Result<(String, String, String, String), String> {
        let path_arg = args.get("path").and_then(Value::as_str).unwrap_or("");
        let name = args.get("name").and_then(Value::as_str).unwrap_or("");
        let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
        let parent = args.get("parent").and_then(Value::as_str).unwrap_or("");
        if path_arg.is_empty() {
            return Err("path is required".to_owned());
        }
        if name.is_empty() {
            return Err("name is required".to_owned());
        }
        let path = resolve_in(
            &self.work_dir,
            &resolve_session_temp(self.session_temp.as_deref(), path_arg),
        );
        Ok((path, name.to_owned(), kind.to_owned(), parent.to_owned()))
    }

    /// `findSymbol`: collect declarations, filter by name/kind/parent, refuse
    /// an ambiguous set or a multi-name spec, and return the unique match.
    fn find_symbol<'a>(
        matches: &'a [Symbol],
        path: &str,
        name: &str,
        kind: &str,
        parent: &str,
    ) -> Result<&'a Symbol, String> {
        let by_name: Vec<&Symbol> = matches.iter().filter(|m| m.name == name).collect();
        if by_name.is_empty() {
            return Err(format!("symbol {name:?} not found in {path}"));
        }
        let mut filtered: Vec<&Symbol> = by_name;
        if !kind.is_empty() {
            let by_kind: Vec<&Symbol> = filtered
                .iter()
                .copied()
                .filter(|m| m.kind == kind)
                .collect();
            if by_kind.is_empty() {
                return Err(format!("symbol {name:?} with kind {kind:?} not found"));
            }
            filtered = by_kind;
        }
        if !parent.is_empty() {
            let by_parent: Vec<&Symbol> = filtered
                .iter()
                .copied()
                .filter(|m| m.parent == parent)
                .collect();
            if by_parent.is_empty() {
                return Err(format!(
                    "symbol {name:?} (kind={kind:?} parent={parent:?}) not found"
                ));
            }
            filtered = by_parent;
        }
        if filtered.len() > 1 {
            let mut b = format!("Multiple matches for {name:?} — disambiguate with kind/parent:\n");
            for m in filtered {
                b.push_str(&format!("  line {}: {} {}", m.line, m.kind, m.name));
                if !m.parent.is_empty() {
                    b.push_str(&format!(" (on {})", m.parent));
                }
                b.push('\n');
            }
            return Err(b);
        }
        let picked = filtered[0];
        if picked.siblings.len() > 1 {
            return Err(format!(
                "{} {name:?} is declared in a multi-name {} spec with {}; delete_symbol refuses to remove it because that would also delete sibling symbols",
                picked.kind,
                picked.kind,
                picked.siblings.join(", ")
            ));
        }
        Ok(picked)
    }

    fn preview_change(&self, args: &Value) -> Result<PreviewChange, String> {
        let (path, name, kind, parent) = self.resolve(args)?;
        confine_write(&self.roots, &self.hooks(), &path).map_err(|e| e.to_string())?;
        let ext = std::path::Path::new(&path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        if ext != "go" {
            return Err("delete_symbol only supports Go files".to_owned());
        }
        let src = self
            .read_policy
            .source(self.overlay.as_deref(), &path)
            .map_err(|e| e.to_string())?;
        let original = String::from_utf8_lossy(&src.content).into_owned();
        let matches = goscan::collect_symbols(&original)?;
        let picked = Self::find_symbol(&matches, &path, &name, &kind, &parent)?;
        let start = picked.doc_start.unwrap_or(picked.start);
        let new_content = goscan::delete_lines(&original, start, picked.end);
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
        let (path, name, kind, parent) = match self.resolve(args) {
            Ok(v) => v,
            Err(e) => return Err(Box::new(std::io::Error::other(e))),
        };
        confine_write(&self.roots, &self.hooks(), &path)?;
        let ext = std::path::Path::new(&path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        if ext != "go" {
            return Err(Box::new(std::io::Error::other(format!(
                "delete_symbol only supports Go files — use delete_range for {ext} files"
            ))));
        }
        let src = self
            .read_policy
            .source(self.overlay.as_deref(), &path)
            .map_err(|e| wrap_read_error(&path, e))?;
        let original = String::from_utf8_lossy(&src.content).into_owned();
        let matches = goscan::collect_symbols(&original).map_err(|e| {
            Box::new(std::io::Error::other(e)) as Box<dyn std::error::Error + Send + Sync>
        })?;
        let picked = Self::find_symbol(&matches, &path, &name, &kind, &parent).map_err(|e| {
            Box::new(std::io::Error::other(e)) as Box<dyn std::error::Error + Send + Sync>
        })?;
        let start = picked.doc_start.unwrap_or(picked.start);
        let new_content = goscan::delete_lines(&original, start, picked.end);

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

impl Capability for DeleteSymbolTool {}

impl Previewer for DeleteSymbolTool {
    fn preview(&self, _ctx: &CallContext, args: &Value) -> Result<PreviewChange, String> {
        Self::preview_change(self, args)
    }
}

impl Tool for DeleteSymbolTool {
    fn name(&self) -> &str {
        "delete_symbol"
    }

    fn description(&self) -> &str {
        "Delete a named symbol (function, method, type, interface, const, var) from a Go source file using AST parsing. For non-Go files, use delete_range with manual anchors."
    }

    fn schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the source file"},
                "name": {"type": "string", "description": "Name of the symbol to delete"},
                "kind": {"type": "string", "description": "Optional kind filter: func, method, type, interface, const, var"},
                "parent": {"type": "string", "description": "Optional parent struct name for method disambiguation"}
            },
            "required": ["path", "name"]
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
