//! The adjudication journal: a durable record of the barriers a turn entered
//! (Go: `internal/session/control/adjudication.go`,
//! docs/contracts/session-format.md §20.3).
//!
//! A barrier is a historical fact: this turn stopped and waited on a person.
//! Nothing about current state can re-derive it once the waiting process
//! dies, so it is written before anyone can be asked, and never rewritten.
//! `interrupted` is derived — an open record with no live owner — and never
//! written.

use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use reasonix_agent::approval::{AskBarriers, BarrierEnd};
use reasonix_agent::sink::Sink;
use reasonix_contract::event::Kind;
use reasonix_contract::eventwire::ask::AskQuestion;
use reasonix_contract::eventwire::event::Event;
use reasonix_state::sessionstore::eventlog::record::{CreatedAt, deserialize_created_at};
use reasonix_state::store::naming::session_adjudication;

/// The dispositions written to the journal.
pub const BARRIER_OPEN: &str = "open";
pub const BARRIER_RESOLVED: &str = "resolved";
pub const BARRIER_CANCELLED: &str = "cancelled";
pub const BARRIER_TIMED_OUT: &str = "timed_out";
/// Ends a barrier no live waiter can: a later turn carried its context and
/// took the work over.
pub const BARRIER_SUPERSEDED: &str = "superseded";

/// One line of the journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarrierRecord {
    pub barrier: String,
    pub kind: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub successor: String,
    #[serde(default, deserialize_with = "deserialize_created_at")]
    pub at: CreatedAt,
}

/// One barrier's whole story, folded from the journal: it was opened, and
/// either it ended or it did not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdjudicationEntry {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub disposition: String,
    /// The turn that took the barrier over, empty otherwise.
    #[serde(
        rename = "supersededBy",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub superseded_by: String,
    #[serde(
        rename = "openedAt",
        default,
        deserialize_with = "deserialize_created_at"
    )]
    pub opened_at: CreatedAt,
    #[serde(
        rename = "endedAt",
        default,
        deserialize_with = "deserialize_created_at"
    )]
    pub ended_at: CreatedAt,
}

impl AdjudicationEntry {
    /// Whether nothing has ended this barrier yet.
    pub fn open(&self) -> bool {
        self.disposition.is_empty()
    }
}

/// A barrier this process found open and did not open itself. It is not a
/// decision: no owner is waiting on an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InterruptedAdjudication {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

/// Records a barrier before it can be observed. The write is returned, not
/// logged: the alternative is asking a person a question the host has no
/// record of owing.
pub fn open_barrier(
    session_path: &Path,
    id: &str,
    kind: &str,
    summary: &str,
) -> Result<(), std::io::Error> {
    append_barrier(
        session_path,
        &BarrierRecord {
            barrier: id.to_string(),
            kind: kind.to_string(),
            status: BARRIER_OPEN.to_string(),
            summary: summary.to_string(),
            successor: String::new(),
            at: CreatedAt::now(),
        },
    )
}

/// Records how a barrier ended. A best-effort write: the answer already
/// reached its owner, and refusing it here would strand a live turn.
pub fn close_barrier(session_path: &Path, id: &str, status: &str) {
    let _ = append_barrier(
        session_path,
        &BarrierRecord {
            barrier: id.to_string(),
            kind: String::new(),
            status: status.to_string(),
            summary: String::new(),
            successor: String::new(),
            at: CreatedAt::now(),
        },
    );
}

/// Records that a later turn took the barrier over.
pub fn supersede_barrier(session_path: &Path, id: &str, successor: &str) {
    let _ = append_barrier(
        session_path,
        &BarrierRecord {
            barrier: id.to_string(),
            kind: String::new(),
            status: BARRIER_SUPERSEDED.to_string(),
            summary: String::new(),
            successor: successor.to_string(),
            at: CreatedAt::now(),
        },
    );
}

