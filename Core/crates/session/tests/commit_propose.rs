//! The staged-set → proposal path (Go `internal/session/control/commit.go`
//! `ProposeCommit`), driven through a real repository: `gitcommit::staged` has
//! no other consumer in the kernel, so a hand-built snapshot would prove a state
//! nothing produces.
//!
//! The drafter is stubbed: which message arrives is the mount lane's business,
//! what the proposal carries is this crate's.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use reasonix_agent::approval::Policy;
use reasonix_agent::cancel::CancelToken;
use reasonix_agent::commitmsg::{CommitDrafter, DraftFailure, DraftInput};
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_core::filepath;
use reasonix_platform::git::git_available;
use reasonix_provider::error::ProviderError;
use reasonix_provider::port::{Chunk, ChunkType, Provider, ProviderStream};
use reasonix_provider::request::ChatCompletionRequest;
use reasonix_provider::usage::Usage;
use reasonix_session::commitdraft::{CommitProposal, ProposeError, draft_input, propose};
use reasonix_session::git_reads::WorkspaceGit;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_tools::Registry;

/// Records what the controller handed the drafter and answers on script.
struct Stub {
    reply: Result<String, DraftFailure>,
    seen: Mutex<Vec<DraftInput>>,
    /// Cancels this token from inside the call: the draft stopped because the
    /// person left, which is not the same thing as a failed draft.
    on_call: Option<Arc<CancelToken>>,
}

impl Stub {
    fn new(reply: Result<String, DraftFailure>) -> Arc<Self> {
        Arc::new(Self {
            reply,
            seen: Mutex::new(Vec::new()),
            on_call: None,
        })
    }
    fn then_cancel(reply: Result<String, DraftFailure>, token: Arc<CancelToken>) -> Arc<Self> {
        Arc::new(Self {
            reply,
            seen: Mutex::new(Vec::new()),
            on_call: Some(token),
        })
    }
    fn calls(&self) -> Vec<DraftInput> {
        std::mem::take(&mut *self.seen.lock().expect("stub lock"))
    }
}

impl CommitDrafter for Stub {
    fn generate<'a>(
        &'a self,
        input: &'a DraftInput,
        cancel: Option<&'a CancelToken>,
    ) -> Pin<Box<dyn Future<Output = Result<String, DraftFailure>> + Send + 'a>> {
        self.seen.lock().expect("stub lock").push(input.clone());
        if let Some(token) = self.on_call.as_deref() {
            token.cancel();
            if let Some(cancel) = cancel {
                cancel.cancel();
            }
        }
        let reply = self.reply.clone();
        Box::pin(async move { reply })
    }
}

fn repo_dir() -> tempfile::TempDir {
    let base = std::env::temp_dir();
    std::fs::create_dir_all(&base).expect("create temp base");
    tempfile::Builder::new()
        .prefix(".tmppropose")
        .tempdir_in(&base)
        .expect("create propose test dir")
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Reasonix Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgSign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repository holding `body` at `name`, staged, with one commit behind it.
fn staged_workspace(name: &str, body: &str) -> tempfile::TempDir {
    let dir = repo_dir();
    git(dir.path(), &["init", "--quiet"]);
    std::fs::write(dir.path().join("seed.txt"), "seed\n").unwrap();
    git(dir.path(), &["add", "seed.txt"]);
    git(
        dir.path(),
        &["commit", "--quiet", "-m", "chore: seed the repository"],
    );
    std::fs::write(dir.path().join(name), body).unwrap();
    git(dir.path(), &["add", name]);
    dir
}

fn workspace(dir: &std::path::Path) -> WorkspaceGit {
    WorkspaceGit::new(dir.to_string_lossy().into_owned())
}

/// The proposal carries the fingerprint the snapshot returned, unchanged: that
/// value is what `commit` refuses a moved index against, so a proposal that
/// restated or dropped it would let a stale index be committed.
#[tokio::test]
async fn the_proposal_carries_the_snapshots_own_fingerprint() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = staged_workspace("note.txt", "one line\n");
    let git = workspace(dir.path());
    let snap = reasonix_platform::git::gitcommit::staged(&git.repo_for("").unwrap(), None).unwrap();
    let stub = Stub::new(Ok("feat(session): add a note".into()));
    let proposal = propose(&git, &*stub, "", None)
        .await
        .expect("a proposal is produced");
    assert_eq!(proposal.fingerprint, snap.fingerprint);
    assert_eq!(proposal.files, snap.files);
    assert_eq!(proposal.message, "feat(session): add a note");
    assert!(!proposal.truncated, "a one-line note is whole");
    assert!(!proposal.content_secrets);
    assert_eq!(proposal.draft_failure, None);
}

