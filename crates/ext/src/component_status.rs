//! Component status (contract §18.25's diagnostic row): one lifecycle
//! component as doctor and the UI read it, not as the kernel decides with it.

use crate::effectscope::EffectReceipt;
use crate::runtime::ComponentState;
use crate::runtimeplan::RuntimePlan;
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

/// The JSON-friendly projection of a plan, without the live graph pointer the
/// diagnostic surface must not hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimePlanView {
    pub from_generation: u64,
    pub to_generation: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reloaded: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<String>,
    pub prefix_changed: bool,
    pub provider_changed: bool,
}

/// Projects a plan for diagnostics APIs. A absent plan leaves the whole view
/// out of the document.
pub fn plan_view(plan: Option<&RuntimePlan>) -> Option<RuntimePlanView> {
    let plan = plan?;
    Some(RuntimePlanView {
        from_generation: plan.from_generation,
        to_generation: plan.to_generation,
        added: plan.added.clone(),
        removed: plan.removed.clone(),
        reloaded: plan.reloaded.clone(),
        unchanged: plan.unchanged.clone(),
        prefix_changed: plan.prefix_changed,
        provider_changed: plan.provider_changed,
    })
}

/// The host-facing runtime component status document for `/doctor` and UI
/// diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatus {
    pub published_generation: u64,
    pub components: Vec<ComponentStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<RuntimePlanView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<EffectReceipt>,
}

impl RuntimeStatus {
    /// Builds the document from the state list and receipts already collected;
    /// the registry remains the only writer of component states.
    pub fn new(
        published_generation: u64,
        components: Vec<ComponentStatus>,
        plan: Option<RuntimePlanView>,
        receipts: Vec<EffectReceipt>,
    ) -> Self {
        Self {
            published_generation,
            components,
            plan,
            receipts,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effectscope::EffectClass;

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

    #[test]
    fn the_optional_component_fields_render_only_when_set() {
        let mut status = ComponentStatus::inactive("plugin/acme", 4);
        status.epoch = "reasonix|plugin/acme|1.0.0|sha256:p".into();
        status.error = "spawn failed".into();
        status.diagnostics = vec!["waiting for readiness".into()];
        let json = serde_json::to_string(&status).unwrap();
        assert!(
            json.contains("\"epoch\":\"reasonix|plugin/acme|1.0.0|sha256:p\""),
            "{json}"
        );
        assert!(json.contains("\"error\":\"spawn failed\""), "{json}");
        assert!(
            json.contains("\"diagnostics\":[\"waiting for readiness\"]"),
            "{json}"
        );
    }

    #[test]
    fn a_minimum_status_document_omits_plan_and_receipts() {
        let status = RuntimeStatus::new(7, Vec::new(), None, Vec::new());
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            "{\"publishedGeneration\":7,\"components\":[]}"
        );
    }

    #[test]
    fn a_status_document_carries_the_plan_view_and_receipts_when_present() {
        let plan = RuntimePlan {
            from_generation: 1,
            to_generation: 2,
            added: vec!["plugin/mcp".into()],
            prefix_changed: true,
            provider_changed: false,
            ..Default::default()
        };
        let receipt = EffectReceipt {
            id: "drain-timeout-1".into(),
            owner: String::new(),
            generation: 1,
            component: String::new(),
            class: EffectClass::Irreversible,
            started_at: "2026-12-01T00:00:00.000000000Z".into(),
            completed_at: String::new(),
            compensation_status: "not_applicable".into(),
            error: "extension: generation 1 drain timed out".into(),
        };
        let status = RuntimeStatus::new(2, Vec::new(), plan_view(Some(&plan)), vec![receipt]);
        let json = serde_json::to_string(&status).unwrap();
        assert!(json.contains("\"plan\":{"), "{json}");
        assert!(json.contains("\"fromGeneration\":1"), "{json}");
        assert!(json.contains("\"toGeneration\":2"), "{json}");
        assert!(json.contains("\"added\":[\"plugin/mcp\"]"), "{json}");
        assert!(json.contains("\"prefixChanged\":true"), "{json}");
        assert!(json.contains("\"providerChanged\":false"), "{json}");
        assert!(json.contains("\"receipts\":["), "{json}");
        assert!(!json.contains("\"cacheChanged\""), "{json}");
    }

    #[test]
    fn an_empty_plan_view_drops_its_list_fields_but_keeps_the_flags() {
        let view = plan_view(Some(&RuntimePlan {
            from_generation: 3,
            to_generation: 4,
            prefix_changed: false,
            provider_changed: true,
            ..Default::default()
        }))
        .expect("a plan projects to a view");
        assert_eq!(
            serde_json::to_string(&view).unwrap(),
            "{\"fromGeneration\":3,\"toGeneration\":4,\"prefixChanged\":false,\"providerChanged\":true}"
        );
        assert!(plan_view(None).is_none());
    }
}
