//! 导航：打开时定位、向上、路径提交与解析、侧栏入口、面包屑模型

use std::path::{Component, Path, PathBuf};

use super::{FilePickMode, FilePickerOverlay, NavItem, NavSection, PopupOutcome};
use crate::i18n::{t, tf};
use rikka_tui::notification::NotificationKind;

impl FilePickerOverlay {
    pub(super) fn open_at(&mut self, path: PathBuf) {
        match tui_fs::is_dir(&path) {
            Ok(false) => {
                let name = path.file_name().map(ToOwned::to_owned);
                let parent = path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
                self.load_dir(parent);
                if self.mode == FilePickMode::File
                    && let Some(name) = name
                {
                    self.preselect(&name);
                }
            }
            _ => self.load_dir(path),
        }
    }

    /// 当前目录正好等于哪一条左栏项，供侧栏高亮；子目录不算命中
    pub(super) fn active_nav(&self) -> Option<usize> {
        let current = self.current.as_ref()?;
        self.nav
            .iter()
            .flat_map(|section| &section.items)
            .position(|item| same_path(current, &item.path))
    }

    pub(super) fn nav_item(&self, index: usize) -> Option<&NavItem> {
        self.nav
            .iter()
            .flat_map(|section| &section.items)
            .nth(index)
    }

    pub(super) fn go_up(&mut self) {
        let Some(current) = &self.current else {
            return;
        };
        if let Some(parent) = current.parent() {
            self.load_dir(parent.to_path_buf());
        } else if cfg!(windows) {
            self.load_drives();
        }
    }

    pub(super) fn commit_path(&mut self, outcome: &mut PopupOutcome) {
        let raw = self.path.text().trim().trim_matches('"').trim().to_owned();
        if raw.is_empty() {
            self.editing = false;
            return;
        }
        let path = self.resolve(&raw);
        match tui_fs::is_dir(&path) {
            Ok(true) => {
                self.load_dir(path);
            }
            Ok(false) if self.mode == FilePickMode::File => {
                self.pick(path, outcome);
            }
            Ok(false) => {
                outcome
                    .notices
                    .push((NotificationKind::Error, t("file_picker.not_dir").to_owned()));
            }
            Err(error) => {
                let text = tf("file_picker.error", &[("detail", &error.to_string())]);
                outcome.notices.push((NotificationKind::Error, text));
            }
        }
    }

    fn resolve(&self, raw: &str) -> PathBuf {
        let expanded = tui_fs::expand_tilde(raw);
        let joined = if expanded.is_absolute() {
            expanded
        } else {
            let base = self
                .current
                .clone()
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_default();
            base.join(expanded)
        };
        tui_fs::normalize(&joined)
    }
}

/// 路径是否指向同一位置；Windows 盘符与目录名不区分大小写
fn same_path(a: &Path, b: &Path) -> bool {
    if !cfg!(windows) {
        return a == b;
    }
    let mut left = a.components();
    let mut right = b.components();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) => {
                let x = x.as_os_str().to_string_lossy();
                let y = y.as_os_str().to_string_lossy();
                if x.to_lowercase() != y.to_lowercase() {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Crumb {
    pub(super) label: String,
    /// 空路径代表「此电脑」视图
    pub(super) path: PathBuf,
}

/// 每一段都带上跳到它的完整路径；根段与盘符段合并成 `C:\` 或 `/`
pub(super) fn crumbs(current: Option<&Path>) -> Vec<Crumb> {
    let Some(path) = current else {
        return vec![Crumb {
            label: t("file_picker.this_pc").to_owned(),
            path: PathBuf::new(),
        }];
    };
    let mut out = Vec::new();
    let mut accum = PathBuf::new();
    for component in path.components() {
        if matches!(component, Component::CurDir) {
            continue;
        }
        accum.push(component.as_os_str());
        match component {
            Component::Prefix(prefix) => out.push(Crumb {
                label: prefix.as_os_str().to_string_lossy().into_owned(),
                path: accum.clone(),
            }),
            Component::RootDir => {
                if let Some(last) = out.last_mut()
                    && last.label.ends_with(':')
                {
                    last.label.push('\\');
                    last.path = accum.clone();
                } else {
                    out.push(Crumb {
                        label: "/".to_owned(),
                        path: accum.clone(),
                    });
                }
            }
            Component::ParentDir => out.push(Crumb {
                label: "..".to_owned(),
                path: accum.clone(),
            }),
            Component::Normal(segment) => out.push(Crumb {
                label: segment.to_string_lossy().into_owned(),
                path: accum.clone(),
            }),
            Component::CurDir => {}
        }
    }
    if out.is_empty() {
        out.push(Crumb {
            label: path.display().to_string(),
            path: path.to_path_buf(),
        });
    }
    out
}

pub(super) fn nav_sections() -> Vec<NavSection> {
    let quick = tui_fs::home_dir()
        .map(|home| quick_nav(&home))
        .unwrap_or_default();
    vec![
        NavSection {
            title: "file_picker.quick_access",
            items: quick,
        },
        NavSection {
            title: "file_picker.disks",
            items: disk_nav(),
        },
    ]
}

pub(super) fn quick_nav(home: &Path) -> Vec<NavItem> {
    let mut items = vec![NavItem {
        label: t("file_picker.nav_home").to_owned(),
        path: home.to_path_buf(),
    }];
    for (key, name) in [
        ("file_picker.nav_desktop", "Desktop"),
        ("file_picker.nav_downloads", "Downloads"),
        ("file_picker.nav_documents", "Documents"),
        ("file_picker.nav_pictures", "Pictures"),
    ] {
        let path = home.join(name);
        if tui_fs::is_dir(&path).unwrap_or(false) {
            items.push(NavItem {
                label: t(key).to_owned(),
                path,
            });
        }
    }
    items
}

fn disk_nav() -> Vec<NavItem> {
    tui_fs::roots()
        .into_iter()
        .map(|entry| NavItem {
            label: entry.name,
            path: entry.path,
        })
        .collect()
}
