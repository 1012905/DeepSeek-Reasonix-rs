//! The operation-scoped question registry a remote dial stops for (Go
//! ask.go's `AskBroker`): a link-layer ask blocks the operation that raised it
//! until a person answers it over `POST /asks/{id}/answer`, the operation
//! ends, or patience elapses. Its only reader is HTTP, which is why the
//! broker lives in this crate and the dial-side prompt adapter does not
//! (assembly's `AskKeyPrompt`).
//!
//! Three identities ride every question: the kernel lifetime it belongs to
//! (`epoch`, minted at construction), the operation it is blocking, and
//! itself. The first stops an answer landing on a question a restart happened
//! to number the same; the second tells two dials apart.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Path as UrlPath, RawQuery, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use crate::refuse::{self, Reason, refuse_response};
use crate::router::{RouterState, method_not_allowed_response, query_value, write_json};

/// Bounds a question nobody answers (Go ask.go's `askPatience`). The operation
/// is blocked while it waits, and a client that went away without cancelling
/// would otherwise hold the dial open until the process ends.
const ASK_PATIENCE: Duration = Duration::from_secs(3 * 60);

/// Slices the blocking wait so a tripped operation ends its question without a
/// second channel; the slice bounds only the stop-check latency, never the
/// answer delivery, which wakes the receive immediately.
const ASK_WAIT_SLICE: Duration = Duration::from_millis(100);

/// One question the link layer stopped for (Go ask.go's `Ask`), with the field
/// spellings the shell's `RemoteAsk` reads.
#[derive(Debug, Clone, Serialize)]
pub struct Ask {
    pub epoch: String,
    #[serde(rename = "operationId")]
    pub operation_id: String,
    #[serde(rename = "askId")]
    pub id: String,
    pub kind: String,
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(rename = "keyType", skip_serializing_if = "Option::is_none")]
    pub key_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(rename = "identityFile", skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
}

/// What a person said (Go ask.go's `AskAnswer`). `text` is the secret where
/// one was asked for, and empty everywhere else.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskAnswer {
    #[serde(default)]
    pub ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// The fields the asking operation supplies (Go's `Ask` minus the three
/// identities the broker mints itself).
#[derive(Debug, Clone)]
pub struct AskQuestion {
    pub kind: String,
    pub host: String,
    pub address: Option<String>,
    pub key_type: Option<String>,
    pub fingerprint: Option<String>,
    pub identity_file: Option<String>,
}

/// The tripwire for the operation that asked (Go's `ctx.Done` arm): whoever
/// runs the dial trips it when the request goes away, and the question
/// settles as cancelled rather than outliving the operation.
#[derive(Clone)]
pub struct AskStop(Arc<AtomicBool>);

impl AskStop {
    pub fn arm() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub fn trip(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn tripped(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Why an ask returned without an answer (Go's `ctx.Err` and the
/// nobody-answered error, plus the CSPRNG failure Go panics on): each names a
/// different thing for the caller that parked a dial to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskFailure {
    /// The operation that asked ended before anyone answered.
    Cancelled,
    /// Nobody answered within the patience.
    Expired { kind: String },
    /// The question could not be named: the CSPRNG failed.
    Unnamed,
}

impl fmt::Display for AskFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("the operation that asked has ended"),
            Self::Expired { kind } => write!(f, "nobody answered the {kind} question in time"),
            Self::Unnamed => f.write_str("the question could not be named"),
        }
    }
}

/// Why an answer was refused (Go ask.go's four errors): a cancelled operation
/// is gone, a resolved one already has its answer, and a stale epoch means
/// this reply was meant for a kernel that is no longer running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnswerRefusal {
    NotFound,
    StaleEpoch,
    Cancelled,
    AlreadyResolved,
}

