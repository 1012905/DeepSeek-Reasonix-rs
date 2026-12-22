//! The machine-wide scheduled-runs surface (Go `internal/session/control/
//! schedules.go`). Every frontend that shows or edits schedules goes through
//! it, so floors, defaults and the confirmation are enforced once and never
//! by a frontend.
//!
//! The store arrives opened: opening it means reading the user's state root,
//! which lives in `reasonix-config` and may not be reached from this crate
//! (ADR-0001). The trusted-project list, the open project's recorded trust,
//! and the model pin are likewise injected through [`BoardFacts`] and the
//! agent's `UserModels` seam.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};

use reasonix_agent::schedule::{Draft, DraftError, UserModels, facts_for};
use reasonix_state::schedule::{CreateRequest, Error as StoreError, Policy, Store};

use super::confirm::confirm_token;
use super::views::{
    ScheduleBoard, ScheduleCurrent, ScheduleDraft, ScheduleFolder, SchedulePolicyView,
    SchedulePreview, ScheduleResultView, ScheduleRunView, ScheduleView, schedule_result_view,
    schedule_run_view, schedule_view, to_draft,
};

/// The configuration-shaped facts Go reads off the controller. An owner of
/// paths and grants supplies them; this crate never resolves a root itself.
pub trait BoardFacts: Send + Sync {
    /// Go `Controller.WorkspaceRoot()`: the open project, empty when none.
    fn workspace_root(&self) -> String;

    /// The remembered-project list file (Go `config.MemoryUserDir()` plus the
    /// workspacelist name); `None` when the state root is unknown.
    fn workspace_list_path(&self) -> Option<PathBuf>;

    /// Go `grants.Trust(p) == WorkspaceTrusted`.
    fn is_folder_trusted(&self, path: &str) -> bool;

    /// Go `Controller.WorkspaceTrust()`: the recorded answer for the open
    /// project — empty when undecided.
    fn workspace_trust(&self) -> String;

    /// Go `control.TrustableFolder`: whether the board may offer the decision
    /// for this folder at all.
    fn trustable_folder(&self, path: &str) -> bool;
}

/// What the board can answer beyond the store's own refusals. Identity is the
/// variant, never the message; [`wire_code`](Self::wire_code) carries the
/// dotted spelling Go's mount projects.
#[derive(Debug)]
pub enum ScheduleError {
    /// The draft never became a request (Go `scheduler.ErrDraft*`).
    Draft(DraftError),
    /// Go `control.ErrScheduleConfirmMismatch`.
    ConfirmMismatch,
    /// The store refused or failed (Go `schedule.Err*`).
    Store(StoreError),
}

impl std::fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScheduleError::Draft(err) => write!(f, "{err}"),
            ScheduleError::ConfirmMismatch => {
                f.write_str("schedule: the confirmation does not match the preview")
            }
            ScheduleError::Store(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ScheduleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ScheduleError::Draft(err) => Some(err),
            ScheduleError::Store(err) => Some(err),
            ScheduleError::ConfirmMismatch => None,
        }
    }
}

impl From<DraftError> for ScheduleError {
    fn from(err: DraftError) -> Self {
        ScheduleError::Draft(err)
    }
}

impl From<StoreError> for ScheduleError {
    fn from(err: StoreError) -> Self {
        ScheduleError::Store(err)
    }
}

impl ScheduleError {
    /// The dotted code Go's mount gives this refusal
    /// (`internal/frontend/serve/schedules.go refuseSchedule`).
    pub fn wire_code(&self) -> &'static str {
        match self {
            ScheduleError::Draft(err) => err.wire_code(),
            ScheduleError::ConfirmMismatch => "schedule.digest_mismatch",
            ScheduleError::Store(StoreError::NotFound | StoreError::ResultNotFound) => {
                "schedule.not_found"
            }
            ScheduleError::Store(StoreError::IntervalBelowFloor { .. }) => {
                "schedule.interval_too_short"
            }
            ScheduleError::Store(StoreError::TooMany { .. }) => "schedule.limit_reached",
            ScheduleError::Store(StoreError::SchemaReadonly) => "schedule.schema_readonly",
            ScheduleError::Store(StoreError::NotActive { .. } | StoreError::Expired) => {
                "schedule.not_active"
            }
            ScheduleError::Store(StoreError::Invalid { .. }) => "schedule.invalid",
            ScheduleError::Store(_) => "schedule.save_failed",
        }
    }
}

/// The board: one store, one resolved policy, and the injected facts.
pub struct Schedules {
    store: Store,
    policy: Policy,
    host: Arc<dyn BoardFacts>,
    models: Arc<dyn UserModels>,
    now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

impl Schedules {
    /// A board over an opened store. The clock is the wall clock until a
    /// [`with_clock`](Self::with_clock) view says otherwise.
    pub fn new(
        store: Store,
        policy: Policy,
        host: Arc<dyn BoardFacts>,
        models: Arc<dyn UserModels>,
    ) -> Self {
        Self {
            store,
            policy,
            host,
            models,
            now: Arc::new(Utc::now),
        }
    }

    /// A view of the same board reading time from `now` (Go `Store.WithClock`
    /// plus the preview clock, so a test sees one instant everywhere).
    pub fn with_clock(mut self, now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>) -> Self {
        self.now = now;
        self
    }

