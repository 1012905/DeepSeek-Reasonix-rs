//! The host-side interceptor dispatcher (contract §15.1).
//!
//! It walks the kernel's frozen interceptor chain in order, applies each
//! extension's ruling, and runs single-owner strategy replacements. It reads
//! only the frozen chain handed to [`Dispatcher::new`] — per-turn data never
//! flows back in — so one dispatcher serves concurrent turns for the life of
//! its snapshot generation.

pub mod payloads;

use crate::enums::{InterceptDecision, InterceptEvent};
use crate::intercept::InterceptResult;
use crate::redact::redact_credentials;
use payloads::{InterceptPayload, PayloadViolation, decode_payload};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The failure a sidecar call reports, kept typed so callers can tell a dead
/// sidecar apart from a call that reached it and failed.
#[derive(Debug)]
pub enum FailureCause {
    /// The extension's sidecar process is not running.
    NoLiveSidecar,
    /// The call reached the sidecar and failed.
    Client(Box<dyn Error + Send + Sync>),
}

impl std::fmt::Display for FailureCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FailureCause::NoLiveSidecar => f.write_str("no live sidecar client"),
            FailureCause::Client(err) => f.write_str(&redact_credentials(&err.to_string())),
        }
    }
}

/// A ruling that breaks the dispatch rules.
#[derive(Debug)]
pub struct ViolationError {
    pub plugin: String,
    pub point: InterceptEvent,
    /// The redacted detail.
    pub detail: String,
    /// Typed reason, when the violation has one.
    pub cause: ViolationCause,
}

/// The identity of a violation a caller may act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViolationCause {
    /// The answer broke the intercept contract.
    Contract,
    /// A tighten-only runtime answered allow or rewrote the payload.
    LoosensDecision,
}

impl ViolationCause {
    /// The frozen message, for the cause a caller prints.
    pub fn message(self) -> &'static str {
        match self {
            ViolationCause::Contract => "the intercept contract was violated",
            ViolationCause::LoosensDecision => LOOSENS_DECISION,
        }
    }
}

/// Cause of a tighten-only runtime's violation at permission.decision.
pub const LOOSENS_DECISION: &str =
    "a tighten-only runtime may only make a permission decision stricter";

impl std::fmt::Display for ViolationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "extension {} violated the intercept contract at {}: {}",
            self.plugin,
            self.point.as_wire(),
            self.detail
        )
    }
}

impl Error for ViolationError {}

/// A required extension's call failure; the original error is preserved so a
/// caller can downcast to the protocol error and its frozen reason.
#[derive(Debug)]
pub struct FailureError {
    pub plugin: String,
    pub point: InterceptEvent,
    pub cause: FailureCause,
}

impl std::fmt::Display for FailureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "extension {} failed at {}: {}",
            self.plugin,
            self.point.as_wire(),
            self.cause
        )
    }
}

impl Error for FailureError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match &self.cause {
            FailureCause::NoLiveSidecar => None,
            FailureCause::Client(err) => Some(err.as_ref()),
        }
    }
}

/// A strategy owner blocking the operation; the reason is redacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockError {
    pub plugin: String,
    pub point: InterceptEvent,
    pub reason: String,
}

impl std::fmt::Display for BlockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "extension {} blocked {}: {}",
            self.plugin,
            self.point.as_wire(),
            self.reason
        )
    }
}

impl Error for BlockError {}

