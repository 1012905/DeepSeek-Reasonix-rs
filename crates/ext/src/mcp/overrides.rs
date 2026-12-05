//! Compatibility hints for known MCP servers and the CodeGraph instance cap
//! (MCP-028 spec-side slice).
//!
//! Oracle: `internal/ext/plugin/known_overrides.go`, `codegraph_limit.go`.
//! These are runtime-only adjustments; they do not make a server built-in or
//! change startup behavior. The refresh-path subscriber set and publication
//! gate ride the live Host assembly and stay out of this slice.

use std::sync::atomic::{AtomicI32, Ordering};

use super::lifecycle::Spec;

/// Env var that pins CodeGraph's shared-daemon idle timeout.
pub const CODEGRAPH_DAEMON_IDLE_TIMEOUT_ENV: &str = "CODEGRAPH_DAEMON_IDLE_TIMEOUT_MS";
/// Keep the daemon enabled, but do not leave it holding watchers for the
/// upstream default 300s after the last MCP client exits.
pub const CODEGRAPH_DAEMON_IDLE_TIMEOUT_DEFAULT_MS: &str = "5000";

/// Concurrent CodeGraph indexer subprocesses allowed across the whole process.
/// Each tab/session boots its own plugin Host, so the cap bounds the file
/// descriptor and CPU blast radius; past the cap an extra instance refuses to
/// start and the agent degrades to grep/glob.
pub const MAX_CODEGRAPH_INSTANCES: i32 = 4;

/// Fills compatibility hints for known MCP servers.
pub fn apply_known_overrides(mut spec: Spec, workspace_root: &str) -> Spec {
    let workspace = workspace_root.trim().to_owned();

    if is_codegraph_spec_name(&spec.name) {
        if is_stdio_spec_type(&spec.transport) {
            if spec.dir.is_empty() {
                spec.dir = workspace.clone();
            }
            spec.env
                .entry(CODEGRAPH_DAEMON_IDLE_TIMEOUT_ENV.to_owned())
                .or_insert(CODEGRAPH_DAEMON_IDLE_TIMEOUT_DEFAULT_MS.to_owned());
        }
        // CodeGraph does full-tree indexing + file-watching; run it below
        // normal scheduling priority so a background indexer cannot starve
        // the machine.
        spec.low_priority = true;
    }

    if is_codebase_memory_spec(&spec) {
        if is_stdio_spec_type(&spec.transport) && spec.dir.is_empty() {
            spec.dir = workspace.clone();
        }
        // Its initial full-tree indexing can be CPU-heavy; keep it out of the
        // foreground scheduling lane just like CodeGraph.
        spec.low_priority = true;
    }

    spec
}

/// Whether the spec names the CodeGraph indexer daemon (Go
/// `isCodeGraphSpecName`).
pub fn is_codegraph_spec_name(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("codegraph")
}

fn is_stdio_spec_type(typ: &str) -> bool {
    let t = typ.trim().to_ascii_lowercase();
    t.is_empty() || t == "stdio"
}

fn is_codebase_memory_spec(spec: &Spec) -> bool {
    is_codebase_memory_id(&spec.name)
        || is_codebase_memory_command(&spec.command)
        || spec.args.iter().any(|arg| is_codebase_memory_id(arg))
}

fn is_codebase_memory_command(command: &str) -> bool {
    let command = command.trim();
    if command.is_empty() {
        return false;
    }
    let normalized = command.replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or(&normalized);
    is_codebase_memory_id(base)
}

fn is_codebase_memory_id(raw: &str) -> bool {
    let id = raw.trim().to_ascii_lowercase();
    let id = id.strip_suffix(".exe").unwrap_or(&id);
    let id = id.strip_prefix("io.github.deusdata/").unwrap_or(id);
    id.starts_with("codebase-memory-mcp@") || id == "codebase-memory-mcp" || id == "codebase-memory"
}

static LIVE_CODEGRAPH_INSTANCES: AtomicI32 = AtomicI32::new(0);

/// Why a CodeGraph instance was refused.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error(
    "codegraph: {held} instances already running (cap {cap}); not starting another to \
     avoid file-descriptor exhaustion — close some tabs/sessions or set codegraph off for this one"
)]
pub struct CodegraphSlotError {
    pub held: i32,
    pub cap: i32,
}

/// One reserved CodeGraph instance slot. Dropping it releases the slot; the
/// release is idempotent.
#[derive(Debug)]
pub struct CodegraphSlot {
    released: bool,
}

