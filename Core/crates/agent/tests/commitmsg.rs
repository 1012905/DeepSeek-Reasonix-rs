//! The commit-message drafter (Go `internal/runtime/commitmsg`). These pin the
//! bytes the model is sent and the four terminal outcomes, at the boundary the
//! mount lane will bind — not the assembly that eventually reaches it.
//!
//! The stub answers for the model: it records the request and returns what the
//! case says, so every assertion here is about what the drafter produced.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reasonix_agent::cancel::CancelToken;
use reasonix_agent::commitmsg::{
    CommitDrafter, DraftFailure, DraftFile, DraftInput, DraftModel, DraftRequest, DraftStop,
    Generator, MAX_DIFF_BYTES, MAX_SYSTEM_BYTES, MAX_TOTAL_BYTES, policy,
};

type Reply = Result<String, DraftStop>;

#[derive(Default)]
struct Recorded {
    calls: usize,
    system: String,
    user: String,
    deadline: Option<Instant>,
}

/// Stands in for the model port; hands back a scripted answer or stop.
struct Stub {
    reply: Reply,
    hold: Duration,
    seen: Mutex<Recorded>,
}

impl Stub {
    fn answers(reply: &str) -> Arc<Self> {
        Arc::new(Self {
            reply: Ok(reply.to_owned()),
            hold: Duration::ZERO,
            seen: Mutex::new(Recorded::default()),
        })
    }
    fn stops(stop: DraftStop) -> Arc<Self> {
        Arc::new(Self {
            reply: Err(stop),
            hold: Duration::ZERO,
            seen: Mutex::new(Recorded::default()),
        })
    }
    /// Answers only after `hold`, standing in for an endpoint that keeps the
    /// request open past the bound it was given.
    fn holding(hold: Duration) -> Arc<Self> {
        Arc::new(Self {
            reply: Ok("feat: late".into()),
            hold,
            seen: Mutex::new(Recorded::default()),
        })
    }
    fn seen(&self) -> Recorded {
        let mut guard = self.seen.lock().expect("stub lock");
        let recorded = std::mem::take(&mut *guard);
        *guard = Recorded::default();
        recorded
    }
}

impl DraftModel for Stub {
    fn complete<'a>(
        &'a self,
        request: &'a DraftRequest,
    ) -> Pin<Box<dyn Future<Output = Reply> + Send + 'a>> {
        let mut guard = self.seen.lock().expect("stub lock");
        guard.calls += 1;
        guard.system = request.system.clone();
        guard.user = request.user.clone();
        guard.deadline = Some(request.deadline);
        drop(guard);
        let reply = self.reply.clone();
        let hold = self.hold;
        Box::pin(async move {
            if !hold.is_zero() {
                tokio::time::sleep(hold).await;
            }
            reply
        })
    }
}

fn input() -> DraftInput {
    DraftInput {
        files: vec![
            DraftFile {
                path: "Core/crates/agent/src/run.rs".into(),
                status: "M".into(),
            },
            DraftFile {
                path: "docs/SPEC.md".into(),
                status: "A".into(),
            },
        ],
        diff: "diff --git a/run.rs b/run.rs\n+let x = 1;\n".into(),
        truncated: false,
        recent: vec!["feat(agent): add the grace round".into()],
        workspace: "demo-workspace".into(),
    }
}

fn drafter(model: Arc<dyn DraftModel>) -> Generator {
    Generator::new(Some(model))
}

async fn draft(model: Arc<dyn DraftModel>, input: &DraftInput) -> Result<String, DraftFailure> {
    drafter(model).draft(input, None).await
}

// --- the two conditions the drafter itself knows -----------------------------

/// A session with no model to write with is its own outcome: no request leaves
/// the process, and the person is told something different from a failure.
#[tokio::test]
async fn no_model_is_named_and_no_request_is_sent() {
    let out = Generator::new(None).draft(&input(), None).await;
    assert_eq!(out.unwrap_err(), DraftFailure::NoModel);
    assert_eq!(DraftFailure::NoModel.code(), "no_model");
}

