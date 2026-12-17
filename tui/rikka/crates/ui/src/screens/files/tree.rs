//! 树模型：读目录、重建平铺行、只看改动的行投影
//!
//! 三个纯函数（`collect_rows`/`count_rows`/`ancestor_rows`）只依赖目录缓存、展开集合
//! 与标记表，不碰视图状态，测试直接构造入参即可

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tui_fs::Detail;
use tui_fs::git::Code;

use super::{DirCache, FilesRow, FilesView, GitMarks, Mode, ROW_LIMIT, RowMark, VISIBLE_ROWS_MAX};
use crate::tf;
use rikka_tui::notification::NotificationKind;

impl FilesView {
    pub(super) fn load_dir(&mut self, path: &Path) {
        let cache = match tui_fs::read_dir(path, Detail::Names, ROW_LIMIT) {
            Ok(listing) => DirCache {
                entries: listing.entries,
                error: None,
                truncated: listing.truncated,
            },
            Err(error) => DirCache {
                entries: Vec::new(),
                error: Some(error.to_string()),
                truncated: 0,
            },
        };
        self.dirs.insert(path.to_path_buf(), cache);
    }

    /// 目录读失败或条目被截断：把原因攒成右上角通知
    pub(super) fn queue_dir_notice(&mut self, path: &Path) {
        let Some(cache) = self.dirs.get(path) else {
            return;
        };
        if let Some(error) = &cache.error {
            let text = tf("files.error", &[("detail", error)]);
            self.notices.push((NotificationKind::Error, text));
        } else if cache.truncated > 0 {
            let limit = ROW_LIMIT.to_string();
            let text = tf("files.truncated", &[("limit", &limit)]);
            self.notices.push((NotificationKind::Info, text));
        }
    }

    pub(super) fn reload_loaded(&mut self) {
        let loaded: Vec<PathBuf> = self.dirs.keys().cloned().collect();
        for path in loaded {
            self.load_dir(&path);
        }
        // 只提示看得见的目录：根与仍展开的；收起的目录保持安静，重新展开时自会再提示
        let root = Arc::clone(&self.root);
        self.queue_dir_notice(&root);
        let expanded: Vec<PathBuf> = self.expanded.iter().cloned().collect();
        for path in &expanded {
            self.queue_dir_notice(path);
        }
        // 重读后读失败的目录不再保持展开：树里不插说明行，展开着只会像空目录
        let failed: Vec<PathBuf> = expanded
            .into_iter()
            .filter(|path| {
                self.dirs
                    .get(path)
                    .is_some_and(|cache| cache.error.is_some())
            })
            .collect();
        for path in failed {
            self.expanded.remove(&path);
        }
        self.rows_dirty = true;
    }

    pub(super) fn rebuild(&mut self) {
        if !self.rows_dirty {
            return;
        }
        let was_capped = self.capped;
        if self.mode == Mode::Changed {
            let mut rows = self.changed_rows();
            self.capped = rows.len() > VISIBLE_ROWS_MAX;
            rows.truncate(VISIBLE_ROWS_MAX);
            self.rows = rows;
        } else {
            let mut rows = Vec::new();
            self.capped = collect_rows(
                self.root.as_ref(),
                0,
                &self.dirs,
                &self.expanded,
                &self.marks,
                self.show_hidden,
                &mut rows,
            );
            self.rows = rows;
        }
        if self.capped && !was_capped {
            let limit = VISIBLE_ROWS_MAX.to_string();
            let text = tf("files.rows_capped", &[("limit", &limit)]);
            self.notices.push((NotificationKind::Info, text));
        }
        self.rows_dirty = false;
    }

