//! What a person typed or picked, before the host normalises it (Go
//! `runtime/scheduler/draft.go`).

use std::path::Path;

use chrono::{DateTime, TimeZone, Utc};

use reasonix_state::schedule::{CONFIRMED_BY_HUMAN, CreateRequest, Target, Trigger, TriggerKind};

use super::facts::{UserModels, pin_model};

/// Go `time.Time{}`: the unset spelling of a one-shot time.
fn zero_at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(1, 1, 1, 0, 0, 0)
        .single()
        .expect("the Go zero time is representable")
}

/// Draft is what a person typed or picked, before the host normalises it: the
/// one shape every frontend builds a schedule from. Exactly one of
/// `every_sec` and `at` is set.
#[derive(Debug, Clone)]
pub struct Draft {
    pub label: String,
    pub every_sec: i64,
    pub at: DateTime<Utc>,
    pub workspace: String,
    pub prompt: String,
    /// A provider/model reference; empty is the user's default model.
    pub model: String,
}

// chrono's `DateTime<Utc>::default()` is the wall clock; Go's zero time is the
// unset spelling, and only that keeps `at` out of the marshalled trigger.
impl Default for Draft {
    fn default() -> Self {
        Self {
            label: String::new(),
            every_sec: 0,
            at: zero_at(),
            workspace: String::new(),
            prompt: String::new(),
            model: String::new(),
        }
    }
}

/// Typed reasons a draft cannot become a request; a frontend maps them by
/// identity and never by wording (Go `draft.go` `var` block).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftError {
    /// Go `ErrDraftTrigger`.
    Trigger,
    /// Go `ErrDraftWorkspace`: the matched folder is no longer a directory.
    Workspace { folder: String },
    /// Go `ErrDraftFolderUnknown`: not one of the trusted projects.
    FolderUnknown,
    /// Go `ErrDraftModel`, carrying the producer's reason.
    Model { reason: String },
}

impl std::fmt::Display for DraftError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DraftError::Trigger => {
                f.write_str("schedule draft: give exactly one of an interval and a time")
            }
            DraftError::Workspace { folder } => {
                write!(f, "schedule draft: the folder does not exist: {folder:?}")
            }
            DraftError::FolderUnknown => {
                f.write_str("schedule draft: the folder is not a trusted project")
            }
            DraftError::Model { reason } => {
                write!(f, "schedule draft: the model is not configured: {reason}")
            }
        }
    }
}

impl std::error::Error for DraftError {}

impl DraftError {
    /// The dotted code Go's serve mount gives this refusal
    /// (`internal/frontend/serve/schedules.go refuseSchedule`).
    pub fn wire_code(&self) -> &'static str {
        match self {
            DraftError::Trigger => "schedule.bad_trigger",
            DraftError::Workspace { .. } => "schedule.no_folder",
            DraftError::FolderUnknown => "schedule.workspace_unknown",
            DraftError::Model { .. } => "schedule.model_unconfigured",
        }
    }
}

impl Draft {
    /// Normalises the draft into the store's request (Go `Draft.Request`).
    /// The folder is resolved from the trusted `folders` entry, not from the
    /// draft, so it is never followed or opened as text. The model is pinned
    /// through the injected user configuration, and the request is marked as a
    /// human's: a frontend only calls this for one.
    pub fn request(
        &self,
        folders: &[String],
        models: &dyn UserModels,
    ) -> Result<CreateRequest, DraftError> {
        let mut req = CreateRequest {
            label: self.label.trim().to_string(),
            prompt: self.prompt.trim().to_string(),
            confirmed_by: CONFIRMED_BY_HUMAN.to_string(),
            ..CreateRequest::default()
        };
        if (self.every_sec > 0) == (self.at != zero_at()) {
            return Err(DraftError::Trigger);
        }
        if self.every_sec > 0 {
            req.trigger = Trigger {
                kind: TriggerKind::EVERY,
                every_sec: self.every_sec,
                at: zero_at(),
                anchor: zero_at(),
            };
        } else {
            req.trigger = Trigger {
                kind: TriggerKind::AT,
                every_sec: 0,
                at: self.at,
                anchor: zero_at(),
            };
        }
        let ws = crate::folders::match_folder(folders, &self.workspace)
            .ok_or(DraftError::FolderUnknown)?;
        let abs = resolve_existing(&ws).ok_or_else(|| DraftError::Workspace { folder: ws })?;
        req.target = Target {
            workspace: abs.clone(),
        };
        req.model =
            pin_model(&self.model, &abs, models).map_err(|reason| DraftError::Model { reason })?;
        Ok(req)
    }
}

/// Go's `filepath.Abs` plus the link resolution that follows it: the folder is
/// canonicalised only to prove it is still a directory, and a resolution that
/// fails leaves the list's own spelling standing.
fn resolve_existing(path: &str) -> Option<String> {
    let resolved = std::fs::canonicalize(Path::new(path))
        .map(|real| strip_verbatim(&real).to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string());
    std::fs::metadata(&resolved)
        .map(|meta| meta.is_dir())
        .unwrap_or(false)
        .then_some(resolved)
}

/// Windows' `\\?\` device prefix is an artifact of the Win32 call, not part of
/// the path a person reads.
#[cfg(windows)]
pub(crate) fn strip_verbatim(path: &Path) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return std::path::PathBuf::from(rest);
    }
    path.to_path_buf()
}

#[cfg(not(windows))]
pub(crate) fn strip_verbatim(path: &Path) -> std::path::PathBuf {
    path.to_path_buf()
}