impl AnswerRefusal {
    fn status(&self) -> StatusCode {
        match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::StaleEpoch | Self::Cancelled | Self::AlreadyResolved => StatusCode::CONFLICT,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            Self::NotFound => refuse::ASK_NOT_FOUND,
            Self::StaleEpoch => refuse::ASK_STALE_EPOCH,
            Self::Cancelled => refuse::ASK_CANCELLED,
            Self::AlreadyResolved => refuse::ASK_ALREADY_RESOLVED,
        }
    }

    fn message(&self) -> String {
        match self {
            Self::NotFound => "no question by that name is open".to_owned(),
            Self::StaleEpoch => "that answer belongs to an earlier run of this kernel".to_owned(),
            Self::Cancelled => "the operation that asked has ended".to_owned(),
            Self::AlreadyResolved => "that question already has a different answer".to_owned(),
        }
    }
}

/// What a question became, kept after the fact so a retry can be told from a
/// second opinion (Go ask.go's `settled`). There are never many, and they last
/// one launch.
#[derive(Debug, Clone)]
enum Settled {
    Cancelled,
    Answered(AskAnswer),
}

struct Live {
    ask: Ask,
    reply: mpsc::SyncSender<AskAnswer>,
}

#[derive(Default)]
struct BrokerTable {
    open: HashMap<String, Live>,
    past: HashMap<String, Settled>,
}

/// The wake-up a client gets when a question opens (Go's `notify func(Ask)`).
type AskNotify = Arc<dyn Fn(&Ask) + Send + Sync>;

/// The questions this launch is blocked on (Go ask.go's `AskBroker`). It is
/// the one place they exist: a shell may be told about one, but it never owns
/// one.
pub struct RemoteAskBroker {
    epoch: String,
    notify: Option<AskNotify>,
    table: Mutex<BrokerTable>,
}

impl fmt::Debug for RemoteAskBroker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteAskBroker")
            .field("epoch", &self.epoch)
            .finish_non_exhaustive()
    }
}

impl RemoteAskBroker {
    /// Mints the epoch this kernel lifetime answers under. Fallible: a CSPRNG
    /// failure is the caller's to answer, never a panic in library code.
    pub fn new() -> Result<Self, getrandom::Error> {
        Ok(Self {
            epoch: new_ask_id("epoch")?,
            notify: None,
            table: Mutex::new(BrokerTable::default()),
        })
    }

    /// The wake-up for a client that would otherwise only find out by asking
    /// (Go's `notify`): a convenience over the snapshot, never the record.
    pub fn with_notify(mut self, notify: AskNotify) -> Self {
        self.notify = Some(notify);
        self
    }

    /// The kernel lifetime these questions belong to.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// Raises a question and blocks until it is answered, the operation ends,
    /// or patience runs out. The last two settle it as cancelled, so a reply
    /// that arrives afterwards is told what became of it rather than dropped.
    /// An operation nobody named still gets a question that can be found —
    /// just not by a caller narrowing to its own (Go's `newAskID("op")` arm).
    pub fn ask(
        &self,
        operation_id: &str,
        question: AskQuestion,
        stop: &AskStop,
    ) -> Result<AskAnswer, AskFailure> {
        let id = new_ask_id("ask").map_err(|_| AskFailure::Unnamed)?;
        let operation_id = if operation_id.is_empty() {
            new_ask_id("op").map_err(|_| AskFailure::Unnamed)?
        } else {
            operation_id.to_owned()
        };
        let ask = Ask {
            epoch: self.epoch.clone(),
            operation_id,
            id: id.clone(),
            kind: question.kind,
            host: question.host,
            address: question.address,
            key_type: question.key_type,
            fingerprint: question.fingerprint,
            identity_file: question.identity_file,
            created_at: chrono::Utc::now().to_rfc3339(),
        };
        let (reply, rx) = mpsc::sync_channel(1);
        {
            let mut table = self.held();
            table.open.insert(
                id.clone(),
                Live {
                    ask: ask.clone(),
                    reply,
                },
            );
        }
        if let Some(notify) = &self.notify {
            notify(&ask);
        }
        let deadline = Instant::now() + ASK_PATIENCE;
        loop {
            if stop.tripped() {
                self.cancel(&id);
                return Err(AskFailure::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                self.cancel(&id);
                return Err(AskFailure::Expired {
                    kind: ask.kind.clone(),
                });
            }
            match rx.recv_timeout((deadline - now).min(ASK_WAIT_SLICE)) {
                Ok(answer) => return Ok(answer),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // The answerer dropped the sender with the ask open: the
                    // broker is gone. Settling as cancelled is the honest
                    // answer, never a leak.
                    self.cancel(&id);
                    return Err(AskFailure::Cancelled);
                }
            }
        }
    }

