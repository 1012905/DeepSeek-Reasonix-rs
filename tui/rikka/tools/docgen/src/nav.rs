//! 模块文件与相对链接计算

use crate::model::ModuleDoc;

pub fn module_file(module: &ModuleDoc) -> String {
    module_path_file(&module.path)
}

/// 名为 `index` 的模块落在同名目录里，避免顶层的 `index` 模块盖掉 crate 根页
fn module_path_file(path: &[String]) -> String {
    if path.is_empty() {
        "index.md".to_string()
    } else if path.last().is_some_and(|name| name == "index") {
        format!("{}/index.md", path.join("/"))
    } else {
        format!("{}.md", path.join("/"))
    }
}

pub fn relative(from: &str, to: &str) -> String {
    let from_parts: Vec<&str> = from.split('/').collect();
    let to_parts: Vec<&str> = to.split('/').collect();
    let from_dirs = &from_parts[..from_parts.len().saturating_sub(1)];
    let mut common = 0;
    while common < from_dirs.len()
        && common < to_parts.len()
        && from_dirs[common] == to_parts[common]
    {
        common += 1;
    }
    let mut parts: Vec<&str> = Vec::new();
    parts.extend(std::iter::repeat_n("..", from_dirs.len() - common));
    for part in &to_parts[common..] {
        parts.push(part);
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_modules_do_not_shadow_the_root_page() {
        let path = |segments: &[&str]| -> Vec<String> {
            segments
                .iter()
                .map(|segment| (*segment).to_string())
                .collect()
        };
        assert_eq!(module_path_file(&path(&[])), "index.md");
        assert_eq!(module_path_file(&path(&["index"])), "index/index.md");
        assert_eq!(
            module_path_file(&path(&["index", "index"])),
            "index/index/index.md"
        );
        assert_eq!(
            module_path_file(&path(&["foo", "index"])),
            "foo/index/index.md"
        );
        assert_eq!(module_path_file(&path(&["foo", "bar"])), "foo/bar.md");
    }

    #[test]
    fn relative_paths_cover_same_dir_child_and_sibling_unit() {
        assert_eq!(
            relative("tui-ui/index.md", "tui-ui/media/text.md"),
            "media/text.md"
        );
        assert_eq!(
            relative("tui-ui/popup/file_picker.md", "tui-ui/popup/list.md"),
            "list.md"
        );
        assert_eq!(
            relative("tui-ui/index.md", "agent-tui/index.md"),
            "../agent-tui/index.md"
        );
    }
}