/// An answer that is all whitespace, or all fence, is no answer: the empty
/// message would reach the person as a blank commit box.
#[tokio::test]
async fn an_answer_with_nothing_in_it_is_no_answer() {
    for reply in ["", "   \n\t ", "```\n\n```"] {
        let out = draft(Stub::answers(reply), &input()).await;
        assert_eq!(out.unwrap_err(), DraftFailure::NoAnswer, "{reply:?}");
    }
    assert_eq!(DraftFailure::NoAnswer.code(), "no_answer");
}

// --- the bound and every other stop ------------------------------------------

/// The bound expiring is its own outcome, named by the layer that ran the call.
#[tokio::test]
async fn an_expired_bound_is_a_timeout() {
    let out = draft(Stub::stops(DraftStop::Deadline), &input()).await;
    assert_eq!(out.unwrap_err(), DraftFailure::Timeout);
    assert_eq!(DraftFailure::Timeout.code(), "timeout");
}

/// A provider that fails for any other reason is neither a missing model, a
/// timeout, nor an empty answer.
#[tokio::test]
async fn any_other_stop_is_a_failed_model() {
    let out = draft(Stub::stops(DraftStop::Failed), &input()).await;
    assert_eq!(out.unwrap_err(), DraftFailure::ModelFailed);
    assert_eq!(DraftFailure::ModelFailed.code(), "model_failed");
}

/// The bound rides to the port rather than being re-derived there, and it is the
/// drafter's own window — not a caller's, and not unbounded.
#[tokio::test]
async fn the_request_carries_the_draft_bound() {
    let stub = Stub::answers("feat(agent): draft a message");
    let before = Instant::now() + Duration::from_secs(60);
    draft(stub.clone(), &input()).await.unwrap();
    let seen = stub.seen();
    let deadline = seen.deadline.expect("the bound is handed to the port");
    assert!(
        deadline >= before && deadline <= Instant::now() + Duration::from_secs(60),
        "the call is bounded by the drafter's own window: {deadline:?}"
    );
    assert_eq!(seen.calls, 1);
}

/// A port that keeps the request open past its bound is cut off anyway: an
/// endpoint that hangs cannot hold the proposal open indefinitely.
#[tokio::test]
async fn a_port_that_ignores_its_bound_is_cut_off() {
    let short = Generator::with_timeout(
        Some(Stub::holding(Duration::from_secs(300))),
        Duration::from_millis(5),
    );
    assert_eq!(
        short.draft(&input(), None).await.unwrap_err(),
        DraftFailure::Timeout
    );
}

/// A caller who has left is not answered by a draft, and the request is dropped
/// rather than waited out.
#[tokio::test]
async fn a_stopped_caller_sends_nothing() {
    let token = CancelToken::new();
    token.cancel();
    let stub = Stub::answers("feat: never read");
    let out = drafter(stub.clone()).draft(&input(), Some(&token)).await;
    assert_eq!(out.unwrap_err(), DraftFailure::ModelFailed);
    assert_eq!(stub.seen().calls, 0, "nothing is sent to a caller who left");
}

/// A caller who leaves while the answer is held is answered by nothing at all.
#[tokio::test]
async fn a_caller_leaving_mid_call_ends_the_draft() {
    let token = CancelToken::new();
    let stub = Stub::holding(Duration::from_secs(300));
    let generator = drafter(stub.clone());
    let shown = input();
    let draft = generator.draft(&shown, Some(&token));
    tokio::pin!(draft);
    tokio::select! {
        biased;
        out = &mut draft => panic!("the draft outlived its caller: {out:?}"),
        _ = tokio::time::sleep(Duration::from_millis(5)) => token.cancel(),
    }
    assert_eq!(draft.await.unwrap_err(), DraftFailure::ModelFailed);
}

// --- what the model is shown -------------------------------------------------

/// One call, two message fields, and the policy is the whole system side: the
/// evidence never rides in it, so the session's cache-stable prefix stays out of
/// this request.
#[tokio::test]
async fn the_policy_and_the_evidence_are_sent_as_two_separate_fields() {
    let stub = Stub::answers("feat(agent): draft a message");
    draft(stub.clone(), &input()).await.unwrap();
    let seen = stub.seen();
    assert_eq!(seen.system, policy());
    assert!(
        !seen.user.contains("Conventional Commits"),
        "the policy is not folded into the evidence"
    );
    assert!(seen.user.contains("Core/crates/agent/src/run.rs"));
}