    /// What is open right now, narrowed to one operation when asked (Go's
    /// `Pending`). A caller polling its own dial must not be shown another's
    /// question.
    pub fn pending(&self, operation_id: &str) -> Vec<Ask> {
        let table = self.held();
        let mut out: Vec<Ask> = table
            .open
            .values()
            .filter(|held| operation_id.is_empty() || held.ask.operation_id == operation_id)
            .map(|held| held.ask.clone())
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Settles a question (Go's `Answer`). Repeating the same answer succeeds:
    /// a POST whose response was lost has to be safe to send again, and the
    /// client cannot know whether the first one landed. A different answer to
    /// a settled question is a second opinion, and is refused.
    pub fn answer(
        &self,
        epoch: &str,
        operation_id: &str,
        ask_id: &str,
        answer: AskAnswer,
    ) -> Result<(), AnswerRefusal> {
        if !epoch.is_empty() && epoch != self.epoch {
            return Err(AnswerRefusal::StaleEpoch);
        }
        let mut table = self.held();
        let misdirected = matches!(
            table.open.get(ask_id),
            Some(live) if !operation_id.is_empty() && live.ask.operation_id != operation_id
        );
        if misdirected {
            return Err(AnswerRefusal::NotFound);
        }
        let live = table.open.remove(ask_id);
        if let Some(live) = live {
            table
                .past
                .insert(ask_id.to_owned(), Settled::Answered(answer.clone()));
            drop(table);
            // A dropped receiver means the asker already timed out; the
            // settlement is what the client's retry reads.
            let _ = live.reply.send(answer);
            return Ok(());
        }
        let settled = table.past.get(ask_id).cloned();
        drop(table);
        match settled {
            None => Err(AnswerRefusal::NotFound),
            Some(Settled::Cancelled) => Err(AnswerRefusal::Cancelled),
            Some(Settled::Answered(past)) if past != answer => Err(AnswerRefusal::AlreadyResolved),
            Some(_) => Ok(()),
        }
    }

    /// Ends a question without an answer: the operation went away or patience
    /// ran out, and a late reply must be told that (Go's `cancel`).
    fn cancel(&self, id: &str) {
        let mut table = self.held();
        if table.open.remove(id).is_none() {
            return;
        }
        table.past.insert(id.to_owned(), Settled::Cancelled);
    }

    fn held(&self) -> std::sync::MutexGuard<'_, BrokerTable> {
        self.table
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Go ask.go's `newAskID`: 16 random bytes, hex, under a prefix. Fallible: a
/// predictable id here would let a late answer land on a question it was not
/// meant for, and a CSPRNG failure is the caller's to answer.
fn new_ask_id(prefix: &str) -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)?;
    let mut hex = String::with_capacity(32);
    for byte in bytes {
        hex.push(char::from_digit((byte >> 4).into(), 16).expect("hex digit"));
        hex.push(char::from_digit((byte & 0xF).into(), 16).expect("hex digit"));
    }
    Ok(format!("{prefix}-{hex}"))
}

/// The family's two paths on the hub mux (Go ask.go's `registerAskRoutes`):
/// merged only behind a broker — Go's nil `Asks` option registered nothing.
pub(crate) fn ask_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/asks",
            get(list_asks).fallback(method_not_allowed_response),
        )
        .route(
            "/asks/{id}/answer",
            post(answer_ask).fallback(method_not_allowed_response),
        )
}

