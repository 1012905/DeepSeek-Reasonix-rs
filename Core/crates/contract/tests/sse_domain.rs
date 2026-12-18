//! SSE-001 producer side: the internal domain-event kind table, the
//! kind-to-payload switch, and the one conversion into the frozen wire
//! envelope. Each case builds a fully populated payload and asserts that the
//! conversion fills exactly the envelope fields `docs/contracts/sse.md` §1
//! assigns to that kind.

use reasonix_contract::agentgraph::{Delta, Edge, Node};
use reasonix_contract::event::{
    ALL, AskEngaged, AskRequest, COUNT, DomainEvent, Kind, Message, NoticeFrame, Payload, Retrying,
    Steer, TextDelta, TextOnly, ToolProgress, TurnDone, TurnPhase, TurnStarted, UsageFrame,
    WIRE_NAMES,
};
use reasonix_contract::eventwire::KIND_NAMES;
use reasonix_contract::eventwire::approval::Approval;
use reasonix_contract::eventwire::ask::{Ask, AskOption, AskOrigin, AskQuestion};
use reasonix_contract::eventwire::event::{
    Compaction, CompletionSummary, ContextMaintenance, DecisionReceipt, MemoryCitation,
    ProgressWatch, StreamAttempt, TodoProgress, Via, WorkspaceChanged, WorkspacePathChange,
    WorkspaceRevision,
};
use reasonix_contract::eventwire::extension::{ExtensionStatus, ExtensionSurface};
use reasonix_contract::eventwire::guardian::Guardian;
use reasonix_contract::eventwire::lease::{Attachment, WorkspaceLease};
use reasonix_contract::eventwire::receipt::{CompletionReceipt, ReceiptGap};
use reasonix_contract::eventwire::tool::Tool;
use reasonix_contract::eventwire::usage::Usage;
use reasonix_contract::pricing::RateCard;

fn via() -> Via {
    Via {
        device: "desk".to_owned(),
        ordinal: 3,
    }
}

fn attachment() -> Attachment {
    Attachment {
        path: "shots/a.png".to_owned(),
    }
}

fn usage() -> Usage {
    Usage {
        prompt_tokens: 12,
        completion_tokens: 3,
        total_tokens: 15,
        cache_hit_tokens: 4,
        cache_miss_tokens: 8,
        ..Usage::default()
    }
}

fn tool() -> Tool {
    Tool {
        id: "t1".to_owned(),
        name: "bash".to_owned(),
        args: "{\"cmd\":\"ls\"}".to_owned(),
        output: "out".to_owned(),
        ..Tool::default()
    }
}

fn lease() -> WorkspaceLease {
    WorkspaceLease {
        contended: 2,
        reported: 1,
        waited_ms: 30,
        held_ms: 40,
        idle_ms: 50,
        holder: "holder".to_owned(),
        holder_session_id: "sess".to_owned(),
        paths: vec!["src".to_owned()],
        requested_paths: vec!["src/main.rs".to_owned()],
        repository: "repo".to_owned(),
    }
}

fn surface() -> ExtensionSurface {
    ExtensionSurface {
        code: "expired".to_owned(),
        plugin_id: "plugin".to_owned(),
        surface_id: "surface".to_owned(),
        session_id: "sess".to_owned(),
        generation: 2,
        kind: "card".to_owned(),
        status: Some(ExtensionStatus {
            label: "ok".to_owned(),
            detail: "detail".to_owned(),
            severity: "warn".to_owned(),
            progress: Some(0.5),
        }),
        ..ExtensionSurface::default()
    }
}

