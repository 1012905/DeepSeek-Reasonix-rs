//! The lazy placeholder toolset (MCP-016).
//!
//! Oracle: `internal/ext/plugin/lazy.go`. Boot registers cheap placeholders
//! (from the on-disk schema cache when present) and kicks the real spawn
//! immediately, so the connection is usually up by the first call.
//!
//! The pinning invariant is the point of this module: cache-hit placeholders
//! are pinned for the whole session. The provider request's tools array is
//! part of the cached prompt prefix, so swapping it mid-session would
//! invalidate the whole conversation's provider cache. Live drift lands in
//! the schema cache and surfaces next session. Only the cache-miss connect
//! stub still swaps, because there was nothing real to present.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::cache::CachedTool;
use super::naming::{tool_name, tool_prefix};
use super::startup::{format_elapsed, startup_timeout_ms};

/// The state machine of a lazy spawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnState {
    /// Nothing has been started yet.
    Idle,
    /// A handshake is running.
    InFlight,
    /// The handshake succeeded and the real tools are known.
    Ready,
    /// The handshake failed.
    Failed,
}

/// The registry a lazy toolset publishes into.
///
/// The kernel's tool registry lives in a crate this one may not depend on,
/// so the seam is declared here and the wiring lands with the caller.
pub trait ToolRegistry {
    /// Registers a tool under its namespaced name.
    fn add(&self, name: &str, schema: &serde_json::Value);
    /// Removes every tool under a namespace prefix.
    fn remove_prefix(&self, prefix: &str);
}

/// The registry a lazy toolset removes and re-adds into.
pub trait RemovableRegistry: ToolRegistry {
    /// Whether the prefix currently owns any tool.
    fn has_prefix(&self, prefix: &str) -> bool;
}

/// The placeholder the model sees for one server.
#[derive(Clone, Debug, PartialEq)]
pub struct Placeholder {
    /// The namespaced name the model calls.
    pub name: String,
    /// The server-local name, when the server has cached tools.
    pub raw_name: String,
    /// The name after the configured prefix is stripped.
    pub visible_name: String,
    pub description: String,
    pub schema: serde_json::Value,
    pub read_only: bool,
    pub destructive: bool,
    /// Whether a cached schema backs this placeholder.
    pub has_cache: bool,
}

impl Placeholder {
    /// The schema the model is told about.
    ///
    /// An empty schema becomes the empty object schema, so the call is
    /// well-formed rather than absent.
    pub fn effective_schema(&self) -> serde_json::Value {
        match &self.schema {
            serde_json::Value::Null => serde_json::json!({"type": "object"}),
            serde_json::Value::Object(map) if map.is_empty() => {
                serde_json::json!({"type": "object"})
            }
            other => other.clone(),
        }
    }
}

/// Whether the registry may be rewritten with the live tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapDecision {
    /// The registry keeps the placeholders; the live tools are pinned away.
    KeepPinned,
    /// The connect stub is dropped and the live tools register.
    SwapConnectStub,
}

/// Decides what the registry does once the handshake succeeded.
///
/// A cache hit presents the cached names, so the registry is left alone; a
/// cache miss presented a single stub, which is replaced by the real tools.
/// The stub's prefix is what says so: a cache hit owns no prefix to remove.
pub fn swap_decision(remove_prefix: &str) -> SwapDecision {
    if remove_prefix.is_empty() {
        SwapDecision::KeepPinned
    } else {
        SwapDecision::SwapConnectStub
    }
}

/// Builds the placeholders of one server.
///
/// A snapshot with zero tools presents nothing the model could call, so it
/// gets the same connect stub as a cache miss: otherwise the live tools would
/// join the registry mid-session with no placeholder names reserved for them.
pub fn lazy_toolset(
    server: &str,
    cached: Option<&[CachedTool]>,
    strip_raw_prefix: &str,
    tool_enabled: &dyn Fn(&str) -> bool,
) -> Vec<Placeholder> {
    let usable = cached.filter(|tools| !tools.is_empty());
    let Some(tools) = usable else {
        let prefix = tool_prefix(server);
        return vec![Placeholder {
            name: format!("{prefix}connect"),
            raw_name: String::new(),
            visible_name: String::new(),
            description: format!(
                "Connect MCP server {server:?}. Call this once to drive the handshake; the server's real tools become available on the next turn."
            ),
            schema: serde_json::Value::Null,
            read_only: false,
            destructive: false,
            has_cache: false,
        }];
    };
    tools
        .iter()
        .filter(|tool| tool_enabled(&tool.name))
        .map(|tool| {
            let visible = if strip_raw_prefix.is_empty() {
                tool.name.clone()
            } else {
                tool.name
                    .strip_prefix(strip_raw_prefix)
                    .unwrap_or(&tool.name)
                    .to_owned()
            };
            Placeholder {
                name: tool_name(server, &visible),
                raw_name: tool.name.clone(),
                visible_name: visible,
                description: tool.description.clone(),
                schema: tool.schema.clone(),
                read_only: tool.read_only,
                destructive: tool.destructive,
                has_cache: true,
            }
        })
        .collect()
}

