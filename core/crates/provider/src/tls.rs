//! The trust set every outbound rustls client in the kernel builds from.
//!
//! An OS trust store is what a browser and `curl` consult, so a host that
//! re-signs TLS through a locally installed CA — a corporate proxy, an
//! accelerator — verifies here too, in every client that builds rather than
//! only in the ones that remember to load the store. The bundled Mozilla roots
//! stay in the set, so a machine with no usable OS store behaves exactly as one
//! that never read it: merged, never replaced.

use rustls::crypto::ring::default_provider;
use rustls::pki_types::{CertificateDer, TrustAnchor};
use rustls::{ClientConfig, RootCertStore};
use std::sync::Arc;

/// Why one client config could not be built.
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("rustls protocol versions: {0}")]
    ProtocolVersions(String),
}

/// The kernel's root store: the bundled Mozilla anchors plus the platform
/// store. The store is read here, so a platform whose roots are missing,
/// unreadable, or empty yields the bundled set alone.
pub fn root_store() -> RootCertStore {
    root_store_from(rustls_native_certs::load_native_certs().certs)
}

/// The merged store one would get from `native` alongside the bundled anchors.
/// Split out so "no usable OS store" is a tested input, not an assumption.
pub fn root_store_from<I>(native: I) -> RootCertStore
where
    I: IntoIterator<Item = CertificateDer<'static>>,
{
    let mut roots = RootCertStore::empty();
    // `add_parsable_certificates` is the store-sized path: a cert it cannot
    // parse is counted and skipped, so one malformed entry cannot empty the set.
    roots.add_parsable_certificates(native);
    roots.extend(bundled_anchors());
    roots
}

/// One client config over [`root_store`], offering `alpn` when it is named.
pub fn client_config(alpn: &[&str]) -> Result<ClientConfig, TlsError> {
    client_config_from(root_store(), alpn)
}

/// One client config over a caller's root store, for a caller that must not
/// depend on the machine it runs on.
pub fn client_config_from(roots: RootCertStore, alpn: &[&str]) -> Result<ClientConfig, TlsError> {
    let mut config = ClientConfig::builder_with_provider(Arc::new(default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|err| TlsError::ProtocolVersions(err.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|name| name.as_bytes().to_vec()).collect();
    Ok(config)
}

/// The bundled Mozilla anchors, the floor the merged store holds.
pub fn bundled_anchors() -> Vec<TrustAnchor<'static>> {
    webpki_roots::TLS_SERVER_ROOTS.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_merged_store_holds_every_bundled_anchor() {
        let merged = root_store();
        assert!(merged.len() >= bundled_anchors().len());
    }

    #[test]
    fn an_empty_platform_store_leaves_the_bundled_set_intact() {
        let merged = root_store_from([]);
        assert_eq!(merged.len(), bundled_anchors().len());
        let config = client_config_from(merged, &["h2", "http/1.1"]).expect("config");
        assert_eq!(config.alpn_protocols.len(), 2);
    }

    #[test]
    fn an_unusable_native_cert_does_not_abort_the_store() {
        let junk = CertificateDer::from(vec![0x30, 0x00, 0x01]);
        let merged = root_store_from([junk.clone(), junk]);
        assert_eq!(merged.len(), bundled_anchors().len());
    }

    #[test]
    fn a_platform_root_reaches_the_merged_store() {
        // A root the bundled set cannot contain: counting the platform store
        // without adding it is the bug this whole change exists to avoid.
        let der = include_bytes!("../testdata/foreign-root.der");
        let merged = root_store_from([CertificateDer::from(&der[..])]);
        assert_eq!(merged.len(), bundled_anchors().len() + 1);
    }

    #[test]
    fn a_host_store_never_costs_the_bundled_floor() {
        // Exact counts cannot be asserted here: a host whose store repeats a
        // bundled anchor gains no anchor from it, which is a duplicate, not a
        // dropped read.
        let native = rustls_native_certs::load_native_certs().certs;
        assert!(root_store_from(native).len() >= bundled_anchors().len());
    }

    #[test]
    fn the_platform_read_reports_roots_or_a_reason() {
        // A read that yields neither would leave every test above green while
        // the merged store silently equals the bundle.
        let read = rustls_native_certs::load_native_certs();
        assert!(
            !read.certs.is_empty() || !read.errors.is_empty(),
            "the OS store read returned no root and no reason"
        );
    }

    #[test]
    fn a_config_without_alpn_offers_no_protocol_identifiers() {
        let config = client_config_from(root_store_from([]), &[]).expect("config");
        assert!(config.alpn_protocols.is_empty());
    }
}