/// One fully populated payload per kind and the envelope keys its contract
/// row allows. `docs/contracts/sse.md` §1 is the oracle.
fn probe(kind: Kind) -> (DomainEvent, &'static [&'static str]) {
    match kind {
        Kind::TurnStarted => (
            DomainEvent::new(Payload::TurnStarted(TurnStarted {
                text: "submitted".to_owned(),
                authored_turn: Some(7),
                msg_index: Some(4),
                via: Some(via()),
                attachments: vec![attachment()],
                model_ref: "vendor/model".to_owned(),
            })),
            &[
                "kind",
                "text",
                "authoredTurn",
                "msgIndex",
                "via",
                "attachments",
                "modelRef",
            ],
        ),
        Kind::Reasoning => (
            DomainEvent::new(Payload::Reasoning(TextDelta {
                text: "thinking".to_owned(),
            })),
            &["kind", "text"],
        ),
        Kind::Text => (
            DomainEvent::new(Payload::Text(TextDelta {
                text: "answer".to_owned(),
            })),
            &["kind", "text"],
        ),
        Kind::Message => (
            DomainEvent::new(Payload::Message(Message {
                text: "final".to_owned(),
                reasoning: "cot".to_owned(),
                thought_ms: 42,
                memory_citations: vec![MemoryCitation {
                    id: "c1".to_owned(),
                    source: "memory".to_owned(),
                    line_start: 1,
                    line_end: 2,
                    note: "note".to_owned(),
                    kind: "fact".to_owned(),
                }],
                model_ref: "vendor/model".to_owned(),
            })),
            &[
                "kind",
                "text",
                "reasoning",
                "thoughtMs",
                "memoryCitations",
                "modelRef",
            ],
        ),
        Kind::ToolDispatch => (
            DomainEvent::new(Payload::ToolDispatch(Box::new(tool()))),
            &["kind", "tool"],
        ),
        Kind::ToolResult => (
            DomainEvent::new(Payload::ToolResult(Box::new(tool()))),
            &["kind", "tool"],
        ),
        Kind::Usage => (
            DomainEvent::new(Payload::Usage(UsageFrame {
                usage: Some(Box::new(usage())),
                model_ref: "vendor/model".to_owned(),
            })),
            &["kind", "usage", "modelRef"],
        ),
        Kind::Notice => (
            DomainEvent::new(Payload::Notice(NoticeFrame {
                text: "notice".to_owned(),
                detail: "detail".to_owned(),
                code: "fold_not_reused".to_owned(),
                level: "warn".to_owned(),
                audience: "operator".to_owned(),
                workspace_lease: Some(lease()),
                decision_receipt: Some(DecisionReceipt {
                    id: "d1".to_owned(),
                    kind: "approval".to_owned(),
                    tool: "bash".to_owned(),
                    subject: "rm".to_owned(),
                    outcome: "allow".to_owned(),
                    via: Some(via()),
                }),
            })),
            &[
                "kind",
                "text",
                "detail",
                "code",
                "level",
                "audience",
                "workspaceLease",
                "decisionReceipt",
            ],
        ),
        Kind::Phase => (
            DomainEvent::new(Payload::Phase(TextOnly {
                text: "deepseek · planning".to_owned(),
            })),
            &["kind", "text"],
        ),
        Kind::ApprovalRequest => (
            DomainEvent::new(Payload::ApprovalRequest(Box::new(Approval {
                id: "a1".to_owned(),
                tool: "bash".to_owned(),
                subject: "rm".to_owned(),
                reason: "mutates".to_owned(),
                reason_code: "write".to_owned(),
                fresh: true,
                allows_session: true,
                allows_persist: true,
                kind: "tool".to_owned(),
                scope: "session".to_owned(),
                ..Approval::default()
            }))),
            &["kind", "approval"],
        ),
        Kind::AskRequest => (
            DomainEvent::new(Payload::AskRequest(AskRequest {
                ask: Ask {
                    id: "q1".to_owned(),
                    questions: vec![AskQuestion {
                        id: "q1a".to_owned(),
                        header: "Pick".to_owned(),
                        prompt: "Which?".to_owned(),
                        reason: "choice".to_owned(),
                        options: vec![AskOption {
                            label: "A".to_owned(),
                            description: "first".to_owned(),
                        }],
                        multi: true,
                        default: vec!["A".to_owned()],
                        call_id: "call".to_owned(),
                        ..AskQuestion::default()
                    }],
                    origin: Some(AskOrigin {
                        kind: "url".to_owned(),
                        source: "web".to_owned(),
                        message: "open".to_owned(),
                        note: "note".to_owned(),
                        url: "https://example.test".to_owned(),
                        url_host: "example.test".to_owned(),
                        url_local: false,
                    }),
                    skip_in_ms: 5,
                },
                non_persistable: true,
            })),
            &["kind", "ask", "nonPersistable"],
        ),
        Kind::TurnDone => (
            DomainEvent::new(Payload::TurnDone(TurnDone {
                err: "boom".to_owned(),
                cancelled: true,
                outcome: "no_progress".to_owned(),
                receipt: Some(CompletionReceipt {
                    verdict: "partial".to_owned(),
                    gaps: vec![ReceiptGap {
                        kind: "unverified".to_owned(),
                        detail: "detail".to_owned(),
                    }],
                    says_something: true,
                    severity: "warn".to_owned(),
                    ..CompletionReceipt::default()
                }),
                checkpoint_turn: Some(3),
                work_duration_ms: 9,
                work_started_at: 10,
            })),
            &[
                "kind",
                "err",
                "cancelled",
                "outcome",
                "receipt",
                "checkpointTurn",
                "workDurationMs",
                "workStartedAt",
            ],
        ),
        Kind::CompactionStarted => (
            DomainEvent::new(Payload::CompactionStarted(Box::new(Compaction {
                trigger: "auto".to_owned(),
                messages: 5,
                source_tokens: 9,
                projection_tokens: 3,
                coverage_required: 4,
                coverage_missing: 1,
                coverage_backstopped: true,
                boundary: "turn".to_owned(),
                trigger_tokens: 11,
                ..Compaction::default()
            }))),
            &["kind", "compaction"],
        ),
        Kind::CompactionDone => (
            DomainEvent::new(Payload::CompactionDone(Box::new(Compaction {
                trigger: "auto".to_owned(),
                messages: 5,
                summary: "folded".to_owned(),
                source_tokens: 9,
                projection_tokens: 3,
                ..Compaction::default()
            }))),
            &["kind", "compaction"],
        ),
        Kind::ToolProgress => (
            DomainEvent::new(Payload::ToolProgress(ToolProgress {
                id: "t1".to_owned(),
                channel: reasonix_contract::eventwire::vocab::subagent_channel::STATUS.to_owned(),
                output: "running".to_owned(),
            })),
            &["kind", "tool"],
        ),
        Kind::McpSurfaceReady => (
            DomainEvent::new(Payload::McpSurfaceReady(TextOnly {
                text: "server: tools changed".to_owned(),
            })),
            &["kind", "text"],
        ),
        Kind::Retrying => (
            DomainEvent::new(Payload::Retrying(Retrying {
                attempt: 2,
                max: 3,
                scope: "stream".to_owned(),
                cause: "premature_eof".to_owned(),
                status: 502,
                delay_ms: 100,
                timeout_secs: 30,
            })),
            &[
                "kind",
                "retryAttempt",
                "retryMax",
                "retryScope",
                "retryCause",
                "retryStatus",
                "retryDelayMs",
                "retryTimeoutSecs",
            ],
        ),
        Kind::Steer => (
            DomainEvent::new(Payload::Steer(Steer {
                text: "steer".to_owned(),
                via: Some(via()),
                item_id: "i1".to_owned(),
                host_authored: true,
                attachments: vec![attachment()],
            })),
            &[
                "kind",
                "text",
                "via",
                "itemId",
                "hostAuthored",
                "attachments",
            ],
        ),
        Kind::GuardianAssessment => (
            DomainEvent::new(Payload::GuardianAssessment(Box::new(Guardian {
                id: "g1".to_owned(),
                tool: "bash".to_owned(),
                subject: "rm".to_owned(),
                outcome: "allow".to_owned(),
                risk_level: "high".to_owned(),
                user_authorization: "low".to_owned(),
                rationale: "why".to_owned(),
                duration_ms: 42,
                usage: Some(usage()),
            }))),
            &["kind", "guardian"],
        ),
        Kind::ExtensionSurface => (
            DomainEvent::new(Payload::ExtensionSurface(Box::new(surface()))),
            &["kind", "extension"],
        ),
        Kind::ExtensionStatus => (
            DomainEvent::new(Payload::ExtensionStatus(Box::new(surface()))),
            &["kind", "extension"],
        ),
        Kind::StreamAttempt => (
            DomainEvent::new(Payload::StreamAttempt(StreamAttempt {
                id: "s1".to_owned(),
                action: "commit".to_owned(),
                attempt: 1,
                max: 2,
                reason: "idle_timeout".to_owned(),
                first_token_ms: 5,
            })),
            &["kind", "streamAttempt"],
        ),
        Kind::ContextMaintenanceEvent => (
            DomainEvent::new(Payload::ContextMaintenance(ContextMaintenance {
                status: "ok".to_owned(),
                action: "fold".to_owned(),
                trigger: "auto".to_owned(),
                operation_id: "op1".to_owned(),
                input_tokens: 12,
                result_tokens: 3,
                saved_tokens: 9,
                affected_tool_results: 2,
                projection_version: 1,
                cache_break: true,
                reason: "over".to_owned(),
                code: "folded".to_owned(),
                boundary: "turn".to_owned(),
                trigger_tokens: 15,
            })),
            &["kind", "maintenance"],
        ),
        Kind::TodoProgressEvent => (
            DomainEvent::new(Payload::TodoProgress(TodoProgress {
                kind: "plan".to_owned(),
                steps: 3,
                completed: 1,
                content_revision: 4,
                plan_revision: 5,
                progress_revision: 6,
            })),
            &["kind", "todoProgress"],
        ),
        Kind::WorkspaceLeaseEvent => (
            DomainEvent::new(Payload::WorkspaceLeaseEvent(lease())),
            &["kind", "workspaceLease"],
        ),
        Kind::WorkspaceChanged => (
            DomainEvent::new(Payload::WorkspaceChanged(WorkspaceChanged {
                revisions: WorkspaceRevision {
                    content: 1,
                    tree: 2,
                    working_tree: 3,
                    git_meta: 4,
                    session: 5,
                },
                changes: vec![WorkspacePathChange {
                    path: "src/main.rs".to_owned(),
                    old_path: "src/lib.rs".to_owned(),
                    op: "rename".to_owned(),
                }],
                all_paths: true,
                source: "watch".to_owned(),
                watch_state: "watching".to_owned(),
            })),
            &["kind", "workspace"],
        ),
        Kind::TurnPhase => (
            DomainEvent::new(Payload::TurnPhase(TurnPhase {
                phase: "working".to_owned(),
                text: "working".to_owned(),
            })),
            &["kind", "phase", "text"],
        ),
        Kind::CompletionSummary => (
            DomainEvent::new(Payload::CompletionSummary(CompletionSummary {
                preset: "default".to_owned(),
                verdict: "partial".to_owned(),
                mutations: 2,
                checks_passed: 1,
                checks_failed: 1,
                checks_suppressed: 0,
                review: "warned".to_owned(),
                gap_kinds: vec!["unverified".to_owned()],
                criteria_rewritten: vec!["speed".to_owned()],
            })),
            &["kind", "completion"],
        ),
        Kind::CompactionProgress => (
            DomainEvent::new(Payload::CompactionProgress(TextDelta {
                text: "digest".to_owned(),
            })),
            &["kind", "text"],
        ),
        Kind::InboxChanged => (DomainEvent::new(Payload::InboxChanged), &["kind"]),
        Kind::GraphDelta => (
            DomainEvent::new(Payload::GraphDelta(Delta {
                nodes: vec![Node {
                    id: "n1".to_owned(),
                    parent_id: "n0".to_owned(),
                    kind: "task".to_owned(),
                    state: "running".to_owned(),
                    label: "work".to_owned(),
                    profile: "default".to_owned(),
                    model: "vendor/model".to_owned(),
                    effort: "high".to_owned(),
                    grant: "session".to_owned(),
                    wait: "none".to_owned(),
                    ..Node::default()
                }],
                edges: vec![Edge {
                    from: "n0".to_owned(),
                    to: "n1".to_owned(),
                    kind: "child".to_owned(),
                }],
            })),
            &["kind", "graph"],
        ),
        Kind::AdjudicationsChanged => (DomainEvent::new(Payload::AdjudicationsChanged), &["kind"]),
        Kind::BrowserTabsChanged => (DomainEvent::new(Payload::BrowserTabsChanged), &["kind"]),
        Kind::ProgressWatchEvent => (
            DomainEvent::new(Payload::ProgressWatch(ProgressWatch {
                stalled: true,
                cause: "idle".to_owned(),
                idle_rounds: 3,
                round_limit: 10,
                prompt_tokens: 12,
                token_limit: 20,
                token_multiple: 2,
                pausing: true,
            })),
            &["kind", "progressWatch"],
        ),
        Kind::RewindChanged => (DomainEvent::new(Payload::RewindChanged), &["kind"]),
        Kind::AskEngaged => (
            DomainEvent::new(Payload::AskEngaged(AskEngaged {
                id: "q1".to_owned(),
            })),
            &["kind", "ask"],
        ),
    }
}

