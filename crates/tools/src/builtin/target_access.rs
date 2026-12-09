//! TOOL-007: the target-access admission check the host runs before a call
//! (tools.md §1.12, Go `internal/tools/builtin/target_access.go` and
//! `internal/contract/tool/target_access.go`).
//!
//! The check answers two questions in the reference order: which paths would
//! this call write, and which paths must it be allowed to read. Writability is
//! decided against the workspace roots and the session guard; readability
//! against the read roots and the forbidden-read list. A file call in a
//! session whose host bound no policy is refused outright rather than run
//! unconfined.

#![forbid(unsafe_code)]

use std::sync::Arc;

use serde_json::Value;

use crate::abi::{
    CallContext, ReadPathResolver, ReadTargeter, Tool, format_read_refusal, read_paths_of,
    read_target_of, write_paths_of, writes_named_paths,
};
use crate::builtin::confine::SessionTempSource;
use crate::builtin::confine::WriteHooks;
use crate::builtin::confine::{
    ManagedConfigHook, SessionDataGuardHook, confine_write, real_forbid_roots, real_read_roots,
};
use crate::builtin::editsource::check_read_target_access;
use crate::refusal::Refusal;

/// `workspace.target_access_unconfigured` — a resolvable file call in a
/// session that bound no path policy (Go `tool.CodeTargetAccessUnconfigured`).
pub const CODE_TARGET_ACCESS_UNCONFIGURED: &str = "workspace.target_access_unconfigured";

/// The sentence that refusal carries. It names no path: the host does not know
/// which one the call would have used, and the missing policy is the cause.
pub const TARGET_ACCESS_UNCONFIGURED_MESSAGE: &str =
    "File access policy is not configured; this file operation cannot run.";

/// Whether this tool's calls name a file target: a writer that names paths, a
/// single-target reader, or a writer that separates source reads from write
/// targets (Go `UnconfiguredFileAccess`'s predicate). A tool that touches
/// files through a program it runs, like bash, answers false.
pub fn is_file_call(tool: &dyn Tool) -> bool {
    let caps = tool.capabilities();
    writes_named_paths(tool)
        || caps.get::<dyn ReadTargeter>().is_some()
        || caps.get::<dyn ReadPathResolver>().is_some()
}

/// The refusal for a resolvable file call with no policy bound, or `None` for
/// a call that needs no path policy (Go `UnconfiguredFileAccess`).
pub fn unconfigured_file_access(tool: &dyn Tool) -> Option<Refusal> {
    if !is_file_call(tool) {
        return None;
    }
    Some(Refusal::code(
        CODE_TARGET_ACCESS_UNCONFIGURED,
        TARGET_ACCESS_UNCONFIGURED_MESSAGE,
    ))
}

/// One session's path policy, as admission runs it (Go `Workspace`'s
/// `TargetAccessCheck` closure). Cloneable so a caller can hand one check to
/// both the admission gate and a preview path.
#[derive(Clone, Default)]
pub struct TargetAccessCheck {
    write_roots: Vec<String>,
    read_roots: Vec<String>,
    forbid_read_roots: Vec<String>,
    session_guard: Option<Arc<dyn SessionDataGuardHook>>,
    managed_config: Option<Arc<dyn ManagedConfigHook>>,
    session_temp: Option<Arc<dyn SessionTempSource>>,
}

impl TargetAccessCheck {
    /// Binds one policy. Empty write roots keep writers confined to nothing —
    /// the caller passes the workspace root when no roots were configured.
    ///
    /// The read roots and the deny list are resolved here so a root and a
    /// target naming one directory under two spellings (`/var` vs
    /// `/private/var`, an 8.3 short name vs its long form) compare as one
    /// directory. The tool family already resolves its own; the walk and glob
    /// paths compare per entry against those, so this binder is the only
    /// place left that held them raw. Resolving the deny list can only add
    /// matches, and the target stays fully resolved on every check, so a link
    /// inside a root that leaves it is still refused.
    pub fn new(
        write_roots: Vec<String>,
        read_roots: Vec<String>,
        forbid_read_roots: Vec<String>,
        session_guard: Option<Arc<dyn SessionDataGuardHook>>,
    ) -> Self {
        Self {
            write_roots,
            read_roots: real_read_roots(&read_roots),
            forbid_read_roots: real_forbid_roots(&forbid_read_roots),
            session_guard,
            managed_config: None,
            session_temp: None,
        }
    }

    /// Binds the managed-config escape hatch and the session-temp source the
    /// writer refusals mention.
    pub fn with_hooks(
        mut self,
        managed_config: Option<Arc<dyn ManagedConfigHook>>,
        session_temp: Option<Arc<dyn SessionTempSource>>,
    ) -> Self {
        self.managed_config = managed_config;
        self.session_temp = session_temp;
        self
    }

    /// The hooks a writer confinement runs through.
    fn write_hooks(&self) -> WriteHooks {
        WriteHooks {
            guard: self.session_guard.clone(),
            managed: self.managed_config.clone(),
            session_temp: self.session_temp.clone(),
        }
    }

    /// The paths this call writes. `Err` is the reference "cannot resolve"
    /// case: the tool claims to name its writes but cannot say which, so the
    /// call must not run on a guess.
    fn write_targets(
        &self,
        tool: &dyn Tool,
        args: &Value,
    ) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
        let name = tool.name().to_owned();
        match write_paths_of(tool, args) {
            None => Err(Box::new(std::io::Error::other(format!(
                "cannot resolve file targets for {name}"
            )))),
            Some(Err(message)) => Err(Box::new(std::io::Error::other(message))),
            Some(Ok(paths)) if paths.is_empty() => Err(Box::new(std::io::Error::other(format!(
                "no file targets resolved for {name}"
            )))),
            Some(Ok(paths)) => Ok(paths),
        }
    }

    /// Runs the admission check for one call (Go `Workspace.TargetAccessCheck`).
    ///
    /// Write targets first: each is confined against the write roots, the
    /// managed-config hatch and the session guard. Then the read side: the
    /// single target a reader names, replaced by the source paths a writer
    /// separates when it declares them, each checked against the read policy.
    /// A refusal is renamed for writers that overwrite (`write_file` says
    /// "cannot overwrite", not "cannot read").
    pub fn check(
        &self,
        tool: &dyn Tool,
        ctx: &CallContext,
        args: &Value,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut read_paths: Vec<String> = Vec::new();

        if writes_named_paths(tool) {
            let paths = self.write_targets(tool, args)?;
            let hooks = self.write_hooks();
            for path in &paths {
                confine_write(&self.write_roots, &hooks, path)?;
            }
        } else {
            let target = read_target_of(tool, args);
            if !target.is_empty() {
                read_paths.push(target);
            }
        }

        if let Some(resolved) = read_paths_of(tool, ctx, args) {
            read_paths = match resolved {
                Ok(paths) => paths,
                Err(message) => return Err(Box::new(std::io::Error::other(message))),
            };
        }

        for path in &read_paths {
            if let Err(refusal) =
                check_read_target_access(&self.read_roots, &self.forbid_read_roots, path)
            {
                return Err(Box::new(format_read_refusal(tool, refusal)));
            }
        }

        Ok(())
    }
}