impl CodegraphSlot {
    /// Releases the slot. Calling it more than once frees it exactly once.
    pub fn release(&mut self) {
        if !std::mem::replace(&mut self.released, true) {
            LIVE_CODEGRAPH_INSTANCES.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for CodegraphSlot {
    fn drop(&mut self) {
        self.release();
    }
}

/// Reserves one of the bounded CodeGraph instance slots. The cap only governs
/// CodeGraph; every other stdio plugin is unaffected.
pub fn acquire_codegraph_slot() -> Result<CodegraphSlot, CodegraphSlotError> {
    let n = LIVE_CODEGRAPH_INSTANCES.fetch_add(1, Ordering::SeqCst) + 1;
    if n > MAX_CODEGRAPH_INSTANCES {
        LIVE_CODEGRAPH_INSTANCES.fetch_sub(1, Ordering::SeqCst);
        return Err(CodegraphSlotError {
            held: n - 1,
            cap: MAX_CODEGRAPH_INSTANCES,
        });
    }
    Ok(CodegraphSlot { released: false })
}

/// Reserves the CodeGraph instance slot when `name` identifies the CodeGraph
/// daemon; other plugins take no slot. The returned slot releases on drop, so
/// a spawn failure or a panic after acquire still frees the permit.
pub fn reserve_codegraph_slot(name: &str) -> Result<Option<CodegraphSlot>, CodegraphSlotError> {
    if !is_codegraph_spec_name(name) {
        return Ok(None);
    }
    acquire_codegraph_slot().map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str) -> Spec {
        Spec::new(name)
    }

    #[test]
    fn codegraph_stdio_is_pinned_to_the_workspace_and_gets_the_idle_timeout() {
        let got = apply_known_overrides(spec("codegraph"), "/workspace");
        assert_eq!(got.dir, "/workspace");
        assert_eq!(
            got.env.get(CODEGRAPH_DAEMON_IDLE_TIMEOUT_ENV),
            Some(&CODEGRAPH_DAEMON_IDLE_TIMEOUT_DEFAULT_MS.to_owned())
        );
        assert!(got.low_priority);
    }

    #[test]
    fn an_existing_dir_and_idle_timeout_are_preserved() {
        let mut preset = spec("codegraph");
        preset.dir = "/custom".to_owned();
        preset.env.insert(
            CODEGRAPH_DAEMON_IDLE_TIMEOUT_ENV.to_owned(),
            "30000".to_owned(),
        );
        let got = apply_known_overrides(preset, "/workspace");
        assert_eq!(got.dir, "/custom");
        assert_eq!(
            got.env.get(CODEGRAPH_DAEMON_IDLE_TIMEOUT_ENV),
            Some(&"30000".to_owned())
        );
    }

    #[test]
    fn http_codegraph_gets_no_stdio_dir_or_idle_env_but_stays_low_priority() {
        let mut http = spec("codegraph");
        http.transport = "http".to_owned();
        let got = apply_known_overrides(http, "/workspace");
        assert!(got.dir.is_empty());
        assert!(!got.env.contains_key(CODEGRAPH_DAEMON_IDLE_TIMEOUT_ENV));
        assert!(got.low_priority);
    }

    #[test]
    fn an_unknown_server_gets_no_override() {
        let got = apply_known_overrides(spec("other"), "/workspace");
        assert!(got.dir.is_empty());
        assert!(!got.low_priority);
        assert!(got.env.is_empty());
    }

    #[test]
    fn codebase_memory_matches_by_name_command_or_arg() {
        let by_name = apply_known_overrides(spec("codebase-memory-mcp"), "/workspace");
        assert_eq!(by_name.dir, "/workspace");
        assert!(by_name.low_priority);

        let mut npx = spec("custom");
        npx.command = "npx".to_owned();
        npx.args = vec!["-y".to_owned(), "codebase-memory-mcp@latest".to_owned()];
        let by_arg = apply_known_overrides(npx, "/workspace");
        assert_eq!(by_arg.dir, "/workspace");
        assert!(by_arg.low_priority);

        let mut http = spec("codebase-memory");
        http.transport = "http".to_owned();
        let by_http = apply_known_overrides(http, "/workspace");
        assert!(by_http.dir.is_empty());
        assert!(by_http.low_priority);
    }

    #[test]
    fn the_slot_caps_instances_and_releases_idempotently() {
        let mut slots: Vec<_> = (0..MAX_CODEGRAPH_INSTANCES)
            .map(|_| acquire_codegraph_slot().expect("within cap"))
            .collect();
        let refused = acquire_codegraph_slot();
        let err = refused.expect_err("past cap refuses");
        assert_eq!(err.held, MAX_CODEGRAPH_INSTANCES);
        assert_eq!(err.cap, MAX_CODEGRAPH_INSTANCES);

        // Double release frees exactly one slot.
        slots[0].release();
        slots[0].release();
        assert_eq!(
            LIVE_CODEGRAPH_INSTANCES.load(Ordering::SeqCst),
            MAX_CODEGRAPH_INSTANCES - 1
        );
        let _reuse = acquire_codegraph_slot().expect("a freed slot is reusable");
        drop(slots);
        drop(_reuse);
        assert_eq!(LIVE_CODEGRAPH_INSTANCES.load(Ordering::SeqCst), 0);
    }
}
