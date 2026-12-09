use std::fs;
use std::path::PathBuf;

use super::*;

fn write(root: &std::path::Path, relative: &str, body: &str) -> PathBuf {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(&path, body).expect("write");
    path
}

fn bodies(documents: &[Document]) -> Vec<&str> {
    documents.iter().map(|doc| doc.body.as_str()).collect()
}

#[test]
fn resolves_documents_in_precedence_order_and_prefers_specific_duplicates() {
    let root = tempfile::tempdir().expect("tmp");
    let user = root.path().join("user");
    let project = root.path().join("project");
    write(&user, "REASONIX.md", "duplicate");
    write(&user, "AGENTS.md", "user unique");
    write(&project, "REASONIX.md", "duplicate");
    write(&project, "AGENTS.md", "project unique");
    write(&project, "AGENTS.local.md", "local unique");

    let resolution = resolve(ResolveOptions {
        target_dir: project.clone(),
        user_dir: user,
        ..ResolveOptions::default()
    });

    assert_eq!(
        bodies(&resolution.documents),
        ["user unique", "duplicate", "project unique", "local unique"]
    );
    for (index, document) in resolution.documents.iter().enumerate() {
        assert_eq!(document.order, index);
    }
    assert_eq!(resolution.documents[1].scope, Scope::Project);
    assert!(resolution.diagnostics.is_empty());
}

#[test]
fn resolves_only_the_workspace_ancestor_chain() {
    let root = tempfile::tempdir().expect("tmp");
    let project = root.path().join("project");
    let target = project.join("services/api");
    let sibling = project.join("services/web");
    write(root.path(), "AGENTS.md", "outside");
    write(&project, "AGENTS.md", "project");
    write(&project, "services/AGENTS.md", "ancestor");
    write(&target, "AGENTS.md", "target");
    write(&sibling, "AGENTS.md", "sibling");

    let resolution = resolve(ResolveOptions {
        workspace_root: project.clone(),
        target_dir: target,
        ..ResolveOptions::default()
    });

    assert_eq!(
        bodies(&resolution.documents),
        ["project", "ancestor", "target"]
    );
    assert_eq!(resolution.documents[1].scope, Scope::Ancestor);
    assert_eq!(resolution.documents[2].depth, 2);
}

#[test]
fn expands_shared_imports_once_across_convention_documents() {
    let root = tempfile::tempdir().expect("tmp");
    write(root.path(), "REASONIX.md", "SHARED RULE");
    write(root.path(), "AGENTS.md", "AGENTS HEADER\n@REASONIX.md");
    write(root.path(), "CLAUDE.md", "CLAUDE HEADER\n@REASONIX.md");

    let resolution = resolve(ResolveOptions {
        target_dir: root.path().to_path_buf(),
        ..ResolveOptions::default()
    });
    let joined = resolution
        .documents
        .iter()
        .map(|doc| doc.body.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    assert_eq!(joined.matches("SHARED RULE").count(), 1);
    assert!(joined.contains("already loaded above"));
    assert!(joined.contains("AGENTS HEADER"));
    assert!(joined.contains("CLAUDE HEADER"));
    assert!(resolution.diagnostics.is_empty());
}

#[test]
fn reports_outside_unreadable_and_cyclic_imports() {
    let root = tempfile::tempdir().expect("tmp");
    write(root.path(), "a.md", "A\n@b.md\n@../secret.md\n@missing.md");
    write(root.path(), "b.md", "B\n@a.md");
    let agents = write(root.path(), "AGENTS.md", "@a.md");

    let resolution = resolve(ResolveOptions {
        target_dir: root.path().to_path_buf(),
        ..ResolveOptions::default()
    });
    let codes = resolution
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect::<Vec<_>>();

    assert!(codes.contains(&"import_outside_source"));
    assert!(codes.contains(&"import_unreadable"));
    assert!(codes.contains(&"import_cycle"));
    assert_eq!(
        resolution
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.path.as_path() == std::path::Path::new("../secret.md"))
            .expect("outside import")
            .code,
        DiagnosticCode::ImportOutsideSource
    );
    assert_eq!(
        resolution
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == DiagnosticCode::ImportUnreadable)
            .expect("unreadable")
            .message,
        format!(
            "instruction import {:?} could not be read",
            root.path().join("missing.md")
        )
    );
    assert_eq!(
        resolution
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == DiagnosticCode::ImportCycle)
            .expect("cycle")
            .message,
        format!(
            "instruction import cycle from {:?} to {:?}",
            root.path().join("b.md"),
            root.path().join("a.md")
        )
    );
    assert_eq!(resolution.documents.len(), 1);
    assert!(
        resolution.documents[0]
            .body
            .contains("skipped: import cycle")
    );
    assert_eq!(
        resolution
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == DiagnosticCode::ImportCycle)
            .expect("cycle")
            .source_path,
        root.path().join("b.md")
    );
    assert_eq!(
        resolution
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == DiagnosticCode::ImportCycle)
            .expect("cycle")
            .line,
        2
    );
    assert_eq!(fs::read_to_string(agents).expect("read"), "@a.md");
}

