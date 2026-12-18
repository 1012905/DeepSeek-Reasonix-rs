//! Surface memory for reconnect and replay (contract §17.2).

use super::Hub;
use crate::error::{ErrorReason, ProtocolFault};
use crate::redact::redact_credentials;
use crate::runtime::stale_generation;
use reasonix_contract::eventwire::extension::ExtensionSurface;

/// How many surfaces one generation remembers.
pub const MAX_REMEMBERED_SURFACES: usize = 64;

/// The code a retired surface is exposed with.
pub const SURFACE_EXPIRED: &str = "surface.expired";

/// The identity a publish that outgrows the surface memory answers with.
pub const ERR_SURFACE_LIMIT: &str = "surface.limit_exceeded";

/// One remembered publication.
#[derive(Debug, Clone)]
pub struct SurfaceRecord {
    pub plugin: String,
    pub session: String,
    pub generation: u64,
    pub payload: ExtensionSurface,
}

fn surface_key(plugin: &str, surface_id: &str) -> String {
    format!("{plugin}\u{0}{surface_id}")
}

fn expired(payload: &ExtensionSurface) -> ExtensionSurface {
    ExtensionSurface {
        code: SURFACE_EXPIRED.into(),
        plugin_id: payload.plugin_id.clone(),
        surface_id: payload.surface_id.clone(),
        session_id: payload.session_id.clone(),
        generation: payload.generation,
        kind: payload.kind.clone(),
        ..Default::default()
    }
}

pub(super) fn expire_surfaces(
    surfaces: &mut std::collections::BTreeMap<String, SurfaceRecord>,
    plugin: Option<&str>,
) {
    for record in surfaces.values_mut() {
        if let Some(plugin) = plugin
            && record.plugin != plugin
        {
            continue;
        }
        record.payload = expired(&record.payload);
    }
}

impl Hub {
    /// Remembers one publication for replay; `Ok(false)` is a stale drop.
    ///
    /// Notifications are accepted but never remembered, so a transient toast
    /// is not replayed days later.
    pub(super) fn remember_surface(
        &self,
        payload: &ExtensionSurface,
    ) -> Result<bool, ProtocolFault> {
        let notification = payload.kind == "notification";
        let mut state = self.state.lock().expect("hub mutex");
        let stale = payload.session_id != state.session_id
            || payload.generation != state.generation
            || state.crashed.contains(&payload.plugin_id)
            || stale_generation(payload.generation, self.publish_gate.published());
        if stale {
            return Ok(false);
        }
        if notification {
            return Ok(true);
        }
        let key = surface_key(&payload.plugin_id, &payload.surface_id);
        if !state.surfaces.contains_key(&key) && state.surfaces.len() >= MAX_REMEMBERED_SURFACES {
            return Err(ProtocolFault::new(ErrorReason::Internal, ERR_SURFACE_LIMIT));
        }
        state.surfaces.insert(
            key,
            SurfaceRecord {
                plugin: payload.plugin_id.clone(),
                session: payload.session_id.clone(),
                generation: payload.generation,
                payload: payload.clone(),
            },
        );
        Ok(true)
    }

    /// Isolated copies of this session's surfaces; retired generations expose
    /// identity only.
    pub fn surfaces(&self) -> Vec<ExtensionSurface> {
        let (bound, generation, crashed, published, records) = {
            let state = self.state.lock().expect("hub mutex");
            (
                state.session_id.clone(),
                state.generation,
                state.crashed.clone(),
                self.publish_gate.published(),
                state.surfaces.clone(),
            )
        };
        let mut keys: Vec<&String> = records
            .iter()
            .filter(|(_, record)| record.session == bound)
            .map(|(key, _)| key)
            .collect();
        keys.sort();
        keys.into_iter()
            .filter_map(|key| records.get(key))
            .map(|record| {
                if record.generation != generation
                    || crashed.contains(&record.plugin)
                    || stale_generation(record.generation, published)
                {
                    return expired(&record.payload);
                }
                let mut payload = record.payload.clone();
                redact_surface(&mut payload);
                payload
            })
            .collect()
    }
}

fn redact_surface(payload: &mut ExtensionSurface) {
    if let Some(status) = &mut payload.status {
        status.label = redact_credentials(&status.label);
        status.detail = redact_credentials(&status.detail);
    }
    if let Some(card) = &mut payload.card {
        card.title = redact_credentials(&card.title);
        card.markdown = redact_credentials(&card.markdown);
        card.text = redact_credentials(&card.text);
    }
    if let Some(panel) = &mut payload.panel {
        panel.title = redact_credentials(&panel.title);
        panel.text = redact_credentials(&panel.text);
    }
}
