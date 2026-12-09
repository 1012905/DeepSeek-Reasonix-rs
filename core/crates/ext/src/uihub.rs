//! Host side of the structured UI surface (contract §17).
//!
//! One hub serves `host/ui/publish` and `host/ui/request` for every sidecar of
//! a runtime generation: publications are strictly decoded, credential-redacted,
//! and emitted as frontend events; blocking prompts ride the host's Ask
//! machinery; handshake-declared actions register for `/<plugin>:<action>`.

mod replay;
mod session;

pub use replay::MAX_REMEMBERED_SURFACES;
pub use session::SessionAccess;

use crate::dispatch::{ClientError, WarnFn};
use crate::enums::UIRequestKind;
use crate::error::{ErrorReason, ProtocolFault};
use crate::redact::redact_credentials;
use crate::runtime::PublishGate;
use crate::ui::surface::{SurfacePayload, UIActionRef, UIFormField, UIKeyValue};
use crate::ui::{
    UIActionDecl, UIActionParams, UIActionResult, UIPublishParams, UIPublishResult,
    UIRequestParams, UIRequestResult, UISubmitParams, UISubmitResult, decode_ui_publish_payload,
    decode_ui_request_payload,
};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::extension::{
    ExtensionActionRef, ExtensionCard, ExtensionForm, ExtensionFormField, ExtensionKeyValue,
    ExtensionNotification, ExtensionPanel, ExtensionStatus, ExtensionSurface, ExtensionView,
    ExtensionViewNode,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// The frontend event kind a surface publication emits.
pub const EVENT_EXTENSION_SURFACE: &str = "extension_surface";
/// The frontend event kind a status publication emits.
pub const EVENT_EXTENSION_STATUS: &str = "extension_status";

/// The `Extension → Host` UI call surface one sidecar connection is bound to.
pub trait UIHandler: Send + Sync {
    /// Serves one `host/ui/publish`.
    fn publish(&self, params: UIPublishParams) -> Result<UIPublishResult, ProtocolFault>;
    /// Serves one `host/ui/request`.
    fn request(&self, params: UIRequestParams) -> Result<UIRequestResult, ProtocolFault>;
}

/// The subset of a sidecar client host-initiated UI calls need.
pub trait ActionClient: Send + Sync {
    /// Invokes one declared action on the owning sidecar.
    fn ui_action(&self, params: UIActionParams) -> Result<UIActionResult, ClientError>;
    /// Delivers one form surface's values back to the owning sidecar.
    fn ui_submit(&self, params: UISubmitParams) -> Result<UISubmitResult, ClientError>;
}

/// Resolves a plugin ID to its live sidecar client for this generation.
pub type ClientResolver = Arc<dyn Fn(&str) -> Option<Arc<dyn ActionClient>> + Send + Sync>;

/// Receives the extension surface and status events.
pub type EmitFn = Arc<dyn Fn(Event) + Send + Sync>;

/// One blocking prompt translated from a `host/ui/request` call.
#[derive(Debug, Clone, PartialEq)]
pub struct HubRequest {
    pub plugin_id: String,
    pub surface_id: String,
    pub session_id: String,
    pub kind: UIRequestKind,
    pub title: String,
    pub message: String,
    pub fields: Vec<UIFormField>,
}

/// Answers one blocking prompt; `cancelled` reports a dismissal.
pub type RequestFn = Arc<
    dyn Fn(HubRequest) -> Result<(BTreeMap<String, serde_json::Value>, bool), ClientError>
        + Send
        + Sync,
>;

/// One registered action, as the frontend enumerates it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionView {
    pub plugin_id: String,
    pub action_id: String,
    pub label: String,
    pub slash: String,
}

/// What a hub is built with.
#[derive(Default)]
pub struct Options {
    pub session_id: String,
    pub generation: u64,
    pub emit: Option<EmitFn>,
    pub request: Option<RequestFn>,
    pub warn: Option<WarnFn>,
    pub resolve: Option<ClientResolver>,
    pub session: Option<Arc<dyn SessionAccess>>,
}

struct HubState {
    session_id: String,
    generation: u64,
    known: std::collections::BTreeSet<String>,
    crashed: std::collections::BTreeSet<String>,
    surfaces: BTreeMap<String, replay::SurfaceRecord>,
    actions: BTreeMap<String, BTreeMap<String, UIActionDecl>>,
}