fn sorted(mut keys: Vec<&str>) -> Vec<&str> {
    keys.sort_unstable();
    keys
}

#[test]
fn kind_table_is_the_wire_order() {
    assert_eq!(COUNT, 36);
    assert_eq!(KIND_NAMES, WIRE_NAMES);
    for (index, kind) in ALL.iter().enumerate() {
        assert_eq!(kind.ordinal(), index + 1, "{}", kind.wire_name());
        assert_eq!(kind.wire_name(), WIRE_NAMES[index]);
        assert_eq!(Kind::from_wire_name(WIRE_NAMES[index]), Some(*kind));
    }
    // Transport-synthetic frames are not domain kinds.
    assert_eq!(Kind::from_wire_name("stream_watermark"), None);
    assert_eq!(Kind::from_wire_name("stream_gap"), None);
}

#[test]
fn each_payload_fills_exactly_its_kinds_envelope_fields() {
    for kind in ALL {
        let (event, expected) = probe(kind);
        assert_eq!(event.kind(), kind);
        let wire = event.into_wire();
        assert_eq!(wire.kind, kind.wire_name());
        assert_eq!(
            wire.seq, 0,
            "seq is transport-assigned, never producer-owned"
        );
        let value = serde_json::to_value(&wire).expect("wire event serializes");
        let object = value.as_object().expect("a wire event is an object");
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(
            sorted(keys),
            sorted(expected.to_vec()),
            "kind {} fills the wrong envelope fields",
            kind.wire_name()
        );
    }
}