/// The evidence is a fixed section order, byte for byte.
#[tokio::test]
async fn the_evidence_sections_are_built_in_the_reference_order() {
    let stub = Stub::answers("feat: one");
    let input = DraftInput {
        files: vec![DraftFile {
            path: "a.rs".into(),
            status: "M".into(),
        }],
        diff: "DIFF".into(),
        truncated: false,
        recent: vec!["first subject".into(), "second subject".into()],
        workspace: "ws".into(),
    };
    draft(stub.clone(), &input).await.unwrap();
    assert_eq!(
        stub.seen().user,
        "<workspace>ws</workspace>\n<recent_commit_subjects>\nfirst subject\nsecond subject\n</recent_commit_subjects>\n<staged_files>\nM a.rs\n</staged_files>\n<staged_diff>\nDIFF\n</staged_diff>"
    );
}

/// An absent workspace or absent history leaves its section out entirely rather
/// than sending an empty tag the model would read as a fact about the folder.
#[tokio::test]
async fn an_absent_section_is_left_out_whole() {
    let stub = Stub::answers("feat: one");
    let input = DraftInput {
        files: vec![DraftFile {
            path: "a.rs".into(),
            status: "M".into(),
        }],
        diff: "DIFF".into(),
        truncated: false,
        recent: vec![],
        workspace: "   ".into(),
    };
    draft(stub.clone(), &input).await.unwrap();
    let user = stub.seen().user;
    assert!(!user.contains("<workspace"), "{user}");
    assert!(!user.contains("<recent_commit_subjects"), "{user}");
    assert!(user.starts_with("<staged_files>"), "{user}");
}

/// The file list is capped, and the cap says so: a staged set of a thousand paths
/// must not read as a set of two hundred.
#[tokio::test]
async fn the_file_list_is_capped_and_says_so() {
    let files: Vec<DraftFile> = (0..250)
        .map(|i| DraftFile {
            path: format!("src/{i}.rs"),
            status: "M".into(),
        })
        .collect();
    let stub = Stub::answers("feat: one");
    let input = DraftInput {
        files,
        diff: "DIFF".into(),
        truncated: false,
        recent: vec![],
        workspace: String::new(),
    };
    draft(stub.clone(), &input).await.unwrap();
    let user = stub.seen().user;
    assert!(user.contains("M src/199.rs"), "the cap keeps the 200th");
    assert!(!user.contains("M src/200.rs"), "and drops the 201st");
    assert!(user.contains("... and more files\n</staged_files>"));
}

/// A list at exactly the cap has nothing left to say.
#[tokio::test]
async fn a_list_at_the_cap_does_not_claim_more_files() {
    let files: Vec<DraftFile> = (0..200)
        .map(|i| DraftFile {
            path: format!("{i}.rs"),
            status: "M".into(),
        })
        .collect();
    let stub = Stub::answers("feat: one");
    let input = DraftInput { files, ..input() };
    draft(stub.clone(), &input).await.unwrap();
    assert!(!stub.seen().user.contains("and more files"));
}

// --- the diff clip -----------------------------------------------------------

/// The clip is exact at its bound: at the limit the diff is whole and unmarked,
/// one byte over it is cut and marked.
#[tokio::test]
async fn the_diff_clip_boundary_is_the_byte_after_the_limit() {
    let at_limit = "a".repeat(MAX_DIFF_BYTES);
    let stub = Stub::answers("feat: one");
    let shown = DraftInput {
        diff: at_limit.clone(),
        ..input()
    };
    draft(stub.clone(), &shown).await.unwrap();
    let user = stub.seen().user;
    assert!(
        user.contains(&at_limit),
        "the whole diff is shown at the limit"
    );
    assert!(!user.contains("[diff truncated]"), "and nothing is hidden");

    let over = format!("{}b", "a".repeat(MAX_DIFF_BYTES));
    let stub = Stub::answers("feat: one");
    let past = DraftInput {
        diff: over,
        ..input()
    };
    draft(stub.clone(), &past).await.unwrap();
    let user = stub.seen().user;
    assert!(!user.contains(&("a".repeat(MAX_DIFF_BYTES) + "b")));
    assert!(user.contains("\n[diff truncated]\n</staged_diff>"));
}

