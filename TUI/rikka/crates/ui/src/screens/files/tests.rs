//! 文件树单元测试：git 标记抬祖先、读失败目录不摊行、`@` 路径的相对化、
//! 贴顶祖先链与跨子树的贴顶回退

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use tui_fs::git::{Code, GitEntry, GitStatus};

use super::actions::mention_text;
use super::tree::{ancestor_rows, collect_rows};
use super::view::sticky_plan;
use super::{DirCache, FilesRow, GitMarks};
use rikka_tui::list::ListCursor;

fn entry(name: &str, dir: bool) -> tui_fs::FsEntry {
    tui_fs::FsEntry {
        name: name.to_owned(),
        path: PathBuf::from("/tree").join(name),
        dir,
        len: 0,
        modified_ms: None,
        hidden: name.starts_with('.'),
    }
}

#[test]
fn an_untracked_directory_marks_its_ancestors_too() {
    let root = Path::new("/repo");
    let status = GitStatus {
        branch: None,
        entries: vec![GitEntry {
            path: root.join("src").join("gen"),
            dir: true,
            code: Code::Untracked,
        }],
    };
    let marks = GitMarks::build(root, &status);
    assert!(marks.dirs.contains_key(&root.join("src").join("gen")));
    assert!(
        marks.dirs.contains_key(&root.join("src")),
        "未跟踪目录要让父目录也带上标记"
    );
}

#[test]
fn an_unreadable_directory_adds_no_rows() {
    let root = PathBuf::from("/tree");
    let child = root.join("denied");
    let mut dirs = BTreeMap::new();
    dirs.insert(
        root.clone(),
        DirCache {
            entries: vec![entry("denied", true)],
            error: None,
            truncated: 0,
        },
    );
    dirs.insert(
        child.clone(),
        DirCache {
            entries: Vec::new(),
            error: Some("permission denied".to_owned()),
            truncated: 0,
        },
    );
    let expanded: BTreeSet<PathBuf> = [child].into();
    let mut rows = Vec::new();
    assert!(!collect_rows(
        &root,
        0,
        &dirs,
        &expanded,
        &GitMarks::default(),
        true,
        &mut rows
    ));
    assert_eq!(rows.len(), 1, "只剩目录行；读失败原因走 toast，不占行");
}

#[test]
fn mention_prefers_the_session_cwd_then_the_root() {
    let root = Path::new("/work/proj");
    let cwd = Path::new("/work/proj/crates");
    let file = Path::new("/work/proj/crates/ui/src/lib.rs");
    assert_eq!(mention_text(Some(cwd), root, file, false), "ui/src/lib.rs");
    assert_eq!(
        mention_text(None, root, file, false),
        "crates/ui/src/lib.rs"
    );
    let outside = Path::new("/elsewhere/a.txt");
    assert_eq!(
        mention_text(Some(cwd), root, outside, false),
        "/elsewhere/a.txt"
    );
}

#[test]
fn directories_get_a_trailing_slash() {
    let root = Path::new("/work");
    let dir = Path::new("/work/src");
    assert_eq!(mention_text(None, root, dir, true), "src/");
    assert_eq!(mention_text(None, root, root, true), "./");
}

fn tree_row(name: &str, depth: u16, dir: bool) -> FilesRow {
    FilesRow {
        path: PathBuf::from("/tree").join(name),
        name: name.to_owned(),
        depth,
        dir,
        expanded: dir,
        hidden: false,
        mark: None,
    }
}

#[test]
fn the_sticky_chain_runs_from_the_outermost_parent_inward() {
    let rows = vec![
        tree_row("src", 0, true),
        tree_row("ui", 1, true),
        tree_row("widget", 2, true),
        tree_row("button.rs", 3, false),
    ];
    assert_eq!(ancestor_rows(&rows, 3), vec![0, 1, 2]);
    assert!(
        ancestor_rows(&rows, 0).is_empty(),
        "根不在行表里，顶层项没有可贴的父目录"
    );
}

#[test]
fn a_deep_window_stacks_its_whole_parent_line() {
    let rows = vec![
        tree_row("a", 0, true),
        tree_row("b", 1, true),
        tree_row("c", 2, true),
        tree_row("f0.rs", 3, false),
        tree_row("f1.rs", 3, false),
        tree_row("f2.rs", 3, false),
        tree_row("f3.rs", 3, false),
    ];
    let mut cursor = ListCursor::default();
    cursor.select(6, rows.len());
    assert_eq!(sticky_plan(&rows, &cursor, 6), vec![0, 1, 2]);
}

#[test]
fn a_long_chain_climbs_one_level_per_round_until_it_settles() {
    // 一层套一层的窗口：扣行之后顶部会落到更深的一层，贴顶行数要一轮轮涨上去
    let mut rows: Vec<FilesRow> = (0..8)
        .map(|depth| tree_row(&format!("d{depth}"), depth, true))
        .collect();
    rows.push(tree_row("deep.rs", 8, false));
    let mut cursor = ListCursor::default();
    cursor.select(8, rows.len());
    assert_eq!(sticky_plan(&rows, &cursor, 8), vec![1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn a_deep_stack_keeps_the_nearest_parents_when_the_body_is_short() {
    let rows = vec![
        tree_row("a", 0, true),
        tree_row("b", 1, true),
        tree_row("c", 2, true),
        tree_row("f.rs", 3, false),
    ];
    let mut cursor = ListCursor::default();
    cursor.select(3, rows.len());
    assert_eq!(
        sticky_plan(&rows, &cursor, 3),
        vec![1, 2],
        "正文只够一行时，留最近的父目录，丢掉最外面那层"
    );
}

#[test]
fn a_state_that_flips_across_a_subtree_boundary_has_no_sticky_rows() {
    let rows = vec![
        tree_row("a", 0, true),
        tree_row("b", 1, true),
        tree_row("c", 2, true),
        tree_row("f.rs", 3, false),
        tree_row("e", 0, true),
        tree_row("g.rs", 1, false),
    ];
    let mut cursor = ListCursor::default();
    cursor.select(5, rows.len());
    // 贴两行会把窗口推进 e 子树（顶层没有祖先），不贴又回到 c 子树，
    // 两个状态互相否定：宁可整块不贴，也不能让画面每帧翻面
    assert!(sticky_plan(&rows, &cursor, 4).is_empty());
}