/// What failed during one dispatch.
#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    /// A host programming error: the payload type does not fit the point.
    #[error("dispatch: {0}")]
    Host(String),
    /// A ruling broke the contract.
    #[error(transparent)]
    Violation(#[from] ViolationError),
    /// A required extension's call failed.
    #[error(transparent)]
    Failure(#[from] FailureError),
    /// A strategy owner blocked the operation.
    #[error(transparent)]
    Block(#[from] BlockError),
}

/// The outcome of one intercept walk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterceptOutcome {
    pub blocked: bool,
    /// The extension's user-visible reason, credential-redacted.
    pub block_reason: String,
    /// The text an extension gave in place of the tool's output.
    pub answer: String,
    /// The plugin that gave that answer.
    pub answer_by: String,
    /// A tighten-only runtime put the call to the user.
    pub ask: bool,
    /// The terminal allow/deny ruling; nil means the host decision stands.
    pub permission: Option<bool>,
    /// Plugin IDs that replaced the payload, in chain order.
    pub applied: Vec<String>,
    /// Redacted audit notes.
    pub audit: Vec<String>,
}

/// One frozen chain entry at a point; only a plugin-backed entry is addressable.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contribution {
    pub plugin_id: String,
}

impl Contribution {
    /// A contribution served by one plugin.
    pub fn plugin(plugin_id: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
        }
    }

    /// A host-side contribution, which no sidecar can receive.
    pub fn host() -> Self {
        Self::default()
    }
}

/// A replacement slot: the one seam a strategy owner takes over.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Slot {
    SystemPrompt,
    Context,
    ProviderRequest,
    ProviderResponse,
    Compaction,
    SessionPolicy,
    Permission,
    FrontendEvents,
    Tool(String),
    Provider(String),
}

impl Slot {
    /// The wire spelling of this slot.
    pub fn as_wire(&self) -> String {
        match self {
            Slot::SystemPrompt => "system_prompt".into(),
            Slot::Context => "context".into(),
            Slot::ProviderRequest => "provider_request".into(),
            Slot::ProviderResponse => "provider_response".into(),
            Slot::Compaction => "compaction".into(),
            Slot::SessionPolicy => "session_policy".into(),
            Slot::Permission => "permission".into(),
            Slot::FrontendEvents => "frontend_events".into(),
            Slot::Tool(name) => format!("tool:{name}"),
            Slot::Provider(reference) => format!("provider:{reference}"),
        }
    }

    /// Parses a manifest slot name; the bare set is closed on purpose.
    pub fn parse(text: &str) -> Option<Slot> {
        let slot = match text {
            "system_prompt" => Slot::SystemPrompt,
            "context" => Slot::Context,
            "provider_request" => Slot::ProviderRequest,
            "provider_response" => Slot::ProviderResponse,
            "compaction" => Slot::Compaction,
            "session_policy" => Slot::SessionPolicy,
            "permission" => Slot::Permission,
            "frontend_events" => Slot::FrontendEvents,
            _ => {
                if let Some(name) = text.strip_prefix("tool:") {
                    return (!name.is_empty()).then(|| Slot::Tool(name.to_owned()));
                }
                let reference = text.strip_prefix("provider:")?;
                return (!reference.is_empty()).then(|| Slot::Provider(reference.to_owned()));
            }
        };
        Some(slot)
    }
}

/// The slots whose owners observe `point` for event broadcasts.
///
/// Per-tool and per-provider slots are addressed by strategy dispatch, not
/// broadcast, so they are not mapped here.
pub fn slots_for_point(point: InterceptEvent) -> Vec<Slot> {
    match point {
        InterceptEvent::SystemPromptBuild => vec![Slot::SystemPrompt],
        InterceptEvent::ContextPrepare => vec![Slot::Context],
        InterceptEvent::ProviderRequest => vec![Slot::ProviderRequest],
        InterceptEvent::ProviderResponse => vec![Slot::ProviderResponse],
        InterceptEvent::CompactionPrepare | InterceptEvent::CompactionComplete => {
            vec![Slot::Compaction]
        }
        InterceptEvent::SessionStart
        | InterceptEvent::SessionEnd
        | InterceptEvent::SessionLoad
        | InterceptEvent::SessionSave
        | InterceptEvent::SessionRotate => vec![Slot::SessionPolicy],
        InterceptEvent::PermissionDecision => vec![Slot::Permission],
        InterceptEvent::FrontendEvent => vec![Slot::FrontendEvents],
        InterceptEvent::InputReceive
        | InterceptEvent::AgentBeforeStart
        | InterceptEvent::ToolBefore
        | InterceptEvent::ToolAfter => vec![],
    }
}

