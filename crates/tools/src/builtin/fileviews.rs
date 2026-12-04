//! FileViews (fileviews.go, tools.md §7.5): what one run's agent last saw of
//! each file — the content a read returned it from, or what one of its own
//! writes left there. `write_file` checks it so a whole-file overwrite cannot
//! discard a change made since. A nil record (the hook absent) records and
//! checks nothing.
//!
//! The read-renderer wrapper that captures a complete read (`captureRead`)
//! binds at the file-tool call sites; this module keeps the observation
//! record, the hash comparison, and the overwrite refusals.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use super::editsource::FileViewsHook;
use super::pathgo;

/// `file changed since the agent last saw it` — a write refused because the
/// file no longer holds what the agent last read or wrote there.
pub const ERR_FILE_CHANGED_SINCE_SEEN: &str = "file changed since the agent last saw it";
/// `...: not read in full` — a whole-file overwrite after an incomplete read.
pub const ERR_FILE_NOT_FULLY_SEEN: &str =
    "file changed since the agent last saw it: not read in full";

/// maxViewBytes: bounds decoded content retained while rendering a read.
pub const MAX_VIEW_BYTES: usize = 8 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileView {
    Complete { hash: [u8; 32] },
    Partial,
}

/// What one run's agent last saw of each file (Go `FileViews`).
#[derive(Debug, Default)]
pub struct FileViews {
    seen: Mutex<BTreeMap<String, FileView>>,
}

/// The overwrite refusals, carrying the Go sentinel identity in the message.
#[derive(Debug, thiserror::Error)]
pub enum FileViewsError {
    /// A partial read was followed by a whole-file overwrite.
    #[error("{0}")]
    NotFullySeen(String),
    /// The current content differs from what the agent last saw.
    #[error("{0}")]
    ChangedSinceSeen(String),
}

impl FileViews {
    /// An empty record.
    pub fn new() -> Self {
        Self::default()
    }

    fn clean(path: &str) -> String {
        pathgo::clean(path)
    }

    /// sha256 of the observed content (Go `sha256.Sum256`).
    fn hash(content: &[u8]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(content);
        hasher.finalize().into()
    }

    /// Records a complete observation of `content` at `path`.
    pub fn saw(&self, path: &str, content: &[u8]) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.insert(
            Self::clean(path),
            FileView::Complete {
                hash: Self::hash(content),
            },
        );
    }

    /// Records that `path` was only partially observed; an earlier complete
    /// observation is never downgraded by a page or failed read.
    pub fn saw_partial(&self, path: &str) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let clean = Self::clean(path);
        seen.entry(clean).or_insert(FileView::Partial);
    }

    /// captureRead's complete-read criteria: an offset-0 read that reached
    /// EOF, stayed within [`MAX_VIEW_BYTES`], and whose line count fits the
    /// requested limit. Anything else records a partial observation only — a
    /// page, failed read or oversize input must not certify content the caller
    /// did not see.
    pub fn record_read(&self, path: &str, content: &[u8], offset: usize, eof: bool, limit: usize) {
        if offset != 0 || !eof || content.len() > MAX_VIEW_BYTES {
            self.saw_partial(path);
            return;
        }
        let lines = count_lines(content);
        if limit > 0 && lines > limit {
            self.saw_partial(path);
            return;
        }
        self.saw(path, content);
    }

    /// checkOverwrite: refuses replacing `current` when the agent saw different
    /// content there. A file it has never seen is not refused: nothing it
    /// holds can be stale.
    pub fn check_overwrite(&self, path: &str, current: &[u8]) -> Result<(), FileViewsError> {
        let Some(want) = self
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&Self::clean(path))
            .copied()
        else {
            return Ok(());
        };
        match want {
            FileView::Partial => {
                let lines = count_lines(current);
                Err(FileViewsError::NotFullySeen(format!(
                    "{ERR_FILE_NOT_FULLY_SEEN}: write_file replaces all {lines} lines of {path}; read it whole first (read_file with offset 0 and limit >= {lines}), or use edit_file for a targeted change"
                )))
            }
            FileView::Complete { hash } if hash != Self::hash(current) => {
                Err(FileViewsError::ChangedSinceSeen(format!(
                    "{ERR_FILE_CHANGED_SINCE_SEEN}: {path} was modified after you last read or wrote it, by the user or another process; read it again and apply your change to what it holds now"
                )))
            }
            FileView::Complete { .. } => Ok(()),
        }
    }
}