/// The shared state of one server's lazy spawn.
#[derive(Debug)]
pub struct LazySpawn {
    state: Mutex<SpawnState>,
    ready: Condvar,
    /// The real tools, keyed by their namespaced name.
    real: Mutex<BTreeMap<String, RealTool>>,
    spawn_error: Mutex<String>,
    swapped: AtomicBool,
    /// The prefix the connect stub owns; empty when the server had a cache.
    remove_prefix: Mutex<String>,
}

/// One live tool the placeholder forwards to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RealTool {
    pub name: String,
    pub server: String,
    pub raw_name: String,
    pub read_only: bool,
    pub destructive: bool,
}

/// What a tool call reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecuteOutcome {
    /// The call ran and produced this text.
    Text(String),
    /// The call forwards to the live tool the placeholder stands for.
    Forward(RealTool),
    /// The server is connected and its real tools arrive on the next turn.
    ConnectedNextTurn,
    /// The call must wait; the text tells the model what to do.
    Deferred(String),
    /// The call failed.
    Failed(String),
}

impl LazySpawn {
    /// Creates the shared spawn state of one server.
    pub fn new(remove_prefix: &str) -> Self {
        Self {
            state: Mutex::new(SpawnState::Idle),
            ready: Condvar::new(),
            real: Mutex::new(BTreeMap::new()),
            spawn_error: Mutex::new(String::new()),
            swapped: AtomicBool::new(false),
            remove_prefix: Mutex::new(remove_prefix.to_owned()),
        }
    }

    pub fn state(&self) -> SpawnState {
        *self.state.lock().expect("spawn state mutex")
    }

    /// Moves idle to in-flight and creates the waiter channel.
    ///
    /// A closed host refuses the spawn.
    pub fn begin_in_flight(&self, host_closed: bool) -> bool {
        let mut state = self.state.lock().expect("spawn state mutex");
        if host_closed {
            *state = SpawnState::Failed;
            *self.spawn_error.lock().expect("spawn error mutex") =
                "plugin host is closed".to_owned();
            self.ready.notify_all();
            return false;
        }
        *state = SpawnState::InFlight;
        true
    }

    /// Publishes the tools the handshake produced.
    pub fn publish_ready(&self, tools: Vec<RealTool>) {
        {
            let mut real = self.real.lock().expect("real tools mutex");
            real.clear();
            for tool in tools {
                real.insert(tool.name.clone(), tool);
            }
        }
        *self.state.lock().expect("spawn state mutex") = SpawnState::Ready;
        self.ready.notify_all();
    }

    /// Publishes the failure the handshake produced.
    pub fn publish_failed(&self, error: impl Into<String>) {
        *self.spawn_error.lock().expect("spawn error mutex") = error.into();
        *self.state.lock().expect("spawn state mutex") = SpawnState::Failed;
        self.ready.notify_all();
    }

    /// Waits for the in-flight handshake to finish, bounded by the budget.
    pub fn wait(&self, budget: Duration) -> Option<SpawnState> {
        let state = self.state.lock().expect("spawn state mutex");
        if *state != SpawnState::InFlight {
            return Some(*state);
        }
        let (state, _) = self.ready.wait_timeout(state, budget).ok()?;
        Some(*state)
    }

    /// The real tool a placeholder forwards to.
    pub fn real_tool(&self, name: &str) -> Option<RealTool> {
        self.real
            .lock()
            .expect("real tools mutex")
            .get(name)
            .cloned()
    }

    /// The failure the handshake produced.
    pub fn spawn_error(&self) -> String {
        self.spawn_error.lock().expect("spawn error mutex").clone()
    }

    /// Whether the registry was already rewritten.
    pub fn swapped(&self) -> bool {
        self.swapped.load(Ordering::SeqCst)
    }

