//! TOOL-007: the roots, reach, declared write paths and target-access admission
//! facts are read off the *assembled* live registry, not off a name table
//! (tools.md §1.12, Go `internal/tools/builtin/roots.go` /
//! `target_access.go`). The host composition root builds the registry once;
//! every fact a runner needs before dispatch must come from that object.

#![forbid(unsafe_code)]

use reasonix_tools::abi::CallContext;
use reasonix_tools::builtin::editsource;
use reasonix_tools::builtin::target_access::{
    CODE_TARGET_ACCESS_UNCONFIGURED, unconfigured_file_access,
};
use reasonix_tools::registry::REACH_LOCAL_READ;
use reasonix_tools::roots::{RootKind, roots_of};
use reasonix_tools::wiring::{WireEnv, assemble_registry, assemble_tools_with_env};
use serde_json::json;

fn workspace() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp workspace")
}

fn wire(root: &tempfile::TempDir) -> WireEnv {
    WireEnv::new(root.path().to_string_lossy().into_owned())
}

/// The directory a spelling names, in the form a declared write path carries:
/// resolved to the physical directory, without Windows' verbatim `\\?\`
/// prefix. `canonical_write_path` resolves existing ancestors, so a root
/// reached through `/var` vs `/private/var` or an 8.3 short name vs its long
/// form declares the directory and not the spelling the caller happened to
/// use; the writers themselves keep the caller's spelling for what they write.
fn physical(path: &std::path::Path) -> std::path::PathBuf {
    let resolved = std::fs::canonicalize(path).expect("resolvable directory");
    std::path::PathBuf::from(
        resolved
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_owned(),
    )
}

#[test]
fn assembled_readers_declare_the_workspace_root_and_local_read_reach() {
    // Go `workspaceRoots` behind every reader's `RootsFor`: the call acts
    // under the project folder, and every host-confined reader states
    // `REACH_LOCAL_READ` (it starts no program and touches no network).
    let dir = workspace();
    let env = wire(&dir);
    let assembled = assemble_tools_with_env(&env);

    for (name, args) in [
        ("read_file", json!({"path": "src/main.rs"})),
        ("ls", json!({"path": "src"})),
        ("glob", json!({"pattern": "**/*.rs"})),
        ("code_index", json!({"path": "src"})),
    ] {
        let roots = assembled.roots(name, &args);
        assert_eq!(
            roots.len(),
            1,
            "{name} must name exactly the project folder, not an empty list"
        );
        assert_eq!(roots[0].kind, RootKind::Workspace, "{name}");
        assert_eq!(roots[0].path, env.workspace_root, "{name}");
        assert_eq!(
            assembled.reach(name),
            REACH_LOCAL_READ,
            "{name} must state local-read reach"
        );
    }

    // The shell always acts in the project folder, whatever the command spells.
    let bash_roots = assembled.roots("bash", &json!({"command": "echo hi"}));
    assert_eq!(bash_roots.len(), 1);
    assert_eq!(bash_roots[0].kind, RootKind::Workspace);
    assert_eq!(bash_roots[0].path, env.workspace_root);
}

#[test]
fn a_path_outside_the_workspace_names_no_root() {
    // Go `workspaceRoots`: an absolute path outside the project folder does
    // not make the project folder a root of that call — and it does not invent
    // a root for the target either.
    let dir = workspace();
    let other = workspace();
    let env = wire(&dir);
    let assembled = assemble_tools_with_env(&env);

    let outside = other.path().join("x.rs").to_string_lossy().into_owned();
    let roots = assembled.roots("read_file", &json!({"path": outside}));
    assert!(
        roots.is_empty(),
        "an out-of-workspace target must not claim the workspace root"
    );
}

#[test]
fn assembled_writers_declare_the_paths_they_will_write_before_running() {
    // Go `WritePathResolver.WritePaths` on the writer family: admission
    // refuses on a path the call would have written, so the answer has to be
    // available without executing the tool.
    let dir = workspace();
    let env = wire(&dir);
    let assembled = assemble_tools_with_env(&env);
    let target = physical(dir.path()).join("src").join("main.rs");

    for name in [
        "write_file",
        "edit_file",
        "multi_edit",
        "delete_range",
        "delete_symbol",
        "notebook_edit",
    ] {
        let args = json!({
            "path": "src/main.rs",
            "content": "fn main() {}\n",
            "edits": [],
            "new_string": "",
        });
        assert!(assembled.writes_named_paths(name), "{name}");
        let declared = assembled
            .declared_write_paths(name, &CallContext::new(), &args)
            .unwrap_or_else(|| panic!("{name} must resolve its write target"))
            .unwrap_or_else(|message| panic!("{name}: {message}"));
        assert_eq!(declared.len(), 1, "{name} writes one path");
        assert!(
            declared[0].ends_with("main.rs"),
            "{name} resolved {}",
            declared[0]
        );
        assert_eq!(
            declared[0],
            target.to_string_lossy().into_owned(),
            "{name} resolves the path against the workspace root"
        );
    }

    // The move tool declares both targets, source first (Go `movePaths`).
    let real = physical(dir.path());
    let source = real.join("a.txt").to_string_lossy().into_owned();
    let destination = real.join("b.txt").to_string_lossy().into_owned();
    let declared = assembled
        .declared_write_paths(
            "move_file",
            &CallContext::new(),
            &json!({"source_path": source, "destination_path": destination}),
        )
        .expect("move_file declares its writes")
        .expect("both targets resolve");
    assert_eq!(declared, vec![source, destination]);
}

