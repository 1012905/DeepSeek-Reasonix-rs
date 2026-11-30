//! The execution journal: append-only records of delegated executions and the
//! fold that turns them into entries (Go: `internal/state/execjournal`).

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::sessionstore::eventlog::record::{CreatedAt, deserialize_created_at};
use crate::store::naming::session_execution;

/// Statuses. Interrupted is absent on purpose: it is derived from an open
/// entry with no live owner, never written by the process that died.
pub const STATUS_OPEN: &str = "open";
pub const STATUS_QUEUED: &str = "queued";
pub const STATUS_STARTED: &str = "started";
pub const STATUS_SETTLED: &str = "settled";

/// How an execution with no live owner was cut. Both are derived, never written.
pub const INTERRUPTED_BEFORE_START: &str = "interrupted-before-start";
pub const INTERRUPTED_DURING_EXECUTION: &str = "interrupted-during-execution";

/// Dispositions an opening carries. They say what the orchestration intends to
/// do with this item, not how it ended.
pub const DISPOSITION_PENDING: &str = "pending";
pub const DISPOSITION_ADOPTED: &str = "adopted";

/// The longest journal line the fold reads (Go: the scanner's 1 MiB cap).
const MAX_RECORD_BYTES: usize = 1 << 20;

/// The identity the worker layer resolved for an item. An empty field is
/// itself the fact: that layer named nothing, so the parent's value stands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerSpec {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub effort: String,
}

/// One delegated item as its orchestration declares it, before the item is
/// allowed to run.
#[derive(Debug, Clone, Default)]
pub struct Opening {
    pub id: String,
    pub group: String,
    pub turn: String,
    pub kind: String,
    pub name: String,
    pub grant: String,
    pub disposition: String,
    pub depends_on: Vec<String>,
    pub adopted_from: String,
    pub worker: Option<WorkerSpec>,
}

/// One execution's whole story, folded from the journal: it was opened, and
/// either the orchestration let go of it or it did not.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub turn: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub grant: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub disposition: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(
        rename = "adoptedFrom",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub adopted_from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<WorkerSpec>,
    #[serde(
        rename = "openedAt",
        default,
        deserialize_with = "deserialize_created_at"
    )]
    pub opened_at: CreatedAt,
    /// The transition stamps carry no omitempty: a zero value must read as
    /// "no transition yet" rather than as an absent field.
    #[serde(
        rename = "queuedAt",
        default,
        deserialize_with = "deserialize_created_at"
    )]
    pub queued_at: CreatedAt,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cause: String,
    #[serde(
        rename = "startedAt",
        default,
        deserialize_with = "deserialize_created_at"
    )]
    pub started_at: CreatedAt,
    #[serde(
        rename = "settledAt",
        default,
        deserialize_with = "deserialize_created_at"
    )]
    pub settled_at: CreatedAt,
}

impl Entry {
    /// Whether the orchestration still held this execution when the journal
    /// was last written to.
    pub fn open(&self) -> bool {
        self.settled_at.is_zero() && self.disposition != DISPOSITION_ADOPTED
    }

    /// Whether this execution was ever granted a slot.
    pub fn started(&self) -> bool {
        !self.started_at.is_zero()
    }

    /// Whether the scheduler ever refused this execution admission.
    pub fn queued(&self) -> bool {
        !self.queued_at.is_zero()
    }

    /// How an execution with no live owner was cut. Neither answer offers a
    /// continuation; they differ in what may already have happened.
    pub fn interruption(&self) -> &'static str {
        if self.started() {
            INTERRUPTED_DURING_EXECUTION
        } else {
            INTERRUPTED_BEFORE_START
        }
    }
}

/// One line of the journal. An opening carries identity; a settling carries
/// only the id, because identity was already declared.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    execution: String,
    status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    group: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    turn: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    grant: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    disposition: String,
    #[serde(rename = "dependsOn", default, skip_serializing_if = "Vec::is_empty")]
    depends_on: Vec<String>,
    #[serde(
        rename = "adoptedFrom",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    adopted_from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worker: Option<WorkerSpec>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    cause: String,
    #[serde(default, deserialize_with = "deserialize_created_at")]
    at: CreatedAt,
}