/// Appends one line to the journal and makes it durable before the question
/// becomes observable.
fn append_barrier(session_path: &Path, record: &BarrierRecord) -> Result<(), std::io::Error> {
    let path = session_adjudication(session_path);
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    let mut line = reasonix_contract::gojson::marshal(record)
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    line.push('\n');
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    let mut file = options.open(&path)?;
    file.write_all(line.as_bytes())?;
    // Durable before observable: a crash between this write and the prompt is
    // the case the record exists for.
    file.sync_all()
}

/// Folds the journal in the order barriers were opened. Only an open record
/// starts an entry, so a terminal one alone invents no history; the first
/// terminal wins, so a duplicate cannot restate a settled barrier; an
/// unreadable line is skipped, because a torn tail is what a crash leaves.
pub fn adjudication_history(session_path: &Path) -> Vec<AdjudicationEntry> {
    let path = session_adjudication(session_path);
    if path.as_os_str().is_empty() {
        return Vec::new();
    }
    let data = match std::fs::read(&path) {
        Ok(data) => data,
        Err(_) => return Vec::new(),
    };
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out: Vec<AdjudicationEntry> = Vec::new();
    for line in data.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let record: BarrierRecord = match serde_json::from_slice(line) {
            Ok(record) => record,
            Err(_) => continue,
        };
        if record.barrier.is_empty() {
            continue;
        }
        let seen = index.get(&record.barrier).copied();
        if record.status == BARRIER_OPEN {
            if seen.is_some() {
                continue;
            }
            index.insert(record.barrier.clone(), out.len());
            out.push(AdjudicationEntry {
                id: record.barrier,
                kind: record.kind,
                summary: record.summary,
                disposition: String::new(),
                superseded_by: String::new(),
                opened_at: record.at,
                ended_at: CreatedAt::zero(),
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
        out[at].disposition = record.status;
        out[at].ended_at = record.at;
        out[at].superseded_by = record.successor;
    }
    out
}

/// The barriers this session recorded and never closed, with no live owner
/// left: durable evidence of the wait, with no continuation behind it.
pub fn interrupted_adjudications(
    session_path: &Path,
    live: &BTreeSet<String>,
) -> Vec<InterruptedAdjudication> {
    adjudication_history(session_path)
        .into_iter()
        .filter(|entry| entry.open() && !live.contains(&entry.id))
        .map(|entry| InterruptedAdjudication {
            id: entry.id,
            kind: entry.kind,
            summary: entry.summary,
        })
        .collect()
}

/// The barriers a turn took over and did not finish. The successor is read
/// off the in-flight marker on disk, so this answers the same way in the
/// process that wrote the edge and in one that found it after a crash.
pub fn inherited_by_running_turn(
    session_path: &Path,
    running_turn_id: &str,
) -> Vec<InterruptedAdjudication> {
    if running_turn_id.is_empty() {
        return Vec::new();
    }
    adjudication_history(session_path)
        .into_iter()
        .filter(|entry| {
            entry.disposition == BARRIER_SUPERSEDED && entry.superseded_by == running_turn_id
        })
        .map(|entry| InterruptedAdjudication {
            id: entry.id,
            kind: entry.kind,
            summary: entry.summary,
        })
        .collect()
}

/// Records the handover of every interrupted barrier to the successor turn.
pub fn inherit_interruptions(
    session_path: &Path,
    successor: &str,
    live: &BTreeSet<String>,
) -> usize {
    if successor.is_empty() {
        return 0;
    }
    let inherited = interrupted_adjudications(session_path, live);
    for item in &inherited {
        supersede_barrier(session_path, &item.id, successor);
    }
    inherited.len()
}

/// Splits the journal the way a reader needs it: what the user still has to
/// be told about, and what already ended. Active is derived, not stored — a
/// barrier with a live owner is a question being asked, not an interruption.
pub fn adjudications(
    session_path: &Path,
    live: &BTreeSet<String>,
) -> (Vec<AdjudicationEntry>, Vec<AdjudicationEntry>) {
    let mut active = Vec::new();
    let mut history = Vec::new();
    for entry in adjudication_history(session_path) {
        if !entry.open() {
            history.push(entry);
        } else if !live.contains(&entry.id) {
            active.push(entry);
        }
    }
    (active, history)
}

/// Describes the question well enough for a later process to say what was
/// being asked, without carrying anything it would need to resume it.
pub fn barrier_summary(questions: &[(String, String)]) -> String {
    let parts: Vec<String> = questions
        .iter()
        .map(|(prompt, header)| {
            let prompt = prompt.trim();
            if !prompt.is_empty() {
                return prompt.to_string();
            }
            header.trim().to_string()
        })
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(" / ")
}

/// What the host owes the next request about the barriers a dead run was
/// waiting on. The block states provenance, not a continuation.
pub fn interrupted_adjudication_context(
    session_path: &Path,
    live: &BTreeSet<String>,
    running_turn_id: &str,
) -> Option<String> {
    let mut interrupted = interrupted_adjudications(session_path, live);
    interrupted.extend(inherited_by_running_turn(session_path, running_turn_id));
    if interrupted.is_empty() {
        return None;
    }
    let mut block = String::new();
    block.push_str("<interrupted-adjudication>\n");
    block.push_str("A previous run stopped and waited for a person, and that run is gone.\n");
    for item in &interrupted {
        block.push('\n');
        block.push_str("- ");
        block.push_str(&item.kind);
        if !item.summary.is_empty() {
            block.push_str(": ");
            block.push_str(&item.summary);
        }
    }
    block.push_str(
        "\n\nThe suspended response cannot be resumed, and nothing it deferred was executed. ",
    );
    block.push_str("Treat this as context for what the user may refer to, not as a question to ");
    block.push_str(
        "answer or work to continue: any action still wanted has to be proposed again.\n",
    );
    block.push_str("</interrupted-adjudication>");
    Some(block)
}

/// The controller-side fold (Go `Controller.openBarrier`/`closeBarrier`): the
/// journal append and the payload-free invalidation travel together, so a
/// caller cannot record one half and forget the event. The invalidation is
/// emitted even when the append failed — clients re-read the list, so one
/// authority answers all of them (Go adjudication.go:73-97).
pub struct BarrierLog {
    session_path: Arc<Mutex<String>>,
    sink: Arc<dyn Sink>,
}

impl BarrierLog {
    pub fn new(session_path: Arc<Mutex<String>>, sink: Arc<dyn Sink>) -> Arc<Self> {
        Arc::new(Self { session_path, sink })
    }

    fn note_changed(&self) {
        self.sink.emit(Event {
            kind: Kind::AdjudicationsChanged.wire_name().to_owned(),
            ..Default::default()
        });
    }
}

fn disposition(end: BarrierEnd) -> &'static str {
    match end {
        BarrierEnd::Resolved => BARRIER_RESOLVED,
        BarrierEnd::Cancelled => BARRIER_CANCELLED,
        BarrierEnd::TimedOut => BARRIER_TIMED_OUT,
    }
}

impl AskBarriers for BarrierLog {
    fn opened(
        &self,
        id: &str,
        kind: &str,
        questions: &[AskQuestion],
    ) -> Result<(), std::io::Error> {
        let path = self.session_path.lock().expect("path lock").clone();
        let pairs: Vec<(String, String)> = questions
            .iter()
            .map(|q| (q.prompt.clone(), q.header.clone()))
            .collect();
        let result = open_barrier(Path::new(&path), id, kind, &barrier_summary(&pairs));
        self.note_changed();
        result
    }

    fn closed(&self, id: &str, end: BarrierEnd) {
        let path = self.session_path.lock().expect("path lock").clone();
        close_barrier(Path::new(&path), id, disposition(end));
        self.note_changed();
    }
}

#[cfg(test)]
mod tests;