/// The per-generation host UI hub.
pub struct Hub {
    state: Mutex<HubState>,
    publish_gate: Arc<PublishGate>,
    emit: Option<EmitFn>,
    request: Option<RequestFn>,
    warn: Option<WarnFn>,
    session: Option<Arc<dyn SessionAccess>>,
    resolve: Mutex<Option<ClientResolver>>,
}

impl Hub {
    /// Builds a hub bound to one session and generation.
    pub fn new(options: Options) -> Self {
        Self {
            state: Mutex::new(HubState {
                session_id: options.session_id.trim().to_owned(),
                generation: options.generation,
                known: Default::default(),
                crashed: Default::default(),
                surfaces: BTreeMap::new(),
                actions: BTreeMap::new(),
            }),
            publish_gate: Arc::new(PublishGate::new()),
            emit: options.emit,
            request: options.request,
            warn: options.warn,
            session: options.session,
            resolve: Mutex::new(options.resolve),
        }
    }

    /// The session the hub is bound to.
    pub fn session_id(&self) -> String {
        self.state.lock().expect("hub mutex").session_id.clone()
    }

    /// The generation the hub is bound to.
    pub fn generation(&self) -> u64 {
        self.state.lock().expect("hub mutex").generation
    }

    /// Re-binds session and generation after a reload.
    ///
    /// A session change clears surfaces entirely; a generation change expires
    /// them. A narrow rebuild reuses the hub without this call, so next-gen
    /// `host/ui/*` during handshake is dropped until commit.
    pub fn bind_generation(&self, session_id: &str, generation: u64) {
        let mut state = self.state.lock().expect("hub mutex");
        let session_id = session_id.trim();
        if state.session_id != session_id {
            state.surfaces.clear();
        } else if state.generation != generation {
            replay::expire_surfaces(&mut state.surfaces, None);
        }
        state.session_id = session_id.to_owned();
        state.generation = generation;
    }

    /// Installs the client resolver once the sidecar manager exists.
    pub fn set_resolver(&self, resolve: ClientResolver) {
        *self.resolve.lock().expect("hub resolver mutex") = Some(resolve);
    }

    /// Binds one connection to its plugin: publications are attributed through
    /// the returned handler, and the plugin counts as live again.
    pub fn handler_for(self: &Arc<Self>, plugin_id: &str) -> Binding {
        let plugin_id = plugin_id.trim().to_owned();
        {
            let mut state = self.state.lock().expect("hub mutex");
            state.crashed.remove(&plugin_id);
            state.known.insert(plugin_id.clone());
        }
        Binding {
            plugin_id,
            hub: Arc::clone(self),
        }
    }

    /// Marks a bound plugin's sidecar dead; its surfaces expire and its later
    /// UI calls are refused until a fresh binding marks it live.
    pub fn client_crashed(&self, plugin_id: &str) {
        let mut state = self.state.lock().expect("hub mutex");
        if state.known.contains(plugin_id) {
            state.crashed.insert(plugin_id.to_owned());
            replay::expire_surfaces(&mut state.surfaces, Some(plugin_id));
        }
    }

    /// Records one plugin's handshake-declared actions, replacing its whole set.
    ///
    /// An invalid action ID rejects the batch: this registry is the allow-list
    /// for later invocations.
    pub fn register_actions(
        &self,
        plugin_id: &str,
        actions: &[UIActionDecl],
    ) -> Result<(), ProtocolFault> {
        let plugin_id = plugin_id.trim();
        if plugin_id.is_empty() {
            return Err(ProtocolFault::new(
                ErrorReason::InvalidParams,
                "plugin id is required",
            ));
        }
        for action in actions {
            if !valid_action_id(&action.action_id) {
                return Err(ProtocolFault::new(
                    ErrorReason::InvalidParams,
                    format!(
                        "uihub: extension {plugin_id} declared invalid action id {:?}",
                        action.action_id
                    ),
                ));
            }
        }
        let mut decls = BTreeMap::new();
        let mut duplicates = Vec::new();
        for action in actions {
            if decls.contains_key(&action.action_id) {
                duplicates.push(action.action_id.clone());
                continue;
            }
            decls.insert(
                action.action_id.clone(),
                UIActionDecl {
                    action_id: action.action_id.clone(),
                    label: redact_credentials(&action.label),
                },
            );
        }
        {
            let mut state = self.state.lock().expect("hub mutex");
            state.actions.insert(plugin_id.to_owned(), decls);
            state.known.insert(plugin_id.to_owned());
        }
        for action_id in duplicates {
            warn_hub(
                self.warn.as_ref(),
                &format!(
                    "extension {plugin_id} re-declared action {action_id}; keeping the first declaration"
                ),
            );
        }
        Ok(())
    }

