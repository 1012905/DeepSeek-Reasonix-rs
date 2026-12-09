//! Host-side merge of extension provider catalogs (contract §16.1-16.3).
//!
//! Each started sidecar holds its own provider credentials and runs its own
//! streams; the host only ever sees credential-free wire DTOs. The resolver
//! merges the base catalog with every sidecar's declared catalog and routes
//! `plugin/<plugin>/<provider>/<model>` refs to the owning sidecar. A selected
//! sidecar's crash fails its streams — there is never a fallback to a
//! different provider for a plugin ref.

mod delivery;
pub mod port;
pub mod stream;

pub use port::{ExtensionProvider, ExtensionProviders, ExtensionStream};

use crate::dispatch::{ClientError, Slot};
use crate::provider::{ProviderDescriptor, StreamChunkParams, StreamEndParams, StreamOpenParams};
use crate::runtime::PublishGate;
use delivery::Deliveries;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Bounds one sidecar's `extension/provider/catalog` call.
pub const CATALOG_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// The slice of a live sidecar connection the adapter needs.
pub trait ProviderClient: Send + Sync {
    /// The installed plugin package name this client serves.
    fn plugin_id(&self) -> &str;
    /// Whether the connection ended unexpectedly.
    fn crashed(&self) -> bool;
    /// The sidecar's validated initialize result providers, the declaration of
    /// record for routing and conflicts.
    fn handshake_providers(&self) -> Vec<ProviderDescriptor>;
    /// Fetches the sidecar's full provider catalog.
    fn provider_catalog(&self) -> Result<Vec<ProviderDescriptor>, ClientError>;
    /// Opens one stream; chunks arrive as notifications.
    fn stream_open(&self, params: StreamOpenParams) -> Result<bool, ClientError>;
    /// Cancels one in-flight stream, best effort.
    fn stream_cancel(&self, stream_id: &str);
}

/// One sidecar provider ref that collides with a base catalog entry without
/// the plugin owning the `provider:<ref>` replacement slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConflict {
    pub reference: String,
    pub plugin_id: String,
    pub slot: Slot,
}

/// Fails a build whose sidecar providers collide with the base catalog.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("extension provider conflict: {conflicts:?}")]
pub struct ConflictError {
    pub conflicts: Vec<ProviderConflict>,
}

/// The message one conflict renders for the plugin author.
pub fn conflict_message(conflict: &ProviderConflict) -> String {
    format!(
        "plugin {:?} declares provider ref {:?} that the host provider catalog already serves; declare {:?} in the plugin manifest's runtime.replaces to override it",
        conflict.plugin_id,
        conflict.reference,
        conflict.slot.as_wire()
    )
}

/// Why a provider selection could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderResolveError {
    #[error("provider selection ref is required")]
    EmptyRef,
    #[error("unknown provider ref {reference:?}: extension plugin {plugin:?} is not running")]
    PluginNotRunning { reference: String, plugin: String },
    #[error("unknown provider ref {reference:?}: extension plugin {plugin:?} does not declare it")]
    NotDeclared { reference: String, plugin: String },
}

/// One sidecar-hosted provider, resolved from the live backend.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderHandle {
    pub plugin_id: String,
    pub reference: String,
    pub model: String,
    pub effort: String,
    pub descriptor: ProviderDescriptor,
}

impl ProviderHandle {
    /// The provider name a frontend shows: the ref's first segment.
    pub fn name(&self) -> &str {
        self.reference.split('/').next().unwrap_or("plugin")
    }
}

/// The outcome of resolving one provider selection.
#[derive(Debug, Clone, PartialEq)]
pub enum Selection {
    /// A ref the host catalog serves itself.
    Base(ProviderDescriptor),
    /// A ref an extension hosts.
    Extension(ProviderHandle),
}

