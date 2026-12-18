//! The extension provider port (contract §16.2-16.4).
//!
//! An extension-hosted provider is consumed through the same
//! [`reasonix_provider::port`] traits a local provider implements. The wire
//! request, chunks, usage, and descriptor cross this module; credentials never
//! do, because the sidecar holds them and the host only sees the DTOs.

use crate::error::ErrorReason;
use crate::providerconv::{chunk_from_protocol, descriptor_from_protocol, request_to_protocol};
use crate::providerext::delivery::{Deliveries, Delivery, Pop};
use crate::providerext::stream::Terminal;
use crate::providerext::{OpenError, ProviderHandle, Resolver, Selection};
use reasonix_provider::error::{ProviderError, STREAM_INTERRUPT_UPSTREAM_ERROR};
use reasonix_provider::port::{
    Chunk, Descriptor, Provider, ProviderStream, Resolver as PortResolver,
    Selection as PortSelection,
};
use reasonix_provider::request::ChatCompletionRequest;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

type ChunkFuture<'a> =
    Pin<Box<dyn Future<Output = Option<Result<Chunk, ProviderError>>> + Send + 'a>>;

type StreamFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn ProviderStream>, ProviderError>> + Send + 'a>>;

/// The ext composition surface: one resolver behind the host provider port.
///
/// Extension refs resolve to a live sidecar provider; base-catalog refs are
/// delegated to the host resolver when one is wired, because the extension
/// layer holds no local credentials.
pub struct ExtensionProviders {
    resolver: Arc<Resolver>,
    base: Option<Arc<dyn PortResolver>>,
}

impl ExtensionProviders {
    /// A surface that serves only the extension side of the merged catalog.
    pub fn new(resolver: Arc<Resolver>) -> Self {
        Self {
            resolver,
            base: None,
        }
    }

    /// A surface whose base-catalog refs answer through the host resolver.
    pub fn with_base(mut self, base: Arc<dyn PortResolver>) -> Self {
        self.base = Some(base);
        self
    }

    /// The resolver whose catalog and streams this surface exposes.
    pub fn resolver(&self) -> &Arc<Resolver> {
        &self.resolver
    }

    /// Binds one resolved extension handle to its provider.
    pub fn provider(&self, handle: ProviderHandle) -> ExtensionProvider {
        ExtensionProvider {
            resolver: Arc::clone(&self.resolver),
            handle,
        }
    }
}

impl fmt::Debug for ExtensionProviders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionProviders")
            .field("resolver", &self.resolver)
            .field("base", &self.base.is_some())
            .finish()
    }
}

impl PortResolver for ExtensionProviders {
    fn catalog(&self) -> Vec<Descriptor> {
        self.resolver
            .catalog()
            .iter()
            .map(descriptor_from_protocol)
            .collect()
    }

    fn resolve(&self, selection: &PortSelection) -> Result<Box<dyn Provider>, ProviderError> {
        let effort = selection.effort.as_deref().unwrap_or_default();
        match self.resolver.resolve(&selection.reference, effort) {
            Ok(Selection::Extension(handle)) => Ok(Box::new(self.provider(handle))),
            Ok(Selection::Base(_)) => match &self.base {
                Some(base) => base.resolve(selection),
                None => Err(ProviderError::Config {
                    message: format!(
                        "extension providers do not serve the host catalog ref {:?}",
                        selection.reference
                    ),
                }),
            },
            Err(err) => Err(ProviderError::Config {
                message: err.to_string(),
            }),
        }
    }
}

/// One extension-hosted provider: identity and stream open.
pub struct ExtensionProvider {
    resolver: Arc<Resolver>,
    handle: ProviderHandle,
}

impl ExtensionProvider {
    /// The resolved handle this provider serves.
    pub fn handle(&self) -> &ProviderHandle {
        &self.handle
    }
}

impl fmt::Debug for ExtensionProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionProvider")
            .field("plugin", &self.handle.plugin_id)
            .field("reference", &self.handle.reference)
            .finish()
    }
}

impl Provider for ExtensionProvider {
    fn name(&self) -> &str {
        self.handle.name()
    }

    fn stream<'a>(&'a self, request: &'a ChatCompletionRequest) -> StreamFuture<'a> {
        let opened = self.resolver.open_stream(&self.handle, request);
        Box::pin(
            async move { opened.map(|stream| -> Box<dyn ProviderStream> { Box::new(stream) }) },
        )
    }
}

/// One live extension stream consumed through the host port.
pub struct ExtensionStream {
    resolver: Arc<Resolver>,
    deliveries: Arc<Deliveries>,
    stream_id: String,
    plugin: String,
    finished: bool,
}