#[test]
fn writers_declare_the_directory_the_root_resolves_to_under_two_spellings() {
    // The workspace root is bound through a link, so the root and the
    // directory it names are two spellings of one directory. A declaration
    // compared against the root's own spelling passes only where the machine
    // has no alias (`/var` vs `/private/var`, an 8.3 short name vs its long
    // form); under an alias it must answer for the directory, not the
    // spelling.
    let dir = workspace();
    let real = dir.path().join("real");
    let alias = dir.path().join("alias");
    std::fs::create_dir_all(&real).unwrap();
    if !dir_link(&real, &alias) {
        return;
    }
    let target = physical(&real).join("src").join("main.rs");
    assert_ne!(
        alias.join("src").join("main.rs"),
        target,
        "the link must give the directory a second spelling, or this asserts nothing"
    );

    let env = WireEnv::new(alias.to_string_lossy().into_owned());
    let assembled = assemble_tools_with_env(&env);

    for name in [
        "write_file",
        "edit_file",
        "multi_edit",
        "delete_range",
        "delete_symbol",
        "notebook_edit",
    ] {
        let args = json!({
            "path": "src/main.rs",
            "content": "fn main() {}\n",
            "edits": [],
            "new_string": "",
        });
        let declared = assembled
            .declared_write_paths(name, &CallContext::new(), &args)
            .unwrap_or_else(|| panic!("{name} must resolve its write target"))
            .unwrap_or_else(|message| panic!("{name}: {message}"));
        assert_eq!(
            declared,
            vec![target.to_string_lossy().into_owned()],
            "{name} declares the directory the root names, not the spelling it was bound under"
        );
    }
}

#[test]
fn assembled_admission_refuses_a_write_outside_the_workspace() {
    let dir = workspace();
    let other = workspace();
    let env = wire(&dir);
    let assembled = assemble_tools_with_env(&env);

    let outside = other
        .path()
        .join("escape.txt")
        .to_string_lossy()
        .into_owned();
    let error = assembled
        .admit(
            "write_file",
            &CallContext::new(),
            &json!({"path": outside, "content": "escaped"}),
        )
        .expect_err("a write outside the workspace root must be refused");
    assert!(
        error.to_string().contains("workspace.write_outside_scope"),
        "the refusal keeps its typed code: {error}"
    );

    // Inside the root the same call is admitted.
    assembled
        .admit(
            "write_file",
            &CallContext::new(),
            &json!({"path": "inside.txt", "content": "ok"}),
        )
        .expect("a write under the workspace root is admitted");
}

#[test]
fn assembled_admission_refuses_a_read_outside_the_read_roots() {
    // Go `checkReadTargetAccess`: the read roots are the session's read scope;
    // a reader naming a path outside them is refused before it opens anything.
    let dir = workspace();
    let read_root = workspace();
    let env = wire(&dir).with_read_roots(
        vec![read_root.path().to_string_lossy().into_owned()],
        Vec::new(),
    );
    let assembled = assemble_tools_with_env(&env);

    let outside = dir.path().join("notes.txt").to_string_lossy().into_owned();
    let error = assembled
        .admit("read_file", &CallContext::new(), &json!({"path": outside}))
        .expect_err("a read outside the read roots must be refused");
    assert!(
        error.to_string().contains("workspace.read_outside_scope"),
        "the refusal keeps its typed code: {error}"
    );

    let inside = read_root
        .path()
        .join("notes.txt")
        .to_string_lossy()
        .into_owned();
    assembled
        .admit("read_file", &CallContext::new(), &json!({"path": inside}))
        .expect("a read under a read root is admitted");
}

#[test]
fn assembled_admission_refuses_a_forbidden_read() {
    let dir = workspace();
    let forbidden = workspace();
    let env = wire(&dir).with_read_roots(
        Vec::new(),
        vec![forbidden.path().to_string_lossy().into_owned()],
    );
    let assembled = assemble_tools_with_env(&env);

    let path = forbidden
        .path()
        .join("secret.txt")
        .to_string_lossy()
        .into_owned();
    let error = assembled
        .admit("read_file", &CallContext::new(), &json!({"path": path}))
        .expect_err("a path on the forbidden-read list must be refused");
    assert!(
        error.to_string().contains("workspace.read_forbidden"),
        "the refusal keeps its typed code: {error}"
    );
}