    /// Every registered action, ordered by its public slash name.
    pub fn actions(&self) -> Vec<ActionView> {
        let state = self.state.lock().expect("hub mutex");
        let mut out = Vec::new();
        for (plugin_id, decls) in &state.actions {
            for (action_id, decl) in decls {
                out.push(ActionView {
                    plugin_id: plugin_id.clone(),
                    action_id: action_id.clone(),
                    label: decl.label.clone(),
                    slash: slash_name(plugin_id, action_id),
                });
            }
        }
        out.sort_by(|a, b| a.slash.cmp(&b.slash));
        out
    }

    /// Routes one `/<plugin>:<action>` invocation to the owning sidecar.
    pub fn invoke_action(
        &self,
        plugin_id: &str,
        action_id: &str,
        session_id: &str,
        args: BTreeMap<String, String>,
    ) -> Result<UIActionResult, ProtocolFault> {
        if !valid_action_id(action_id) {
            return Err(ProtocolFault::new(
                ErrorReason::InvalidParams,
                format!("invalid action id {action_id:?}"),
            ));
        }
        let (client, generation) = self.action_target(plugin_id, session_id)?;
        let declared = self
            .state
            .lock()
            .expect("hub mutex")
            .actions
            .get(plugin_id)
            .is_some_and(|decls| decls.contains_key(action_id));
        if !declared {
            return Err(ProtocolFault::new(
                ErrorReason::InvalidParams,
                format!("extension {plugin_id} declared no action {action_id}"),
            ));
        }
        let mut result = client
            .ui_action(UIActionParams {
                action_id: action_id.to_owned(),
                session_id: session_id.to_owned(),
                generation,
                args,
            })
            .map_err(|err| {
                ProtocolFault::new(
                    ErrorReason::ProviderFailed,
                    redact_credentials(&err.to_string()),
                )
            })?;
        result.message = redact_credentials(&result.message);
        Ok(result)
    }

    /// Routes one form surface's values back to the owning sidecar.
    pub fn submit(
        &self,
        plugin_id: &str,
        surface_id: &str,
        session_id: &str,
        values: BTreeMap<String, serde_json::Value>,
    ) -> Result<UISubmitResult, ProtocolFault> {
        if surface_id.trim().is_empty() {
            return Err(ProtocolFault::new(
                ErrorReason::InvalidParams,
                "surface id is required",
            ));
        }
        let (client, generation) = self.action_target(plugin_id, session_id)?;
        client
            .ui_submit(UISubmitParams {
                surface_id: surface_id.to_owned(),
                session_id: session_id.to_owned(),
                generation,
                values,
            })
            .map_err(|err| {
                ProtocolFault::new(
                    ErrorReason::ProviderFailed,
                    redact_credentials(&err.to_string()),
                )
            })
    }

    fn action_target(
        &self,
        plugin_id: &str,
        session_id: &str,
    ) -> Result<(Arc<dyn ActionClient>, u64), ProtocolFault> {
        let (known, crashed, generation, bound) = {
            let state = self.state.lock().expect("hub mutex");
            (
                state.known.contains(plugin_id),
                state.crashed.contains(plugin_id),
                state.generation,
                state.session_id.clone(),
            )
        };
        if !known {
            return Err(unknown_client(plugin_id));
        }
        if crashed {
            return Err(crashed_client(plugin_id));
        }
        if session_id != bound {
            return Err(ProtocolFault::new(
                ErrorReason::InvalidParams,
                "extension UI call for a stale session",
            ));
        }
        let resolver = self.resolve.lock().expect("hub resolver mutex").clone();
        let Some(resolve) = resolver else {
            return Err(ProtocolFault::new(
                ErrorReason::UnknownMethod,
                "extension UI is not available on this host",
            ));
        };
        let client = resolve(plugin_id).ok_or_else(|| {
            ProtocolFault::new(
                ErrorReason::ProviderInterrupted,
                format!("extension {plugin_id} has no live sidecar"),
            )
        })?;
        Ok((client, generation))
    }

