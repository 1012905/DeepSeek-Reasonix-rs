//! 会话条目：把前端里的会话元信息摊成列表行，并算出过滤、分组与可见索引

use std::path::{Path, PathBuf};

use tui_fs::display_path;
use tui_model::{SessionId, SessionStatus};
use tui_shell::AppState;

use crate::i18n::t;

use super::SessionsView;
use super::workspaces::{Workspaces, key_of, label_of, path_depth};

#[derive(Clone)]
pub(super) struct Item {
    pub(super) id: SessionId,
    pub(super) title: String,
    /// 分组根：仓库的主 checkout，非 git 目录是 cwd 自身；`None` 是未分组
    pub(super) group_path: Option<PathBuf>,
    /// 分组键：根路径归一化后的字符串，Windows 下不区分大小写
    pub(super) group_key: String,
    /// 工作区栏上显示的名字；重名时可能被补成父目录前缀
    pub(super) group_label: String,
    pub(super) status: SessionStatus,
    pub(super) unread: usize,
    pub(super) pending: usize,
    pub(super) updated: u64,
}

fn session_item(entry: &tui_shell::SessionEntry, workspaces: &Workspaces) -> Item {
    let (group_path, group_key, group_label) = match entry.meta.cwd.as_deref() {
        Some(cwd) => {
            let path = workspaces
                .root(cwd)
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(cwd));
            let key = key_of(&path);
            let label = label_of(Some(&path), 1);
            (Some(path), key, label)
        }
        None => (None, String::new(), label_of(None, 1)),
    };
    Item {
        id: entry.meta.id.clone(),
        title: entry.meta.title.clone(),
        group_path,
        group_key,
        group_label,
        status: entry.meta.status,
        unread: entry.unread,
        pending: entry.pending_requests.len(),
        updated: entry.meta.updated_at_ms,
    }
}

fn items(app: &AppState, filter: &str, workspaces: &Workspaces) -> Vec<Item> {
    let needle = filter.to_lowercase();
    let mut items: Vec<Item> = app
        .sessions
        .iter()
        .map(|entry| session_item(entry, workspaces))
        .filter(|item| {
            needle.is_empty()
                || item.title.to_lowercase().contains(&needle)
                || item.id.as_str().to_lowercase().contains(&needle)
                || item.group_label.to_lowercase().contains(&needle)
                || item.group_key.to_lowercase().contains(&needle)
        })
        .collect();
    items.sort_by_key(|item| std::cmp::Reverse(item.updated));
    items
}

/// 工作区栏的一条：键决定归并，名字与路径只负责显示
pub(super) struct Group {
    pub(super) key: String,
    pub(super) label: String,
    /// 分组根的显示路径，主目录收缩成 `~`，做副标题；散会话没有路径，是空串
    pub(super) path_label: String,
    pub(super) path: Option<PathBuf>,
    pub(super) indices: Vec<usize>,
}

fn groups(items: &[Item]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match groups.iter_mut().find(|group| group.key == item.group_key) {
            Some(group) => group.indices.push(index),
            None => groups.push(Group {
                key: item.group_key.clone(),
                label: item.group_label.clone(),
                path_label: item
                    .group_path
                    .as_deref()
                    .map(display_path)
                    .unwrap_or_default(),
                path: item.group_path.clone(),
                indices: vec![index],
            }),
        }
    }
    disambiguate(&mut groups);
    groups
}

/// 两个不同仓库恰好同名时，逐段加父目录前缀，直到分得开或已到路径顶
fn disambiguate(groups: &mut [Group]) {
    let mut depths = vec![1usize; groups.len()];
    loop {
        let labels: Vec<String> = groups
            .iter()
            .zip(&depths)
            .map(|(group, depth)| label_of(group.path.as_deref(), *depth))
            .collect();
        let mut clash = vec![false; groups.len()];
        for left in 0..labels.len() {
            for right in left + 1..labels.len() {
                if labels[left] == labels[right] {
                    clash[left] = true;
                    clash[right] = true;
                }
            }
        }
        let mut deepened = false;
        for (index, group) in groups.iter().enumerate() {
            if clash[index]
                && let Some(path) = &group.path
                && depths[index] < path_depth(path)
            {
                depths[index] += 1;
                deepened = true;
            }
        }
        if !deepened {
            for (group, label) in groups.iter_mut().zip(labels) {
                group.label = label;
            }
            return;
        }
    }
}

