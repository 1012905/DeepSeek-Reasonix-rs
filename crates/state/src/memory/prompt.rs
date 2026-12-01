use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use reasonix_core::fileutil::{atomic_write_file, mkdir_all_mode};

use super::recall::{
    auto_recall_indexed, generic_recall_query, recall_char_budget, recall_read_failure,
    recall_read_failure_code,
};
use super::recall_index::build_recall_index;
use super::recall_types::{RecallOptions, RecallResult};
use super::{Error, Memory, RecallIndex, Store, one_line, pinned_guidance_for_project};
use crate::instruction;

pub const MEMORY_PROTOCOL: &str = "## Background memory\n\nDurable facts you saved in earlier sessions are stored for this project. They are not listed here: relevant ones are retrieved onto the turn automatically, and the `memory` tool reaches the rest (`search` ranks them, `list` returns the whole index, `read` returns one body). They reflect what was true when written and may now be stale — treat them as background, not standing instructions, and before acting on one that names a file, function, or flag, verify it still exists. Save new durable facts with the `remember` tool; archive ones that turn out wrong with `forget`.";

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub cwd: PathBuf,
    pub user_dir: PathBuf,
    pub pinned_budget_chars: i64,
    pub recall_limit: i64,
    pub recall_max_chars: i64,
    pub proactive: String,
}

#[derive(Debug, Default)]
pub struct Set {
    pub docs: Vec<instruction::Document>,
    pub pinned_guidance: Vec<Memory>,
    pub store: Store,
    pub cwd: PathBuf,
    pub user_dir: PathBuf,
    pub instruction_diagnostics: Vec<instruction::Diagnostic>,
    pub store_error: Option<Error>,
    pub(super) recall: Option<RecallIndex>,
    pub(super) opts: Options,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PrefixCost {
    pub pinned_chars: i64,
    pub pinned: usize,
    pub budget: i64,
}

impl PrefixCost {
    pub const fn total(self) -> i64 {
        self.pinned_chars
    }
}

pub fn load(options: Options) -> Set {
    load_with_options(
        options,
        std::env::var("REASONIX_EXPERIMENT_NO_MEMORY").as_deref() == Ok("1"),
    )
}

pub(super) fn load_with_options(options: Options, no_memory: bool) -> Set {
    let cwd = if options.cwd.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        options.cwd.clone()
    };
    let resolved = instruction::resolve(instruction::ResolveOptions {
        target_dir: cwd.clone(),
        user_dir: options.user_dir.clone(),
        ..instruction::ResolveOptions::default()
    });
    if no_memory {
        return Set {
            docs: resolved.documents,
            cwd,
            user_dir: options.user_dir.clone(),
            instruction_diagnostics: resolved.diagnostics,
            opts: options,
            ..Set::default()
        };
    }
    let mut store = Store::store_for(&options.user_dir, &cwd);
    store.pinned_budget_chars = options.pinned_budget_chars;
    let mut pinned = Vec::new();
    let mut recall = None;
    let mut store_error = None;
    match pinned_guidance_for_project(&store) {
        Ok(guidance) => pinned = guidance,
        Err(error) => store_error = Some(error),
    }
    if store_error.is_none() {
        match build_recall_index(&store) {
            Ok(index) => recall = index,
            Err(error) => store_error = Some(error),
        }
    }
    if store_error.is_some() {
        pinned.clear();
        recall = None;
    }
    Set {
        docs: resolved.documents,
        pinned_guidance: pinned,
        store,
        cwd,
        user_dir: options.user_dir.clone(),
        instruction_diagnostics: resolved.diagnostics,
        store_error,
        recall,
        opts: options,
    }
}

impl Set {
    pub fn with_store(store: Store) -> Self {
        Self {
            store,
            ..Set::default()
        }
    }

    pub fn doc_path(&self, scope: instruction::Scope) -> PathBuf {
        let mut directory = self.cwd.clone();
        let mut names = instruction::DOCUMENT_NAMES;
        let mut default = "AGENTS.md";
        match scope {
            instruction::Scope::User => {
                if self.user_dir.as_os_str().is_empty() {
                    return PathBuf::new();
                }
                directory = self.user_dir.clone();
            }
            instruction::Scope::Local => {
                names = instruction::LOCAL_DOCUMENT_NAMES;
                default = "AGENTS.local.md";
            }
            instruction::Scope::Ancestor | instruction::Scope::Project => {}
        }
        for name in names {
            let path = directory.join(name);
            if path.exists() {
                return path;
            }
        }
        directory.join(default)
    }

    pub fn empty(&self) -> bool {
        self.docs.is_empty()
            && self.pinned_guidance.is_empty()
            && self.store.dir.as_os_str().is_empty()
    }

    pub fn write_doc(&self, path: &Path, body: &str) -> Result<PathBuf, Error> {
        if path.as_os_str().is_empty() {
            return Err(Error::DocPathMissing);
        }
        if !self.allowed_doc_paths().contains(&absolute_path(path)) {
            return Err(Error::DocPathNotAllowed {
                path: path.to_path_buf(),
            });
        }
        let output = format!("{}\n", body.trim_end_matches('\n'));
        write_doc_bytes(path, output.as_bytes())
    }