/// Why a provider stream could not be opened.
#[derive(Debug)]
pub enum OpenError {
    /// No live sidecar connection serves the plugin.
    Unavailable,
    /// The owning sidecar ended unexpectedly.
    Crashed { plugin: String },
    /// The sidecar answered `accepted: false`.
    Declined { plugin: String, stream_id: String },
    /// The connection call itself failed; its typed reason travels untouched.
    Client(ClientError),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("extension provider is unavailable"),
            Self::Crashed { plugin } => write!(f, "extension sidecar {plugin} crashed"),
            Self::Declined { plugin, stream_id } => {
                write!(
                    f,
                    "extension {plugin} declined provider stream {stream_id:?}"
                )
            }
            Self::Client(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Client(error) => Some(&**error),
            _ => None,
        }
    }
}

enum CatalogSlot {
    Fetching,
    Fetched(Vec<ProviderDescriptor>),
}

/// Merges the base provider catalog with the extension sidecars' catalogs.
pub struct Resolver {
    base: Vec<ProviderDescriptor>,
    clients: Arc<dyn Fn() -> Vec<Arc<dyn ProviderClient>> + Send + Sync>,
    replaced: BTreeMap<String, String>,
    catalog: Mutex<BTreeMap<String, CatalogSlot>>,
    catalog_fetching: Condvar,
    streams: Mutex<stream::StreamTable>,
    deliveries: Arc<Deliveries>,
    gate: Arc<PublishGate>,
}

impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolver")
            .field("base", &self.base.len())
            .field("replaced", &self.replaced.len())
            .finish_non_exhaustive()
    }
}

impl Resolver {
    /// Builds the merged resolver.
    ///
    /// A sidecar ref colliding exactly with a base ref is legal only when the
    /// plugin owns the `provider:<ref>` slot, which then lets the sidecar
    /// descriptor replace the base entry; anything else is a conflict.
    pub fn new(
        base: Vec<ProviderDescriptor>,
        clients: Arc<dyn Fn() -> Vec<Arc<dyn ProviderClient>> + Send + Sync>,
        replacements: &BTreeMap<Slot, String>,
    ) -> Result<Self, ConflictError> {
        let base_refs: std::collections::BTreeSet<&str> =
            base.iter().map(|d| d.ref_.as_str()).collect();
        let mut replaced = BTreeMap::new();
        let mut conflicts = Vec::new();
        for client in clients() {
            let plugin = client.plugin_id().to_owned();
            let prefix = format!("plugin/{plugin}/");
            for declared in client.handshake_providers() {
                let reference = declared.ref_.trim().to_owned();
                if !reference.starts_with(&prefix) || !base_refs.contains(reference.as_str()) {
                    continue;
                }
                let slot = Slot::Provider(reference.clone());
                let owner = replacements.get(&slot);
                if owner != Some(&plugin) {
                    conflicts.push(ProviderConflict {
                        reference,
                        plugin_id: plugin.clone(),
                        slot,
                    });
                    continue;
                }
                replaced.insert(reference, plugin.clone());
            }
        }
        if !conflicts.is_empty() {
            return Err(ConflictError { conflicts });
        }
        Ok(Self {
            base,
            clients,
            replaced,
            catalog: Mutex::new(BTreeMap::new()),
            catalog_fetching: Condvar::new(),
            streams: Mutex::new(stream::StreamTable::default()),
            deliveries: Arc::new(Deliveries::default()),
            gate: Arc::new(PublishGate::new()),
        })
    }

    /// The gate whose published generation decides which stream traffic is stale.
    pub fn gate(&self) -> &Arc<PublishGate> {
        &self.gate
    }

    /// The delivery queues the port streams pull from.
    pub(crate) fn deliveries(&self) -> &Arc<Deliveries> {
        &self.deliveries
    }

    /// The base catalog minus claim-replaced entries plus every reachable
    /// sidecar's catalog.
    pub fn catalog(&self) -> Vec<ProviderDescriptor> {
        let mut out: Vec<ProviderDescriptor> = self
            .base
            .iter()
            .filter(|d| !self.replaced.contains_key(&d.ref_))
            .cloned()
            .collect();
        for client in (self.clients)() {
            if let Some(descriptors) = self.catalog_for(&client) {
                out.extend(descriptors);
            }
        }
        out
    }

