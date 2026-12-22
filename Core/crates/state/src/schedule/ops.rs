//! Creation and the person-driven state operations over the manifest.

use chrono::{DateTime, Duration as ChronoDuration, Utc};

use super::error::Error;
use super::store::Store;
use super::trigger::{digest, is_absolute, truncate_second, validate};
use super::types::{Budget, Grant, Model, Schedule, Target, Trigger};
use super::wire::{CONFIRMED_BY_HUMAN, PauseReason, Status, TriggerKind, zero_time};
use crate::schedule::policy::Policy;
use crate::schedule::types::{MAX_LABEL_RUNES, MAX_PROMPT_BYTES, schedule_index};

/// Go `schedule.CreateRequest`: a person's confirmed intent. `tool_ceiling` and
/// `allow_read_only_bash` are the host's limits, supplied by the caller because
/// this package knows no tool registry.
#[derive(Debug, Clone, Default)]
pub struct CreateRequest {
    pub label: String,
    pub trigger: Trigger,
    pub target: Target,
    pub prompt: String,
    pub model: Model,
    pub grant: Grant,
    pub budget: Option<Budget>,
    pub confirmed_by: String,
    pub confirmed_via: String,
    pub tool_ceiling: Vec<String>,
    pub allow_read_only_bash: bool,
}

impl Store {
    /// Go `Store.Create`: validates the request against the policy and stores a
    /// new active schedule. Only a human-frontend confirmation is accepted, and
    /// the model field is stored as given, so the caller pins it from user-level
    /// configuration.
    pub fn create(&self, p: &Policy, req: CreateRequest) -> Result<Schedule, Error> {
        let now = self.clock();
        self.update_with(|m| {
            if req.confirmed_by != CONFIRMED_BY_HUMAN {
                return Err(Error::NotHuman);
            }
            if m.schedules.len() as i64 >= p.max_schedules {
                return Err(Error::TooMany {
                    limit: p.max_schedules,
                });
            }
            let schedule = build(p, &req, now)?;
            m.schedules.push(schedule.clone());
            Ok(schedule)
        })
    }

    /// Go `Store.Pause`: stops a schedule from being claimed until a person resumes it.
    pub fn pause(&self, id: &str) -> Result<(), Error> {
        self.set_status(id, |sc| {
            if sc.status != Status::ACTIVE {
                return Err(Error::NotActive {
                    status: sc.status.clone(),
                });
            }
            sc.status = Status::PAUSED.clone();
            sc.paused_reason = PauseReason::USER.clone();
            Ok(())
        })
    }

    /// Go `Store.Resume`: reopens a paused or circuit-open schedule and clears its
    /// failure streak. It never resets lifetime spend, so a schedule whose next run
    /// no longer fits its lifetime budget is refused and stays as it is.
    pub fn resume(&self, id: &str) -> Result<(), Error> {
        self.set_status(id, |sc| {
            if sc.status != Status::PAUSED && sc.status != Status::CIRCUIT_OPEN {
                return Err(Error::NotActive {
                    status: sc.status.clone(),
                });
            }
            if sc.spent_lifetime_tokens + sc.budget.per_run_tokens > sc.budget.lifetime_tokens {
                return Err(Error::LifetimeSpent);
            }
            sc.status = Status::ACTIVE.clone();
            sc.paused_reason = PauseReason::default();
            sc.consecutive_failures = 0;
            Ok(())
        })
    }

    /// Go `Store.Renew`: extends expiry from now by the policy lifetime. A one-shot
    /// that already fired cannot be renewed into firing again.
    pub fn renew(&self, p: &Policy, id: &str) -> Result<(), Error> {
        let now = self.clock();
        let expiry = chrono::Duration::from_std(p.expiry())
            .unwrap_or_else(|_| ChronoDuration::seconds(30 * 24 * 60 * 60));
        self.set_status(id, |sc| {
            if sc.trigger.kind == TriggerKind::AT && sc.status == Status::EXPIRED {
                return Err(Error::NotActive {
                    status: sc.status.clone(),
                });
            }
            sc.expires_at = now + expiry;
            if sc.status == Status::EXPIRED {
                sc.status = Status::ACTIVE.clone();
            }
            Ok(())
        })
    }

    /// Go `Store.Delete`: removes a schedule; its run records stay for the windows
    /// they count in.
    pub fn delete(&self, id: &str) -> Result<(), Error> {
        self.update(|m| {
            let idx = schedule_index(m, id).ok_or(Error::NotFound)?;
            m.schedules.remove(idx);
            Ok(())
        })
    }

