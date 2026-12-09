//! Signed registry row EXT-047: public-surface smoke for the exported
//! `reasonix_ext::registry` module. The full Go-oracle cases live inline in
//! `core/crates/ext/src/registry/`; this file proves the seam is reachable from
//! outside the crate and the pinned constants match the Go reference.

use std::sync::Arc;

use reasonix_ext::registry::{
    Client, REGISTRY_CONTENT_URL, REGISTRY_INDEX_URL, RegistryError, RegistryTransport,
    TransportFailure, TransportRequest, TransportResponse, Verifier,
};

struct OfflineStub;

impl RegistryTransport for OfflineStub {
    fn get(&self, _: &TransportRequest) -> Result<TransportResponse, TransportFailure> {
        Ok(TransportResponse {
            status: 304,
            etag: None,
            location: None,
            body: Vec::new(),
        })
    }
}

fn noop_verifier() -> Verifier {
    Arc::new(|_: &[u8], _: &[u8]| Ok(()))
}

#[test]
fn pinned_origins_and_user_agent_match_the_go_reference() {
    assert_eq!(
        REGISTRY_INDEX_URL,
        "https://github.com/1012905/reasonix-registry/releases/latest/download/index.json"
    );
    assert_eq!(
        REGISTRY_CONTENT_URL,
        "https://raw.githubusercontent.com/1012905/reasonix-registry/main/"
    );
    assert_eq!(reasonix_ext::registry::USER_AGENT, "reasonix-registry/1.0");
}

#[test]
fn a_304_before_any_verified_cache_is_refused() {
    let client = Client::with_origin(
        Arc::new(OfflineStub),
        REGISTRY_INDEX_URL,
        REGISTRY_CONTENT_URL,
        "dev",
        noop_verifier(),
    );
    let err = client.list().expect_err("304 with no verified index");
    assert!(matches!(err, RegistryError::BadResponse(_)), "{err:?}");
}