    pub fn background_block(&self) -> String {
        if self.store.dir.as_os_str().is_empty() && self.pinned_guidance.is_empty() {
            return String::new();
        }
        let mut output = String::from("# Memory\n\n");
        if !self.store.dir.as_os_str().is_empty() {
            output.push_str(MEMORY_PROTOCOL);
        }
        if !self.pinned_guidance.is_empty() {
            if !self.store.dir.as_os_str().is_empty() {
                output.push_str("\n\n");
            }
            output.push_str("## Pinned preferences and feedback\n\n");
            output.push_str("Facts the user pinned to be always available. Apply them when relevant. The current user request and more specific standing instructions take precedence, and factual details may be stale.\n");
            for memory in &self.pinned_guidance {
                let title = one_line(&memory.title);
                let title = if title.is_empty() {
                    memory.name.replace('-', " ")
                } else {
                    title
                };
                output.push_str(&format!(
                    "\n### {} ({}/{})\n\n{}\n",
                    title,
                    memory.resolved_scope().as_str(),
                    memory.fact_type.as_str(),
                    String::from_utf8_lossy(memory.body.trimmed()).trim(),
                ));
            }
        }
        output.trim().to_owned()
    }

    pub fn instructions_block(&self) -> String {
        instruction::block(&self.docs)
    }

    pub fn instructions_block_for(options: Options, unverified: bool) -> String {
        instructions_block_for(options, unverified)
    }

    pub fn static_context(&self) -> String {
        let mut parts = Vec::new();
        let background = self.background_block();
        if !background.is_empty() {
            parts.push(background);
        }
        let instructions = self.instructions_block();
        if !instructions.is_empty() {
            parts.push(instructions);
        }
        parts.join("\n\n")
    }

    pub fn load_options(&self) -> Options {
        Options {
            cwd: self.cwd.clone(),
            user_dir: self.user_dir.clone(),
            ..self.opts.clone()
        }
    }

    pub fn prefix_cost(&self) -> PrefixCost {
        PrefixCost {
            pinned_chars: self
                .pinned_guidance
                .iter()
                .map(|memory| memory.body.trimmed_rune_count() as i64)
                .sum(),
            pinned: self.pinned_guidance.len(),
            budget: self.opts.pinned_budget_chars,
        }
    }

    pub fn with_configured_budgets(&self, mut options: RecallOptions) -> RecallOptions {
        if options.limit <= 0 {
            options.limit = self.opts.recall_limit;
        }
        if options.max_chars <= 0 {
            options.max_chars = self.opts.recall_max_chars;
        }
        options
    }

    pub fn auto_recall(&self, query: &str, options: RecallOptions) -> RecallResult {
        let options = self.with_configured_budgets(options);
        let query = query.trim();
        let mut result = RecallResult::new(query.to_owned(), recall_char_budget(options.max_chars));
        if generic_recall_query(query) {
            result.suppress(super::SuppressionCode::GenericTurn, "generic user turn");
            return result;
        }
        if let Some(error) = &self.store_error {
            return recall_read_failure_code(result, error.code());
        }
        if let Some(index) = &self.recall {
            return auto_recall_indexed(Some(index), query, options);
        }
        match build_recall_index(&self.store) {
            Ok(index) => auto_recall_indexed(index.as_ref(), query, options),
            Err(error) => recall_read_failure(result, error),
        }
    }

    fn allowed_doc_paths(&self) -> HashSet<PathBuf> {
        let mut allowed = HashSet::new();
        for scope in [
            instruction::Scope::User,
            instruction::Scope::Project,
            instruction::Scope::Local,
        ] {
            let path = self.doc_path(scope);
            if !path.as_os_str().is_empty() {
                allowed.insert(absolute_path(&path));
            }
        }
        for document in &self.docs {
            allowed.insert(absolute_path(&document.path));
        }
        allowed
    }
}

pub fn instructions_block_for(options: Options, unverified: bool) -> String {
    let mut documents = instruction::resolve(instruction::ResolveOptions {
        target_dir: options.cwd,
        user_dir: options.user_dir,
        ..instruction::ResolveOptions::default()
    })
    .documents;
    if unverified {
        documents = instruction::mark_unverified(&documents);
    }
    instruction::block(&documents)
}

pub fn compose(base: &str, set: &Set) -> String {
    let block = set.background_block();
    if block.is_empty() {
        return base.to_owned();
    }
    if base.trim().is_empty() {
        return block;
    }
    format!("{}\n\n{}", base.trim_end_matches('\n'), block)
}

fn write_doc_bytes(path: &Path, body: &[u8]) -> Result<PathBuf, Error> {
    ensure_not_symlink(path)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    mkdir_all_mode(parent, 0o755)
        .map_err(|source| Error::io("create memory doc directory", parent, source))?;
    ensure_not_symlink(path)?;
    atomic_write_file(path, body, 0o644)
        .map_err(|source| Error::io("write memory doc", path, source))?;
    Ok(path.to_path_buf())
}

fn ensure_not_symlink(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Error::DocSymlink {
            path: path.to_path_buf(),
        }),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::io("inspect memory doc destination", path, source)),
    }
}

fn absolute_path(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}