    /// Go `Store.SetPausedAll`: flips the global switch. Resuming clears a corruption
    /// pause too, which is the person's acknowledgement of the quarantine.
    pub fn set_paused_all(&self, paused: bool) -> Result<(), Error> {
        self.update(|m| {
            m.paused_all = paused;
            m.paused_reason = if paused {
                PauseReason::USER.clone()
            } else {
                PauseReason::default()
            };
            Ok(())
        })
    }

    fn set_status(
        &self,
        id: &str,
        fn_: impl FnOnce(&mut Schedule) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let now = self.clock();
        self.update(|m| {
            let idx = schedule_index(m, id).ok_or(Error::NotFound)?;
            fn_(&mut m.schedules[idx])?;
            m.schedules[idx].updated_at = now;
            Ok(())
        })
    }
}

/// Go `Store.build`.
fn build(p: &Policy, req: &CreateRequest, now: DateTime<Utc>) -> Result<Schedule, Error> {
    let mut tr = req.trigger.clone();
    tr.at = truncate_second(tr.at);
    tr.anchor = truncate_second(tr.anchor);
    validate(&tr, p, now)?;
    if tr.kind == TriggerKind::EVERY {
        tr.anchor = now;
    } else {
        tr.anchor = zero_time();
    }
    let budget = req.budget.clone().unwrap_or_else(|| p.default_budget());
    p.fits(&budget)?;
    check_content(req)?;
    let grant = check_grant(req)?;
    let expiry = chrono::Duration::from_std(p.expiry())
        .unwrap_or_else(|_| ChronoDuration::seconds(30 * 24 * 60 * 60));
    let mut sc = Schedule {
        id: new_id()?,
        label: req.label.clone(),
        trigger: tr,
        target: req.target.clone(),
        prompt: req.prompt.clone(),
        model: req.model.clone(),
        grant,
        budget,
        status: Status::ACTIVE.clone(),
        created_at: now,
        updated_at: now,
        expires_at: now + expiry,
        ..Schedule::default()
    };
    sc.confirmed.by = CONFIRMED_BY_HUMAN.to_string();
    sc.confirmed.at = now;
    sc.confirmed.via = req.confirmed_via.clone();
    sc.confirmed.digest = digest(&sc);
    Ok(sc)
}

/// Go `schedule.checkContent`.
fn check_content(req: &CreateRequest) -> Result<(), Error> {
    if req.prompt.trim().is_empty() || req.prompt.len() > MAX_PROMPT_BYTES {
        return Err(Error::Invalid {
            detail: format!("prompt must be 1..{MAX_PROMPT_BYTES} bytes"),
        });
    }
    if req.label.chars().count() > MAX_LABEL_RUNES {
        return Err(Error::Invalid {
            detail: format!("label exceeds {MAX_LABEL_RUNES} runes"),
        });
    }
    if req.target.workspace.is_empty() || !is_absolute(&req.target.workspace) {
        return Err(Error::Invalid {
            detail: "target workspace must be an absolute path".to_string(),
        });
    }
    if req.model.provider.is_empty() || req.model.model.is_empty() {
        return Err(Error::Invalid {
            detail: "model must be pinned".to_string(),
        });
    }
    Ok(())
}

/// Go `schedule.checkGrant`.
fn check_grant(req: &CreateRequest) -> Result<Grant, Error> {
    let mut tools: Vec<String> = req.grant.tools.clone();
    tools.sort();
    tools.dedup();
    for t in &tools {
        if !req.tool_ceiling.iter().any(|c| c == t) {
            return Err(Error::GrantExceedsCeil {
                detail: t.clone(),
            });
        }
    }
    if req.grant.read_only_bash && !req.allow_read_only_bash {
        return Err(Error::GrantExceedsCeil {
            detail: "read-only bash is not available on this host".to_string(),
        });
    }
    let mut read_roots = req.grant.read_roots.clone();
    if read_roots.is_empty() {
        read_roots.push(req.target.workspace.clone());
    }
    for r in &read_roots {
        if !is_absolute(r) {
            return Err(Error::Invalid {
                detail: "read root must be an absolute path".to_string(),
            });
        }
    }
    Ok(Grant {
        tools,
        read_only_bash: req.grant.read_only_bash,
        read_roots,
    })
}

/// Go `schedule.newID`.
fn new_id() -> Result<String, Error> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|_| Error::NoRandom)?;
    let mut hex = String::with_capacity(16);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok(format!("sch_{hex}"))
}