/// What a journal write can fail with. The two adoption shapes are refused
/// before anything is written, so a refused opening leaves no record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecJournalError {
    /// An adopted opening named no source.
    AdoptedWithoutSource,
    /// A non-adopted opening named an adoption source.
    SourceWithoutAdoption(String),
    /// The journal could not be written.
    Io(String),
}

impl std::fmt::Display for ExecJournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExecJournalError::AdoptedWithoutSource => {
                f.write_str("an adopted opening must name the source whose answer it reuses")
            }
            ExecJournalError::SourceWithoutAdoption(disposition) => {
                write!(f, "a {disposition} opening cannot name an adoption source")
            }
            ExecJournalError::Io(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ExecJournalError {}

/// What this process still holds. It is process-wide because that is the
/// scope of the question it answers: two assemblies in one process are still
/// one process, and a set per assembly would let each report the other's
/// running work as interrupted.
fn live_set() -> &'static Mutex<HashSet<String>> {
    static LIVE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(HashSet::new()))
}

fn live_key(session_path: &Path, id: &str) -> String {
    format!("{}\u{0}{id}", session_path.to_string_lossy())
}

/// Records a delegation before it may run, and claims it as this process's.
/// The write is returned rather than logged: an execution that could not be
/// recorded must not start, because the record is the only thing that would
/// survive to say it ever did.
pub fn open(session_path: &Path, opening: &Opening) -> Result<(), ExecJournalError> {
    if opening.id.trim().is_empty() {
        return Ok(());
    }
    let disposition = if opening.disposition.is_empty() {
        DISPOSITION_PENDING
    } else {
        opening.disposition.as_str()
    };
    check_adoption(disposition, &opening.adopted_from)?;
    append_record(
        session_path,
        &Record {
            execution: opening.id.clone(),
            status: STATUS_OPEN.to_string(),
            group: opening.group.clone(),
            turn: opening.turn.clone(),
            kind: opening.kind.clone(),
            name: opening.name.clone(),
            grant: opening.grant.clone(),
            disposition: disposition.to_string(),
            depends_on: opening.depends_on.clone(),
            adopted_from: opening.adopted_from.clone(),
            worker: opening.worker.clone(),
            cause: String::new(),
            at: CreatedAt::now(),
        },
    )?;
    // An adopted opening is not claimed: the adopting process does not own the
    // source execution, and nothing ran that could go missing.
    if disposition != DISPOSITION_ADOPTED {
        live_set()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(live_key(session_path, &opening.id));
    }
    Ok(())
}

/// Records the scheduler's first refusal, before anything can observe the
/// item waiting. Cause is that first denial and is never rewritten.
pub fn queue(session_path: &Path, id: &str, cause: &str) -> Result<(), ExecJournalError> {
    if id.trim().is_empty() {
        return Ok(());
    }
    append_record(
        session_path,
        &Record {
            execution: id.to_string(),
            status: STATUS_QUEUED.to_string(),
            group: String::new(),
            turn: String::new(),
            kind: String::new(),
            name: String::new(),
            grant: String::new(),
            disposition: String::new(),
            depends_on: Vec::new(),
            adopted_from: String::new(),
            worker: None,
            cause: cause.to_string(),
            at: CreatedAt::now(),
        },
    )
}

/// Records that an opened execution was granted a slot, before anything can
/// observe it running and before the child can act.
pub fn start(session_path: &Path, id: &str) -> Result<(), ExecJournalError> {
    if id.trim().is_empty() {
        return Ok(());
    }
    append_record(
        session_path,
        &Record {
            execution: id.to_string(),
            status: STATUS_STARTED.to_string(),
            group: String::new(),
            turn: String::new(),
            kind: String::new(),
            name: String::new(),
            grant: String::new(),
            disposition: String::new(),
            depends_on: Vec::new(),
            adopted_from: String::new(),
            worker: None,
            cause: String::new(),
            at: CreatedAt::now(),
        },
    )
}

/// Whether this process still owns an execution the journal shows as open.
pub fn live(session_path: &Path, id: &str) -> bool {
    live_set()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .contains(&live_key(session_path, id))
}

/// Drops this process's claims on a session without settling them, which is
/// what a restart does to the process that died.
pub fn disown(session_path: &Path) {
    let prefix = format!("{}\u{0}", session_path.to_string_lossy());
    live_set()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .retain(|key| !key.starts_with(&prefix));
}

