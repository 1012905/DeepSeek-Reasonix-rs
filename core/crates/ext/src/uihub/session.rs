//! Session access binding (contract §17.3).
//!
//! The plugin ID comes from the connection the call arrived on, never from the
//! call's own params.

use super::{Binding, Hub, UIHandler};
use crate::dispatch::ClientError;
use crate::error::{ErrorReason, ProtocolFault};
use crate::session::{
    PromptSubmitParams, PromptSubmitResult, SessionReadParams, SessionReadResult,
};
use crate::ui::{UIPublishParams, UIPublishResult, UIRequestParams, UIRequestResult};

/// What the host does for an extension's session calls.
pub trait SessionAccess: Send + Sync {
    /// Answers one redacted, bounded session read.
    fn read_session(
        &self,
        plugin: &str,
        params: SessionReadParams,
    ) -> Result<SessionReadResult, ClientError>;
    /// Queues one prompt labelled as the extension's own words.
    fn submit_prompt(
        &self,
        plugin: &str,
        params: PromptSubmitParams,
    ) -> Result<PromptSubmitResult, ClientError>;
}

impl Hub {
    /// Rejects a call from a plugin that is not bound or whose sidecar died.
    pub(super) fn live(&self, plugin: &str) -> Result<(), ProtocolFault> {
        let state = self.state.lock().expect("hub mutex");
        if !state.known.contains(plugin) {
            return Err(super::unknown_client(plugin));
        }
        if state.crashed.contains(plugin) {
            return Err(super::crashed_client(plugin));
        }
        Ok(())
    }
}

impl Binding {
    /// Serves one `host/session/read` through the hub's session seam.
    pub fn read_session(
        &self,
        params: SessionReadParams,
    ) -> Result<SessionReadResult, ProtocolFault> {
        self.hub.live(self.plugin_id())?;
        let session = self.hub.session.clone().ok_or_else(session_unavailable)?;
        session
            .read_session(self.plugin_id(), params)
            .map_err(|err| ProtocolFault::new(ErrorReason::Internal, err.to_string()))
    }

    /// Serves one `host/prompt/submit` through the hub's session seam.
    pub fn submit_prompt(
        &self,
        params: PromptSubmitParams,
    ) -> Result<PromptSubmitResult, ProtocolFault> {
        self.hub.live(self.plugin_id())?;
        let session = self.hub.session.clone().ok_or_else(session_unavailable)?;
        session
            .submit_prompt(self.plugin_id(), params)
            .map_err(|err| ProtocolFault::new(ErrorReason::Internal, err.to_string()))
    }
}

fn session_unavailable() -> ProtocolFault {
    ProtocolFault::new(
        ErrorReason::UnknownMethod,
        "extension session access is not available on this host",
    )
}

impl UIHandler for Hub {
    fn publish(&self, _params: UIPublishParams) -> Result<UIPublishResult, ProtocolFault> {
        Err(super::unknown_client(""))
    }

    fn request(&self, _params: UIRequestParams) -> Result<UIRequestResult, ProtocolFault> {
        Err(super::unknown_client(""))
    }
}