/// 一次筛选的完整结果：列表项、工作区分组与当前可见索引
///
/// 只在 `Listing` 里算一遍，画面上选中标记的行与动作指向的行才可能一致
pub(super) struct Listing {
    pub(super) items: Vec<Item>,
    pub(super) groups: Vec<Group>,
    pub(super) visible: Vec<usize>,
    /// 当前工作区在 `groups` 里的下标，已按分组键解析并回退
    pub(super) group: usize,
}

impl Listing {
    pub(super) fn new(app: &AppState, state: &mut SessionsView) -> Self {
        state.workspaces.ensure_sessions(app);
        let items = items(app, state.filter.text(), &state.workspaces);
        let groups = groups(&items);
        let group = state.group_index(&groups);
        let visible = if state.last_rail {
            groups
                .get(group)
                .map(|group| group.indices.clone())
                .unwrap_or_default()
        } else {
            (0..items.len()).collect()
        };
        Self {
            items,
            groups,
            visible,
            group,
        }
    }

    /// 列表会因过滤、删除而变短：选中项夹到末行，否则高亮行按 Enter 没反应
    pub(super) fn position(&self, state: &SessionsView) -> usize {
        state
            .cursor
            .selected()
            .min(self.visible.len().saturating_sub(1))
    }

    pub(super) fn selected(&self, state: &SessionsView) -> Option<&Item> {
        self.visible
            .get(self.position(state))
            .map(|index| &self.items[*index])
    }
}

pub(super) fn selected_id(app: &AppState, state: &mut SessionsView) -> Option<SessionId> {
    Listing::new(app, state)
        .selected(state)
        .map(|item| item.id.clone())
}

pub(super) fn selected_item(app: &AppState, state: &mut SessionsView) -> Option<Item> {
    Listing::new(app, state).selected(state).cloned()
}

pub(super) fn age(updated: u64, now: u64) -> String {
    if updated == 0 {
        return "-".to_owned();
    }
    let minutes = now.saturating_sub(updated) / 60_000;
    if minutes < 1 {
        t("time.just_now").to_owned()
    } else if minutes < 60 {
        format!("{minutes}{}", t("time.minute"))
    } else if minutes < 24 * 60 {
        format!("{}{}", minutes / 60, t("time.hour"))
    } else {
        format!("{}{}", minutes / (24 * 60), t("time.day"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, path: &str, updated: u64) -> Item {
        let path = PathBuf::from(path);
        Item {
            id: SessionId::new(id),
            title: id.to_owned(),
            group_key: key_of(&path),
            group_label: label_of(Some(&path), 1),
            group_path: Some(path),
            status: SessionStatus::Idle,
            unread: 0,
            pending: 0,
            updated,
        }
    }

    #[test]
    fn one_root_stays_one_group() {
        let items = vec![
            item("s-2", "/work/app", 2),
            item("s-1", "/work/app", 1),
            item("s-3", "/work/app", 3),
        ];
        let groups = groups(&items);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].indices, vec![0, 1, 2]);
        assert_eq!(groups[0].label, "app");
    }

    #[test]
    fn same_names_from_different_roots_do_not_merge() {
        let items = vec![item("s-1", "/work/app", 2), item("s-2", "/other/app", 1)];
        let groups = groups(&items);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].label, "work/app");
        assert_eq!(groups[1].label, "other/app");
    }

    #[test]
    fn ungrouped_sessions_share_one_bucket() {
        let mut left = item("s-1", "/work/app", 2);
        left.group_path = None;
        left.group_key = String::new();
        left.group_label = label_of(None, 1);
        let right = left.clone();
        let groups = groups(&[left, right]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].label, t("sessions.ungrouped"));
    }
}