/// What this process found open and did not open itself: durable evidence
/// that a delegation was opened and never settled.
pub fn interrupted(session_path: &Path) -> Vec<Entry> {
    history(session_path)
        .into_iter()
        .filter(|entry| entry.open() && !live(session_path, &entry.id))
        .collect()
}

/// Folds the journal in the order executions were opened. Only an opening
/// starts an entry, so a settling alone invents no history; the first settling
/// wins, so a duplicate cannot reopen a closed one; an unreadable line is
/// skipped, because a torn tail is what a crash leaves.
pub fn history(session_path: &Path) -> Vec<Entry> {
    let path = session_execution(session_path);
    if path.as_os_str().is_empty() {
        return Vec::new();
    }
    let data = match std::fs::read(&path) {
        Ok(data) => data,
        Err(_) => return Vec::new(),
    };
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out: Vec<Entry> = Vec::new();
    for line in lines(&data) {
        let record: Record = match serde_json::from_slice(line) {
            Ok(record) => record,
            Err(_) => continue,
        };
        if record.execution.is_empty() {
            continue;
        }
        let seen = index.get(&record.execution).copied();
        if record.status == STATUS_OPEN {
            if seen.is_some() {
                continue;
            }
            index.insert(record.execution.clone(), out.len());
            out.push(Entry {
                id: record.execution,
                group: record.group,
                turn: record.turn,
                kind: record.kind,
                name: record.name,
                grant: record.grant,
                disposition: record.disposition,
                depends_on: record.depends_on,
                adopted_from: record.adopted_from,
                worker: record.worker,
                opened_at: record.at,
                ..Entry::default()
            });
            continue;
        }
        let at = match seen {
            Some(at) => at,
            None => continue,
        };
        if !out[at].open() {
            continue;
        }
        // Each transition is refused once the one after it has landed, and the
        // first of each wins. A status nothing here names is ignored.
        match record.status.as_str() {
            STATUS_QUEUED => {
                if !out[at].queued() && !out[at].started() {
                    out[at].queued_at = record.at;
                    out[at].cause = record.cause;
                }
            }
            STATUS_STARTED => {
                if !out[at].started() {
                    out[at].started_at = record.at;
                }
            }
            STATUS_SETTLED => {
                out[at].settled_at = record.at;
            }
            _ => {}
        }
    }
    out
}

/// Refuses the two shapes that would make one opening say two things.
fn check_adoption(disposition: &str, source: &str) -> Result<(), ExecJournalError> {
    let adopted = disposition == DISPOSITION_ADOPTED;
    let named = !source.trim().is_empty();
    match (adopted, named) {
        (true, false) => Err(ExecJournalError::AdoptedWithoutSource),
        (false, true) => Err(ExecJournalError::SourceWithoutAdoption(
            disposition.to_string(),
        )),
        _ => Ok(()),
    }
}

fn append_record(session_path: &Path, record: &Record) -> Result<(), ExecJournalError> {
    let path = session_execution(session_path);
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    let mut line = reasonix_contract::gojson::marshal(record)
        .map_err(|err| ExecJournalError::Io(err.to_string()))?;
    line.push('\n');
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    let mut file = options
        .open(&path)
        .map_err(|err| ExecJournalError::Io(err.to_string()))?;
    file.write_all(line.as_bytes())
        .map_err(|err| ExecJournalError::Io(err.to_string()))?;
    // Durable before observable: a crash between this write and the child
    // starting is the case the record exists for.
    file.sync_all()
        .map_err(|err| ExecJournalError::Io(err.to_string()))
}

/// The journal's lines, stopping at a line too long for the fold to read —
/// Go's scanner refuses the token and the scan ends there.
fn lines(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (index, byte) in data.iter().enumerate() {
        if *byte != b'\n' {
            continue;
        }
        let line = &data[start..index];
        if line.len() > MAX_RECORD_BYTES {
            return out;
        }
        out.push(line);
        start = index + 1;
    }
    if start < data.len() {
        let line = &data[start..];
        if line.len() <= MAX_RECORD_BYTES {
            out.push(line);
        }
    }
    out
}