/// A draft that failed still answers with the real staged set: the person writes
/// the message themselves, so the file list and fingerprint must survive it.
#[tokio::test]
async fn a_failed_draft_keeps_the_staged_set_and_names_the_reason() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = staged_workspace("note.txt", "one line\n");
    let git = workspace(dir.path());
    for failure in [
        DraftFailure::NoModel,
        DraftFailure::Timeout,
        DraftFailure::NoAnswer,
        DraftFailure::ModelFailed,
    ] {
        let stub = Stub::new(Err(failure));
        let proposal = propose(&git, &*stub, "", None).await.unwrap_or_else(|err| {
            panic!("{failure:?} is a draft outcome, not a refused request: {err:?}")
        });
        assert_eq!(proposal.message, "", "no message was drafted");
        assert_eq!(proposal.draft_failure, Some(failure));
        assert!(!proposal.files.is_empty(), "the staged set is still real");
    }
}

/// A caller who left is not a failed draft: nobody is left to read a proposal,
/// and answering with one would report a reason that was never the problem.
#[tokio::test]
async fn a_cancelled_caller_is_not_reported_as_a_failed_draft() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = staged_workspace("note.txt", "one line\n");
    let git = workspace(dir.path());

    // Stopped before the call: nothing is drafted for a caller who has gone.
    let token = CancelToken::new();
    token.cancel();
    let stub = Stub::new(Err(DraftFailure::ModelFailed));
    let err = propose(&git, &*stub, "", Some(&token))
        .await
        .expect_err("the caller left");
    assert!(matches!(err, ProposeError::Cancelled), "{err:?}");

    // Stopped during it, with the draft reporting an ordinary failure: the stop
    // outranks the reason the drafter would have given.
    let token = CancelToken::new();
    let stub = Stub::then_cancel(Err(DraftFailure::ModelFailed), token.clone());
    let err = propose(&git, &*stub, "", Some(&token))
        .await
        .expect_err("the caller left mid-draft");
    assert!(matches!(err, ProposeError::Cancelled), "{err:?}");
}

/// The drafter is shown the staged paths, the workspace label the person
/// recognises, and the recent subjects the message should match in style.
#[tokio::test]
async fn the_draft_reads_the_staged_paths_and_the_workspace_label() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = staged_workspace("note.txt", "one line\n");
    let git = workspace(dir.path());
    let stub = Stub::new(Ok("feat: one".into()));
    propose(&git, &*stub, "", None).await.unwrap();
    let seen = stub.calls();
    assert_eq!(seen.len(), 1);
    let input = &seen[0];
    assert_eq!(
        input
            .files
            .iter()
            .map(|f| (f.status.as_str(), f.path.as_str()))
            .collect::<Vec<_>>(),
        vec![("A", "note.txt")],
        "the staged set is what was read"
    );
    assert_eq!(
        input.workspace,
        filepath::base(&dir.path().to_string_lossy()),
        "the workspace's own folder labels the request"
    );
    assert_eq!(input.recent, vec!["chore: seed the repository".to_owned()]);
    assert!(input.diff.contains("+one line"), "{}", input.diff);
    assert!(!input.truncated);
}

/// A diff longer than the drafter's clip is reported as `truncated` even though
/// git itself said nothing was dropped: the flag says what the model did not see,
/// not what the repository reported.
#[tokio::test]
async fn a_diff_past_the_clip_is_reported_as_hidden_from_the_model() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    // Past the drafter's clip but under the snapshot's own cap, so the flag can
    // only come from the length comparison and not from git dropping bytes.
    let big: String = (0..2000)
        .map(|i| format!("line {i} of the staged change set\n"))
        .collect();
    assert!(big.len() > reasonix_agent::commitmsg::MAX_DIFF_BYTES);
    assert!(big.len() < reasonix_platform::git::gitcommit::MAX_SNAPSHOT_DIFF_BYTES);
    let dir = staged_workspace("big.txt", &big);
    let git = workspace(dir.path());
    let stub = Stub::new(Ok("feat: one".into()));
    let proposal = propose(&git, &*stub, "", None).await.unwrap();
    let input = &stub.calls().remove(0);
    assert!(
        input.diff.len() > reasonix_agent::commitmsg::MAX_DIFF_BYTES,
        "the whole snapshot diff is handed over; the clip is the drafter's"
    );
    assert!(proposal.truncated, "the model saw part of it");
}