#[test]
fn payload_values_keep_their_wire_identity() {
    let wire = probe(Kind::TurnStarted).0.into_wire();
    assert_eq!(wire.text, "submitted");
    assert_eq!(wire.authored_turn, Some(7));
    assert_eq!(wire.msg_index, Some(4));
    assert_eq!(wire.via.as_ref().map(|v| v.ordinal), Some(3));
    assert_eq!(wire.attachments[0].path, "shots/a.png");
    assert_eq!(wire.model_ref, "vendor/model");

    let wire = probe(Kind::Message).0.into_wire();
    assert_eq!(wire.text, "final");
    assert_eq!(wire.reasoning, "cot");
    assert_eq!(wire.thought_ms, 42);
    assert_eq!(wire.memory_citations[0].line_end, 2);

    let wire = probe(Kind::Notice).0.into_wire();
    assert_eq!(wire.code, "fold_not_reused");
    assert_eq!(wire.audience, "operator");
    assert_eq!(wire.workspace_lease.as_ref().map(|l| l.held_ms), Some(40));

    let wire = probe(Kind::TurnDone).0.into_wire();
    assert_eq!(wire.outcome, "no_progress");
    assert!(wire.cancelled);
    assert_eq!(wire.checkpoint_turn, Some(3));

    let wire = probe(Kind::ToolProgress).0.into_wire();
    let tool = wire.tool.expect("progress carries a tool frame");
    assert_eq!(tool.id, "t1");
    assert_eq!(tool.name, "reasonix.subagent.status");
    assert_eq!(tool.output, "running");

    let wire = probe(Kind::AskRequest).0.into_wire();
    assert!(wire.non_persistable);
    assert_eq!(wire.ask.expect("ask frame").skip_in_ms, 5);

    let wire = probe(Kind::TurnPhase).0.into_wire();
    assert_eq!(wire.phase, "working");
    assert_eq!(wire.text, "working");

    let wire = probe(Kind::Usage).0.into_wire();
    assert_eq!(wire.usage.as_ref().map(|u| u.total_tokens), Some(15));
    assert_eq!(wire.model_ref, "vendor/model");
}