/// The clip lands on a character boundary, never inside one: half a multibyte
/// rune would reach the model as replacement chrome.
#[tokio::test]
async fn the_clip_never_cuts_a_multibyte_rune() {
    let mut diff = "a".repeat(MAX_DIFF_BYTES - 1);
    diff.push('字'); // three bytes, so the bound falls inside it
    let stub = Stub::answers("feat: one");
    let input = DraftInput { diff, ..input() };
    draft(stub.clone(), &input).await.unwrap();
    let user = stub.seen().user;
    assert!(!user.contains('字'), "the partial rune is backed off");
    assert!(user.contains(&"a".repeat(MAX_DIFF_BYTES - 1)));
    assert!(user.contains("[diff truncated]"));
}

/// A snapshot that already dropped sections is marked hidden even when the
/// retained text is short enough to send whole: the flag says what the model did
/// not see, not what git reported.
#[tokio::test]
async fn a_truncated_snapshot_marks_the_diff_hidden_without_a_cut() {
    let stub = Stub::answers("feat: one");
    let input = DraftInput {
        diff: "small".into(),
        truncated: true,
        ..input()
    };
    draft(stub.clone(), &input).await.unwrap();
    assert!(stub.seen().user.contains("[diff truncated]"));
}

// --- the byte budget ---------------------------------------------------------

/// The policy fits the budget it is charged with; a policy that outgrows it is a
/// fail-closed refusal, so this is the invariant that keeps that arm dead.
#[test]
fn the_policy_fits_its_own_budget() {
    assert!(
        policy().len() <= MAX_SYSTEM_BYTES,
        "policy is {} bytes against a {MAX_SYSTEM_BYTES} budget",
        policy().len()
    );
}

/// The whole-request budget is the reference arithmetic, and an evidence set that
/// overflows it is refused rather than trimmed: a silently shortened request
/// would make the number mean something other than what it says.
#[tokio::test]
async fn an_over_budget_request_is_refused_not_trimmed() {
    assert_eq!(
        MAX_TOTAL_BYTES,
        4 * 1024 + 2 * MAX_DIFF_BYTES + 32 * 1024,
        "the budget is the reference's own arithmetic"
    );
    let files: Vec<DraftFile> = (0..200)
        .map(|i| DraftFile {
            path: "p".repeat(700) + &i.to_string(),
            status: "A".into(),
        })
        .collect();
    let stub = Stub::answers("feat: one");
    let input = DraftInput { files, ..input() };
    let out = draft(stub.clone(), &input).await;
    assert_eq!(out.unwrap_err(), DraftFailure::ModelFailed);
    assert_eq!(stub.seen().calls, 0, "an over-budget request is never sent");
}

// --- what comes back ---------------------------------------------------------

/// A model that wraps the answer in a fence anyway gets the fence taken off,
/// including its language line, and a message keeps its body.
#[tokio::test]
async fn a_fenced_answer_is_taken_out_of_its_fence() {
    let cases = [
        (
            "```\nfeat(agent): draft a message\n```",
            "feat(agent): draft a message",
        ),
        (
            "```text\nfix(serve): close the gap\n```",
            "fix(serve): close the gap",
        ),
    ];
    for (reply, want) in cases {
        assert_eq!(
            draft(Stub::answers(reply), &input()).await.unwrap(),
            want,
            "{reply:?}"
        );
    }
}

/// A fence whose opening line holds a space is not a bare language tag, so the
/// line is content and only the fence markers come off.
#[tokio::test]
async fn a_fence_opening_line_that_is_not_a_bare_tag_is_content() {
    let stub = Stub::answers("``` sh\nfeat: one\n```");
    assert_eq!(draft(stub, &input()).await.unwrap(), "sh\nfeat: one");
}

/// A trailing paragraph in git's trailer shape is dropped: attribution is the
/// person's to add, never the model's.
#[tokio::test]
async fn a_trailer_paragraph_is_dropped() {
    let stub = Stub::answers(
        "feat(agent): draft a message\n\nExplain why it changed.\n\nCo-authored-by: Bot <bot@example.com>\nSigned-off-by: Nobody <n@example.com>",
    );
    assert_eq!(
        draft(stub, &input()).await.unwrap(),
        "feat(agent): draft a message\n\nExplain why it changed."
    );
}