/// A staged credential does not ride to the model in the clear, and the proposal
/// still warns the person that the set looks secret.
#[tokio::test]
async fn a_credential_shaped_value_is_masked_in_what_the_model_sees() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = staged_workspace("config.txt", "key = sk-TESTabc123456789XYZ\n");
    let git = workspace(dir.path());
    let stub = Stub::new(Ok("feat: one".into()));
    let proposal = propose(&git, &*stub, "", None).await.unwrap();
    let input = &stub.calls().remove(0);
    assert!(
        !input.diff.contains("sk-TESTabc123456789XYZ"),
        "the raw value must not reach the model: {}",
        input.diff
    );
    assert!(proposal.content_secrets, "and the person is told");
}

/// A name the workspace does not list is refused before anything is read, and a
/// folder that is not a repository says so rather than drafting an empty set.
#[tokio::test]
async fn an_unlisted_name_and_an_absent_repository_refuse_the_proposal() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = staged_workspace("note.txt", "one line\n");
    let git = workspace(dir.path());
    let stub = Stub::new(Ok("feat: one".into()));
    assert!(matches!(
        propose(&git, &*stub, "elsewhere", None).await,
        Err(ProposeError::Repo(_))
    ));
    assert!(
        stub.calls().is_empty(),
        "nothing is drafted for a refused name"
    );

    let plain = repo_dir();
    let git = workspace(plain.path());
    let stub = Stub::new(Ok("feat: one".into()));
    assert!(matches!(
        propose(&git, &*stub, "", None).await,
        Err(ProposeError::Staged(_))
    ));
}

/// Nothing is staged: the snapshot read refuses, so no proposal is built from an
/// empty set and no draft is requested.
#[tokio::test]
async fn an_empty_index_refuses_instead_of_drafting_nothing() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = repo_dir();
    git(dir.path(), &["init", "--quiet"]);
    std::fs::write(dir.path().join("seed.txt"), "seed\n").unwrap();
    git(dir.path(), &["add", "seed.txt"]);
    git(dir.path(), &["commit", "--quiet", "-m", "chore: seed"]);
    let git = workspace(dir.path());
    let stub = Stub::new(Ok("feat: one".into()));
    assert!(matches!(
        propose(&git, &*stub, "", None).await,
        Err(ProposeError::Staged(_))
    ));
    assert!(stub.calls().is_empty());
}

/// The mapping is the whole staged set, in git's order, with the workspace label
/// and the snapshot's own truncation flag carried through.
#[tokio::test]
async fn the_mapping_hands_over_everything_the_drafter_budgets_for() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = staged_workspace("note.txt", "one line\n");
    let git = workspace(dir.path());
    let snap = reasonix_platform::git::gitcommit::staged(&git.repo_for("").unwrap(), None).unwrap();
    let input = draft_input(&snap, "workspace-name");
    assert_eq!(input.workspace, "workspace-name");
    assert_eq!(input.files.len(), snap.files.len());
    assert_eq!(input.truncated, snap.truncated);
    assert_eq!(input.recent, snap.recent);
}

/// The wire names are the reference's, spelled exactly: the desktop reads these
/// keys today, and a renamed one reads as an absent one.
#[test]
fn the_proposal_spells_every_wire_field_as_the_reference_does() {
    let proposal = CommitProposal {
        message: "feat: one".into(),
        fingerprint: "head:tree".into(),
        files: vec![reasonix_platform::git::gitcommit::StagedFile {
            path: "note.txt".into(),
            status: "A".into(),
            insertions: Some(1),
            deletions: Some(0),
            sensitive: false,
        }],
        truncated: true,
        content_secrets: true,
        draft_failure: None,
    };
    let value = serde_json::to_value(&proposal).unwrap();
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "contentSecrets",
            "files",
            "fingerprint",
            "message",
            "truncated"
        ],
        "{value}"
    );
    assert_eq!(value["message"], "feat: one");
    assert_eq!(value["fingerprint"], "head:tree");
    assert_eq!(value["contentSecrets"], true);
    assert_eq!(value["truncated"], true);
    assert_eq!(value["files"][0]["path"], "note.txt");
}