    fn publish_bound(
        &self,
        plugin_id: &str,
        params: UIPublishParams,
    ) -> Result<UIPublishResult, ProtocolFault> {
        if self.gate(plugin_id, &params.session_id, params.generation)? {
            return Ok(UIPublishResult { accepted: false });
        }
        let payload = decode_publish_event(plugin_id, &params)?;
        if !self.remember_surface(&payload)? {
            return Ok(UIPublishResult { accepted: false });
        }
        let kind = if params.kind == crate::enums::UISurfaceKind::Status {
            EVENT_EXTENSION_STATUS
        } else {
            EVENT_EXTENSION_SURFACE
        };
        self.emit_event(Event {
            kind: kind.to_owned(),
            extension: Some(payload),
            ..Event::default()
        });
        Ok(UIPublishResult { accepted: true })
    }

    fn request_bound(
        &self,
        plugin_id: &str,
        params: UIRequestParams,
    ) -> Result<UIRequestResult, ProtocolFault> {
        if self.gate(plugin_id, &params.session_id, params.generation)? {
            return Ok(UIRequestResult {
                cancelled: true,
                ..Default::default()
            });
        }
        let form = decode_ui_request_payload(params.kind, &params.payload).map_err(|err| {
            ProtocolFault::new(
                ErrorReason::InvalidParams,
                format!("invalid {} request payload: {err}", params.kind.as_wire()),
            )
        })?;
        let request = self.request.clone();
        let Some(request) = request else {
            return Err(ProtocolFault::new(
                ErrorReason::UnknownMethod,
                "extension UI is not available on this host",
            ));
        };
        let (values, cancelled) = request(HubRequest {
            plugin_id: plugin_id.to_owned(),
            surface_id: params.surface_id,
            session_id: params.session_id,
            kind: params.kind,
            title: redact_credentials(&form.title),
            message: redact_credentials(&form.message),
            fields: redact_form_fields(&form.fields),
        })
        .map_err(|err| {
            ProtocolFault::new(ErrorReason::Internal, redact_credentials(&err.to_string()))
        })?;
        Ok(UIRequestResult { cancelled, values })
    }

    /// Enforces the binding and staleness rules; `Ok(true)` is a silent drop.
    fn gate(
        &self,
        plugin_id: &str,
        session_id: &str,
        generation: u64,
    ) -> Result<bool, ProtocolFault> {
        let (known, crashed, bound, current) = {
            let state = self.state.lock().expect("hub mutex");
            (
                state.known.contains(plugin_id),
                state.crashed.contains(plugin_id),
                state.session_id.clone(),
                state.generation,
            )
        };
        if !known {
            return Err(unknown_client(plugin_id));
        }
        if crashed {
            return Err(crashed_client(plugin_id));
        }
        if generation != current || self.publish_gate.is_stale(generation) {
            return Ok(true);
        }
        Ok(session_id != bound)
    }

    fn emit_event(&self, event: Event) {
        if let Some(emit) = &self.emit {
            emit(event);
        }
    }
}

/// The per-plugin handler a sidecar connection is bound to.
pub struct Binding {
    plugin_id: String,
    hub: Arc<Hub>,
}

impl Binding {
    /// The plugin this binding attributes calls to.
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }
}

impl UIHandler for Binding {
    fn publish(&self, params: UIPublishParams) -> Result<UIPublishResult, ProtocolFault> {
        self.hub.publish_bound(&self.plugin_id, params)
    }

    fn request(&self, params: UIRequestParams) -> Result<UIRequestResult, ProtocolFault> {
        self.hub.request_bound(&self.plugin_id, params)
    }
}

fn unknown_client(plugin_id: &str) -> ProtocolFault {
    ProtocolFault::new(
        ErrorReason::Internal,
        format!("host/ui call from an unknown extension client {plugin_id:?}"),
    )
}

fn crashed_client(plugin_id: &str) -> ProtocolFault {
    ProtocolFault::new(
        ErrorReason::ProviderInterrupted,
        format!("extension sidecar {plugin_id} crashed"),
    )
}

fn warn_hub(warn: Option<&WarnFn>, message: &str) {
    if let Some(warn) = warn {
        warn(message);
    }
}