#[test]
fn droppable_and_numbered_classes_hold() {
    let droppable: Vec<&str> = ALL
        .iter()
        .filter(|kind| kind.is_droppable())
        .map(|kind| kind.wire_name())
        .collect();
    assert_eq!(
        droppable,
        ["reasoning", "text", "tool_progress", "compaction_progress"]
    );
    for kind in ALL {
        assert_eq!(kind.is_numbered(), !kind.is_droppable());
    }
    // The sub-agent status channel is the one tool_progress frame a slow
    // subscriber must never shed; ordinary progress is a delta.
    let status = DomainEvent::new(Payload::ToolProgress(ToolProgress {
        id: "t1".to_owned(),
        channel: reasonix_contract::eventwire::vocab::subagent_channel::STATUS.to_owned(),
        output: "running".to_owned(),
    }));
    assert!(!status.is_droppable());
    let delta = DomainEvent::new(Payload::Text(TextDelta {
        text: "x".to_owned(),
    }));
    assert!(delta.is_droppable());
}

#[test]
fn source_and_pricing_ride_without_changing_the_wire_json() {
    let card = RateCard {
        cache_hit: 1.0,
        input: 2.0,
        output: 3.0,
        currency: "USD",
    };
    let wire = DomainEvent::new(Payload::Text(TextDelta {
        text: "x".to_owned(),
    }))
    .with_source("executor")
    .with_pricing(card)
    .into_wire();
    assert_eq!(wire.source, "executor");
    assert_eq!(wire.pricing, Some(card));
    let json = serde_json::to_value(&wire).expect("wire event serializes");
    let object = json.as_object().expect("a wire event is an object");
    assert!(!object.contains_key("pricing"), "the card is non-wire");
    assert_eq!(object["source"], "executor");
}
