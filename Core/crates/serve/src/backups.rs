//! The backup-file catalog: the one arm of the sealed-envelope family this
//! build answers, over the producer `reasonix-config` already ships. The file a
//! person saves can hold keys, so the reach table — not this handler — turns a
//! paired device away.

use axum::Router;
use axum::response::Response;
use axum::routing::get;
use serde::Serialize;

use reasonix_config::backup::{CategoryInfo, MIN_PASSPHRASE_RUNES, categories};

use crate::router::{RouterState, method_not_allowed_response, write_json};

/// What the export form needs and a signed-out window has no other way to ask:
/// every category box plus the shortest passphrase the seal accepts.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    categories: Vec<CategoryInfo>,
    min_passphrase: usize,
}

/// The catalog read (Go `registerBackupFileRoutes`' `GET` arm). The other three
/// arms of that family have no kernel producer, so they are not mounted here.
pub(crate) fn backup_file_routes() -> Router<RouterState> {
    Router::new().route(
        "/backups/file",
        get(read_catalog).fallback(method_not_allowed_response),
    )
}

async fn read_catalog() -> Response {
    write_json(&Catalog {
        categories: categories(),
        min_passphrase: MIN_PASSPHRASE_RUNES,
    })
}