fn decode_publish_event(
    plugin_id: &str,
    params: &UIPublishParams,
) -> Result<ExtensionSurface, ProtocolFault> {
    let payload = decode_ui_publish_payload(params.kind, &params.payload).map_err(|err| {
        ProtocolFault::new(
            ErrorReason::InvalidParams,
            format!("invalid {} surface payload: {err}", params.kind.as_wire()),
        )
    })?;
    let mut out = ExtensionSurface {
        plugin_id: plugin_id.to_owned(),
        surface_id: params.surface_id.clone(),
        session_id: params.session_id.clone(),
        generation: params.generation,
        kind: params.kind.as_wire().to_owned(),
        ..Default::default()
    };
    match payload {
        SurfacePayload::Status(status) => {
            out.status = Some(ExtensionStatus {
                label: redact_credentials(&status.label),
                detail: redact_credentials(&status.detail),
                severity: status
                    .severity
                    .map(|s| s.as_wire().to_owned())
                    .unwrap_or_default(),
                progress: status.progress,
            });
        }
        SurfacePayload::Card(card) => {
            out.card = Some(ExtensionCard {
                title: redact_credentials(&card.title),
                markdown: redact_credentials(&card.markdown),
                text: redact_credentials(&card.text),
                fields: redact_key_values(&card.fields),
                progress: card.progress,
                actions: redact_actions(&card.actions),
            });
        }
        SurfacePayload::Form(form) => {
            out.form = Some(ExtensionForm {
                title: redact_credentials(&form.title),
                message: redact_credentials(&form.message),
                fields: form
                    .fields
                    .iter()
                    .map(|field| ExtensionFormField {
                        key: field.key.clone(),
                        label: redact_credentials(&field.label),
                        kind: field.kind.as_wire().to_owned(),
                        options: redact_strings(&field.options),
                        default: field.default.clone(),
                        required: field.required,
                    })
                    .collect(),
            });
        }
        SurfacePayload::Notification(notification) => {
            out.notification = Some(ExtensionNotification {
                title: redact_credentials(&notification.title),
                body: redact_credentials(&notification.body),
                severity: notification
                    .severity
                    .map(|s| s.as_wire().to_owned())
                    .unwrap_or_default(),
            });
        }
        SurfacePayload::Panel(panel) => {
            out.panel = Some(ExtensionPanel {
                title: redact_credentials(&panel.title),
                text: redact_credentials(&panel.text),
                fields: redact_key_values(&panel.fields),
                progress: panel.progress,
                actions: redact_actions(&panel.actions),
            });
        }
        SurfacePayload::View(view) => {
            out.view = Some(ExtensionView {
                slot: view.slot,
                anchor: view.anchor,
                body: redact_view_nodes(&view.body),
            });
        }
    }
    Ok(out)
}

fn redact_form_fields(fields: &[UIFormField]) -> Vec<UIFormField> {
    fields
        .iter()
        .map(|field| UIFormField {
            key: field.key.clone(),
            label: redact_credentials(&field.label),
            kind: field.kind,
            options: redact_strings(&field.options),
            default: redact_default(&field.default),
            required: field.required,
        })
        .collect()
}

fn redact_default(value: &Option<serde_json::Value>) -> Option<serde_json::Value> {
    match value {
        Some(serde_json::Value::String(text)) => {
            Some(serde_json::Value::String(redact_credentials(text)))
        }
        other => other.clone(),
    }
}

fn redact_strings(values: &[String]) -> Vec<String> {
    values.iter().map(|v| redact_credentials(v)).collect()
}

fn redact_key_values(fields: &[UIKeyValue]) -> Vec<ExtensionKeyValue> {
    fields
        .iter()
        .map(|field| ExtensionKeyValue {
            key: redact_credentials(&field.key),
            value: redact_credentials(&field.value),
        })
        .collect()
}

fn redact_actions(actions: &[UIActionRef]) -> Vec<ExtensionActionRef> {
    actions
        .iter()
        .map(|action| ExtensionActionRef {
            action_id: action.action_id.clone(),
            label: redact_credentials(&action.label),
        })
        .collect()
}

fn redact_view_nodes(nodes: &[crate::ui::UINode]) -> Vec<ExtensionViewNode> {
    nodes
        .iter()
        .map(|node| ExtensionViewNode {
            kind: node.kind.as_wire().to_owned(),
            value: redact_credentials(&node.value),
            key: redact_credentials(&node.key),
            label: redact_credentials(&node.label),
            tone: node
                .tone
                .map(|t| t.as_wire().to_owned())
                .unwrap_or_default(),
            progress: node.progress,
            action_id: node.action_id.clone(),
            children: redact_view_nodes(&node.children),
            ..Default::default()
        })
        .collect()
}

/// Renders the public invocation name of one action.
pub fn slash_name(plugin_id: &str, action_id: &str) -> String {
    format!("/{plugin_id}:{action_id}")
}

