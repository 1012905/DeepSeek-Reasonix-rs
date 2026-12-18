use std::path::PathBuf;

use super::dir::{parent_entry, sort_entries};
use super::format::{format_size, format_time};
use super::list::entry_label;
use super::nav::{crumbs, quick_nav};
use super::{
    Entry, EntryKind, FilePickMode, FilePickerOverlay, NavItem, NavSection, SortColumn, SortState,
};

fn sample(kind: EntryKind, name: &str, size: Option<u64>, modified_ms: Option<u64>) -> Entry {
    Entry {
        kind,
        name: name.to_owned(),
        name_lower: name.to_lowercase(),
        path: PathBuf::from(name),
        modified_ms,
        size,
        hidden: false,
    }
}

#[test]
fn entries_sort_directories_first_then_by_name() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Zeta")).unwrap();
    std::fs::create_dir(dir.path().join("alpha")).unwrap();
    std::fs::write(dir.path().join("beta.txt"), b"x").unwrap();
    std::fs::write(dir.path().join("Alpha.txt"), b"x").unwrap();

    let picker =
        FilePickerOverlay::open(FilePickMode::File, Some(dir.path().to_path_buf()), false, 0);
    let names: Vec<&str> = picker.visible().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names.first(), Some(&".."));
    let rest: Vec<&str> = names.iter().skip(1).copied().collect();
    assert_eq!(rest, vec!["alpha", "Zeta", "Alpha.txt", "beta.txt"]);
}

#[test]
fn dir_mode_hides_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("file.txt"), b"x").unwrap();

    let picker =
        FilePickerOverlay::open(FilePickMode::Dir, Some(dir.path().to_path_buf()), false, 0);
    let kinds: Vec<EntryKind> = picker.visible().map(|entry| entry.kind).collect();
    assert!(
        kinds
            .iter()
            .all(|kind| matches!(*kind, EntryKind::Parent | EntryKind::Dir))
    );
}

#[test]
fn the_filter_matches_case_insensitively_and_keeps_the_parent_row() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Src")).unwrap();
    std::fs::create_dir(dir.path().join("docs")).unwrap();

    let mut picker =
        FilePickerOverlay::open(FilePickMode::Dir, Some(dir.path().to_path_buf()), false, 0);
    picker.filter.editor_mut().insert_text("sRc");
    let names: Vec<&str> = picker.visible().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, vec!["..", "Src"]);
    assert_eq!(picker.visible_count(), 2);
}

#[test]
fn sorting_by_size_keeps_directories_first_and_toggles_direction() {
    let mut entries = vec![
        sample(EntryKind::File, "small.txt", Some(3), Some(1)),
        sample(EntryKind::File, "large.txt", Some(300), Some(2)),
        sample(EntryKind::Dir, "zdir", None, Some(3)),
        sample(EntryKind::Dir, "adir", None, Some(4)),
    ];
    let ascending = SortState {
        column: SortColumn::Size,
        descending: false,
    };
    sort_entries(&mut entries, ascending);
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, vec!["adir", "zdir", "small.txt", "large.txt"]);

    let descending = SortState {
        column: SortColumn::Size,
        descending: true,
    };
    sort_entries(&mut entries, descending);
    let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, vec!["zdir", "adir", "large.txt", "small.txt"]);
}

#[test]
fn sizes_are_human_readable() {
    assert_eq!(format_size(0), "0 B");
    assert_eq!(format_size(1023), "1023 B");
    assert_eq!(format_size(1024), "1.0 KB");
    assert_eq!(format_size(1536), "1.5 KB");
    assert_eq!(format_size(1024 * 1024), "1.0 MB");
    assert_eq!(format_size(3 * 1024 * 1024 * 1024), "3.0 GB");
}

#[test]
fn timestamps_shift_into_the_local_day() {
    let ms = 1_794_567_480_000;
    assert_eq!(format_time(ms, 0), "2026/11/13 10:58");
    assert_eq!(format_time(ms, 8 * 3600), "2026/11/13 18:58");
    assert_eq!(format_time(ms, -11 * 3600), "2026/11/12 23:58");
    assert_eq!(format_time(0, 0), "1970/01/01 00:00");
    assert_eq!(format_time(0, -11 * 3600), "1969/12/31 13:00");
}

#[test]
fn crumbs_carry_the_path_to_each_segment() {
    let path = if cfg!(windows) {
        PathBuf::from("C:\\Users\\rikka")
    } else {
        PathBuf::from("/home/rikka")
    };
    let parts = crumbs(Some(&path));
    let last = parts.last().expect("at least one crumb");
    assert_eq!(last.label, "rikka");
    assert_eq!(last.path, path);
    if cfg!(windows) {
        assert_eq!(parts[0].label, "C:\\");
        assert_eq!(parts[0].path, PathBuf::from("C:\\"));
        assert_eq!(parts.len(), 3);
    } else {
        assert_eq!(parts[0].label, "/");
        assert_eq!(parts[0].path, PathBuf::from("/"));
        assert_eq!(parts.len(), 3);
    }

    let this_pc = crumbs(None);
    assert_eq!(this_pc.len(), 1);
    assert!(this_pc[0].path.as_os_str().is_empty());
}

