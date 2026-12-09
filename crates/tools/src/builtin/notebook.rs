//! The notebook_edit tool (notebookedit.go): edit one cell of a Jupyter
//! notebook (`.ipynb`) by 0-based index or cell id — replace, insert, or
//! delete — re-serialising so the JSON stays valid. Unknown top-level and
//! per-cell keys round-trip verbatim; this is pure serde_json, no notebook
//! parser dependency.

#![forbid(unsafe_code)]

use std::sync::Arc;

use serde::Serialize;
use serde_json::{Map, Value};

use super::confine::{
    ManagedConfigHook, SessionDataGuardHook, SessionTempSource, WriteHooks, confine_write,
};
use super::editsource::{EditReadPolicy, FileOverlay, wrap_read_error, wrap_write_error};
use super::writepaths::{resolve_in, resolve_session_temp};
use reasonix_core::diff_build;

use crate::abi::{
    CallContext, Capability, CapabilitySet, PathWriter, PreviewChange, Previewer, Tool, ToolResult,
    WritePathResolver,
};
use crate::roots::{RootUser, WorkDirRoots};

/// The minimal `.ipynb` shape this tool touches. `rest` holds every
/// top-level key other than `cells` (metadata, nbformat, …) for verbatim
/// round-tripping.
struct Notebook {
    rest: Map<String, Value>,
    cells: Vec<Map<String, Value>>,
}

/// Parsed, normalized arguments.
#[derive(serde::Deserialize)]
struct NotebookArgs {
    #[serde(default)]
    path: String,
    #[serde(default)]
    cell_number: Option<i64>,
    #[serde(default)]
    cell_id: String,
    #[serde(default)]
    new_source: String,
    #[serde(default)]
    cell_type: String,
    #[serde(default)]
    edit_mode: String,
}

fn parse_notebook_args(raw: &Value) -> Result<NotebookArgs, String> {
    let mut a: NotebookArgs =
        serde_json::from_value(raw.clone()).map_err(|e| format!("invalid args: {e}"))?;
    // Be forgiving about the source field: models reach for the
    // write_file/edit_file vocabulary ("content"/"source"/"new_string").
    // Accept those as new_source when new_source itself wasn't given.
    if a.new_source.is_empty() {
        let alias_content = raw.get("content").and_then(Value::as_str).unwrap_or("");
        let alias_source = raw.get("source").and_then(Value::as_str).unwrap_or("");
        let alias_new_string = raw.get("new_string").and_then(Value::as_str).unwrap_or("");
        if !alias_content.is_empty() {
            a.new_source = alias_content.to_owned();
        } else if !alias_source.is_empty() {
            a.new_source = alias_source.to_owned();
        } else if !alias_new_string.is_empty() {
            a.new_source = alias_new_string.to_owned();
        }
    }
    if a.path.is_empty() {
        return Err("path is required".to_owned());
    }
    if a.edit_mode.is_empty() {
        a.edit_mode = "replace".to_owned();
    }
    match a.edit_mode.as_str() {
        "replace" | "insert" | "delete" => {}
        other => {
            return Err(format!(
                "edit_mode must be replace, insert, or delete (got {other:?})"
            ));
        }
    }
    Ok(a)
}

fn parse_notebook(data: &[u8]) -> Result<Notebook, String> {
    let top: Map<String, Value> =
        serde_json::from_slice(data).map_err(|e| format!("not valid notebook JSON: {e}"))?;
    let raw_cells = top
        .get("cells")
        .ok_or_else(|| "no \"cells\" array — not a notebook".to_owned())?;
    let cells: Vec<Map<String, Value>> = serde_json::from_value(raw_cells.clone())
        .map_err(|e| format!("cells is not an array of objects: {e}"))?;
    Ok(Notebook { rest: top, cells })
}

/// Re-serialise with the one-space indent Jupyter uses, plus a trailing newline.
fn marshal_pretty(value: &Value) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut buf, formatter);
    value
        .serialize(&mut serializer)
        .map_err(|e| e.to_string())?;
    buf.push(b'\n');
    Ok(buf)
}

impl Notebook {
    fn marshal(&self) -> Result<Vec<u8>, String> {
        let mut value = Value::Object(self.rest.clone());
        let cells = serde_json::to_value(&self.cells).map_err(|e| e.to_string())?;
        value["cells"] = cells;
        marshal_pretty(&value)
    }