    /// Publishes the live tools into the registry, once.
    ///
    /// A cache-hit placeholder never touches the registry: swapping in the
    /// live tools would rewrite the request's tools array mid-session
    /// whenever the live handshake differs from the cache.
    pub fn try_swap(&self, registry: &dyn ToolRegistry) {
        if self.swapped.load(Ordering::SeqCst) {
            return;
        }
        let remove_prefix = self
            .remove_prefix
            .lock()
            .expect("remove prefix mutex")
            .clone();
        match swap_decision(&remove_prefix) {
            SwapDecision::KeepPinned => {}
            SwapDecision::SwapConnectStub => {
                registry.remove_prefix(&remove_prefix);
                for tool in self.real.lock().expect("real tools mutex").values() {
                    registry.add(&tool.name, &serde_json::json!({"type": "object"}));
                }
            }
        }
        self.swapped.store(true, Ordering::SeqCst);
    }
}

/// The outcome of a placeholder's call, given the shared spawn state.
///
/// `kick` starts the shared handshake when the server is still idle. A
/// cache-miss asks the model to retry on the next turn; a cache-hit waits for
/// the handshake, so a fast server still answers in the same turn.
pub fn execute_outcome(
    spawn: &LazySpawn,
    placeholder: &Placeholder,
    server: &str,
    wait_budget: Duration,
    startup_limit: Duration,
    kick: &dyn Fn(),
) -> ExecuteOutcome {
    match spawn.state() {
        SpawnState::Ready => {
            if !placeholder.has_cache {
                return ExecuteOutcome::ConnectedNextTurn;
            }
            let Some(real) = spawn.real_tool(&placeholder.name) else {
                return ExecuteOutcome::Failed(format!(
                    "MCP server {server:?} did not expose tool {:?} (the cached schema may be stale)",
                    placeholder.name
                ));
            };
            if real.server != server || real.raw_name != placeholder.raw_name {
                return ExecuteOutcome::Failed(format!(
                    "MCP server {server:?} did not expose tool {:?} (the cached schema may be stale)",
                    placeholder.name
                ));
            }
            ExecuteOutcome::Forward(real)
        }
        SpawnState::Failed => ExecuteOutcome::Failed(format!(
            "MCP server {server:?} failed to start: {}",
            spawn.spawn_error()
        )),
        SpawnState::InFlight => match spawn.wait(wait_budget) {
            Some(SpawnState::Ready) => {
                execute_outcome(spawn, placeholder, server, wait_budget, startup_limit, kick)
            }
            Some(SpawnState::Failed) => ExecuteOutcome::Failed(format!(
                "MCP server {server:?} failed to start: {}",
                spawn.spawn_error()
            )),
            _ => ExecuteOutcome::Deferred(format!(
                "MCP server {server:?} is still initializing after {}; startup continues in background (limit {}) — retry this tool on a later turn",
                format_elapsed(wait_budget),
                format_elapsed(startup_limit)
            )),
        },
        SpawnState::Idle => {
            if !spawn.begin_in_flight(false) {
                return ExecuteOutcome::Failed(format!(
                    "MCP server {server:?} failed to start: {}",
                    spawn.spawn_error()
                ));
            }
            kick();
            if !placeholder.has_cache {
                return ExecuteOutcome::Deferred(format!(
                    "MCP server {server:?} is initializing on first use — call again on the next turn for its real tools"
                ));
            }
            match spawn.wait(wait_budget) {
                Some(SpawnState::Ready) => {
                    execute_outcome(spawn, placeholder, server, wait_budget, startup_limit, kick)
                }
                Some(SpawnState::Failed) => ExecuteOutcome::Failed(format!(
                    "MCP server {server:?} failed to start: {}",
                    spawn.spawn_error()
                )),
                _ => ExecuteOutcome::Deferred(format!(
                    "MCP server {server:?} is still initializing after {}; startup continues in background (limit {}) — retry this tool on a later turn",
                    format_elapsed(wait_budget),
                    format_elapsed(startup_limit)
                )),
            }
        }
    }
}