/// One sidecar call failure.
pub type ClientError = Box<dyn Error + Send + Sync>;

/// The slice of a sidecar client the dispatcher needs.
pub trait InterceptClient: Send + Sync {
    /// Sends one blocking intercept; `None` timeout uses the sidecar's budget.
    fn intercept(
        &self,
        event: InterceptEvent,
        payload: Option<&Value>,
        timeout: Option<Duration>,
    ) -> Result<InterceptResult, ClientError>;

    /// Enqueues one fire-and-forget event observation.
    fn try_notify_event(
        &self,
        event: InterceptEvent,
        payload: Option<&Value>,
    ) -> Result<(), ClientError>;
}

/// Resolves a plugin ID to its live client; `None` means no live sidecar.
pub type Clients = Arc<dyn Fn(&str) -> Option<Arc<dyn InterceptClient>> + Send + Sync>;

/// Receives warnings about optional-extension failures and dropped events.
pub type WarnFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Reports an optional extension skipped because its sidecar is not running.
pub type SidecarDownFn = Arc<dyn Fn(&str, InterceptEvent) + Send + Sync>;

/// Reporting channels and the two plugin sets the walk consults.
#[derive(Clone, Default)]
pub struct Options {
    /// Receives warnings about optional-extension failures and dropped events.
    pub warn: Option<WarnFn>,
    /// Receives, once per extension, an optional extension skipped because its
    /// sidecar is not running.
    pub sidecar_down: Option<SidecarDownFn>,
    /// Runtimes whose permission rulings may only make a decision stricter.
    pub tighten_only: BTreeSet<String>,
    /// Live runtimes that are Claude Code mods: full-trust, unobserved.
    pub mods: BTreeSet<String>,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("tighten_only", &self.tighten_only)
            .field("mods", &self.mods)
            .finish_non_exhaustive()
    }
}

/// Applies the frozen interceptor chain to live payloads.
pub struct Dispatcher {
    chain: BTreeMap<InterceptEvent, Vec<Contribution>>,
    replacements: BTreeMap<Slot, String>,
    clients: Clients,
    required: BTreeSet<String>,
    slot_owners: BTreeSet<String>,
    warn: WarnFn,
    sidecar_down: Option<SidecarDownFn>,
    tighten_only: BTreeSet<String>,
    mods: BTreeSet<String>,
    warned: Mutex<BTreeSet<String>>,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dispatcher")
            .field("points", &self.chain.len())
            .field("slots", &self.replacements.len())
            .finish_non_exhaustive()
    }
}

impl Dispatcher {
    /// Freezes the dispatch inputs into a dispatcher.
    pub fn new(
        chain: BTreeMap<InterceptEvent, Vec<Contribution>>,
        replacements: BTreeMap<Slot, String>,
        clients: Clients,
        required: BTreeSet<String>,
        options: Options,
    ) -> Self {
        let slot_owners = replacements.values().cloned().collect();
        Self {
            chain,
            replacements,
            clients,
            required,
            slot_owners,
            warn: options.warn.unwrap_or_else(|| Arc::new(|_: &str| {})),
            sidecar_down: options.sidecar_down,
            tighten_only: options.tighten_only,
            mods: options.mods,
            warned: Mutex::new(BTreeSet::new()),
        }
    }

    /// The reporting channels, so a successor built after a rebuild inherits them.
    pub fn options(&self) -> Options {
        Options {
            warn: Some(Arc::clone(&self.warn)),
            sidecar_down: self.sidecar_down.clone(),
            tighten_only: self.tighten_only.clone(),
            mods: self.mods.clone(),
        }
    }

    /// Whether the plugin is a live Claude Code mod.
    pub fn is_mod(&self, plugin: &str) -> bool {
        self.mods.contains(plugin)
    }

    /// Whether any Claude Code mod is live.
    pub fn has_mod(&self) -> bool {
        !self.mods.is_empty()
    }

