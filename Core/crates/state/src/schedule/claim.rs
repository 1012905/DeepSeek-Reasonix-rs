//! The claim, its lease transitions, and crash recovery.

use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};

use super::budget::{charge_for, Outcome, admit};
use super::error::Error;
use super::store::Store;
use super::trigger::{digest, is_slot, latest_slot, truncate_second, trigger_id};
use super::types::{MAX_RUNS, Manifest, Run, run_index, schedule_index};
use super::wire::{PauseReason, RunState, SkipReason, Status, TriggerKind};
use crate::schedule::policy::Policy;

/// Go `schedule.ReapGrace`: how long a claimed run may sit without a live lease
/// before it is presumed dead.
pub const REAP_GRACE: Duration = Duration::from_secs(2 * 60);
/// Go `schedule.RunRetention`.
pub const RUN_RETENTION_SECONDS: i64 = 90 * 24 * 60 * 60;
/// Go `schedule.ReapGrace` in whole seconds, the unit the store reads in.
const REAP_GRACE_SECONDS: i64 = 2 * 60;
/// Go `schedule.MaxSkips`: bounds skipped-slot records, which count in no budget
/// window and so must never crowd out a charged record.
pub const MAX_SKIPS: usize = 200;

impl Store {
    /// Go `Store.Claim`: records the slot as started before anything is spawned.
    /// The trigger id is unique, so of any number of concurrent or restarted
    /// claimers exactly one wins; the full per-run cap is reserved as the run's
    /// charge until `finish` or `reap` replaces it.
    pub fn claim(
        &self,
        p: &Policy,
        schedule_id: &str,
        slot: DateTime<Utc>,
    ) -> Result<Run, Error> {
        let mut refused: Option<Error> = None;
        let now = self.clock();
        let run = self.update_with(|m| {
            claim_step(m, p, schedule_id, slot, now, &mut refused)
        })?;
        match refused {
            Some(error) => Err(error),
            None => Ok(run),
        }
    }

    /// Go `Store.RecordSkip`: stores a slot that was deliberately not run, so the
    /// same slot is not reconsidered by another ticker. A one-shot has one slot,
    /// so recording it skipped spends the schedule exactly as a claim does.
    pub fn record_skip(
        &self,
        schedule_id: &str,
        slot: DateTime<Utc>,
        why: &SkipReason,
    ) -> Result<(), Error> {
        let now = self.clock();
        let slot = truncate_second(slot);
        let id = trigger_id(schedule_id, slot);
        self.update(|m| {
            let idx = schedule_index(m, schedule_id).ok_or(Error::NotFound)?;
            if run_index(m, &id).is_some() {
                return Err(Error::AlreadyClaimed);
            }
            m.runs.push(Run {
                trigger_id: id.clone(),
                schedule_id: schedule_id.to_string(),
                slot_at: slot,
                claimed_at: now,
                ended_at: now,
                state: RunState::SKIPPED.clone(),
                skip_reason: why.as_str().to_string(),
                charged: 0,
                per_run_cap: 0,
                ..Run::default()
            });
            // A one-shot has no later slot: the recorded skip spends it.
            let sc = &mut m.schedules[idx];
            if sc.trigger.kind == TriggerKind::AT && is_slot(&sc.trigger, slot) {
                sc.status = Status::EXPIRED.clone();
                sc.updated_at = now;
            }
            prune(m, now);
            Ok(())
        })
    }

    /// Go `Store.MarkRunning`: notes that the supervisor spawned the run and
    /// returns the start token. Only the token's hash is stored, so whoever holds
    /// the token is the one executor `start` will admit.
    pub fn mark_running(&self, trigger_id_: &str) -> Result<String, Error> {
        let token = new_token()?;
        self.update(|m| {
            let idx = run_index(m, trigger_id_).ok_or(Error::RunNotFound)?;
            if m.runs[idx].state != RunState::CLAIMED {
                return Err(Error::RunSettled);
            }
            m.runs[idx].state = RunState::RUNNING.clone();
            m.runs[idx].start_hash = token_hash(&token);
            Ok(())
        })?;
        Ok(token)
    }

