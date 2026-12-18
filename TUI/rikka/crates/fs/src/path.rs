//! 路径换算：`~` 展开与收缩、词法归一化、斜杠显示与相对路径

use std::path::{Component, Path, PathBuf};

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// `~` 与 `~/...`（也认 `~\...`）展开成主目录；其余原样返回
pub fn expand_tilde(text: &str) -> PathBuf {
    let Some(home) = home_dir() else {
        return PathBuf::from(text);
    };
    if text == "~" {
        return home;
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        return home.join(rest);
    }
    PathBuf::from(text)
}

/// 词法折叠 `.` 与 `..`，不解析符号链接、不经 `fs`
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if out.file_name().is_some() {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 显示用的正斜杠串；Windows 的反斜杠统一成 `/`
pub fn display_slash(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

/// 显示用的路径：主目录前缀收缩成 `~`，分隔符一律正斜杠
///
/// 主目录本身写成 `~`，其下写成 `~/a/b`；不在主目录下、拿不到主目录，或只是
/// 名字前缀相同（如主目录 `rikka` 与 `rikka2`）时原样显示
pub fn display_path(path: &Path) -> String {
    let path = normalize(path);
    let home = home_dir().map(|home| normalize(&home));
    match home.as_deref().and_then(|home| relative_to(home, &path)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", display_slash(&rest)),
        None => display_slash(&path),
    }
}

/// `path` 相对 `base` 的路径；不在其下返回 `None`。`path == base` 时给空路径
///
/// 逐段比较，Windows 下段名与盘符按 ASCII 不区分大小写；带 `..` 的路径直接
/// 返回 `None`，不做词法回退
pub fn relative_to(base: &Path, path: &Path) -> Option<PathBuf> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return None;
    }
    let mut base = base.components();
    let mut path = path.components();
    loop {
        match (base.next(), path.next()) {
            (None, None) => return Some(PathBuf::new()),
            (None, Some(component)) => {
                let mut rest = PathBuf::new();
                rest.push(component.as_os_str());
                for component in path {
                    rest.push(component.as_os_str());
                }
                return Some(rest);
            }
            (Some(_), None) => return None,
            (Some(left), Some(right)) if same_component(left, right) => {}
            _ => return None,
        }
    }
}

fn same_component(left: Component<'_>, right: Component<'_>) -> bool {
    if cfg!(windows) {
        left.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_folds_parent_and_current_segments() {
        let base = if cfg!(windows) {
            PathBuf::from("C:\\work")
        } else {
            PathBuf::from("/work")
        };
        let messy = base.join("a").join(".").join("b").join("..").join("c");
        assert_eq!(normalize(&messy), base.join("a").join("c"));
    }

    #[test]
    fn display_slash_uses_forward_slashes() {
        let path = PathBuf::from("a").join("b").join("c.txt");
        assert_eq!(display_slash(&path), "a/b/c.txt");
    }

    #[test]
    fn display_path_contracts_the_home_directory() {
        let Some(home) = home_dir() else {
            return;
        };
        assert_eq!(display_path(&home), "~");
        assert_eq!(display_path(&home.join("work").join("app")), "~/work/app");
        // 只是名字前缀相同不算主目录里的路径
        let sibling = PathBuf::from(format!("{}-sibling", home.display()));
        assert_eq!(display_path(&sibling), display_slash(&sibling));
    }

    #[test]
    fn relative_to_requires_a_lexical_subtree() {
        let base = if cfg!(windows) {
            PathBuf::from("C:\\work")
        } else {
            PathBuf::from("/work")
        };
        assert_eq!(
            relative_to(&base, &base.join("src").join("main.rs")),
            Some(PathBuf::from("src").join("main.rs"))
        );
        assert_eq!(relative_to(&base, &base), Some(PathBuf::new()));
        let outside = if cfg!(windows) {
            PathBuf::from("C:\\other\\a.rs")
        } else {
            PathBuf::from("/other/a.rs")
        };
        assert_eq!(relative_to(&base, &outside), None);
    }

    #[cfg(windows)]
    #[test]
    fn relative_to_ignores_drive_and_segment_case() {
        let base = PathBuf::from("C:\\Work");
        let path = PathBuf::from("c:\\work\\src\\main.rs");
        assert_eq!(
            relative_to(&base, &path),
            Some(PathBuf::from("src").join("main.rs"))
        );
    }

    #[test]
    fn tilde_expands_against_the_home_directory() {
        let Some(home) = home_dir() else {
            return;
        };
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/a"), home.join("a"));
        assert_eq!(expand_tilde("a/b"), PathBuf::from("a/b"));
    }
}
