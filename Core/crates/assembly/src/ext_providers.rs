//! The composition root's extension-hosted provider source (LEDGER EXT-016).
//!
//! One runtime reference may belong to an installed extension rather than to a
//! configured endpoint. The runtime open asks this face which it is, and the
//! answer comes from `ExtensionProviders`: the ext resolver's merged catalog
//! served through the host provider port, with the sidecar holding its own
//! credentials. Nothing here reads a key.

use std::collections::BTreeMap;
use std::sync::Arc;

use reasonix_ext::dispatch::Slot;
use reasonix_ext::provider::ProviderDescriptor;
use reasonix_ext::providerext::{ConflictError, ExtensionProviders, ProviderClient, Resolver};
use reasonix_session::seams::{
    ExtensionProviderSource, Provider, ProviderError, ProviderPort, ProviderSelection,
};

/// The installed surface: one merged resolver behind the host provider port.
///
/// No base resolver is wired onto the port, because the extension layer holds no
/// local credentials — a host catalog reference stays refused there exactly as
/// the ext lane draws it, and this face answers `Ok(None)` for it first, so an
/// ordinary reference keeps the endpoint the configuration named.
pub struct ExtensionProviderSurface {
    providers: Arc<ExtensionProviders>,
}

impl ExtensionProviderSurface {
    /// Builds the surface from the host catalog's declared entries, the live
    /// sidecar clients, and the replacement slots the installed packages own.
    /// A sidecar ref that collides with a host entry the plugin does not own
    /// fails the build instead of shadowing it.
    pub fn new(
        base: Vec<ProviderDescriptor>,
        clients: Arc<dyn Fn() -> Vec<Arc<dyn ProviderClient>> + Send + Sync>,
        replacements: &BTreeMap<Slot, String>,
    ) -> Result<Self, ConflictError> {
        Ok(Self {
            providers: Arc::new(ExtensionProviders::new(Arc::new(Resolver::new(
                base,
                clients,
                replacements,
            )?))),
        })
    }

    /// The port the merged catalog serves, for the face that lists models.
    pub fn port(&self) -> &Arc<ExtensionProviders> {
        &self.providers
    }
}

impl ExtensionProviderSource for ExtensionProviderSurface {
    fn hosted_provider(
        &self,
        reference: &str,
        effort: &str,
    ) -> Result<Option<Arc<dyn Provider>>, ProviderError> {
        // The reference grammar belongs to the ext lane, and only a
        // plugin-namespaced ref can be sidecar-hosted: a host catalog ref never
        // pays a lookup here, so it keeps the configured endpoint.
        if reasonix_ext::lifecycle::plugin_ref_owner(reference).is_empty() {
            return Ok(None);
        }
        let selection = ProviderSelection {
            reference: reference.to_owned(),
            effort: (!effort.trim().is_empty()).then(|| effort.to_owned()),
        };
        let bound = self.providers.resolve(&selection)?;
        Ok(Some(Arc::from(bound)))
    }
}