/// The family merges only when a broker exists, so this arm answers a router
/// assembled out of contract, never a panic: a closed door, not a symptom.
fn unmounted() -> Response {
    refuse_response(
        StatusCode::NOT_FOUND,
        &Reason::new(refuse::NOT_FOUND, "the ask channel is not mounted"),
    )
}

/// GET /asks: the open questions, narrowed to one operation when the query
/// names one (Go ask.go's `listAsks`). The snapshot is the record; the wake-up
/// is a convenience over it.
async fn list_asks(State(state): State<RouterState>, RawQuery(raw): RawQuery) -> Response {
    let Some(broker) = state.asks.as_ref() else {
        return unmounted();
    };
    let operation_id = query_value(raw.as_deref(), "operationId");
    write_json(&AskSnapshot {
        epoch: broker.epoch().to_owned(),
        asks: broker.pending(&operation_id),
    })
}

#[derive(Serialize)]
struct AskSnapshot {
    epoch: String,
    asks: Vec<Ask>,
}

/// POST /asks/{id}/answer's body (Go `answerAsk`'s decode): the person's reply
/// plus the two identities it must land under. A body without `answer` decodes
/// Go's zero value, and the route's lookup tells the client what became of it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AnswerBody {
    epoch: String,
    #[serde(rename = "operationId")]
    operation_id: String,
    answer: AskAnswer,
}

/// POST /asks/{id}/answer: what a person said (Go ask.go's `answerAsk`). The
/// body rides the crate's 64 KiB decode bound, the same cap Go's
/// `http.MaxBytesReader` holds.
async fn answer_ask(
    State(state): State<RouterState>,
    UrlPath(ask_id): UrlPath<String>,
    request: Request,
) -> Response {
    let Some(broker) = state.asks.as_ref() else {
        return unmounted();
    };
    let Ok(body) = refuse::read_lenient_bounded::<AnswerBody>(request, refuse::BODY_LIMIT).await
    else {
        return refuse::bad_body();
    };
    match broker.answer(&body.epoch, &body.operation_id, &ask_id, body.answer) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(refusal) => refuse_response(
            refusal.status(),
            &Reason::with_detail(refusal.code(), refusal.message()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wake-up is a convenience the snapshot outlives: it fires once per
    /// question, and a shell that slept through it still finds the question by
    /// polling (ask_test.go's TestAMissedNotificationLosesNothing).
    #[test]
    fn the_wake_up_is_a_convenience_the_snapshot_is_the_record() {
        let (seen, rx) = mpsc::channel::<String>();
        let broker = Arc::new(
            RemoteAskBroker::new()
                .expect("epoch mints")
                .with_notify(Arc::new(move |ask: &Ask| {
                    let _ = seen.send(ask.id.clone());
                })),
        );
        let stop = AskStop::arm();
        let broker_for_ask = broker.clone();
        let stop_for_ask = stop.clone();
        let handle = std::thread::spawn(move || {
            broker_for_ask.ask(
                "op",
                AskQuestion {
                    kind: "hostkey".to_owned(),
                    host: "gpu-box".to_owned(),
                    address: None,
                    key_type: None,
                    fingerprint: None,
                    identity_file: None,
                },
                &stop_for_ask,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while broker.pending("op").is_empty() {
            assert!(Instant::now() < deadline, "the question never opened");
            std::thread::sleep(Duration::from_millis(5));
        }
        let id = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("the shell was woken for a question that is open");

        // A later poll sees it just the same, and no second wake arrives.
        for _ in 0..3 {
            let open = broker.pending("op");
            assert_eq!(open.len(), 1);
            assert_eq!(open[0].id, id);
        }
        assert!(
            rx.try_recv().is_err(),
            "the shell was woken again for an open question"
        );

        broker
            .answer(broker.epoch(), "op", &id, AskAnswer::default())
            .expect("the cleanup answer lands");
        let _ = handle.join().expect("the ask thread ran");
    }
}

#[cfg(test)]
#[path = "asks_tests.rs"]
mod asks_tests;