    fn catalog_for(&self, client: &Arc<dyn ProviderClient>) -> Option<Vec<ProviderDescriptor>> {
        let plugin = client.plugin_id().to_owned();
        if client.crashed() {
            self.catalog.lock().expect("catalog mutex").remove(&plugin);
            return None;
        }
        {
            let catalog = self.catalog.lock().expect("catalog mutex");
            match catalog.get(&plugin) {
                Some(CatalogSlot::Fetched(descriptors)) => return Some(descriptors.clone()),
                Some(CatalogSlot::Fetching) => {}
                None => {}
            }
        }
        let wait = {
            let mut catalog = self.catalog.lock().expect("catalog mutex");
            match catalog.get(&plugin) {
                Some(CatalogSlot::Fetching) => true,
                Some(CatalogSlot::Fetched(descriptors)) => return Some(descriptors.clone()),
                None => {
                    catalog.insert(plugin.clone(), CatalogSlot::Fetching);
                    false
                }
            }
        };
        if wait {
            let mut catalog = self.catalog.lock().expect("catalog mutex");
            while matches!(catalog.get(&plugin), Some(CatalogSlot::Fetching)) {
                catalog = self.catalog_fetching.wait(catalog).expect("catalog mutex");
            }
            return match catalog.get(&plugin) {
                Some(CatalogSlot::Fetched(descriptors)) => Some(descriptors.clone()),
                _ => None,
            };
        }
        let fetched = client.provider_catalog().ok().map(|declared| {
            let prefix = format!("plugin/{plugin}/");
            declared
                .into_iter()
                .filter(|d| d.ref_.starts_with(&prefix))
                .collect::<Vec<_>>()
        });
        let live = !client.crashed();
        let stored = fetched.filter(|_| live);
        let mut catalog = self.catalog.lock().expect("catalog mutex");
        if let Some(descriptors) = &stored {
            catalog.insert(plugin.clone(), CatalogSlot::Fetched(descriptors.clone()));
        } else {
            catalog.remove(&plugin);
        }
        self.catalog_fetching.notify_all();
        stored
    }

    /// Routes a plugin-namespaced ref to the owning sidecar; everything else
    /// answers from the base catalog.
    pub fn resolve(
        &self,
        reference: &str,
        effort: &str,
    ) -> Result<Selection, ProviderResolveError> {
        let reference = reference.trim();
        if reference.is_empty() {
            return Err(ProviderResolveError::EmptyRef);
        }
        let plugin = crate::lifecycle::plugin_ref_owner(reference);
        if plugin.is_empty() {
            return match self.base.iter().find(|d| d.ref_ == reference) {
                Some(descriptor) => Ok(Selection::Base(descriptor.clone())),
                None => Err(ProviderResolveError::PluginNotRunning {
                    reference: reference.to_owned(),
                    plugin: String::new(),
                }),
            };
        }
        let client =
            self.live_client(plugin)
                .ok_or_else(|| ProviderResolveError::PluginNotRunning {
                    reference: reference.to_owned(),
                    plugin: plugin.to_owned(),
                })?;
        let descriptor = declared_descriptor(&client, reference).ok_or_else(|| {
            ProviderResolveError::NotDeclared {
                reference: reference.to_owned(),
                plugin: plugin.to_owned(),
            }
        })?;
        Ok(Selection::Extension(ProviderHandle {
            plugin_id: plugin.to_owned(),
            reference: descriptor.ref_.clone(),
            model: descriptor.model.clone(),
            effort: effort.to_owned(),
            descriptor,
        }))
    }