    fn target_index(&self, a: &NotebookArgs) -> Result<usize, String> {
        if !a.cell_id.is_empty() {
            for (i, c) in self.cells.iter().enumerate() {
                if cell_id(c) == a.cell_id {
                    return Ok(i);
                }
            }
            return Err(format!("no cell with id {:?}", a.cell_id));
        }
        match a.cell_number {
            Some(n) => {
                if n < 0 || n as usize >= self.cells.len() {
                    return Err(format!(
                        "cell_number {n} out of range (notebook has {} cells)",
                        self.cells.len()
                    ));
                }
                Ok(n as usize)
            }
            None => {
                // A one-cell notebook is unambiguous; with more than one cell,
                // require an explicit target.
                if self.cells.len() == 1 {
                    Ok(0)
                } else {
                    Err(format!(
                        "cell_number or cell_id is required for {} (notebook has {} cells; \
                         pass the 0-based cell_number)",
                        a.edit_mode,
                        self.cells.len()
                    ))
                }
            }
        }
    }
}

/// `sourceLines`: Jupyter's line-array source form, keeping the `\n` on every
/// line but the last (nbformat).
fn source_lines(s: &str) -> Value {
    if s.is_empty() {
        return Value::Array(Vec::new());
    }
    let parts: Vec<Value> = s
        .split_inclusive('\n')
        .map(|line| Value::String(line.to_owned()))
        .collect();
    Value::Array(parts)
}

fn new_cell(cell_type: &str, source: &str) -> Map<String, Value> {
    let mut c: Map<String, Value> = Map::new();
    c.insert("cell_type".to_owned(), Value::String(cell_type.to_owned()));
    c.insert("metadata".to_owned(), serde_json::json!({}));
    c.insert("source".to_owned(), source_lines(source));
    if cell_type == "code" {
        c.insert("outputs".to_owned(), serde_json::json!([]));
        c.insert("execution_count".to_owned(), Value::Null);
    }
    c
}

fn set_cell_source(cell: &mut Map<String, Value>, source: &str) {
    cell.insert("source".to_owned(), source_lines(source));
}

/// `normalizeOutputs`: a code cell's stale results are cleared; a markdown
/// cell must not carry outputs/execution_count at all, so a code→markdown
/// retype drops them.
fn normalize_outputs(cell: &mut Map<String, Value>, cell_type: &str) {
    if cell_type == "markdown" {
        cell.remove("outputs");
        cell.remove("execution_count");
        return;
    }
    cell.insert("outputs".to_owned(), serde_json::json!([]));
    cell.insert("execution_count".to_owned(), Value::Null);
}

