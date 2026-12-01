//! Component status (contract §18.25's diagnostic row): one lifecycle
//! component as doctor and the UI read it, not as the kernel decides with it.

use crate::runtime::ComponentState;
use serde::Serialize;

/// The diagnostic view of one component. `epoch` is the dependency identity the
/// state was reached under, and stays out of the document until a plan producer
/// names one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentStatus {
    pub id: String,
    pub state: ComponentState,
    pub generation: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub epoch: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
    pub updated_at: String,
}

impl ComponentStatus {
    /// An inactive component as of `generation`.
    pub fn inactive(id: impl Into<String>, generation: u64) -> Self {
        Self {
            id: id.into(),
            state: ComponentState::Inactive,
            generation,
            epoch: String::new(),
            error: String::new(),
            diagnostics: Vec::new(),
            updated_at: crate::effectscope::now_rfc3339(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_document_carries_the_states_a_reader_switches_on_and_drops_the_rest() {
        let status = ComponentStatus::inactive("plugin/acme", 4);
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            format!(
                "{{\"id\":\"plugin/acme\",\"state\":\"Inactive\",\"generation\":4,\"updatedAt\":\"{}\"}}",
                status.updated_at
            )
        );
    }
}