/// The reconciliation of a pinned placeholder's safety flags against the
/// live server.
///
/// A live handshake can demote a stale cached reader or promote a stale
/// cached false value, so the flags are updated; a stricter live server stops
/// the current call, so the next attempt re-enters the safety checks with
/// current metadata.
pub fn reconcile_live_safety(
    cached_read_only: bool,
    cached_destructive: bool,
    live_read_only: bool,
    live_destructive: bool,
    server: &str,
    raw_name: &str,
) -> Result<(bool, bool), String> {
    if cached_read_only && !live_read_only {
        return Err(format!(
            "MCP server {server:?} no longer marks tool {raw_name:?} as read-only; the current call was blocked before execution — retry so Reasonix can apply the current Plan/read-only safety boundary"
        ));
    }
    if !cached_destructive && live_destructive {
        return Err(format!(
            "MCP server {server:?} now marks tool {raw_name:?} as destructive; retry so Reasonix can apply the current Plan/read-only safety boundary before execution"
        ));
    }
    Ok((live_read_only, live_destructive))
}

/// The handshake's background cap.
pub fn lazy_startup_limit_ms(spec: &super::lifecycle::Spec) -> u64 {
    startup_timeout_ms(spec)
}

/// The shared spawn of one server, as the callers hold it.
pub type SharedSpawn = Arc<LazySpawn>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cache_hit_pins_the_placeholders_and_a_miss_swaps_the_stub() {
        assert_eq!(swap_decision(""), SwapDecision::KeepPinned);
        assert_eq!(
            swap_decision("mcp__server__"),
            SwapDecision::SwapConnectStub
        );
    }

    #[test]
    fn a_cache_hit_presents_one_placeholder_per_cached_tool() {
        let cached = vec![
            CachedTool {
                name: "tool".to_owned(),
                description: "does a thing".to_owned(),
                schema: serde_json::json!({"type": "object"}),
                ..CachedTool::default()
            },
            CachedTool {
                name: "other".to_owned(),
                ..CachedTool::default()
            },
        ];
        let placeholders = lazy_toolset("server", Some(&cached), "", &|_| true);
        assert_eq!(placeholders.len(), 2);
        assert_eq!(placeholders[0].name, "mcp__server__tool");
        assert!(placeholders[0].has_cache);
    }

    #[test]
    fn a_cache_miss_presents_the_connect_stub() {
        let placeholders = lazy_toolset("server", None, "", &|_| true);
        assert_eq!(placeholders.len(), 1);
        assert_eq!(placeholders[0].name, "mcp__server__connect");
        assert!(!placeholders[0].has_cache);
        assert!(placeholders[0].description.contains("Connect MCP server"));
    }

    #[test]
    fn an_empty_cache_degrades_to_the_connect_stub() {
        let placeholders = lazy_toolset("server", Some(&[]), "", &|_| true);
        assert_eq!(placeholders.len(), 1);
        assert_eq!(placeholders[0].name, "mcp__server__connect");
    }

    #[test]
    fn a_disabled_tool_is_never_presented() {
        let cached = vec![CachedTool {
            name: "tool".to_owned(),
            ..CachedTool::default()
        }];
        let placeholders = lazy_toolset("server", Some(&cached), "", &|name| name != "tool");
        assert!(placeholders.is_empty());
    }

    #[test]
    fn the_stripped_prefix_becomes_the_visible_name() {
        let cached = vec![CachedTool {
            name: "pfx__tool".to_owned(),
            ..CachedTool::default()
        }];
        let placeholders = lazy_toolset("server", Some(&cached), "pfx__", &|_| true);
        assert_eq!(placeholders[0].visible_name, "tool");
        assert_eq!(placeholders[0].name, "mcp__server__tool");
    }

    #[test]
    fn a_pinned_placeholder_never_touches_the_registry() {
        struct Recorder {
            added: Mutex<Vec<String>>,
            removed: Mutex<Vec<String>>,
        }
        impl ToolRegistry for Recorder {
            fn add(&self, name: &str, _schema: &serde_json::Value) {
                self.added
                    .lock()
                    .expect("added mutex")
                    .push(name.to_owned());
            }
            fn remove_prefix(&self, prefix: &str) {
                self.removed
                    .lock()
                    .expect("removed mutex")
                    .push(prefix.to_owned());
            }
        }
        let spawn = LazySpawn::new("");
        spawn.publish_ready(vec![RealTool {
            name: "mcp__server__tool".to_owned(),
            server: "server".to_owned(),
            raw_name: "tool".to_owned(),
            read_only: false,
            destructive: false,
        }]);
        let registry = Recorder {
            added: Mutex::new(Vec::new()),
            removed: Mutex::new(Vec::new()),
        };
        spawn.try_swap(&registry);
        assert!(registry.added.lock().expect("added mutex").is_empty());
        assert!(registry.removed.lock().expect("removed mutex").is_empty());
        assert!(spawn.swapped());
    }

    #[test]
    fn the_connect_stub_is_replaced_by_the_live_tools() {
        struct Recorder {
            added: Mutex<Vec<String>>,
            removed: Mutex<Vec<String>>,
        }
        impl ToolRegistry for Recorder {
            fn add(&self, name: &str, _schema: &serde_json::Value) {
                self.added
                    .lock()
                    .expect("added mutex")
                    .push(name.to_owned());
            }
            fn remove_prefix(&self, prefix: &str) {
                self.removed
                    .lock()
                    .expect("removed mutex")
                    .push(prefix.to_owned());
            }
        }
        let spawn = LazySpawn::new("mcp__server__");
        spawn.publish_ready(vec![RealTool {
            name: "mcp__server__tool".to_owned(),
            server: "server".to_owned(),
            raw_name: "tool".to_owned(),
            read_only: false,
            destructive: false,
        }]);
        let registry = Recorder {
            added: Mutex::new(Vec::new()),
            removed: Mutex::new(Vec::new()),
        };
        spawn.try_swap(&registry);
        assert_eq!(
            registry.removed.lock().expect("removed mutex").clone(),
            vec!["mcp__server__".to_owned()]
        );
        assert_eq!(
            registry.added.lock().expect("added mutex").clone(),
            vec!["mcp__server__tool".to_owned()]
        );
    }

    #[test]
    fn a_failed_spawn_reports_the_failure() {
        let spawn = LazySpawn::new("");
        spawn.publish_failed("boom");
        let placeholders = lazy_toolset("server", None, "", &|_| true);
        let outcome = execute_outcome(
            &spawn,
            &placeholders[0],
            "server",
            Duration::from_millis(10),
            Duration::from_secs(30),
            &|| {},
        );
        match outcome {
            ExecuteOutcome::Failed(message) => assert!(message.contains("failed to start: boom")),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn an_idle_cache_hit_kicks_the_handshake_and_answers_in_the_same_turn() {
        let spawn = LazySpawn::new("");
        let cached = vec![CachedTool {
            name: "tool".to_owned(),
            ..CachedTool::default()
        }];
        let placeholders = lazy_toolset("server", Some(&cached), "", &|_| true);
        let server = "server".to_owned();
        let outcome = execute_outcome(
            &spawn,
            &placeholders[0],
            &server,
            Duration::from_millis(100),
            Duration::from_secs(30),
            &|| {
                spawn.publish_ready(vec![RealTool {
                    name: "mcp__server__tool".to_owned(),
                    server: server.clone(),
                    raw_name: "tool".to_owned(),
                    read_only: false,
                    destructive: false,
                }]);
            },
        );
        assert!(matches!(outcome, ExecuteOutcome::Forward(_)));
        assert_eq!(spawn.state(), SpawnState::Ready);
    }

    #[test]
    fn an_idle_cache_miss_asks_the_model_to_come_back() {
        let spawn = LazySpawn::new("mcp__server__");
        let placeholders = lazy_toolset("server", None, "", &|_| true);
        let outcome = execute_outcome(
            &spawn,
            &placeholders[0],
            "server",
            Duration::from_millis(10),
            Duration::from_secs(30),
            &|| {},
        );
        match outcome {
            ExecuteOutcome::Deferred(message) => {
                assert!(message.contains("initializing on first use"))
            }
            other => panic!("expected a deferral, got {other:?}"),
        }
        assert_eq!(spawn.state(), SpawnState::InFlight);
    }

    #[test]
    fn a_stale_cached_tool_is_reported_as_missing() {
        let spawn = LazySpawn::new("");
        spawn.publish_ready(Vec::new());
        let cached = vec![CachedTool {
            name: "tool".to_owned(),
            ..CachedTool::default()
        }];
        let placeholders = lazy_toolset("server", Some(&cached), "", &|_| true);
        let outcome = execute_outcome(
            &spawn,
            &placeholders[0],
            "server",
            Duration::from_millis(10),
            Duration::from_secs(30),
            &|| {},
        );
        match outcome {
            ExecuteOutcome::Failed(message) => assert!(message.contains("did not expose tool")),
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn a_stricter_live_server_stops_the_current_call() {
        let demoted = reconcile_live_safety(true, false, false, false, "m", "tool");
        assert!(demoted.is_err());
        let promoted = reconcile_live_safety(false, false, false, true, "m", "tool");
        assert!(promoted.is_err());
        let same = reconcile_live_safety(true, false, true, false, "m", "tool");
        assert_eq!(same, Ok((true, false)));
    }
}