/// The last paragraph is only trailers when every line of it is one: a body that
/// merely contains a colon survives.
#[tokio::test]
async fn a_body_that_only_looks_like_trailers_is_kept() {
    let stub = Stub::answers("feat: one\n\nnote: this is prose\nand this line is not a trailer");
    assert_eq!(
        draft(stub, &input()).await.unwrap(),
        "feat: one\n\nnote: this is prose\nand this line is not a trailer"
    );
    let stub = Stub::answers("feat: one\n\nnot a trailer at all");
    assert_eq!(
        draft(stub, &input()).await.unwrap(),
        "feat: one\n\nnot a trailer at all"
    );
}

/// A single-paragraph message is a subject, never a trailer block, however it is
/// spelled.
#[tokio::test]
async fn a_one_paragraph_message_is_never_trailers() {
    let stub = Stub::answers("Co-authored-by: Bot <bot@example.com>");
    assert_eq!(
        draft(stub, &input()).await.unwrap(),
        "Co-authored-by: Bot <bot@example.com>"
    );
}

/// Text that renders differently from what it says must not become history: bidi
/// overrides and invisible control characters come off the answer, and a message
/// made only of them is no answer at all.
#[tokio::test]
async fn hidden_controls_are_taken_off_the_answer() {
    let stub = Stub::answers("feat: keep \u{200e}the diff\u{2066} small\u{7f}");
    assert_eq!(
        draft(stub, &input()).await.unwrap(),
        "feat: keep the diff small"
    );
    let stub = Stub::answers("fix\u{1}: one\u{202a}");
    assert_eq!(draft(stub, &input()).await.unwrap(), "fix: one");
    let stub = Stub::answers("\u{200e}\u{200f}\u{2066}");
    assert_eq!(
        draft(stub, &input()).await.unwrap_err(),
        DraftFailure::NoAnswer
    );
}

/// A joiner is a format character, not a hidden control: the reference keeps it,
/// and a port that removed every such character would rewrite text the person
/// wrote on purpose.
#[tokio::test]
async fn a_joiner_is_not_a_hidden_control() {
    let stub = Stub::answers("feat: zero\u{200d}width joiner");
    assert_eq!(
        draft(stub, &input()).await.unwrap(),
        "feat: zero\u{200d}width joiner"
    );
}

/// Colour chrome a model echoes from a terminal is taken off whole: the escape
/// sequence goes, and so do the bytes inside it that would otherwise read as
/// message text.
#[tokio::test]
async fn an_ansi_sequence_is_taken_off_whole() {
    let stub = Stub::answers("feat: one\u{1b}[31m\u{1b}[0m");
    assert_eq!(draft(stub, &input()).await.unwrap(), "feat: one");
    let stub = Stub::answers("feat: \u{1b}]0;title\u{7}done");
    assert_eq!(draft(stub, &input()).await.unwrap(), "feat: done");
}

/// Newline and tab are not hidden controls; a message keeps its shape.
#[tokio::test]
async fn the_answer_keeps_its_layout() {
    let stub = Stub::answers("feat: one\n\n\tbody\tline");
    assert_eq!(
        draft(stub, &input()).await.unwrap(),
        "feat: one\n\n\tbody\tline"
    );
}

/// A successful draft is one request, whatever the answer needed cleaning from.
#[tokio::test]
async fn one_draft_is_one_request() {
    let stub = Stub::answers("  ```\nfeat: one\n```  ");
    draft(stub.clone(), &input()).await.unwrap();
    assert_eq!(stub.seen().calls, 1);
}

/// The drafter satisfies the seam the controller holds, so the mount lane binds
/// one object rather than adapting another.
#[tokio::test]
async fn the_generator_answers_the_drafter_seam() {
    let bound: Arc<dyn CommitDrafter> = Arc::new(drafter(Stub::answers("feat: one")));
    assert_eq!(bound.generate(&input(), None).await.unwrap(), "feat: one");
}
