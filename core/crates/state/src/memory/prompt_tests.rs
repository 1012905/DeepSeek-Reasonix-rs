use std::fs;
use std::path::{Path, PathBuf};

use super::prompt::load_with_options;
use super::*;
use crate::instruction;

fn write(path: &std::path::Path, body: &str) -> PathBuf {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, body).expect("write");
    path.to_path_buf()
}

fn document(body: &str) -> instruction::Document {
    instruction::Document {
        path: PathBuf::from("/project/AGENTS.md"),
        scope: instruction::Scope::Project,
        directory: PathBuf::from("/project"),
        body: body.into(),
        ..instruction::Document::default()
    }
}

#[test]
fn empty_memory_compose_is_byte_identical() {
    let base = "You are a helpful coding agent.\nBe concise.";
    assert_eq!(compose(base, &Set::default()), base);
    assert_eq!(compose("BASE", &Set::default()), "BASE");
}

#[test]
fn background_block_names_tools_without_listing_fact_index() {
    let root = tempfile::tempdir().expect("tmp");
    let empty = root.path().join("empty");
    let full = root.path().join("full");
    write(&full.join("MEMORY.md"), "- [a fact](a.md) — hook\n");
    let first = Set {
        store: Store::new(&empty),
        ..Set::default()
    }
    .background_block();
    let second = Set {
        store: Store::new(&full),
        ..Set::default()
    }
    .background_block();

    assert_eq!(first, second);
    assert!(first.contains("`remember`"));
    assert!(first.contains("`memory` tool"));
    assert!(!first.contains("a fact"));
}

#[test]
fn compose_appends_memory_but_leaves_instructions_to_the_turn() {
    let set = Set {
        docs: vec![document("Use tabs.")],
        store: Store::new("/memory/project"),
        ..Set::default()
    };
    let composed = compose("BASE PROMPT\n", &set);

    assert_eq!(
        composed,
        format!("BASE PROMPT\n\n{}", set.background_block())
    );
    assert!(!composed.contains("Use tabs."));
    assert!(set.instructions_block().contains("Use tabs."));
    assert!(
        set.static_context().find("# Memory").unwrap()
            < set.static_context().find("Use tabs.").unwrap()
    );
}

#[test]
fn static_context_places_background_before_instructions() {
    let set = Set {
        docs: vec![document("Always run tests.")],
        store: Store::new("/memory/project"),
        ..Set::default()
    };
    let block = set.static_context();

    assert!(block.contains("# Memory"));
    assert!(block.contains("# Instructions"));
    assert!(block.find("# Memory").unwrap() < block.find("# Instructions").unwrap());
    assert!(!block.contains("/memory/project"));
    assert!(!block.contains("/project/AGENTS.md"));
    assert_eq!(block, set.static_context());
}

#[test]
fn load_discovers_instructions_and_preserves_precedence() {
    let root = tempfile::tempdir().expect("tmp");
    let user = root.path().join("user");
    let project = root.path().join("project");
    write(&user.join("REASONIX.md"), "USER LEVEL");
    write(&project.join("REASONIX.md"), "PROJECT LEVEL");
    write(&project.join("REASONIX.local.md"), "LOCAL LEVEL");

    let set = load(Options {
        cwd: project,
        user_dir: user,
        ..Options::default()
    });
    let scopes = set.docs.iter().map(|doc| doc.scope).collect::<Vec<_>>();
    assert_eq!(
        scopes,
        [
            instruction::Scope::User,
            instruction::Scope::Project,
            instruction::Scope::Local
        ]
    );
    let block = set.static_context();
    assert!(block.find("USER LEVEL").unwrap() < block.find("PROJECT LEVEL").unwrap());
    assert!(block.find("PROJECT LEVEL").unwrap() < block.find("LOCAL LEVEL").unwrap());
}

