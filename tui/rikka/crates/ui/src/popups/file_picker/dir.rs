//! 条目模型与目录读取：把 `FsEntry` 翻成列表行，按模式过滤、按列排序

use std::path::{Path, PathBuf};

use tui_fs::{self, Detail, FsEntry};

use super::{
    Entry, EntryKind, FilePickMode, FilePickerOverlay, MAX_ENTRIES, SortColumn, SortState,
};
use crate::i18n::tf;
use rikka_tui::notification::NotificationKind;

impl FilePickerOverlay {
    pub(super) fn load_dir(&mut self, path: PathBuf) {
        self.editing = false;
        self.filter.leave();
        self.cursor.reset();
        self.read_failed = false;
        self.parent = parent_entry(&path);
        self.current = Some(path.clone());
        match tui_fs::read_dir(&path, Detail::Full, MAX_ENTRIES) {
            Ok(listing) => {
                let mut entries: Vec<Entry> = listing
                    .entries
                    .into_iter()
                    .filter_map(|entry| picker_entry(entry, self.mode))
                    .collect();
                sort_entries(&mut entries, self.sort);
                self.entries = entries;
                if listing.truncated > 0 {
                    let limit = MAX_ENTRIES.to_string();
                    let text = tf("file_picker.truncated", &[("limit", &limit)]);
                    self.notices.push((NotificationKind::Info, text));
                }
            }
            Err(error) => {
                self.entries.clear();
                self.read_failed = true;
                let text = tf("file_picker.error", &[("detail", &error.to_string())]);
                self.notices.push((NotificationKind::Error, text));
            }
        }
    }

    pub(super) fn load_drives(&mut self) {
        self.editing = false;
        self.filter.leave();
        self.cursor.reset();
        self.read_failed = false;
        self.parent = None;
        self.current = None;
        let mut entries: Vec<Entry> = tui_fs::roots().into_iter().map(drive_entry).collect();
        sort_entries(&mut entries, self.sort);
        self.entries = entries;
    }

    pub(super) fn preselect(&mut self, name: &std::ffi::OsStr) {
        let count = self.visible_count();
        let index = self
            .visible()
            .position(|entry| entry.path.file_name() == Some(name));
        if let Some(index) = index {
            self.cursor.select(index, count);
        }
    }

    /// 重读当前目录：保留筛选、排序与选中项，侧栏也按磁盘现状重建
    pub(super) fn refresh(&mut self) {
        self.editing = false;
        let filter = self.filter.clone();
        let selected = self
            .visible_at(self.cursor.selected())
            .map(|entry| entry.path.clone());
        match self.current.clone() {
            Some(path) => self.load_dir(path),
            None => self.load_drives(),
        }
        self.filter = filter;
        self.nav = super::nav::nav_sections();
        let count = self.visible_count();
        if let Some(index) =
            selected.and_then(|path| self.visible().position(|entry| entry.path == path))
        {
            self.cursor.select(index, count);
        } else {
            self.cursor.clamp(count);
        }
    }

    /// 隐藏项开关：选中项仍在时按路径留住，不在了就夹住原下标
    pub(super) fn toggle_hidden(&mut self) {
        let selected = self
            .visible_at(self.cursor.selected())
            .map(|entry| entry.path.clone());
        self.show_hidden = !self.show_hidden;
        let count = self.visible_count();
        if let Some(index) =
            selected.and_then(|path| self.visible().position(|entry| entry.path == path))
        {
            self.cursor.select(index, count);
        } else {
            self.cursor.clamp(count);
        }
    }

    pub(super) fn matches(&self, entry: &Entry) -> bool {
        if !self.show_hidden && entry.hidden {
            return false;
        }
        if self.filter.is_empty() {
            return true;
        }
        let needle = self.filter.text().to_lowercase();
        entry.name_lower.contains(&needle)
    }

    pub(super) fn visible(&self) -> impl Iterator<Item = &Entry> {
        self.parent
            .iter()
            .chain(self.entries.iter().filter(|entry| self.matches(entry)))
    }

    pub(super) fn visible_count(&self) -> usize {
        usize::from(self.parent.is_some())
            + self
                .entries
                .iter()
                .filter(|entry| self.matches(entry))
                .count()
    }

    pub(super) fn visible_at(&self, index: usize) -> Option<&Entry> {
        self.visible().nth(index)
    }
}

pub(super) fn parent_entry(path: &Path) -> Option<Entry> {
    let parent = match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.to_path_buf(),
        None if cfg!(windows) && path.has_root() => {
            return Some(entry(EntryKind::Parent, "..", PathBuf::new()));
        }
        None => return None,
    };
    Some(entry(EntryKind::Parent, "..", parent))
}

/// 目录条目翻成选择器的行：目录模式只看目录，文件模式目录与文件都留
fn picker_entry(entry: FsEntry, mode: FilePickMode) -> Option<Entry> {
    let kind = if entry.dir {
        EntryKind::Dir
    } else if mode == FilePickMode::File {
        EntryKind::File
    } else {
        return None;
    };
    Some(Entry {
        kind,
        name_lower: entry.name.to_lowercase(),
        name: entry.name,
        path: entry.path,
        modified_ms: entry.modified_ms,
        size: (kind == EntryKind::File).then_some(entry.len),
        hidden: entry.hidden,
    })
}

/// 根入口（盘符或挂载点）在选择器里按「此电脑」那一列的样子显示
fn drive_entry(entry: FsEntry) -> Entry {
    Entry {
        kind: EntryKind::Drive,
        name_lower: entry.name.to_lowercase(),
        name: entry.name,
        path: entry.path,
        modified_ms: None,
        size: None,
        hidden: false,
    }
}

pub(super) fn sort_entries(entries: &mut [Entry], sort: SortState) {
    entries.sort_by(|a, b| {
        let group = (a.kind == EntryKind::File).cmp(&(b.kind == EntryKind::File));
        group.then_with(|| {
            let primary = match sort.column {
                SortColumn::Name => a.name_lower.cmp(&b.name_lower),
                SortColumn::Modified => a.modified_ms.cmp(&b.modified_ms),
                SortColumn::Size => a.size.unwrap_or(0).cmp(&b.size.unwrap_or(0)),
            };
            let order = primary.then_with(|| a.name_lower.cmp(&b.name_lower));
            if sort.descending {
                order.reverse()
            } else {
                order
            }
        })
    });
}

fn entry(kind: EntryKind, name: &str, path: PathBuf) -> Entry {
    Entry {
        kind,
        name: name.to_owned(),
        name_lower: name.to_lowercase(),
        path,
        modified_ms: None,
        size: None,
        hidden: false,
    }
}