/// Go `bytes.Count(data, '\n')` plus the trailing unterminated-line rule.
fn count_lines(content: &[u8]) -> usize {
    let mut lines = content.iter().filter(|&&b| b == b'\n').count();
    if !content.is_empty() && content[content.len() - 1] != b'\n' {
        lines += 1;
    }
    lines
}

impl FileViewsHook for FileViews {
    fn saw(&self, path: &str, content: &[u8]) {
        self.saw(path, content);
    }

    fn record_read(&self, path: &str, content: &[u8], offset: usize, eof: bool, limit: usize) {
        self.record_read(path, content, offset, eof, limit);
    }

    fn check_overwrite(
        &self,
        path: &str,
        content: &[u8],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.check_overwrite(path, content)
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)
    }
}

/// `ForkFileViews` (fileviews_binding.go): gives the direct and deferred file
/// tools one new actor-owned record. Tools already registered are replaced in
/// place, so tools registered later receive the same record. A tool without a
/// views slot passes through unchanged.
///
/// Go binds readFile, writeFile, editFile, multiEdit, deleteRange and
/// deleteSymbol (not moveFile or notebookEdit); the fork reaches the same set
/// on the Rust side.
pub fn fork_file_views(reg: &crate::registry::Registry) -> Arc<FileViews> {
    let views = Arc::new(FileViews::new());
    for name in reg.names() {
        let Some(tool) = reg.get(&name) else {
            continue;
        };
        if let Some(bound) = bind_views(&tool, views.clone()) {
            reg.add(bound);
        }
    }
    views
}

