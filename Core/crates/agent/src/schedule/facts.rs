//! The model pin and the facts a person confirms before a schedule exists
//! (Go `runtime/scheduler/facts.go`).

use std::time::Duration;

use chrono::{DateTime, Utc};

use reasonix_state::schedule::{Budget, CreateRequest, Model, Policy, Trigger, TriggerKind};

/// The user-scope answers Go's `PinModel` reads out of the configuration
/// layer: a repository cannot change which model, or whose key, a confirmed
/// run uses, so only the user's own file answers these (ADR-0001 injection).
pub trait UserModels: Send + Sync {
    /// Go `cfg.DefaultModel` for this workspace's user scope.
    fn default_reference(&self, workspace: &str) -> Result<String, String>;

    /// Go `cfg.ResolveModel(reference)`: `Ok(None)` is a name nobody declared.
    fn resolve_reference(&self, workspace: &str, reference: &str) -> Result<Option<Model>, String>;
}

/// Fixes the model a schedule will use from the user's own configuration.
/// An empty ref is the user's default model (Go `PinModel`).
pub fn pin_model(
    reference: &str,
    workspace: &str,
    models: &dyn UserModels,
) -> Result<Model, String> {
    let reference = if reference.is_empty() {
        models.default_reference(workspace)?
    } else {
        reference.to_string()
    };
    match models.resolve_reference(workspace, &reference)? {
        Some(model) => Ok(model),
        None => Err(format!("model {reference:?} is not a configured model")),
    }
}

/// What a person confirms before a schedule exists: when it first runs, where
/// it works, which model, and the most it can spend, in the policy's own
/// numbers. Every frontend shows these and none computes them itself
/// (Go `scheduler.Facts`).
#[derive(Debug, Clone)]
pub struct Facts {
    pub trigger: Trigger,
    pub first_run: DateTime<Utc>,
    pub folder: String,
    pub model: Model,
    pub prompt: String,
    pub budget: Budget,
    pub per_day_max: i64,
    pub lifetime: i64,
    /// When it ends on its own unless a person renews it.
    pub expires_at: DateTime<Utc>,
}

/// Computes the confirmation facts for a request under a policy, at the
/// injected instant `now` (Go `FactsFor`).
pub fn facts_for(req: &CreateRequest, p: &Policy, now: DateTime<Utc>) -> Facts {
    let budget = req.budget.clone().unwrap_or_else(|| p.default_budget());
    let expiry = chrono::Duration::from_std(p.expiry()).unwrap_or_else(|_| {
        chrono::Duration::from_std(Duration::from_secs(30 * 24 * 60 * 60))
            .expect("30 days is in range")
    });
    let mut first_run = now;
    if req.trigger.kind == TriggerKind::EVERY {
        first_run = now + chrono::Duration::seconds(req.trigger.every_sec);
    } else if req.trigger.kind == TriggerKind::AT {
        first_run = req.trigger.at;
    }
    Facts {
        trigger: req.trigger.clone(),
        first_run,
        folder: req.target.workspace.clone(),
        model: req.model.clone(),
        prompt: req.prompt.clone(),
        per_day_max: (budget.per_run_tokens * budget.max_runs_per_day).min(p.global_tokens_day),
        lifetime: budget.lifetime_tokens,
        expires_at: now + expiry,
        budget,
    }
}