impl ExtensionStream {
    pub(crate) fn new(
        resolver: Arc<Resolver>,
        deliveries: Arc<Deliveries>,
        stream_id: String,
        plugin: String,
    ) -> Self {
        Self {
            resolver,
            deliveries,
            stream_id,
            plugin,
            finished: false,
        }
    }
}

impl fmt::Debug for ExtensionStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtensionStream")
            .field("stream_id", &self.stream_id)
            .field("plugin", &self.plugin)
            .field("finished", &self.finished)
            .finish()
    }
}

impl ProviderStream for ExtensionStream {
    fn next(&mut self) -> ChunkFuture<'_> {
        Box::pin(async move {
            if self.finished {
                return None;
            }
            loop {
                match self.deliveries.pop(&self.stream_id) {
                    Pop::Item(Delivery::Chunk(chunk)) => {
                        return match chunk_from_protocol(&self.plugin, &chunk) {
                            Ok(chunk) => Some(Ok(chunk)),
                            Err(err) => {
                                self.finished = true;
                                self.deliveries.close(&self.stream_id);
                                Some(Err(err))
                            }
                        };
                    }
                    Pop::Item(Delivery::Terminal(terminal)) => {
                        self.finished = true;
                        return terminal_outcome(&self.plugin, terminal);
                    }
                    Pop::Ended => {
                        self.finished = true;
                        return None;
                    }
                    Pop::Empty => self.deliveries.wait(&self.stream_id).await,
                }
            }
        })
    }
}

impl Drop for ExtensionStream {
    fn drop(&mut self) {
        if !self.finished {
            self.resolver.cancel_stream(&self.plugin, &self.stream_id);
        }
        self.deliveries.close(&self.stream_id);
    }
}

impl Resolver {
    /// Opens one stream on the owning sidecar and hands back the host port.
    pub fn open_stream(
        self: &Arc<Self>,
        handle: &ProviderHandle,
        request: &ChatCompletionRequest,
    ) -> Result<ExtensionStream, ProviderError> {
        let wire = request_to_protocol(request).map_err(|err| ProviderError::Config {
            message: err.to_string(),
        })?;
        let stream_id = self
            .open(handle, wire)
            .map_err(|err| open_failure(&handle.plugin_id, err))?;
        Ok(ExtensionStream::new(
            Arc::clone(self),
            Arc::clone(self.deliveries()),
            stream_id,
            handle.plugin_id.clone(),
        ))
    }
}

fn terminal_outcome(provider: &str, terminal: Terminal) -> Option<Result<Chunk, ProviderError>> {
    match terminal {
        Terminal::Clean => None,
        Terminal::Failed(message) => Some(Err(ProviderError::StreamPayload {
            provider: provider.to_owned(),
            message: crate::redact::redact_error_text(&message),
            code: String::new(),
            kind: String::new(),
            param: String::new(),
        })),
        Terminal::Interrupted(message) => Some(Err(interrupted(&message))),
    }
}

fn interrupted(message: &str) -> ProviderError {
    ProviderError::StreamInterrupted {
        reason: STREAM_INTERRUPT_UPSTREAM_ERROR.to_owned(),
        message: crate::redact::redact_error_text(message),
    }
}

/// Collapses an open failure onto the port's typed classes.
///
/// A sidecar that stopped answering is an interruption (the attempt may be
/// replayed). A refusal, or a frozen protocol reason, is a domain failure with
/// the typed reason kept in `code`; the message never bypasses redaction.
fn open_failure(plugin: &str, error: OpenError) -> ProviderError {
    match error {
        OpenError::Unavailable => interrupted("extension provider is unavailable"),
        OpenError::Crashed { plugin } => {
            interrupted(&format!("extension sidecar {plugin} crashed"))
        }
        OpenError::Declined { plugin, stream_id } => {
            let message = format!("extension {plugin} declined provider stream {stream_id:?}");
            ProviderError::StreamPayload {
                provider: plugin,
                message,
                code: crate::enums::ProviderErrorCode::ProviderFailed
                    .as_wire()
                    .to_owned(),
                kind: String::new(),
                param: String::new(),
            }
        }
        OpenError::Client(err) => client_failure(plugin, err),
    }
}

fn client_failure(plugin: &str, error: crate::dispatch::ClientError) -> ProviderError {
    let reason = error
        .downcast_ref::<crate::sidecar::client::ClientError>()
        .and_then(crate::sidecar::client::ClientError::reason);
    let message = crate::redact::redact_error_text(&error.to_string());
    match reason {
        Some(ErrorReason::ProviderInterrupted) | None => interrupted(&message),
        Some(reason) => ProviderError::StreamPayload {
            provider: plugin.to_owned(),
            message,
            code: reason.as_wire().to_owned(),
            kind: String::new(),
            param: String::new(),
        },
    }
}