    /// Opens a stream on the owning sidecar of a resolved handle.
    ///
    /// The stream and its delivery queue are registered before the open call
    /// returns, so a sidecar may legitimately deliver chunks while
    /// `stream/open` is still in flight.
    pub fn open(
        &self,
        handle: &ProviderHandle,
        request: crate::provider::ProviderRequest,
    ) -> Result<String, OpenError> {
        let client = self
            .live_client(&handle.plugin_id)
            .ok_or(OpenError::Unavailable)?;
        if client.crashed() {
            return Err(OpenError::Crashed {
                plugin: handle.plugin_id.clone(),
            });
        }
        let stream_id = new_stream_id();
        let params = StreamOpenParams {
            stream_id: stream_id.clone(),
            provider_ref: handle.reference.clone(),
            model: handle.descriptor.model.clone(),
            effort: handle.effort.clone(),
            request,
            seq_base: 1,
            generation: 0,
            epoch: String::new(),
        };
        self.streams
            .lock()
            .expect("stream mutex")
            .register(&stream_id);
        self.deliveries.open(&stream_id);
        match client.stream_open(params) {
            Ok(true) => Ok(stream_id),
            Ok(false) => {
                self.forget_stream(&stream_id);
                client.stream_cancel(&stream_id);
                Err(OpenError::Declined {
                    plugin: handle.plugin_id.clone(),
                    stream_id,
                })
            }
            Err(err) => {
                self.forget_stream(&stream_id);
                client.stream_cancel(&stream_id);
                Err(OpenError::Client(err))
            }
        }
    }

    /// Routes one inbound chunk to its buffered stream.
    ///
    /// Stale-generation chunks are dropped; an unknown stream id is ignored,
    /// because a sidecar may legitimately race a late chunk against the host's
    /// cancel or its own crash teardown.
    pub fn route_chunk(&self, params: &StreamChunkParams) -> stream::Routing {
        let generation = if params.generation != 0 {
            params.generation
        } else {
            params.chunk.generation
        };
        if self.gate.is_stale(generation) {
            return stream::Routing::Ignored(stream::Ignored::StaleGeneration);
        }
        let routing = self.streams.lock().expect("stream mutex").chunk(params);
        if let stream::Routing::Routed(routed) = &routing {
            self.deliveries.push(&params.stream_id, routed);
        }
        routing
    }

    /// Routes one `stream/end`, freezing the terminal boundary.
    pub fn route_end(&self, params: &StreamEndParams) -> stream::Routing {
        let routing = self.streams.lock().expect("stream mutex").end(params);
        if let stream::Routing::Routed(routed) = &routing {
            self.deliveries.push(&params.stream_id, routed);
        }
        routing
    }

    /// Fails every stream whose frozen boundary still misses a chunk.
    pub fn expire_gaps(&self) -> Vec<(String, stream::Routed)> {
        let expired = self.streams.lock().expect("stream mutex").expire_gaps();
        for (stream_id, routed) in &expired {
            self.deliveries.push(stream_id, routed);
        }
        expired
    }

    /// Stops one in-flight stream: routing, delivery, and the sidecar call.
    pub fn cancel_stream(&self, plugin: &str, stream_id: &str) {
        self.forget_stream(stream_id);
        if let Some(client) = self.live_client(plugin) {
            client.stream_cancel(stream_id);
        }
    }

    fn forget_stream(&self, stream_id: &str) {
        self.streams.lock().expect("stream mutex").remove(stream_id);
        self.deliveries.close(stream_id);
    }

    fn live_client(&self, plugin: &str) -> Option<Arc<dyn ProviderClient>> {
        (self.clients)()
            .into_iter()
            .find(|c| c.plugin_id() == plugin)
    }
}

fn declared_descriptor(
    client: &Arc<dyn ProviderClient>,
    reference: &str,
) -> Option<ProviderDescriptor> {
    client
        .handshake_providers()
        .into_iter()
        .find(|d| d.ref_ == reference || d.ref_.starts_with(&format!("{reference}/")))
}

fn new_stream_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64 ^ d.as_secs())
        .unwrap_or_default();
    format!("es_{nanos:012x}")
}
