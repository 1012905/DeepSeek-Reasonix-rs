//! 改动快照：`status --porcelain=v2` 的解析与条目上限
//!
//! 两次子进程：`rev-parse --show-toplevel` 认仓库根，`status --porcelain=v2 -z`
//! 拿状态。路径按 `-z` 的原始字节读入，转成本地路径后按仓库根拼绝对路径；
//! 重命名记录后面还跟一段原路径，要一并吃掉

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::error::{GitError, map_not_repo};
use super::proc::{path_from_bytes, run};

/// 单条改动的状态。目录行不直接带字母，由 UI 聚合成 `•`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflict,
    TypeChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitEntry {
    pub path: PathBuf,
    pub dir: bool,
    pub code: Code,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitStatus {
    pub branch: Option<String>,
    /// 按路径排序
    pub entries: Vec<GitEntry>,
}

/// 读仓库状态；`dir` 可以是仓库里的任意子目录。超时与最大条目都由调用方给
pub fn status(dir: &Path, timeout: Duration, max_entries: usize) -> Result<GitStatus, GitError> {
    let mut top = run(dir, &["rev-parse", "--show-toplevel"], timeout).map_err(map_not_repo)?;
    while top
        .last()
        .is_some_and(|byte| *byte == b'\n' || *byte == b'\r')
    {
        top.pop();
    }
    if top.is_empty() {
        return Err(GitError::NotRepo);
    }
    let top = path_from_bytes(&top);
    // 拼条目用的根：git 报的是解析过符号链接的物理路径，调用方手里可能是同一
    // 目录的另一条拼写（软链、Windows 短名）。按物理路径拼出来的绝对路径与树根
    // 词法不同源，UI 侧逐段裁剪会整批落空——改动标记与「只看改动」就都空了
    let base = if same_dir(dir, &top) {
        dir
    } else {
        top.as_path()
    };
    let raw = run(
        dir,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=normal",
        ],
        timeout,
    )?;
    let (branch, entries) = parse_v2(base, &raw, max_entries);
    Ok(GitStatus { branch, entries })
}

/// 两条路径是否指向同一个目录：只问文件系统，词法比较认不出短名与软链
fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(one), Ok(other)) => one == other,
        _ => false,
    }
}

