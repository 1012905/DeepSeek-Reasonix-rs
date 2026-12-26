//! The restore preview, and the plans held between preview and apply: Go's
//! `internal/ext/configbackup/plan.go`, plus the decision half of `apply.go`.
//!
//! The writers are not here. An apply hands the chosen items back to the mount,
//! which owns the hook store, the plugin install flow and the preset catalog.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::backup::consent::consent_for;
use crate::backup::describe::{describe, details};
use crate::backup::items::{HookConfig, HookData, SkillData, canonical};
use crate::backup::paths::PathRef;
use crate::backup::snapshot::{BackupError, Category, Item, Omission, Snapshot, item_id, kind, ts};
use crate::provider::ProviderEntry;

/// Item status against this machine (plan.go:19-25).
pub mod status {
    pub const NEW: &str = "new";
    pub const CHANGED: &str = "changed";
    pub const SAME: &str = "same";
    /// A plugin: it comes back through the plugin install flow, not a write.
    pub const INSTALL: &str = "install";
}

/// Go `planTTL` (plan.go:74): how long one preview backs one apply.
pub const PLAN_TTL: Duration = Duration::from_secs(15 * 60);
/// Go `maxHeldPlan` (plan.go:75): how many decrypted snapshots the process keeps.
pub const MAX_HELD_PLANS: usize = 4;

/// Go `PlanItem` (plan.go:40): one row of the restore preview.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanItem {
    pub id: String,
    pub category: Category,
    pub kind: String,
    pub name: String,
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub consent: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub previous: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathRef>,
    #[serde(skip_serializing_if = "is_false")]
    pub cross_platform: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub files: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub content: String,
    /// Go `Recommended` (plan.go:54): the default tick — a change that is safe to
    /// take as-is.
    pub recommended: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// Go `Plan` (plan.go:59): the preview of one decrypted backup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Plan {
    #[serde(rename = "planId")]
    pub id: String,
    #[serde(with = "ts")]
    pub created_at: chrono::DateTime<chrono::FixedOffset>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app_version: String,
    pub platform: String,
    pub same_platform: bool,
    pub categories: Vec<Category>,
    pub items: Vec<PlanItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<Omission>,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            id: String::new(),
            created_at: crate::backup::snapshot::epoch(),
            app_version: String::new(),
            platform: String::new(),
            same_platform: false,
            categories: Vec::new(),
            items: Vec::new(),
            omitted: Vec::new(),
        }
    }
}

/// Go `localState` (plan.go:163): this machine's view of the same items. The
/// collector that fills it is `reasonix-ext`'s and the agent-preset catalog is
/// `reasonix-state`'s, neither of which this crate may reach, so the machine takes
/// the answer as data: `items` are what a restore would find already here,
/// `credentials` is Go's `CredentialStored` plus `ResolveCredential(...).Value`,
/// and `imports` names the memory items whose body imports other files.
#[derive(Debug, Clone, Default)]
pub struct LocalState {
    pub items: Vec<Item>,
    pub providers: BTreeMap<String, ProviderEntry>,
    pub credentials: BTreeMap<String, String>,
    pub imports: BTreeSet<String>,
}

/// The one read the plan machine cannot make for itself: a hook's restore identity
/// is hashed from its *normalized* config (items.go:218), which the hook store in
/// `reasonix-ext` produces. The mount implements this by normalizing and calling
/// [`crate::backup::items::native_hook_name`].
pub trait HookIdentity: Send + Sync {
    fn native_name(&self, event: &str, hook: &HookConfig) -> String;
}

/// Go `restoreIdentity` (items.go:205) through that seam: only a hook that reads
/// as one is renamed, everything else is its own id.
pub fn item_identity(item: &Item, hooks: &dyn HookIdentity) -> String {
    if item.kind == kind::HOOK
        && let Some(data) = item.decode_data::<HookData>()
    {
        return item_id(kind::HOOK, &hooks.native_name(&data.event, &data.hook));
    }
    item.id.clone()
}