fn cell_type_of(cell: &Map<String, Value>) -> String {
    cell.get("cell_type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn cell_id(cell: &Map<String, Value>) -> String {
    cell.get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// Mutates `nb.cells` per the args; returns the affected index and a one-line
/// summary.
fn apply_notebook_edit(nb: &mut Notebook, a: &NotebookArgs) -> Result<(usize, String), String> {
    if a.edit_mode == "insert" {
        if a.cell_type.is_empty() {
            return Err("cell_type is required for insert".to_owned());
        }
        let after = a.cell_number.unwrap_or(-1);
        if after < -1 || after >= nb.cells.len() as i64 {
            return Err(format!(
                "cell_number {after} out of range for insert (notebook has {} cells; use -1 to prepend)",
                nb.cells.len()
            ));
        }
        let cell = new_cell(&a.cell_type, &a.new_source);
        let at = (after + 1) as usize; // insert after `after`; -1 → prepend at 0
        nb.cells.insert(at, cell);
        return Ok((at, format!("inserted {} cell", a.cell_type)));
    }

    let idx = nb.target_index(a)?;
    if a.edit_mode == "delete" {
        nb.cells.remove(idx);
        return Ok((idx, "deleted cell".to_owned()));
    }

    // replace
    set_cell_source(&mut nb.cells[idx], &a.new_source);
    if !a.cell_type.is_empty() {
        nb.cells[idx].insert("cell_type".to_owned(), Value::String(a.cell_type.clone()));
    }
    let ty = cell_type_of(&nb.cells[idx]);
    normalize_outputs(&mut nb.cells[idx], &ty);
    Ok((idx, "replaced cell source".to_owned()))
}

/// notebookedit.go `notebookEdit`. roots confines the target to the workspace
/// when non-empty; guard rejects Reasonix session-data targets; workDir, when
/// non-empty, is the directory a relative path resolves against.
#[derive(Default, Clone)]
pub struct NotebookEditTool {
    pub read_policy: EditReadPolicy,
    pub roots: Vec<String>,
    pub guard: Option<Arc<dyn SessionDataGuardHook>>,
    pub managed: Option<Arc<dyn ManagedConfigHook>>,
    pub session_temp: Option<Arc<dyn SessionTempSource>>,
    pub work_dir: String,
    pub overlay: Option<Arc<dyn FileOverlay>>,
}

impl NotebookEditTool {
    fn hooks(&self) -> WriteHooks {
        WriteHooks {
            guard: self.guard.clone(),
            managed: self.managed.clone(),
            session_temp: self.session_temp.clone(),
        }
    }

    fn resolve(&self, args: &Value) -> Result<(NotebookArgs, String), String> {
        let a = parse_notebook_args(args)?;
        let path = resolve_in(
            &self.work_dir,
            &resolve_session_temp(self.session_temp.as_deref(), &a.path),
        );
        Ok((a, path))
    }

    fn preview_change(&self, args: &Value) -> Result<PreviewChange, String> {
        let (a, path) = self.resolve(args)?;
        confine_write(&self.roots, &self.hooks(), &path).map_err(|e| e.to_string())?;

        let src = self
            .read_policy
            .source(self.overlay.as_deref(), &path)
            .map_err(|e| e.to_string())?;
        let original = String::from_utf8_lossy(&src.content).into_owned();
        let mut nb = parse_notebook(&src.content).map_err(|e| format!("{path}: {e}"))?;
        apply_notebook_edit(&mut nb, &a)?;
        let out = nb.marshal()?;
        let new_text = String::from_utf8_lossy(&out).into_owned();

        let built = diff_build::build_change(&path, &original, &new_text);
        Ok(PreviewChange {
            path,
            kind: "modify".to_owned(),
            old_text: original,
            new_text,
            added: built.added,
            removed: built.removed,
            diff: built.diff,
            binary: built.binary,
        })
    }

    fn execute(&self, ctx: &CallContext, args: &Value) -> ToolResult {
        let (a, path) = match self.resolve(args) {
            Ok(v) => v,
            Err(e) => return Err(Box::new(std::io::Error::other(e))),
        };
        confine_write(&self.roots, &self.hooks(), &path)?;

        let src = self
            .read_policy
            .source(self.overlay.as_deref(), &path)
            .map_err(|e| wrap_read_error(&path, e))?;
        let mut nb = parse_notebook(&src.content).map_err(|e| {
            Box::new(std::io::Error::other(format!("{path}: {e}")))
                as Box<dyn std::error::Error + Send + Sync>
        })?;
        let (idx, summary) = apply_notebook_edit(&mut nb, &a)?;
        let out = nb.marshal().map_err(|e| {
            Box::new(std::io::Error::other(e)) as Box<dyn std::error::Error + Send + Sync>
        })?;

        src.write(self.overlay.as_deref(), &path, &out)
            .map_err(|e| wrap_write_error(&path, e))?;
        let _ = ctx;
        Ok(format!(
            "{summary} in {path} (cell {idx}; {} cells total)",
            nb.cells.len()
        ))
    }
}

struct PathWriterCap;

impl Capability for PathWriterCap {}

impl PathWriter for PathWriterCap {
    fn writes_named_paths(&self) -> bool {
        true
    }
}

impl Capability for NotebookEditTool {}

impl Previewer for NotebookEditTool {
    fn preview(&self, _ctx: &CallContext, args: &Value) -> Result<PreviewChange, String> {
        Self::preview_change(self, args)
    }
}

impl Tool for NotebookEditTool {
    fn name(&self) -> &str {
        "notebook_edit"
    }

    fn description(&self) -> &str {
        "Edit one cell of a Jupyter notebook (.ipynb). Target a cell by 0-based cell_number (or cell_id). edit_mode: \"replace\" (default) swaps the cell's source; \"insert\" adds a new cell after cell_number (use -1 to prepend at the top), taking cell_type and new_source; \"delete\" removes the cell. cell_type is \"code\" or \"markdown\" (required for insert). Editing a code cell clears its outputs. Prefer this over edit_file for notebooks — it keeps the JSON valid."
    }

    fn schema(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Path to the .ipynb notebook."},
                "cell_number": {"type": "integer", "description": "0-based index of the target cell. For insert, the new cell goes after this one (-1 prepends)."},
                "cell_id": {"type": "string", "description": "Target the cell by its id instead of cell_number (replace/delete)."},
                "new_source": {"type": "string", "description": "The cell's new source text (replace/insert)."},
                "cell_type": {"type": "string", "enum": ["code", "markdown"], "description": "Cell type for insert (and optional retype on replace)."},
                "edit_mode": {"type": "string", "enum": ["replace", "insert", "delete"], "description": "replace (default), insert, or delete."}
            },
            "required": ["path"]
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