#[test]
fn a_parent_above_a_drive_root_points_at_the_computer_view() {
    let root = if cfg!(windows) {
        PathBuf::from("C:\\")
    } else {
        PathBuf::from("/")
    };
    let parent = parent_entry(&root);
    if cfg!(windows) {
        let parent = parent.expect("drive roots go up to the computer view");
        assert!(parent.path.as_os_str().is_empty());
    } else {
        assert!(parent.is_none());
    }
}

#[test]
fn the_entry_label_marks_directories() {
    assert_eq!(
        entry_label(&sample(EntryKind::Dir, "src", None, None)),
        "src/"
    );
    assert_eq!(
        entry_label(&sample(EntryKind::File, "a.txt", Some(1), None)),
        "a.txt"
    );
    assert_eq!(
        entry_label(&sample(EntryKind::Parent, "..", None, None)),
        ".."
    );
}

#[test]
fn quick_nav_lists_only_existing_common_directories() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Desktop")).unwrap();
    std::fs::create_dir(dir.path().join("Documents")).unwrap();
    let items = quick_nav(dir.path());
    let paths: Vec<PathBuf> = items.iter().map(|item| item.path.clone()).collect();
    assert_eq!(
        paths,
        vec![
            dir.path().to_path_buf(),
            dir.path().join("Desktop"),
            dir.path().join("Documents"),
        ]
    );
}

#[test]
fn the_sidebar_highlights_only_an_exact_match() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = dir.path().join("Desktop");
    let nested = desktop.join("acp");
    std::fs::create_dir_all(&nested).unwrap();

    let mut picker = FilePickerOverlay::open(FilePickMode::Dir, Some(nested.clone()), false, 0);
    picker.nav = vec![NavSection {
        title: "file_picker.quick_access",
        items: vec![
            NavItem {
                label: "home".to_owned(),
                path: dir.path().to_path_buf(),
            },
            NavItem {
                label: "desktop".to_owned(),
                path: desktop.clone(),
            },
        ],
    }];
    assert_eq!(picker.active_nav(), None, "子目录不算命中");

    picker.current = Some(desktop);
    assert_eq!(picker.active_nav(), Some(1));
}

#[cfg(windows)]
#[test]
fn the_sidebar_match_ignores_windows_case() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = dir.path().join("Desktop");
    std::fs::create_dir(&desktop).unwrap();

    let mut picker = FilePickerOverlay::open(FilePickMode::Dir, Some(desktop.clone()), false, 0);
    picker.nav = vec![NavSection {
        title: "file_picker.quick_access",
        items: vec![NavItem {
            label: "desktop".to_owned(),
            path: desktop,
        }],
    }];
    let lowered = PathBuf::from(
        picker
            .current
            .as_ref()
            .unwrap()
            .to_string_lossy()
            .to_lowercase(),
    );
    picker.current = Some(lowered);
    assert_eq!(picker.active_nav(), Some(0));
}

#[test]
fn hidden_entries_stay_out_until_toggled() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".secret")).unwrap();
    std::fs::create_dir(dir.path().join("visible")).unwrap();

    let mut picker =
        FilePickerOverlay::open(FilePickMode::Dir, Some(dir.path().to_path_buf()), false, 0);
    let names: Vec<&str> = picker.visible().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, vec!["..", "visible"]);

    picker.toggle_hidden();
    let names: Vec<&str> = picker.visible().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, vec!["..", ".secret", "visible"]);

    picker.toggle_hidden();
    let names: Vec<&str> = picker.visible().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, vec!["..", "visible"]);
}

#[test]
fn refresh_keeps_the_filter_and_picks_up_new_entries() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("alpha")).unwrap();
    std::fs::create_dir(dir.path().join("beta")).unwrap();

    let mut picker =
        FilePickerOverlay::open(FilePickMode::Dir, Some(dir.path().to_path_buf()), false, 0);
    picker.filter.editor_mut().insert_text("al");
    let names: Vec<&str> = picker.visible().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, vec!["..", "alpha"]);

    std::fs::create_dir(dir.path().join("gamma")).unwrap();
    picker.refresh();
    let names: Vec<&str> = picker.visible().map(|entry| entry.name.as_str()).collect();
    assert_eq!(names, vec!["..", "alpha"], "筛选仍在，新条目被筛掉");
    assert_eq!(picker.filter.text(), "al");
}

/// 列表态与路径编辑态是两套键：编辑路径只在这一态出现，收尾换成应用/取消
#[test]
fn the_sheet_switches_between_the_list_and_the_path_row() {
    use crate::popups::Overlay;

    let dir = tempfile::tempdir().unwrap();
    let mut picker =
        FilePickerOverlay::open(FilePickMode::File, Some(dir.path().to_path_buf()), false, 0);

    let keys = |picker: &FilePickerOverlay| -> Vec<String> {
        Overlay::shortcuts(picker, None)
            .into_iter()
            .map(|entry| entry.keys)
            .collect()
    };
    let list = keys(&picker);
    for expected in [
        "Ctrl+L",
        "Ctrl+Enter",
        "Backspace",
        "Home",
        "End",
        "Left",
        "Right",
        "Esc",
    ] {
        assert!(
            list.iter().any(|key| key == expected),
            "{expected}: {list:?}"
        );
    }

    picker.editing = true;
    let editing = keys(&picker);
    assert!(editing.iter().any(|key| key == "Enter"), "{editing:?}");
    assert!(!editing.iter().any(|key| key == "Ctrl+L"), "{editing:?}");
}