/// Go `executes` (plan.go:229): a kind that runs something on this machine, which
/// is what both the consent rule and the cross-platform warning key on.
pub fn executes(item_kind: &str) -> bool {
    matches!(
        item_kind,
        kind::HOOK | kind::STATUSLINE | kind::MCP | kind::AGENT_PRESET
    )
}

/// Go `ApplyRequest` (apply.go:32): the person's decision on one preview.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApplyRequest {
    pub plan_id: String,
    pub items: Vec<String>,
    pub consented: Vec<String>,
}

struct HeldPlan {
    snapshot: Arc<Snapshot>,
    expires: SystemTime,
}

/// Go `Planner` (plan.go:80): holds decrypted snapshots between preview and apply,
/// so the apply acts on exactly what was previewed and the passphrase is asked for
/// once.
pub struct Planner {
    plans: Mutex<BTreeMap<String, HeldPlan>>,
    now: Box<dyn Fn() -> SystemTime + Send + Sync>,
}

impl Default for Planner {
    fn default() -> Self {
        Self::new()
    }
}

impl Planner {
    /// Go `NewPlanner` (plan.go:92).
    pub fn new() -> Self {
        Self {
            plans: Mutex::new(BTreeMap::new()),
            now: Box::new(SystemTime::now),
        }
    }

    /// A planner whose clock the caller drives, for the hold window and eviction.
    pub fn with_clock(now: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        Self {
            plans: Mutex::new(BTreeMap::new()),
            now: Box::new(now),
        }
    }

    /// Go `Planner.Preview` (plan.go:95): compare a snapshot with this machine and
    /// hold it for [`Planner::select`].
    pub fn preview(
        &self,
        snapshot: &Snapshot,
        local: &LocalState,
        hooks: &dyn HookIdentity,
    ) -> Plan {
        let id = new_plan_id();
        let same = same_platform(&snapshot.platform);
        let held: BTreeMap<String, Item> = local
            .items
            .iter()
            .map(|item| (item_identity(item, hooks), item.clone()))
            .collect();
        let items = snapshot
            .items
            .iter()
            .map(|item| plan_item(item, snapshot, local, &held, same, hooks))
            .collect();
        let plan = Plan {
            id: id.clone(),
            created_at: snapshot.created_at,
            app_version: snapshot.app_version.clone(),
            platform: snapshot.platform.clone(),
            same_platform: same,
            categories: snapshot.categories.clone(),
            items,
            omitted: snapshot.omitted.clone(),
        };
        self.hold(&id, snapshot);
        plan
    }

    /// Go `Planner.hold` (plan.go:115): drop what has expired, then make room by
    /// evicting the oldest held preview.
    fn hold(&self, id: &str, snapshot: &Snapshot) {
        let mut plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
        let now = (self.now)();
        plans.retain(|_, held| now <= held.expires);
        while plans.len() >= MAX_HELD_PLANS {
            let oldest = plans
                .iter()
                .min_by_key(|(_, held)| held.expires)
                .map(|(id, _)| id.clone());
            match oldest {
                Some(oldest) => {
                    plans.remove(&oldest);
                }
                None => break,
            }
        }
        plans.insert(
            id.to_owned(),
            HeldPlan {
                snapshot: Arc::new(snapshot.clone()),
                expires: now + PLAN_TTL,
            },
        );
    }

    /// Go `Planner.peek` (apply.go:98): the held snapshot, without consuming it.
    pub fn peek(&self, id: &str) -> Result<Arc<Snapshot>, BackupError> {
        let plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
        match plans.get(id) {
            Some(held) if (self.now)() <= held.expires => Ok(Arc::clone(&held.snapshot)),
            _ => Err(BackupError::PlanExpired),
        }
    }

    /// Go `Planner.take` (plan.go:138): remove a plan, because one preview backs
    /// one apply and a replayed request cannot write the same items twice.
    pub fn take(&self, id: &str) -> Result<Arc<Snapshot>, BackupError> {
        let mut plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
        let held = plans.remove(id);
        match held {
            Some(held) if (self.now)() <= held.expires => Ok(held.snapshot),
            _ => Err(BackupError::PlanExpired),
        }
    }