    /// Go `Store.Start`: the one transition that lets a run's work begin. It
    /// commits with the manifest, so a crash cannot leave a run that could start
    /// twice.
    pub fn start(&self, id: &str, token: &str) -> Result<(), Error> {
        self.update(|m| {
            let idx = run_index(m, id).ok_or(Error::RunNotFound)?;
            let run = &mut m.runs[idx];
            if run.state != RunState::RUNNING {
                return Err(Error::RunSettled);
            }
            if run.started {
                return Err(Error::RunStarted);
            }
            if run.start_hash.is_empty()
                || !constant_time_eq(&run.start_hash, &token_hash(token))
            {
                return Err(Error::RunToken);
            }
            run.started = true;
            Ok(())
        })
    }

    /// Go `Store.Finish`: settles a claimed or running run, replacing the
    /// reservation with the charge, moving the schedule's lifetime spend and
    /// failure streak, and opening the circuit when a breaker trips.
    pub fn finish(&self, p: &Policy, id: &str, o: Outcome) -> Result<(), Error> {
        if !o.state.settles() {
            return Err(Error::Invalid {
                detail: format!("{} is not a settling state", o.state.as_str()),
            });
        }
        let now = self.clock();
        self.update(|m| settle(m, p, id, &o, now))
    }

    /// Go `Store.Reap`: settles every presumed-dead run as interrupted at the
    /// full per-run cap, never re-running anything. `lease_held` is called outside
    /// the transaction lock, so it may take any lock, and the commit skips a run
    /// whose state changed since the snapshot.
    pub fn reap(
        &self,
        p: &Policy,
        lease_held: &dyn Fn(&Run) -> bool,
    ) -> Result<Vec<String>, Error> {
        let (manifest, _) = self.snapshot()?;
        let now = self.clock();
        let dead: Vec<(String, RunState)> = manifest
            .runs
            .iter()
            .filter(|r| should_reap(r, lease_held(r), now))
            .map(|r| (r.trigger_id.clone(), r.state.clone()))
            .collect();
        if dead.is_empty() {
            return Ok(Vec::new());
        }
        let mut reaped: Vec<String> = Vec::new();
        let commit = self.update(|m| {
            for (id, seen) in &dead {
                let Some(idx) = run_index(m, id) else {
                    continue;
                };
                if &m.runs[idx].state != seen {
                    continue;
                }
                settle(m, p, id, &unclean(RunState::INTERRUPTED), now)?;
                reaped.push(id.clone());
            }
            Ok(())
        });
        commit.map(|()| reaped)
    }
}

/// Go's `settle` for a run the supervisor never finished reporting.
fn unclean(state: RunState) -> Outcome {
    Outcome {
        state,
        observed: 0,
        clean: false,
    }
}

/// One claim attempt against a fresh read; `refused` carries a state change that
/// commits even though no run was claimed.
fn claim_step(
    m: &mut Manifest,
    p: &Policy,
    schedule_id: &str,
    slot: DateTime<Utc>,
    now: DateTime<Utc>,
    refused: &mut Option<Error>,
) -> Result<Run, Error> {
    let idx = schedule_index(m, schedule_id).ok_or(Error::NotFound)?;
    let slot = truncate_second(slot);
    let id = trigger_id(schedule_id, slot);
    if run_index(m, &id).is_some() {
        return Err(Error::AlreadyClaimed);
    }
    if !is_slot(&m.schedules[idx].trigger, slot) {
        return Err(Error::NotDue { detail: None });
    }
    if slot > now {
        return Err(Error::NotDue {
            detail: Some("slot is in the future".to_string()),
        });
    }
    let latest = latest_slot(&m.schedules[idx].trigger, now);
    if latest != Some(slot) {
        return Err(Error::SlotStale);
    }
    {
        let sc = &m.schedules[idx];
        if sc.confirmed.by != super::wire::CONFIRMED_BY_HUMAN
            || sc.confirmed.digest != digest(sc)
        {
            return Err(Error::DigestMismatch);
        }
    }
    let snapshot = m.schedules[idx].clone();
    if let Err(error) = admit(p, m, &snapshot, now) {
        if matches!(error, Error::Expired) && m.schedules[idx].status == Status::ACTIVE {
            m.schedules[idx].status = Status::EXPIRED.clone();
            m.schedules[idx].updated_at = now;
            *refused = Some(error);
            return Ok(Run::default());
        }
        return Err(error);
    }
    let reserve = m.schedules[idx].budget.per_run_tokens;
    let run = Run {
        trigger_id: id,
        schedule_id: schedule_id.to_string(),
        slot_at: slot,
        claimed_at: now,
        state: RunState::CLAIMED.clone(),
        charged: reserve,
        per_run_cap: reserve,
        ..Run::default()
    };
    m.runs.push(run.clone());
    if m.schedules[idx].trigger.kind == TriggerKind::AT {
        m.schedules[idx].status = Status::EXPIRED.clone();
        m.schedules[idx].updated_at = now;
    }
    prune(m, now);
    Ok(run)
}