/// Splits a public invocation name back into plugin and action IDs.
pub fn parse_slash_name(name: &str) -> Option<(String, String)> {
    let rest = name.trim().strip_prefix('/')?;
    let (plugin, action) = rest.split_once(':')?;
    if plugin.trim().is_empty() || !valid_action_id(action) {
        return None;
    }
    Some((plugin.to_owned(), action.to_owned()))
}

/// Whether `id` is a well-formed action ID: lowercase, digits, and dashes.
pub fn valid_action_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Confirmation option labels; the boolean answer maps back from the label.
pub const CONFIRM_YES: &str = "Yes";
/// The negative confirmation label.
pub const CONFIRM_NO: &str = "No";

/// The host's Ask channel: questions in, `(question id, selected labels)` out.
pub type AskChannel = Arc<
    dyn Fn(
            Vec<reasonix_contract::eventwire::ask::AskQuestion>,
        ) -> Result<Vec<(String, Vec<String>)>, ClientError>
        + Send
        + Sync,
>;

/// Adapts the host's Ask channel to the hub's request seam.
///
/// Form fields translate one-to-one into ask questions; answers map back keyed
/// by field key — a bool for confirm, a string slice for multiselect, a string
/// otherwise. A prompt dismissed with no selections reports cancelled.
pub fn ask_request_fn(ask: AskChannel) -> RequestFn {
    Arc::new(move |request: HubRequest| {
        let fields = if request.fields.is_empty() {
            vec![UIFormField {
                key: "value".into(),
                label: request.message.clone(),
                kind: form_kind(request.kind),
                ..Default::default()
            }]
        } else {
            request.fields.clone()
        };
        let questions = fields
            .iter()
            .map(|field| {
                let mut question = reasonix_contract::eventwire::ask::AskQuestion {
                    id: field.key.clone(),
                    header: field.label.clone(),
                    prompt: field.label.clone(),
                    ..Default::default()
                };
                if question.prompt.is_empty() {
                    question.prompt = request.message.clone();
                }
                if question.header.is_empty() {
                    question.header = request.title.clone();
                }
                match field.kind {
                    crate::enums::UIFieldKind::Confirm => {
                        question.options = vec![
                            reasonix_contract::eventwire::ask::AskOption {
                                label: CONFIRM_YES.into(),
                                ..Default::default()
                            },
                            reasonix_contract::eventwire::ask::AskOption {
                                label: CONFIRM_NO.into(),
                                ..Default::default()
                            },
                        ];
                    }
                    crate::enums::UIFieldKind::Select => {
                        question.options = ask_options(&field.options);
                    }
                    crate::enums::UIFieldKind::Multiselect => {
                        question.options = ask_options(&field.options);
                        question.multi = true;
                    }
                    crate::enums::UIFieldKind::Input => {}
                }
                question
            })
            .collect::<Vec<_>>();
        let answers = ask(questions)?;
        let by_id: BTreeMap<String, Vec<String>> = answers.into_iter().collect();
        let mut values = BTreeMap::new();
        let mut selections = 0;
        for field in &fields {
            let Some(selected) = by_id.get(&field.key) else {
                continue;
            };
            if selected.is_empty() {
                continue;
            }
            selections += selected.len();
            let value = match field.kind {
                crate::enums::UIFieldKind::Confirm => {
                    serde_json::Value::Bool(selected[0].eq_ignore_ascii_case(CONFIRM_YES))
                }
                crate::enums::UIFieldKind::Multiselect => serde_json::json!(selected),
                crate::enums::UIFieldKind::Input | crate::enums::UIFieldKind::Select => {
                    serde_json::Value::String(selected[0].clone())
                }
            };
            values.insert(field.key.clone(), value);
        }
        if selections == 0 {
            return Ok((BTreeMap::new(), true));
        }
        Ok((values, false))
    })
}

fn ask_options(options: &[String]) -> Vec<reasonix_contract::eventwire::ask::AskOption> {
    options
        .iter()
        .map(|label| reasonix_contract::eventwire::ask::AskOption {
            label: label.clone(),
            ..Default::default()
        })
        .collect()
}

fn form_kind(kind: UIRequestKind) -> crate::enums::UIFieldKind {
    match kind {
        UIRequestKind::Confirm => crate::enums::UIFieldKind::Confirm,
        UIRequestKind::Input => crate::enums::UIFieldKind::Input,
        UIRequestKind::Select => crate::enums::UIFieldKind::Select,
        UIRequestKind::Multiselect => crate::enums::UIFieldKind::Multiselect,
    }
}

#[cfg(test)]
mod tests;