#[test]
fn renders_stable_provider_paths_and_unverified_markers() {
    let render = |base: &std::path::Path| {
        let project = base.join("project");
        let target = project.join("services/api");
        write(&project, "AGENTS.md", "Project rule.");
        write(&target, "AGENTS.local.md", "Local rule.");
        let documents = resolve(ResolveOptions {
            workspace_root: project,
            target_dir: target,
            ..ResolveOptions::default()
        })
        .documents;
        block(&mark_unverified(&documents))
    };

    let first_root = tempfile::tempdir().expect("tmp");
    let second_root = tempfile::tempdir().expect("tmp");
    let first = render(first_root.path());
    let second = render(second_root.path());

    assert_eq!(first, second);
    assert!(first.contains("workspace/AGENTS.md (project, unverified, applies to workspace)"));
    assert!(first.contains("workspace/services/api/AGENTS.local.md (local, unverified"));
    assert!(!first.contains(first_root.path().to_str().expect("path")));
    assert!(!first.contains(second_root.path().to_str().expect("path")));
}

#[test]
fn classifies_import_targets_and_host_check_lines() {
    assert_eq!(
        import_targets("@docs/setup.md\n@./notes.txt\n@/abs/path.md\n@mention\n@\n@a/b and more"),
        ["docs/setup.md", "./notes.txt", "/abs/path.md"]
    );
    let documents = [Document {
        path: PathBuf::from("AGENTS.md"),
        scope: Scope::Project,
        body: "# Rules\n## Reasonix host checks\n- verify: go test ./...\n* verify: git diff --check\n- sensitive: internal/auth/**\n## Other\n- verify: ignored".into(),
        ..Document::default()
    }];
    let checks = extract_host_checks(&documents);
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].command, "go test ./...");
    assert_eq!(checks[0].source_path, PathBuf::from("AGENTS.md"));
    assert_eq!(checks[0].line, 3);
    assert_eq!(extract_sensitive_paths(&documents), ["internal/auth/**"]);
}

#[cfg(unix)]
#[test]
fn rejects_direct_document_symlink_outside_boundary() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("tmp");
    let outside = tempfile::tempdir().expect("tmp");
    let secret = write(outside.path(), "secret.md", "SECRET");
    symlink(&secret, root.path().join("AGENTS.md")).expect("symlink");

    let resolution = resolve(ResolveOptions {
        target_dir: root.path().to_path_buf(),
        ..ResolveOptions::default()
    });
    assert!(resolution.documents.is_empty());
    assert_eq!(resolution.diagnostics.len(), 1);
    assert_eq!(
        resolution.diagnostics[0].code,
        DiagnosticCode::DocumentSymlinkEscape
    );
}

#[cfg(unix)]
#[test]
fn allows_direct_document_symlink_inside_boundary() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("tmp");
    let target = write(root.path(), "docs/rules.md", "Use concise replies.");
    symlink(&target, root.path().join("AGENTS.md")).expect("symlink");

    let resolution = resolve(ResolveOptions {
        target_dir: root.path().to_path_buf(),
        ..ResolveOptions::default()
    });
    assert_eq!(bodies(&resolution.documents), ["Use concise replies."]);
    assert!(resolution.diagnostics.is_empty());
}
