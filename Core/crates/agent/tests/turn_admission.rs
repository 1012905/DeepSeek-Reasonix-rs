//! TOOL-007: the tool round runs the host's target-access admission before a
//! file call executes (Go `applyTargetAccess` in `execute_one`). A session that
//! bound no path policy refuses a resolvable file call instead of running it
//! unconfined, and a bound policy refuses the target it does not cover.

mod support;

use std::sync::Arc;

use reasonix_agent::seams::TargetAccessSeam;
use reasonix_tools::Registry;
use reasonix_tools::abi::{CallContext, Tool};
use reasonix_tools::builtin::WriteFileTool;
use reasonix_tools::builtin::target_access::{CODE_TARGET_ACCESS_UNCONFIGURED, TargetAccessCheck};
use serde_json::Value;

use support::{
    Fixture, chunked_sse, fixture, serve_responses, text_frame, tool_call_frame, usage_frame,
};

/// A writer that would happily write inside `workspace` on its own, so a
/// blocked call proves the admission gate stopped it rather than the tool's
/// own confinement.
fn writer_registry(workspace: &std::path::Path) -> Arc<Registry> {
    let registry = Registry::new();
    registry.add(Arc::new(WriteFileTool {
        roots: vec![workspace.to_string_lossy().into_owned()],
        work_dir: workspace.to_string_lossy().into_owned(),
        ..WriteFileTool::default()
    }));
    Arc::new(registry)
}

/// The production adapter: the seam runs the assembled policy's own check.
struct AssembledCheck(TargetAccessCheck);

impl TargetAccessSeam for AssembledCheck {
    fn check(
        &self,
        tool: &dyn Tool,
        ctx: &CallContext,
        args: &Value,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.0.check(tool, ctx, args)
    }
}

fn write_call(target: &std::path::Path, content: &str) -> String {
    format!(
        r#"{{"path":"{}","content":"{content}"}}"#,
        target.to_string_lossy().replace('\\', "/")
    )
}

async fn one_write_round(args: &str) -> String {
    serve_responses(vec![
        chunked_sse(&[
            &tool_call_frame(0, "call_1", "write_file", args),
            &usage_frame(20, 15, "tool_calls"),
            "[DONE]",
        ]),
        chunked_sse(&[&text_frame("done."), &usage_frame(40, 6, "stop"), "[DONE]"]),
    ])
    .await
}

#[tokio::test]
async fn a_file_call_without_a_bound_policy_is_refused_before_it_runs() {
    let dir = tempfile::tempdir().expect("tmp");
    let workspace = dir.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let target = workspace.join("note.txt");
    let base = one_write_round(&write_call(&target, "would have landed")).await;
    let Fixture { agent, session, .. } = fixture(&base, writer_registry(&workspace)).await;

    agent.run("write the note").await.expect("turn");

    let msgs = session.snapshot();
    assert_eq!(msgs.len(), 4, "{msgs:?}");
    assert!(
        msgs[2].content.contains(CODE_TARGET_ACCESS_UNCONFIGURED),
        "the fail-closed refusal names the missing policy: {}",
        msgs[2].content
    );
    assert!(!target.exists(), "the refused call never reached the tool");
}

#[tokio::test]
async fn a_bound_policy_refuses_a_write_outside_its_roots() {
    let dir = tempfile::tempdir().expect("tmp");
    let workspace = dir.path().join("proj");
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let target = workspace.join("note.txt");
    let base = one_write_round(&write_call(&target, "escaped")).await;
    let Fixture { agent, session, .. } = fixture(&base, writer_registry(&workspace)).await;
    agent.set_target_access(Arc::new(AssembledCheck(TargetAccessCheck::new(
        vec![elsewhere.to_string_lossy().into_owned()],
        Vec::new(),
        Vec::new(),
        None,
    ))));

    agent.run("write the note").await.expect("turn");

    let msgs = session.snapshot();
    assert!(
        msgs[2].content.contains("workspace.write_outside_scope"),
        "the refusal keeps its typed code: {}",
        msgs[2].content
    );
    assert!(!target.exists(), "the refused call never reached the tool");
}

#[tokio::test]
async fn a_bound_policy_admits_the_write_under_its_roots() {
    let dir = tempfile::tempdir().expect("tmp");
    let workspace = dir.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let target = workspace.join("note.txt");
    let base = one_write_round(&write_call(&target, "admitted")).await;
    let Fixture { agent, session, .. } = fixture(&base, writer_registry(&workspace)).await;
    agent.set_target_access(Arc::new(AssembledCheck(TargetAccessCheck::new(
        vec![workspace.to_string_lossy().into_owned()],
        Vec::new(),
        Vec::new(),
        None,
    ))));

    agent.run("write the note").await.expect("turn");

    let msgs = session.snapshot();
    assert!(
        msgs[2].tool_failure.is_none(),
        "an admitted call is not a refusal: {}",
        msgs[2].content
    );
    let written = std::fs::read_to_string(&target).expect("the admitted call wrote the file");
    assert_eq!(written, "admitted");
}

/// A directory link under another name, so one directory answers to two
/// spellings on every platform (`/var` vs `/private/var`, an 8.3 short name
/// vs its long form). Answers false where Windows refuses the link for want of
/// a privilege, which is the machine's state rather than a verdict on admission.
fn dir_link(target: &std::path::Path, link: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        match std::os::windows::fs::symlink_dir(target, link) {
            Ok(()) => true,
            Err(e) if e.raw_os_error() == Some(1314) => {
                eprintln!("no privilege for directory symlinks; this case needs an elevated shell");
                false
            }
            Err(e) => panic!("directory link: {e}"),
        }
    }
}

/// The bound root and the write target name one directory under two
/// spellings; admission decides on the directory, not on the spelling.
#[tokio::test]
async fn a_bound_policy_admits_a_root_spelled_through_a_link() {
    let dir = tempfile::tempdir().expect("tmp");
    let workspace = dir.path().join("proj");
    let alias = dir.path().join("alias");
    std::fs::create_dir_all(&workspace).unwrap();
    if !dir_link(&workspace, &alias) {
        return;
    }
    let target = alias.join("note.txt");
    let base = one_write_round(&write_call(&target, "admitted")).await;
    let Fixture { agent, session, .. } = fixture(&base, writer_registry(&workspace)).await;
    agent.set_target_access(Arc::new(AssembledCheck(TargetAccessCheck::new(
        vec![alias.to_string_lossy().into_owned()],
        Vec::new(),
        Vec::new(),
        None,
    ))));

    agent.run("write the note").await.expect("turn");

    let msgs = session.snapshot();
    assert!(
        msgs[2].tool_failure.is_none(),
        "a root reached through a link names the directory it resolves to: {}",
        msgs[2].content
    );
    let written = std::fs::read_to_string(workspace.join("note.txt"))
        .expect("the admitted call wrote through the link");
    assert_eq!(written, "admitted");
}