#[test]
fn load_includes_only_unshadowed_global_pinned_guidance() {
    let root = tempfile::tempdir().expect("tmp");
    let user = root.path().join("user");
    let project = root.path().join("project");
    fs::create_dir_all(&project).expect("mkdir");
    let store = Store::store_for(&user, &project);
    store
        .save(Memory {
            name: "response-style".into(),
            description: "global style".into(),
            fact_type: FactType::Feedback,
            scope: Some(FactScope::Global),
            body: "Always be verbose.".into(),
            ..Memory::default()
        })
        .expect("save global");
    store
        .save(Memory {
            name: "response-style".into(),
            description: "project style".into(),
            fact_type: FactType::Feedback,
            scope: Some(FactScope::Project),
            body: "Be concise in this project.".into(),
            ..Memory::default()
        })
        .expect("save project");
    store
        .save(Memory {
            name: "language".into(),
            description: "global language".into(),
            fact_type: FactType::User,
            scope: Some(FactScope::Global),
            body: "Answer in Chinese.".into(),
            ..Memory::default()
        })
        .expect("save language");

    let set = load(Options {
        cwd: project,
        user_dir: user,
        ..Options::default()
    });
    let names = set
        .pinned_guidance
        .iter()
        .map(|memory| memory.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["language"]);
    assert!(!set.static_context().contains("Always be verbose."));
    assert!(set.static_context().contains("Answer in Chinese."));
}

#[test]
fn load_drops_expired_pinned_guidance() {
    let root = tempfile::tempdir().expect("tmp");
    let user = root.path().join("user");
    let project = root.path().join("project");
    fs::create_dir_all(&project).expect("mkdir");
    let store = Store::store_for(&user, &project);
    store
        .save(Memory {
            name: "expired".into(),
            description: "old preference".into(),
            fact_type: FactType::User,
            scope: Some(FactScope::Global),
            body: "OLD BODY".into(),
            expires_at: Some(chrono::Utc::now() - chrono::Duration::hours(1)),
            ..Memory::default()
        })
        .expect("save");

    let set = load(Options {
        cwd: project,
        user_dir: user,
        ..Options::default()
    });
    assert!(set.pinned_guidance.is_empty());
    assert!(!set.static_context().contains("OLD BODY"));
}

#[test]
fn prefix_cost_counts_trimmed_pinned_body_runes_only() {
    let set = Set {
        pinned_guidance: vec![Memory {
            body: "  界 always\n ".into(),
            ..Memory::default()
        }],
        opts: Options {
            pinned_budget_chars: 4000,
            recall_limit: 12,
            recall_max_chars: 9000,
            ..Options::default()
        },
        ..Set::default()
    };
    let cost = set.prefix_cost();

    assert_eq!(cost.pinned, 1);
    assert_eq!(cost.pinned_chars, "界 always".chars().count() as i64);
    assert_eq!(cost.budget, 4000);
    assert_eq!(cost.total(), cost.pinned_chars);
    let options = set.load_options();
    assert_eq!(options.pinned_budget_chars, 4000);
    assert_eq!(options.recall_limit, 12);
    assert_eq!(options.recall_max_chars, 9000);
}

#[test]
fn memory_ablation_keeps_instructions_and_hides_every_store_projection() {
    let root = tempfile::tempdir().expect("tmp");
    let user = root.path().join("user");
    let project = root.path().join("project");
    write(&project.join("AGENTS.md"), "KEEP INSTRUCTION");
    let store = Store::store_for(&user, &project);
    store
        .save(Memory {
            name: "preference".into(),
            description: "preference".into(),
            fact_type: FactType::User,
            scope: Some(FactScope::Global),
            body: "HIDDEN BODY".into(),
            ..Memory::default()
        })
        .expect("save");

    let set = load_with_options(
        Options {
            cwd: project,
            user_dir: user,
            ..Options::default()
        },
        true,
    );
    assert!(set.instructions_block().contains("KEEP INSTRUCTION"));
    assert!(set.pinned_guidance.is_empty());
    assert!(set.store.dir.as_os_str().is_empty());
    assert!(set.recall.is_none());
    assert!(!set.static_context().contains("HIDDEN BODY"));
}

#[test]
fn doc_path_prefers_existing_convention_then_uses_default() {
    let root = tempfile::tempdir().expect("tmp");
    let project = root.path().join("project");
    let user = root.path().join("user");
    fs::create_dir_all(&project).expect("mkdir");
    fs::create_dir_all(&user).expect("mkdir");
    write(&project.join("AGENTS.md"), "project");
    write(&project.join("AGENTS.local.md"), "local");
    let set = Set {
        cwd: project.clone(),
        user_dir: user.clone(),
        ..Set::default()
    };

    assert_eq!(
        set.doc_path(instruction::Scope::Project),
        project.join("AGENTS.md")
    );
    assert_eq!(
        set.doc_path(instruction::Scope::Local),
        project.join("AGENTS.local.md")
    );
    assert_eq!(
        set.doc_path(instruction::Scope::User),
        user.join("AGENTS.md")
    );
}