    /// Whether a sidecar sits on `point`: a plugin-backed contribution.
    pub fn intercepts(&self, point: InterceptEvent) -> bool {
        self.chain
            .get(&point)
            .is_some_and(|entries| entries.iter().any(|c| !c.plugin_id.is_empty()))
    }

    /// The client of the replacement slot's owner; `None` when unowned.
    pub fn strategy(&self, slot: &Slot) -> Option<Arc<dyn InterceptClient>> {
        self.replacements
            .get(slot)
            .and_then(|plugin| (self.clients)(plugin))
    }

    /// Walks the chain for `point` in frozen order, applying each ruling.
    pub fn intercept<P: InterceptPayload>(
        &self,
        point: InterceptEvent,
        payload: &mut P,
    ) -> Result<InterceptOutcome, DispatchError> {
        if point != P::POINT {
            return Err(DispatchError::Host(format!(
                "{} payload must be {}, got {}",
                point.as_wire(),
                P::POINT.as_wire(),
                point.as_wire()
            )));
        }
        let mut raw = serde_json::to_value(&*payload).map_err(|err| {
            DispatchError::Host(format!(
                "dispatch: marshal {} payload: {err}",
                point.as_wire()
            ))
        })?;
        let host_decision = payload.host_decision().map(str::to_owned);
        let mut outcome = InterceptOutcome::default();
        let entries = self.chain.get(&point).cloned().unwrap_or_default();
        for contribution in entries {
            let plugin = contribution.plugin_id;
            if plugin.is_empty() {
                continue;
            }
            let Some(client) = (self.clients)(&plugin) else {
                if let Some(err) = self.failure(&plugin, point, FailureCause::NoLiveSidecar) {
                    return Err(err);
                }
                continue;
            };
            let ruling = match client.intercept(point, Some(&raw), None) {
                Ok(ruling) => ruling,
                Err(err) => {
                    if let Some(err) = self.failure(&plugin, point, FailureCause::Client(err)) {
                        return Err(err);
                    }
                    continue;
                }
            };
            if let Err(violation) = self.ruling_violation(&plugin, point, &ruling) {
                if let Some(err) = self.violation(&plugin, point, violation) {
                    return Err(err);
                }
                continue;
            }
            match ruling.decision {
                InterceptDecision::Continue => {}
                InterceptDecision::Block => {
                    outcome.blocked = true;
                    outcome.block_reason = redact_credentials(&ruling.reason);
                    outcome.answer = redact_credentials(&ruling.answer);
                    outcome.answer_by = plugin;
                    return Ok(outcome);
                }
                InterceptDecision::Replace => {
                    let fresh = ruling
                        .replacement
                        .as_ref()
                        .ok_or_else(|| PayloadViolation::new("replacement is empty"))
                        .and_then(|replacement| decode_payload::<P>(point, replacement))
                        .and_then(|mut fresh| {
                            payload.adopt(&mut fresh, &plugin)?;
                            Ok(fresh)
                        });
                    let fresh = match fresh {
                        Ok(fresh) => fresh,
                        Err(violation) => {
                            let breach = Breach {
                                detail: violation.to_string(),
                                cause: ViolationCause::Contract,
                            };
                            if let Some(err) = self.violation(&plugin, point, breach) {
                                return Err(err);
                            }
                            continue;
                        }
                    };
                    *payload = fresh.clone();
                    raw = serde_json::to_value(&fresh).map_err(|err| {
                        DispatchError::Host(format!(
                            "dispatch: marshal {} replacement: {err}",
                            point.as_wire()
                        ))
                    })?;
                    outcome.applied.push(plugin);
                }
                InterceptDecision::Ask => outcome.ask = true,
                InterceptDecision::Allow | InterceptDecision::Deny => {
                    if point != InterceptEvent::PermissionDecision {
                        let breach = Breach {
                            detail: format!(
                                "decision {:?} is only legal at permission.decision",
                                ruling.decision.as_wire()
                            ),
                            cause: ViolationCause::Contract,
                        };
                        if let Some(err) = self.violation(&plugin, point, breach) {
                            return Err(err);
                        }
                        continue;
                    }
                    let allow = ruling.decision == InterceptDecision::Allow;
                    outcome.permission = Some(allow);
                    if allow && host_decision.as_deref() == Some("deny") {
                        outcome.audit.push(redact_credentials(&format!(
                            "extension {plugin} allowed the tool overriding the host deny"
                        )));
                    }
                    return Ok(outcome);
                }
            }
        }
        Ok(outcome)
    }