/// porcelain v2 的 `-z` 解析。`2` 记录后面还跟一段原路径，要一并吃掉
fn parse_v2(top: &Path, raw: &[u8], max_entries: usize) -> (Option<String>, Vec<GitEntry>) {
    let mut branch = None;
    let mut entries = Vec::new();
    let mut records = raw
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        if entries.len() >= max_entries {
            break;
        }
        if let Some(name) = record.strip_prefix(b"# branch.head ") {
            if name != b"(detached)".as_slice() {
                branch = Some(String::from_utf8_lossy(name).into_owned());
            }
            continue;
        }
        if record.starts_with(b"# ") {
            continue;
        }
        let (path, code, dir) = if let Some(rest) = record.strip_prefix(b"1 ") {
            (field(rest, 7), map_xy(rest), false)
        } else if let Some(rest) = record.strip_prefix(b"2 ") {
            // 新旧路径在同一记录的两段里；下一段是原路径
            let path = field(rest, 8);
            let _original = records.next();
            (path, Code::Renamed, false)
        } else if let Some(rest) = record.strip_prefix(b"u ") {
            (field(rest, 9), Code::Conflict, false)
        } else if let Some(rest) = record.strip_prefix(b"? ") {
            (Some(rest), Code::Untracked, rest.ends_with(b"/"))
        } else {
            // `!` 不请求也不处理；未知记录忽略
            continue;
        };
        let Some(path) = path.filter(|path| !path.is_empty()) else {
            continue;
        };
        let path = path.strip_suffix(b"/").unwrap_or(path);
        entries.push(GitEntry {
            path: top.join(path_from_bytes(path)),
            dir,
            code,
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    (branch, entries)
}

/// `rest` 里第 `index` 个空格分隔字段；最后一段保留字段内的空格
fn field(rest: &[u8], index: usize) -> Option<&[u8]> {
    rest.splitn(index + 1, |byte| *byte == b' ').nth(index)
}

fn map_xy(rest: &[u8]) -> Code {
    let xy = rest
        .split(|byte| *byte == b' ')
        .next()
        .unwrap_or(b"..".as_slice());
    let index = xy.first().copied().unwrap_or(b'.');
    let worktree = xy.get(1).copied().unwrap_or(b'.');
    if index == b'U'
        || worktree == b'U'
        || (index == b'A' && worktree == b'A')
        || (index == b'D' && worktree == b'D')
    {
        Code::Conflict
    } else if index == b'R' || worktree == b'R' {
        Code::Renamed
    } else if index == b'D' || worktree == b'D' {
        Code::Deleted
    } else if index == b'A' {
        Code::Added
    } else if index == b'T' || worktree == b'T' {
        Code::TypeChange
    } else {
        Code::Modified
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        let mut raw = Vec::new();
        for record in [
            "# branch.oid abc",
            "# branch.head main",
            "# branch.ab +1 -2",
            "1 .M N... 100644 100644 100644 abc abc src/lib.rs",
            "1 A. N... 000000 100644 100644 000 abc src/new.rs",
            "1 D. N... 100644 000000 000000 abc 000 gone.rs",
            "2 R. N... 100644 100644 100644 abc abc R100 new name.rs",
            "old name.rs",
            "u UU N... 100644 100644 100644 100644 abc abc abc conflict.rs",
            "? notes/",
            "? loose.txt",
            "! ignored.txt",
        ] {
            raw.extend_from_slice(record.as_bytes());
            raw.push(0);
        }
        raw
    }

    #[test]
    fn porcelain_v2_records_map_to_codes_and_absolute_paths() {
        let top = Path::new("/repo");
        let (branch, entries) = parse_v2(top, &fixture(), 100);
        assert_eq!(branch.as_deref(), Some("main"));
        let codes: Vec<(String, Code, bool)> = entries
            .iter()
            .map(|entry| {
                (
                    entry
                        .path
                        .strip_prefix(top)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    entry.code,
                    entry.dir,
                )
            })
            .collect();
        assert!(codes.contains(&("src/lib.rs".to_owned(), Code::Modified, false)));
        assert!(codes.contains(&("src/new.rs".to_owned(), Code::Added, false)));
        assert!(codes.contains(&("gone.rs".to_owned(), Code::Deleted, false)));
        assert!(codes.contains(&("new name.rs".to_owned(), Code::Renamed, false)));
        assert!(codes.contains(&("conflict.rs".to_owned(), Code::Conflict, false)));
        assert!(codes.contains(&("notes".to_owned(), Code::Untracked, true)));
        assert!(codes.contains(&("loose.txt".to_owned(), Code::Untracked, false)));
        assert!(
            entries
                .iter()
                .all(|entry| !entry.path.ends_with("old name.rs")),
            "重命名的原路径不单独成条"
        );
        assert!(entries.windows(2).all(|pair| pair[0].path <= pair[1].path));
    }

    #[test]
    fn entries_stop_at_the_limit() {
        let top = Path::new("/repo");
        let (_, entries) = parse_v2(top, &fixture(), 2);
        assert_eq!(entries.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_keep_their_bytes() {
        use std::os::unix::ffi::OsStrExt;

        let top = Path::new("/repo");
        let mut raw = b"1 .M N... 100644 100644 100644 abc abc caf\xe9.txt".to_vec();
        raw.push(0);
        let (_, entries) = parse_v2(top, &raw, 10);
        assert_eq!(
            entries[0].path.as_os_str().as_bytes(),
            b"/repo/caf\xe9.txt".as_slice()
        );
    }

    #[test]
    fn a_directory_that_is_not_a_repository_reports_not_repo() {
        let dir = tempfile::tempdir().unwrap();
        let result = status(dir.path(), Duration::from_secs(3), 100);
        match result {
            Err(GitError::NotRepo) => {}
            Err(GitError::Unavailable) => {}
            other => panic!("expected NotRepo or Unavailable, got {other:?}"),
        }
    }
}