    fn changed_rows(&self) -> Vec<FilesRow> {
        let Some(status) = &self.git.status else {
            return Vec::new();
        };
        status
            .entries
            .iter()
            .filter_map(|entry| {
                let relative = tui_fs::relative_to(self.root.as_ref(), &entry.path)?;
                let mut name = tui_fs::display_slash(&relative);
                if name.is_empty() {
                    name = ".".to_owned();
                }
                if entry.dir && !name.ends_with('/') {
                    name.push('/');
                }
                Some(FilesRow {
                    path: entry.path.clone(),
                    name,
                    depth: 0,
                    dir: entry.dir,
                    expanded: false,
                    hidden: false,
                    mark: Some(if entry.dir {
                        RowMark::Dir {
                            conflict: entry.code == Code::Conflict,
                        }
                    } else {
                        RowMark::File(entry.code)
                    }),
                })
            })
            .collect()
    }
}

/// 顶部可见行的整条祖先链，行号由外向内；根不在行表里，`depth == 0` 就到头
///
/// 摊平行是前序：往上找第一个「目录且层级更浅」的行走一步，重复到根就够了；
/// 文件不可能是谁的父目录
pub(super) fn ancestor_rows(rows: &[FilesRow], index: usize) -> Vec<usize> {
    let Some(row) = rows.get(index) else {
        return Vec::new();
    };
    if row.depth == 0 {
        return Vec::new();
    }
    let mut depth = row.depth;
    let mut out = Vec::new();
    for at in (0..index).rev() {
        let candidate = &rows[at];
        if !candidate.dir || candidate.depth >= depth {
            continue;
        }
        out.push(at);
        depth = candidate.depth;
        if depth == 0 {
            break;
        }
    }
    out.reverse();
    out
}

/// 把一棵已加载的子树摊平成可见行；到 `VISIBLE_ROWS_MAX` 就收手并返回 `true`。
/// 读失败的目录没有可摊平的行，失败原因已在展开/刷新时弹成 toast
pub(super) fn collect_rows(
    dir: &Path,
    depth: u16,
    dirs: &BTreeMap<PathBuf, DirCache>,
    expanded: &BTreeSet<PathBuf>,
    marks: &GitMarks,
    show_hidden: bool,
    out: &mut Vec<FilesRow>,
) -> bool {
    if out.len() >= VISIBLE_ROWS_MAX {
        return true;
    }
    let Some(cache) = dirs.get(dir) else {
        return false;
    };
    for entry in &cache.entries {
        if out.len() >= VISIBLE_ROWS_MAX {
            return true;
        }
        if !show_hidden && entry.is_hidden() {
            continue;
        }
        let open = entry.dir && expanded.contains(&entry.path);
        let mark = if entry.dir {
            marks.dirs.get(&entry.path).map(|mark| RowMark::Dir {
                conflict: mark.conflict,
            })
        } else {
            marks.files.get(&entry.path).copied().map(RowMark::File)
        };
        out.push(FilesRow {
            path: entry.path.clone(),
            name: entry.name.clone(),
            depth,
            dir: entry.dir,
            expanded: open,
            hidden: entry.is_hidden(),
            mark,
        });
        if !open {
            continue;
        }
        let Some(child) = dirs.get(&entry.path) else {
            continue;
        };
        if child.error.is_some() {
            continue;
        }
        if collect_rows(
            &entry.path,
            depth.saturating_add(1),
            dirs,
            expanded,
            marks,
            show_hidden,
            out,
        ) {
            return true;
        }
    }
    false
}

/// 展开这一目录会新增多少可见行；数到 `budget` 就停，不必数完
pub(super) fn count_rows(
    dirs: &BTreeMap<PathBuf, DirCache>,
    expanded: &BTreeSet<PathBuf>,
    dir: &Path,
    show_hidden: bool,
    budget: usize,
) -> usize {
    let Some(cache) = dirs.get(dir) else {
        return 0;
    };
    let mut total = 0;
    for entry in &cache.entries {
        if total >= budget {
            break;
        }
        if !show_hidden && entry.is_hidden() {
            continue;
        }
        total += 1;
        if entry.dir && expanded.contains(&entry.path) {
            total = total.saturating_add(count_rows(
                dirs,
                expanded,
                &entry.path,
                show_hidden,
                budget.saturating_sub(total),
            ));
        }
    }
    total
}