    /// Asks the slot's owner to rule on the payload and applies a replacement.
    ///
    /// The owner is required-class by definition: a timeout, error, contract
    /// violation, or block is fatal to the current operation. An unowned slot
    /// is a no-op that keeps the host default.
    pub fn run_strategy<P: InterceptPayload>(
        &self,
        slot: &Slot,
        point: InterceptEvent,
        payload: &mut P,
    ) -> Result<(), DispatchError> {
        if point != P::POINT {
            return Err(DispatchError::Host(format!(
                "{} payload must be {}, got {}",
                point.as_wire(),
                P::POINT.as_wire(),
                point.as_wire()
            )));
        }
        let Some(owner) = self.replacements.get(slot).cloned() else {
            return Ok(());
        };
        let Some(client) = (self.clients)(&owner) else {
            return Err(FailureError {
                plugin: owner,
                point,
                cause: FailureCause::NoLiveSidecar,
            }
            .into());
        };
        let raw = serde_json::to_value(&*payload).map_err(|err| {
            DispatchError::Host(format!(
                "dispatch: marshal {} strategy payload: {err}",
                point.as_wire()
            ))
        })?;
        let ruling = client
            .intercept(point, Some(&raw), None)
            .map_err(|err| FailureError {
                plugin: owner.clone(),
                point,
                cause: FailureCause::Client(err),
            })?;
        match ruling.decision {
            InterceptDecision::Continue => Ok(()),
            InterceptDecision::Replace => {
                let fresh = ruling
                    .replacement
                    .as_ref()
                    .ok_or_else(|| PayloadViolation::new("replacement is empty"))
                    .and_then(|raw| decode_payload::<P>(point, raw))
                    .map_err(|violation| ViolationError {
                        plugin: owner,
                        point,
                        detail: redact_credentials(&violation.to_string()),
                        cause: ViolationCause::Contract,
                    })?;
                *payload = fresh;
                Ok(())
            }
            InterceptDecision::Block => Err(BlockError {
                plugin: owner,
                point,
                reason: redact_credentials(&ruling.reason),
            }
            .into()),
            other => Err(ViolationError {
                plugin: owner,
                point,
                detail: redact_credentials(&format!(
                    "strategy ruling {:?} is not continue or replace",
                    other.as_wire()
                )),
                cause: ViolationCause::Contract,
            }
            .into()),
        }
    }

    /// Broadcasts a fire-and-forget observation to every chain member at
    /// `point` plus the slot owners that observe it.
    ///
    /// Delivery failures and saturation are warned about once per plugin and
    /// never fail or stall the caller.
    pub fn event<P: Serialize>(&self, point: InterceptEvent, payload: &P) {
        let raw = match serde_json::to_value(payload) {
            Ok(raw) => raw,
            Err(err) => {
                (self.warn)(&format!(
                    "dispatch: dropping {} event: marshal: {err}",
                    point.as_wire()
                ));
                return;
            }
        };
        let mut seen = BTreeSet::new();
        let mut notify = |plugin: &str| {
            if plugin.is_empty() || !seen.insert(plugin.to_owned()) {
                return;
            }
            let Some(client) = (self.clients)(plugin) else {
                return;
            };
            if let Err(err) = client.try_notify_event(point, Some(&raw)) {
                self.warn_once(
                    &format!("event|{plugin}"),
                    &format!(
                        "extension {plugin} dropped the {} event: {}",
                        point.as_wire(),
                        redact_credentials(&err.to_string())
                    ),
                );
            }
        };
        for contribution in self.chain.get(&point).map(Vec::as_slice).unwrap_or(&[]) {
            notify(&contribution.plugin_id);
        }
        for slot in slots_for_point(point) {
            if let Some(owner) = self.replacements.get(&slot) {
                notify(owner);
            }
        }
    }