/// A draft that did not fail says nothing about failure: the field is absent,
/// never an empty string the frontend would have to second-guess.
#[test]
fn an_absent_draft_failure_is_omitted_never_empty() {
    let mut proposal = CommitProposal {
        message: "feat: one".into(),
        fingerprint: "h:t".into(),
        files: vec![],
        truncated: false,
        content_secrets: false,
        draft_failure: None,
    };
    let value = serde_json::to_value(&proposal).unwrap();
    assert!(value.get("draftFailure").is_none(), "{value}");
    assert_eq!(value["message"], "feat: one");
    proposal.message.clear();
    for (failure, label) in [
        (DraftFailure::NoModel, "no_model"),
        (DraftFailure::Timeout, "timeout"),
        (DraftFailure::NoAnswer, "no_answer"),
        (DraftFailure::ModelFailed, "model_failed"),
    ] {
        proposal.draft_failure = Some(failure);
        let value = serde_json::to_value(&proposal).unwrap();
        assert_eq!(value["draftFailure"], label);
        assert_eq!(
            value["message"], "",
            "an undrafted message is present and empty, unlike a failure reason"
        );
    }
}

/// The bounded call's scripted endpoint: it records the tool count of the one
/// request the draft makes and answers with the scripted stream.
struct Scripted {
    items: Vec<Result<Chunk, ProviderError>>,
    seen: Mutex<Vec<usize>>,
}

impl Scripted {
    fn text(items: Vec<Result<Chunk, ProviderError>>) -> Arc<Self> {
        Arc::new(Self {
            items,
            seen: Mutex::new(Vec::new()),
        })
    }
    fn tools(&self) -> Vec<usize> {
        std::mem::take(&mut *self.seen.lock().expect("scripted lock"))
    }
}

impl Provider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    fn stream<'a>(
        &'a self,
        req: &'a ChatCompletionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Box<dyn ProviderStream>, ProviderError>> + Send + 'a>>
    {
        self.seen
            .lock()
            .expect("scripted lock")
            .push(req.tools.len());
        let items = self.items.clone();
        Box::pin(async move { Ok(Box::new(Items { items }) as Box<dyn ProviderStream>) })
    }
}

struct Items {
    items: Vec<Result<Chunk, ProviderError>>,
}

impl ProviderStream for Items {
    fn next(
        &mut self,
    ) -> Pin<Box<dyn Future<Output = Option<Result<Chunk, ProviderError>>> + Send + '_>> {
        let next = (!self.items.is_empty()).then(|| self.items.remove(0));
        Box::pin(async move { next })
    }
}

fn text_chunk(text: &str) -> Result<Chunk, ProviderError> {
    Ok(Chunk {
        r#type: ChunkType::Text,
        text: text.to_owned(),
        ..Default::default()
    })
}

fn usage_chunk(finish_reason: &str) -> Result<Chunk, ProviderError> {
    Ok(Chunk {
        r#type: ChunkType::Usage,
        usage: Some(Usage {
            prompt_tokens: 120,
            completion_tokens: 8,
            total_tokens: 128,
            finish_reason: finish_reason.to_owned(),
            ..Default::default()
        }),
        ..Default::default()
    })
}

/// Records what the runtime's sink received.
#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
}

impl Recorder {
    fn events(&self) -> Vec<Event> {
        self.events.lock().expect("recorder lock").clone()
    }
}

impl Sink for Recorder {
    fn emit(&self, event: Event) {
        self.events.lock().expect("recorder lock").push(event);
    }

    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

/// The runtime a frontend opens drafts proposals through the same bounded call
/// the mount serves: `TurnController::new` binds the session's own provider and
/// sink (Go `side_models.go` `commitMessenger`), so a proposal carries the
/// model's message and the call bills the caller's `commit-message` source.
#[tokio::test]
async fn a_runtime_built_with_a_model_answers_a_drafted_proposal_and_bills_the_call() {
    if !git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = staged_workspace("note.txt", "one line\n");
    let provider = Scripted::text(vec![
        text_chunk("feat(session): add a note"),
        usage_chunk("stop"),
    ]);
    let recorder = Arc::new(Recorder::default());
    let ctrl = TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "test kernel".to_owned(),
            ..AgentConfig::default()
        },
        provider: provider.clone(),
        registry: Arc::new(Registry::new()),
        sink: recorder.clone(),
        workspace_root: dir.path().to_string_lossy().into_owned(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    });
    let proposal = ctrl.propose_commit("", None).await.expect("a proposal");
    assert_eq!(proposal.message, "feat(session): add a note");
    assert_eq!(proposal.draft_failure, None);
    assert_eq!(
        provider.tools(),
        vec![0],
        "the bounded call carries no tools"
    );
    let events = recorder.events();
    assert_eq!(events.len(), 1, "{events:?}");
    let usage = events[0].usage.as_ref().expect("the usage frame");
    assert_eq!(usage.source, "commit-message");
    assert_eq!(events[0].model_ref, "relay/m");
}