#[test]
fn write_doc_accepts_only_discovered_or_canonical_paths_and_adds_one_newline() {
    let root = tempfile::tempdir().expect("tmp");
    let project = root.path().join("project");
    let discovered = write(&project.join("AGENTS.md"), "old");
    let set = Set {
        cwd: project.clone(),
        ..Set::default()
    };

    let written = set.write_doc(&discovered, "new\n\n").expect("write");
    assert_eq!(written, discovered);
    assert_eq!(fs::read_to_string(&discovered).expect("read"), "new\n");
    assert!(set.docs.is_empty());
    assert!(set.write_doc(&project.join("other.md"), "no").is_err());
    assert!(!project.join("other.md").exists());
}

#[test]
fn loaded_recall_uses_its_snapshot_until_the_set_is_reloaded() {
    let root = tempfile::tempdir().expect("tmp");
    let user = root.path().join("user");
    let project = root.path().join("project");
    fs::create_dir_all(&project).expect("mkdir");
    let store = Store::store_for(&user, &project);
    store
        .save(Memory {
            name: "quartz-cache".into(),
            description: "quartz cache description".into(),
            body: "quartz cache body".into(),
            ..Memory::default()
        })
        .expect("save before load");
    let set = load(Options {
        cwd: project.clone(),
        user_dir: user.clone(),
        ..Options::default()
    });
    store
        .save(Memory {
            name: "quartz-new".into(),
            description: "quartz new description".into(),
            body: "quartz new body".into(),
            ..Memory::default()
        })
        .expect("save after load");

    let recalled = set.auto_recall("quartz", RecallOptions::default());
    assert!(
        recalled
            .hits
            .iter()
            .all(|hit| hit.memory.name != "quartz-new")
    );
    assert!(
        recalled
            .hits
            .iter()
            .any(|hit| hit.memory.name == "quartz-cache")
    );
}

#[test]
fn a_stored_store_error_projects_its_typed_code_on_every_recall() {
    let set = Set {
        store_error: Some(Error::StoreUnavailable),
        ..Set::default()
    };

    for _ in 0..2 {
        let recalled = set.auto_recall("specific query", RecallOptions::default());
        assert_eq!(recalled.store_error_code, Some("memory.store_unavailable"));
        assert_eq!(
            recalled.suppression_code,
            Some(SuppressionCode::StoreUnreadable)
        );
        assert!(recalled.block().contains("recall is unavailable"));
    }
}

#[test]
fn document_write_errors_keep_their_typed_codes() {
    let set = Set::default();
    assert_eq!(
        set.write_doc(Path::new(""), "body")
            .expect_err("empty")
            .code(),
        "memory.doc_path_missing"
    );
    assert_eq!(
        set.write_doc(Path::new("other.md"), "body")
            .expect_err("outside")
            .code(),
        "memory.doc_path_not_allowed"
    );
}

#[cfg(unix)]
#[test]
fn write_doc_rejects_a_final_component_symlink() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("tmp");
    let project = root.path().join("project");
    fs::create_dir_all(&project).expect("mkdir");
    let outside = write(&root.path().join("outside.md"), "outside");
    let destination = project.join("AGENTS.md");
    symlink(&outside, &destination).expect("symlink");
    let set = Set {
        cwd: project,
        ..Set::default()
    };

    let error = set.write_doc(&destination, "changed").expect_err("symlink");
    assert_eq!(error.code(), "memory.doc_symlink");
    assert_eq!(fs::read_to_string(outside).expect("read"), "outside");
}

#[test]
fn instructions_block_for_rediscovers_disk_instead_of_the_boot_snapshot() {
    let root = tempfile::tempdir().expect("tmp");
    let project = root.path().join("project");
    write(&project.join("AGENTS.md"), "before");
    let set = Set {
        cwd: project.clone(),
        ..Set::default()
    };
    write(&project.join("AGENTS.md"), "after");

    assert!(set.instructions_block().is_empty());
    assert!(instructions_block_for(set.load_options(), false).contains("after"));
}

#[test]
fn configured_recall_budgets_fill_unset_axes() {
    let set = Set {
        opts: Options {
            recall_limit: 12,
            recall_max_chars: 9000,
            ..Options::default()
        },
        ..Set::default()
    };
    let options = set.with_configured_budgets(RecallOptions::default());
    assert_eq!(options.limit, 12);
    assert_eq!(options.max_chars, 9000);
}