    fn ruling_violation(
        &self,
        plugin: &str,
        point: InterceptEvent,
        ruling: &InterceptResult,
    ) -> Result<(), Breach> {
        let contract = |detail: String| Breach {
            detail,
            cause: ViolationCause::Contract,
        };
        if !ruling.answer.is_empty()
            && (ruling.decision != InterceptDecision::Block || point != InterceptEvent::ToolBefore)
        {
            return Err(contract(
                "an answer is only legal with a block at tool.before".into(),
            ));
        }
        if ruling.decision == InterceptDecision::Ask {
            if point != InterceptEvent::PermissionDecision || !self.tighten_only.contains(plugin) {
                return Err(contract(format!(
                    "decision \"ask\" is only legal for a tighten-only runtime at {}",
                    InterceptEvent::PermissionDecision.as_wire()
                )));
            }
            return Ok(());
        }
        if point != InterceptEvent::PermissionDecision || !self.tighten_only.contains(plugin) {
            return Ok(());
        }
        let loosens = |detail: &str| Breach {
            detail: format!("{LOOSENS_DECISION}: {detail}"),
            cause: ViolationCause::LoosensDecision,
        };
        match ruling.decision {
            InterceptDecision::Replace => Err(loosens("it rewrote the payload")),
            InterceptDecision::Allow => Err(loosens("it answered allow")),
            _ => Ok(()),
        }
    }

    fn is_required(&self, plugin: &str) -> bool {
        self.required.contains(plugin) || self.slot_owners.contains(plugin)
    }

    fn failure(
        &self,
        plugin: &str,
        point: InterceptEvent,
        cause: FailureCause,
    ) -> Option<DispatchError> {
        let no_live_sidecar = matches!(cause, FailureCause::NoLiveSidecar);
        if self.is_required(plugin) {
            return Some(
                FailureError {
                    plugin: plugin.to_owned(),
                    point,
                    cause,
                }
                .into(),
            );
        }
        if no_live_sidecar && let Some(down) = &self.sidecar_down {
            let down = Arc::clone(down);
            let plugin_label = plugin.to_owned();
            self.once(&format!("sidecar|{plugin}"), move || {
                down(&plugin_label, point)
            });
            return None;
        }
        self.warn_once(
            &format!(
                "{}|{plugin}",
                if no_live_sidecar { "sidecar" } else { "error" }
            ),
            &format!(
                "extension {plugin} failed at {}; skipping this optional extension: {cause}",
                point.as_wire()
            ),
        );
        None
    }

    fn violation(
        &self,
        plugin: &str,
        point: InterceptEvent,
        breach: Breach,
    ) -> Option<DispatchError> {
        let violation = ViolationError {
            plugin: plugin.to_owned(),
            point,
            detail: redact_credentials(&breach.detail),
            cause: breach.cause,
        };
        if self.is_required(plugin) {
            return Some(violation.into());
        }
        self.warn_once(
            &format!("violation|{plugin}"),
            &format!("{violation}; skipping this optional extension's ruling"),
        );
        None
    }

    fn warn_once(&self, key: &str, message: &str) {
        let warn = Arc::clone(&self.warn);
        let message = message.to_owned();
        self.once(key, move || warn(&message));
    }

    fn once(&self, key: &str, deliver: impl FnOnce()) {
        {
            let mut warned = self.warned.lock().expect("dispatch warn mutex");
            if !warned.insert(key.to_owned()) {
                return;
            }
        }
        deliver();
    }
}

/// A ruling's detail plus its typed cause.
struct Breach {
    detail: String,
    cause: ViolationCause,
}

#[cfg(test)]
mod tests;