    /// Go `Controller.scheduleFolders`: the trusted projects a draft is
    /// matched against.
    pub fn folders(&self) -> Vec<String> {
        let current = self.host.workspace_root();
        let list = self
            .host
            .workspace_list_path()
            .unwrap_or_else(|| PathBuf::from(""));
        reasonix_agent::folders::folders(&list, &current, |path| self.host.is_folder_trusted(path))
    }

    /// Go `Controller.Schedules`.
    pub fn board(&self) -> Result<ScheduleBoard, ScheduleError> {
        let (manifest, _readonly) = self.store.snapshot()?;
        let folders: Vec<ScheduleFolder> = self
            .folders()
            .into_iter()
            .map(|path| ScheduleFolder {
                name: base_name(&path),
                path,
            })
            .collect();
        let current = self.current_view(&folders);
        let runs: Vec<ScheduleRunView> = manifest
            .runs
            .iter()
            .rev()
            .take(20)
            .map(schedule_run_view)
            .collect();
        Ok(ScheduleBoard {
            paused_all: manifest.paused_all,
            paused_reason: manifest.paused_reason.as_str().to_string(),
            schedules: manifest.schedules.iter().map(schedule_view).collect(),
            runs,
            policy: SchedulePolicyView {
                min_interval_minutes: self.policy.min_interval_minutes,
                max_schedules: self.policy.max_schedules,
                global_tokens_day: self.policy.global_tokens_day,
                expiry_days: self.policy.expiry_days,
            },
            folders,
            current,
        })
    }

    /// Go `Controller.PreviewSchedule`.
    pub fn preview(&self, draft: &ScheduleDraft) -> Result<SchedulePreview, ScheduleError> {
        let req = self.request(draft)?;
        let facts = facts_for(&req, &self.policy, self.clock());
        let confirm = confirm_token(&req, &facts, self.policy.expiry_days);
        Ok(SchedulePreview {
            first_run_unix: facts.first_run.timestamp(),
            workspace: facts.folder,
            model: model_text(&req),
            prompt: facts.prompt,
            per_run_tokens: facts.budget.per_run_tokens,
            per_run_steps: facts.budget.per_run_steps,
            per_run_wall_sec: facts.budget.per_run_wall_sec,
            per_day_max: facts.per_day_max,
            lifetime_tokens: facts.lifetime,
            expires_at_unix: facts.expires_at.timestamp(),
            confirm,
        })
    }

    /// Go `Controller.CreateSchedule`: what is stored is exactly what the
    /// person was shown, so a creation without its own preview's token is
    /// refused before anything is written.
    pub fn create(
        &self,
        draft: &ScheduleDraft,
        confirm: &str,
    ) -> Result<ScheduleView, ScheduleError> {
        let req = self.request(draft)?;
        let facts = facts_for(&req, &self.policy, self.clock());
        if confirm.is_empty() || confirm != confirm_token(&req, &facts, self.policy.expiry_days) {
            return Err(ScheduleError::ConfirmMismatch);
        }
        let created = self.store.create(&self.policy, req)?;
        Ok(schedule_view(&created))
    }

    /// Go `Controller.PauseSchedule`.
    pub fn pause(&self, id: &str) -> Result<(), ScheduleError> {
        Ok(self.store.pause(id)?)
    }

    /// Go `Controller.ResumeSchedule`.
    pub fn resume(&self, id: &str) -> Result<(), ScheduleError> {
        Ok(self.store.resume(id)?)
    }

    /// Go `Controller.RenewSchedule`.
    pub fn renew(&self, id: &str) -> Result<(), ScheduleError> {
        Ok(self.store.renew(&self.policy, id)?)
    }

    /// Go `Controller.DeleteSchedule`.
    pub fn delete(&self, id: &str) -> Result<(), ScheduleError> {
        Ok(self.store.delete(id)?)
    }

    /// Go `Controller.SetSchedulesPaused`: the machine-wide gate.
    pub fn set_paused_all(&self, paused: bool) -> Result<(), ScheduleError> {
        Ok(self.store.set_paused_all(paused)?)
    }

    /// Go `Controller.ScheduleResult`.
    pub fn result(&self, trigger_id: &str) -> Result<ScheduleResultView, ScheduleError> {
        Ok(schedule_result_view(&self.store.get_result(trigger_id)?))
    }

    fn clock(&self) -> DateTime<Utc> {
        (self.now)()
    }

    fn request(&self, draft: &ScheduleDraft) -> Result<CreateRequest, ScheduleError> {
        let draft: Draft = to_draft(draft);
        Ok(draft.request(&self.folders(), self.models.as_ref())?)
    }
}

/// Go `Controller.scheduleCurrentView`.
impl Schedules {
    fn current_view(&self, trusted: &[ScheduleFolder]) -> Option<ScheduleCurrent> {
        let root = self.host.workspace_root();
        if root.is_empty() || trusted.iter().any(|f| f.path == root) {
            return None;
        }
        Some(ScheduleCurrent {
            name: base_name(&root),
            trust: self.host.workspace_trust(),
            trustable: self.host.trustable_folder(&root),
            path: root,
        })
    }
}

/// Go's `s.Model.Provider + "/" + s.Model.Model` rendering.
fn model_text(req: &CreateRequest) -> String {
    format!("{}/{}", req.model.provider, req.model.model)
}

/// Go `filepath.Base` for the spellings a folder list carries.
fn base_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}