fn bind_views(
    tool: &Arc<dyn crate::abi::Tool>,
    views: Arc<FileViews>,
) -> Option<Arc<dyn crate::abi::Tool>> {
    use super::deleterange::DeleteRangeTool;
    use super::deletesymbol::DeleteSymbolTool;
    use super::editfile::EditFileTool;
    use super::multiedit::MultiEditTool;
    use super::readfile::ReadFileTool;
    use super::writefile::WriteFileTool;

    let views: Arc<dyn FileViewsHook> = views;
    if let Some(r) = tool.as_any().downcast_ref::<ReadFileTool>() {
        return Some(Arc::new(r.with_views(Some(views.clone()))));
    }
    if let Some(w) = tool.as_any().downcast_ref::<WriteFileTool>() {
        return Some(Arc::new(w.with_views(Some(views.clone()))));
    }
    if let Some(e) = tool.as_any().downcast_ref::<EditFileTool>() {
        return Some(Arc::new(e.with_views(Some(views.clone()))));
    }
    if let Some(m) = tool.as_any().downcast_ref::<MultiEditTool>() {
        return Some(Arc::new(m.with_views(Some(views.clone()))));
    }
    if let Some(d) = tool.as_any().downcast_ref::<DeleteRangeTool>() {
        return Some(Arc::new(d.with_views(Some(views.clone()))));
    }
    if let Some(d) = tool.as_any().downcast_ref::<DeleteSymbolTool>() {
        return Some(Arc::new(d.with_views(Some(views.clone()))));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_never_seen_file_is_not_refused() {
        let views = FileViews::new();
        assert!(views.check_overwrite("a.txt", b"new").is_ok());
    }

    #[test]
    fn a_partial_read_blocks_a_whole_file_overwrite() {
        let views = FileViews::new();
        views.saw_partial("a.txt");
        let err = views
            .check_overwrite("a.txt", b"line one\nline two\n")
            .unwrap_err();
        assert!(err.to_string().contains(ERR_FILE_NOT_FULLY_SEEN));
        assert!(err.to_string().contains("2 lines of a.txt"));
    }

    #[test]
    fn a_matching_hash_passes_and_a_drifted_file_is_refused() {
        let views = FileViews::new();
        views.saw("a.txt", b"stable");
        assert!(views.check_overwrite("a.txt", b"stable").is_ok());
        let err = views.check_overwrite("a.txt", b"changed").unwrap_err();
        assert!(err.to_string().contains(ERR_FILE_CHANGED_SINCE_SEEN));
        assert!(
            err.to_string()
                .contains("modified after you last read or wrote it")
        );
    }

    #[test]
    fn only_a_complete_read_certifies_content() {
        let views = FileViews::new();
        views.record_read("paged.txt", b"chunk", 128, true, 10);
        assert!(
            views
                .check_overwrite("paged.txt", b"other")
                .unwrap_err()
                .to_string()
                .contains(ERR_FILE_NOT_FULLY_SEEN)
        );

        views.record_read("whole.txt", b"one\ntwo\n", 0, true, 10);
        assert!(views.check_overwrite("whole.txt", b"one\ntwo\n").is_ok());

        // Oversize content must not certify the observation.
        let big = vec![b'x'; MAX_VIEW_BYTES + 1];
        views.record_read("big.txt", &big, 0, true, 100000);
        assert!(views.check_overwrite("big.txt", b"y").is_err());
    }

    #[test]
    fn a_read_that_does_not_reach_eof_certifies_only_partial() {
        let views = FileViews::new();
        views.record_read("stream.txt", b"prefix", 0, false, 10);
        assert!(
            views
                .check_overwrite("stream.txt", b"other")
                .unwrap_err()
                .to_string()
                .contains(ERR_FILE_NOT_FULLY_SEEN)
        );
    }

    #[test]
    fn the_line_limit_is_inclusive_but_a_longer_body_certifies_partial() {
        let views = FileViews::new();
        // Exactly `limit` lines still counts as seen in full.
        let at_limit = b"a\nb\n";
        views.record_read("at.txt", at_limit, 0, true, 2);
        assert!(views.check_overwrite("at.txt", at_limit).is_ok());

        // One line past the requested window must not certify the whole file.
        views.record_read("over.txt", b"a\nb\nc", 0, true, 2);
        assert!(
            views
                .check_overwrite("over.txt", b"z")
                .unwrap_err()
                .to_string()
                .contains(ERR_FILE_NOT_FULLY_SEEN)
        );
    }

    #[test]
    fn a_body_at_the_view_cap_still_certifies_content() {
        let views = FileViews::new();
        let at_cap = vec![b'x'; MAX_VIEW_BYTES];
        views.record_read("cap.txt", &at_cap, 0, true, 1_000_000);
        assert!(views.check_overwrite("cap.txt", &at_cap).is_ok());
    }

    #[test]
    fn a_partial_read_does_not_downgrade_an_earlier_complete_observation() {
        let views = FileViews::new();
        views.saw("a.txt", b"full");
        views.saw_partial("a.txt");
        assert!(views.check_overwrite("a.txt", b"full").is_ok());
    }

    #[test]
    fn fork_gives_the_file_tools_one_shared_record_and_leaves_others_alone() {
        use super::super::editfile::EditFileTool;
        use super::super::multiedit::MultiEditTool;
        use super::super::writefile::WriteFileTool;
        use crate::abi::{CallContext, CapabilitySet, Tool, ToolResult};
        use crate::registry::Registry;
        use serde_json::{Value, json};

        struct StubTool;
        impl Tool for StubTool {
            fn name(&self) -> &str {
                "stub"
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
                CapabilitySet::default()
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        let reg = Registry::new();
        reg.add(Arc::new(WriteFileTool::default()));
        reg.add(Arc::new(EditFileTool::default()));
        reg.add(Arc::new(MultiEditTool::default()));
        reg.add(Arc::new(StubTool));

        let _record = fork_file_views(&reg);

        let write = reg.get("write_file").expect("write_file registered");
        let w = write.as_any().downcast_ref::<WriteFileTool>().unwrap();
        let edit = reg.get("edit_file").expect("edit_file registered");
        let e = edit.as_any().downcast_ref::<EditFileTool>().unwrap();
        let multi = reg.get("multi_edit").expect("multi_edit registered");
        let m = multi.as_any().downcast_ref::<MultiEditTool>().unwrap();

        let wv = w
            .views
            .as_ref()
            .expect("write_file bound to the shared record");
        let ev = e
            .views
            .as_ref()
            .expect("edit_file bound to the shared record");
        let mv = m
            .views
            .as_ref()
            .expect("multi_edit bound to the shared record");
        assert!(
            Arc::ptr_eq(wv, ev),
            "the fork shares one record across tools"
        );
        assert!(Arc::ptr_eq(wv, mv));

        // One record: a complete observation through one tool is seen by the next.
        wv.saw("shared.txt", b"stable");
        assert!(ev.check_overwrite("shared.txt", b"stable").is_ok());
        assert!(mv.check_overwrite("shared.txt", b"changed").is_err());

        // The non-file tool passes through untouched.
        assert!(reg.get("stub").is_some());
    }
}