    /// Go `Planner.Apply` (apply.go:62) up to its last step: resolve the selected
    /// ids against the held snapshot and refuse the whole request, keeping the
    /// preview, when a selected item needs consent that was not given. The chosen
    /// items are what the mount writes.
    pub fn select(
        &self,
        request: &ApplyRequest,
        local: &LocalState,
    ) -> Result<(Arc<Snapshot>, Vec<Item>), BackupError> {
        let snapshot = self.peek(&request.plan_id)?;
        let by_id: BTreeMap<&str, &Item> = snapshot
            .items
            .iter()
            .map(|item| (item.id.as_str(), item))
            .collect();
        let mut chosen: Vec<Item> = Vec::with_capacity(request.items.len());
        for id in &request.items {
            let Some(item) = by_id.get(id.as_str()) else {
                return Err(BackupError::UnknownItem(id.clone()));
            };
            chosen.push((*item).clone());
        }
        let mut unconsented: Vec<String> = Vec::new();
        for item in &chosen {
            if consent_for(item, &snapshot, local).is_some()
                && !request.consented.contains(&item.id)
            {
                unconsented.push(item.id.clone());
            }
        }
        if !unconsented.is_empty() {
            return Err(BackupError::ConsentRequired(unconsented));
        }
        let snapshot = self.take(&request.plan_id)?;
        Ok((snapshot, chosen))
    }

    /// How many previews are held right now, counting none of the expired ones.
    pub fn held(&self) -> usize {
        let plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
        let now = (self.now)();
        plans.values().filter(|held| now <= held.expires).count()
    }
}

/// Go `planItem` (plan.go:188): one row of the preview, decided against this
/// machine as it is now.
fn plan_item(
    item: &Item,
    snapshot: &Snapshot,
    local: &LocalState,
    held: &BTreeMap<String, Item>,
    same: bool,
    hooks: &dyn HookIdentity,
) -> PlanItem {
    let (summary, paths) = describe(item);
    let (lines, content) = details(item);
    let mut row = PlanItem {
        id: item.id.clone(),
        category: item.category.clone(),
        kind: item.kind.clone(),
        name: item.name.clone(),
        summary,
        paths,
        details: lines,
        content,
        ..PlanItem::default()
    };
    if item.kind == kind::SKILL
        && let Some(skill) = item.decode_data::<SkillData>()
    {
        row.files = skill.files.len();
    }
    let have = held.get(&item_identity(item, hooks));
    let state = if item.kind == kind::PLUGIN {
        if have.is_some() {
            status::SAME
        } else {
            status::INSTALL
        }
    } else if let Some(have) = have {
        if item.kind == kind::HOOK
            || canonical(have.data.as_deref()) == canonical(item.data.as_deref())
        {
            status::SAME
        } else {
            row.previous = describe(have).0;
            status::CHANGED
        }
    } else {
        status::NEW
    };
    row.status = state.to_owned();
    row.consent = consent_for(item, snapshot, local)
        .unwrap_or_default()
        .to_owned();
    row.cross_platform = !same && executes(&item.kind);
    let missing = row.paths.iter().any(|path| !path.exists);
    row.recommended =
        row.status != status::SAME && row.consent.is_empty() && !missing && !row.cross_platform;
    row
}

/// Go `newPlanID` (plan.go:149): sixteen random bytes, hex. An entropy failure is
/// fatal here exactly as in Go, and there is nothing to fall back to: the id is
/// what makes one preview back one apply.
fn new_plan_id() -> String {
    let mut raw = [0u8; 16];
    if getrandom::fill(&mut raw).is_err() {
        panic!("configbackup: no entropy for a plan id");
    }
    raw.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Go `samePlatform` (plan.go:157): the GOOS half of the recorded platform, against
/// this build's, in the GOOS spelling a Go-written archive carries rather than the
/// `std::env::consts::OS` one.
pub fn same_platform(platform: &str) -> bool {
    let goos = platform.split('/').next().unwrap_or_default();
    let here = reasonix_platform::probe::os_name(std::env::consts::OS, std::env::consts::ARCH);
    goos == here.split('/').next().unwrap_or_default()
}