/// Go `schedule.settle`.
fn settle(
    m: &mut Manifest,
    p: &Policy,
    id: &str,
    o: &Outcome,
    now: DateTime<Utc>,
) -> Result<(), Error> {
    let idx = run_index(m, id).ok_or(Error::RunNotFound)?;
    if !m.runs[idx].in_flight() {
        return Err(Error::RunSettled);
    }
    m.runs[idx].state = o.state.clone();
    m.runs[idx].ended_at = now;
    m.runs[idx].observed = o.observed.max(0);
    m.runs[idx].charged = charge_for(m.runs[idx].per_run_cap, o);
    let charged = m.runs[idx].charged;
    let sched_id = m.runs[idx].schedule_id.clone();
    let Some(sidx) = schedule_index(m, &sched_id) else {
        return Ok(());
    };
    let sc = &mut m.schedules[sidx];
    sc.spent_lifetime_tokens += charged;
    sc.updated_at = now;
    if o.state == RunState::SUCCEEDED {
        sc.consecutive_failures = 0;
    } else if o.state == RunState::FAILED
        || o.state == RunState::INTERRUPTED
        || o.state == RunState::BUDGET_STOPPED
    {
        sc.consecutive_failures += 1;
    }
    if sc.status != Status::ACTIVE {
        return Ok(());
    }
    if sc.spent_lifetime_tokens + sc.budget.per_run_tokens > sc.budget.lifetime_tokens {
        sc.status = Status::CIRCUIT_OPEN.clone();
        sc.paused_reason = PauseReason::LIFETIME.clone();
    } else if sc.consecutive_failures >= p.max_consecutive_fails {
        sc.status = Status::CIRCUIT_OPEN.clone();
        sc.paused_reason = PauseReason::FAILURES.clone();
    }
    Ok(())
}

/// Go `schedule.ShouldReap`: an in-flight run whose session lease is not held and
/// which is older than the grace is presumed dead. A held lease means the run is
/// alive, whatever its age, and a negative age (the clock moved back) leaves the
/// lease as the only evidence, so a run is never pinned in flight forever.
pub fn should_reap(r: &Run, lease_held: bool, now: DateTime<Utc>) -> bool {
    if !r.in_flight() || lease_held {
        return false;
    }
    let age = now - r.claimed_at;
    age >= ChronoDuration::from_std(REAP_GRACE).unwrap_or(ChronoDuration::seconds(120))
        || age < ChronoDuration::zero()
}

/// Go `schedule.prune`: drops settled records past retention, the oldest skips
/// beyond the skip bound, and, over the run cap, the oldest settled records
/// already outside the weekly window. A charged record inside the window survives.
pub(super) fn prune(m: &mut Manifest, now: DateTime<Utc>) {
    let floor = now - ChronoDuration::seconds(RUN_RETENTION_SECONDS);
    m.runs.retain(|r| r.in_flight() || r.claimed_at >= floor);
    let mut skips = m.runs.iter().filter(|r| r.state == RunState::SKIPPED).count();
    if skips > MAX_SKIPS {
        m.runs.retain(|r| {
            if r.state != RunState::SKIPPED || skips <= MAX_SKIPS {
                return true;
            }
            skips -= 1;
            false
        });
    }
    let window_start = now - ChronoDuration::seconds(super::budget::WEEK_SECONDS);
    while m.runs.len() > MAX_RUNS {
        let Some(idx) = m
            .runs
            .iter()
            .position(|r| !r.in_flight() && r.claimed_at < window_start)
        else {
            return;
        };
        m.runs.remove(idx);
    }
}

/// Go `schedule.newToken`.
fn new_token() -> Result<String, Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::NoRandom)?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub(super) fn token_hash(token: &str) -> String {
    super::trigger::hex_sha256(token.as_bytes())
}

/// Go's `subtle.ConstantTimeCompare`, so a stored hash is never matched by a
/// length- or prefix-short-circuiting comparison.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let (x, y) = (a.as_bytes(), b.as_bytes());
    if x.len() != y.len() {
        return false;
    }
    let mut diff = 0u8;
    for (l, r) in x.iter().zip(y) {
        diff |= l ^ r;
    }
    diff == 0
}