#[test]
fn the_overwriting_writer_renames_the_read_policy_refusal() {
    // Go `checkOverwriteReadAccess`: write_file reads the file it overwrites,
    // so a read-policy refusal is renamed to name the write action.
    let dir = workspace();
    let read_root = workspace();
    let env = wire(&dir).with_read_roots(
        vec![read_root.path().to_string_lossy().into_owned()],
        Vec::new(),
    );
    let assembled = assemble_tools_with_env(&env);

    let error = assembled
        .admit(
            "write_file",
            &CallContext::new(),
            &json!({"path": "inside.txt", "content": "x"}),
        )
        .expect_err("overwrite cannot read the existing content under this policy");
    assert!(
        error
            .to_string()
            .contains(editsource::CODE_OVERWRITE_READ_OUTSIDE_SCOPE),
        "write_file's refusal names the overwrite action: {error}"
    );
}

#[test]
fn a_file_call_with_no_bound_policy_is_refused_as_unconfigured() {
    // Go `UnconfiguredFileAccess`: a session that bound no path policy refuses
    // a resolvable file call outright rather than run it unconfined; a tool
    // that reaches files through a program it runs is not a file call.
    let registry = assemble_registry("C:/work/space");
    for name in ["read_file", "write_file", "edit_file"] {
        let tool = registry.get(name).expect("assembled tool");
        let refusal = unconfigured_file_access(tool.as_ref())
            .unwrap_or_else(|| panic!("{name} must be a file call"));
        assert_eq!(refusal.code, CODE_TARGET_ACCESS_UNCONFIGURED, "{name}");
        assert_eq!(
            refusal.message,
            "File access policy is not configured; this file operation cannot run."
        );
    }
    let bash = registry.get("bash").expect("bash is assembled");
    assert!(
        unconfigured_file_access(bash.as_ref()).is_none(),
        "bash is not a file call: its targets are the command's, not the arguments'"
    );
}

#[test]
fn non_file_calls_are_admitted_without_a_path_policy() {
    let dir = workspace();
    let assembled = assemble_tools_with_env(&wire(&dir));
    assembled
        .admit("bash", &CallContext::new(), &json!({"command": "echo hi"}))
        .expect("bash naming no file target needs no path policy");

    let roots = roots_of(
        assembled.registry().get("bash").unwrap().as_ref(),
        &json!({"command": "echo hi"}),
    );
    assert_eq!(roots.len(), 1, "bash still declares where it runs");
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

#[test]
fn assembled_admission_admits_a_read_root_spelled_through_a_link() {
    // The bound read root and the read target name one directory under two
    // spellings; admission decides on the directory, not on the spelling.
    let dir = workspace();
    let scope = dir.path().join("scope");
    let other = dir.path().join("other");
    let alias = dir.path().join("alias");
    std::fs::create_dir_all(&scope).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    if !dir_link(&scope, &alias) {
        return;
    }
    std::fs::write(scope.join("note.txt"), "ok").unwrap();

    let env = wire(&dir).with_read_roots(vec![alias.to_string_lossy().into_owned()], Vec::new());
    let assembled = assemble_tools_with_env(&env);

    let inside = alias.join("note.txt").to_string_lossy().into_owned();
    assembled
        .admit("read_file", &CallContext::new(), &json!({"path": inside}))
        .expect("a root reached through a link names the directory it resolves to");

    // A sibling of the directory the root names stays outside it.
    let sibling = other.join("evil.txt").to_string_lossy().into_owned();
    let error = assembled
        .admit("read_file", &CallContext::new(), &json!({"path": sibling}))
        .expect_err("a sibling of the linked directory is not inside the root");
    assert!(
        error.to_string().contains("workspace.read_outside_scope"),
        "the refusal keeps its typed code: {error}"
    );

    // A link inside the root that leaves it is still an escape.
    let escape = scope.join("out");
    if !dir_link(&other, &escape) {
        return;
    }
    let escaped = escape.join("evil.txt").to_string_lossy().into_owned();
    let error = assembled
        .admit("read_file", &CallContext::new(), &json!({"path": escaped}))
        .expect_err("a link inside the root that leaves it is still an escape");
    assert!(
        error.to_string().contains("workspace.read_outside_scope"),
        "the refusal keeps its typed code: {error}"
    );
}

#[test]
fn assembled_admission_refuses_a_forbidden_root_spelled_through_a_link() {
    // The deny list resolves too: a forbidden root reached through a link
    // while the target is spelled through the directory it names is the same
    // directory, and an unresolved deny root is a read nobody refuses.
    let dir = workspace();
    let hidden = dir.path().join("hidden");
    let alias = dir.path().join("alias");
    std::fs::create_dir_all(&hidden).unwrap();
    if !dir_link(&hidden, &alias) {
        return;
    }
    std::fs::write(hidden.join("note.txt"), "secret").unwrap();

    let env = wire(&dir).with_read_roots(Vec::new(), vec![alias.to_string_lossy().into_owned()]);
    let assembled = assemble_tools_with_env(&env);

    let path = hidden.join("note.txt").to_string_lossy().into_owned();
    let error = assembled
        .admit("read_file", &CallContext::new(), &json!({"path": path}))
        .expect_err("the forbidden directory is forbidden under either spelling");
    assert!(
        error.to_string().contains("workspace.read_forbidden"),
        "the refusal keeps its typed code: {error}"
    );
}
