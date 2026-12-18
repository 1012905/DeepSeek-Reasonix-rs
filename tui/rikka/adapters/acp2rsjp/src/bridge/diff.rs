//! old/new 全文 → unified patch
//!
//! ACP 的 diff 是改前改后两份全文，rikka 的 `ContentBlock::Diff` 要 unified patch。
//! 这里做行级 LCS：先剪掉公共前后缀，再对中间段求最长公共子序列，最后按 3 行
//! 上下文切 hunk。过大或过于分散的改动退化成整段替换，避免内存与事件体积失控

use crate::protocol::DiffStatus;

const CONTEXT: usize = 3;
/// LCS 表格上限；超过就退化成整段替换
const MAX_LCS_CELLS: usize = 1_000_000;
/// 单侧行数上限；超过不做精细 diff
const MAX_DIFF_LINES: usize = 20_000;
/// 退化时每侧保留的行数
const COARSE_LINES: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub patch: String,
    pub status: DiffStatus,
    pub additions: u32,
    pub deletions: u32,
}

/// 合成一份文件变更；两边完全一致或都为空时返回 `None`
pub fn file(path: &str, old: Option<&str>, new: &str) -> Option<FileDiff> {
    let old_lines = split(old.unwrap_or_default());
    let new_lines = split(new);
    let status = match (old_lines.is_empty(), new_lines.is_empty()) {
        (true, true) => return None,
        (true, false) => DiffStatus::Added,
        (false, true) => DiffStatus::Deleted,
        (false, false) => DiffStatus::Modified,
    };

    if old_lines.len() > MAX_DIFF_LINES || new_lines.len() > MAX_DIFF_LINES {
        return Some(coarse(path, &old_lines, &new_lines, status));
    }

    let ops = operations(&old_lines, &new_lines);
    let (additions, deletions) = count(&ops);
    if additions == 0 && deletions == 0 {
        return None;
    }
    let patch = render(&old_lines, &new_lines, &ops);
    Some(FileDiff {
        path: path.to_owned(),
        patch,
        status,
        additions,
        deletions,
    })
}

fn split(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    for line in &mut lines {
        *line = line.strip_suffix('\r').unwrap_or(line);
    }
    lines
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Equal { old: usize, new: usize },
    Del { old: usize },
    Add { new: usize },
}

fn operations(old: &[&str], new: &[&str]) -> Vec<Op> {
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];

    let mut ops = Vec::with_capacity(prefix + suffix + old_mid.len() + new_mid.len());
    for index in 0..prefix {
        ops.push(Op::Equal {
            old: index,
            new: index,
        });
    }
    ops.extend(middle(old_mid, new_mid, prefix));
    for index in 0..suffix {
        ops.push(Op::Equal {
            old: old.len() - suffix + index,
            new: new.len() - suffix + index,
        });
    }
    ops
}

fn middle(old: &[&str], new: &[&str], offset: usize) -> Vec<Op> {
    if old.is_empty() {
        return (0..new.len())
            .map(|new| Op::Add { new: offset + new })
            .collect();
    }
    if new.is_empty() {
        return (0..old.len())
            .map(|old| Op::Del { old: offset + old })
            .collect();
    }
    if old.len().saturating_mul(new.len()) > MAX_LCS_CELLS {
        let mut ops: Vec<Op> = (0..old.len())
            .map(|old| Op::Del { old: offset + old })
            .collect();
        ops.extend((0..new.len()).map(|new| Op::Add { new: offset + new }));
        return ops;
    }

    let cols = new.len() + 1;
    let mut table = vec![0u32; (old.len() + 1) * cols];
    for row in (0..old.len()).rev() {
        for col in (0..new.len()).rev() {
            table[row * cols + col] = if old[row] == new[col] {
                table[(row + 1) * cols + col + 1] + 1
            } else {
                table[(row + 1) * cols + col].max(table[row * cols + col + 1])
            };
        }
    }

    let mut ops = Vec::with_capacity(old.len() + new.len());
    let (mut row, mut col) = (0, 0);
    while row < old.len() && col < new.len() {
        if old[row] == new[col] {
            ops.push(Op::Equal {
                old: offset + row,
                new: offset + col,
            });
            row += 1;
            col += 1;
        } else if table[(row + 1) * cols + col] >= table[row * cols + col + 1] {
            ops.push(Op::Del { old: offset + row });
            row += 1;
        } else {
            ops.push(Op::Add { new: offset + col });
            col += 1;
        }
    }
    while row < old.len() {
        ops.push(Op::Del { old: offset + row });
        row += 1;
    }
    while col < new.len() {
        ops.push(Op::Add { new: offset + col });
        col += 1;
    }
    ops
}

fn count(ops: &[Op]) -> (u32, u32) {
    let mut additions = 0;
    let mut deletions = 0;
    for op in ops {
        match op {
            Op::Add { .. } => additions += 1,
            Op::Del { .. } => deletions += 1,
            Op::Equal { .. } => {}
        }
    }
    (additions, deletions)
}

/// 带行号与正文的一行；旧/新行号半边缺省表示该侧没有这一行
struct Line<'a> {
    op: Op,
    old_no: Option<u32>,
    new_no: Option<u32>,
    text: &'a str,
}

fn numbered<'a>(old: &[&'a str], new: &[&'a str], ops: &[Op]) -> Vec<Line<'a>> {
    let mut lines = Vec::with_capacity(ops.len());
    let mut old_no = 1u32;
    let mut new_no = 1u32;
    for op in ops {
        let line = match *op {
            Op::Equal { old: i, .. } => {
                let line = Line {
                    op: *op,
                    old_no: Some(old_no),
                    new_no: Some(new_no),
                    text: old[i],
                };
                old_no += 1;
                new_no += 1;
                line
            }
            Op::Del { old: i } => {
                let line = Line {
                    op: *op,
                    old_no: Some(old_no),
                    new_no: None,
                    text: old[i],
                };
                old_no += 1;
                line
            }
            Op::Add { new: j } => {
                let line = Line {
                    op: *op,
                    old_no: None,
                    new_no: Some(new_no),
                    text: new[j],
                };
                new_no += 1;
                line
            }
        };
        lines.push(line);
    }
    lines
}

fn render(old: &[&str], new: &[&str], ops: &[Op]) -> String {
    let lines = numbered(old, new, ops);
    let changes: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| (!matches!(line.op, Op::Equal { .. })).then_some(index))
        .collect();

    let mut groups: Vec<(usize, usize)> = Vec::new();
    for index in changes {
        match groups.last_mut() {
            Some(group) if index <= group.1 + 2 * CONTEXT + 1 => group.1 = index,
            _ => groups.push((index, index)),
        }
    }

    let mut patch = String::new();
    for (start, end) in groups {
        let from = start.saturating_sub(CONTEXT);
        let to = (end + CONTEXT).min(lines.len() - 1);
        let slice = &lines[from..=to];
        let old_len = slice.iter().filter(|line| line.old_no.is_some()).count();
        let new_len = slice.iter().filter(|line| line.new_no.is_some()).count();
        let old_start = slice
            .iter()
            .find_map(|line| line.old_no)
            .unwrap_or_default();
        let new_start = slice
            .iter()
            .find_map(|line| line.new_no)
            .unwrap_or_default();
        patch.push_str(&format!(
            "@@ -{old_start},{old_len} +{new_start},{new_len} @@\n"
        ));
        for line in slice {
            let mark = match line.op {
                Op::Equal { .. } => ' ',
                Op::Del { .. } => '-',
                Op::Add { .. } => '+',
            };
            patch.push(mark);
            patch.push_str(line.text);
            patch.push('\n');
        }
    }
    patch
}

/// 超大文件不做精细 diff：整段替换，只保留前若干行
fn coarse(path: &str, old: &[&str], new: &[&str], status: DiffStatus) -> FileDiff {
    let (additions, deletions) = (new.len() as u32, old.len() as u32);
    let old_kept = old.len().min(COARSE_LINES);
    let new_kept = new.len().min(COARSE_LINES);
    let old_range = if old.is_empty() {
        "0,0".to_owned()
    } else {
        format!("1,{}", old.len())
    };
    let new_range = if new.is_empty() {
        "0,0".to_owned()
    } else {
        format!("1,{}", new.len())
    };
    let mut patch = format!("@@ -{old_range} +{new_range} @@\n");
    for line in old.iter().take(old_kept) {
        if !old.is_empty() {
            patch.push('-');
            patch.push_str(line);
            patch.push('\n');
        }
    }
    for line in new.iter().take(new_kept) {
        if !new.is_empty() {
            patch.push('+');
            patch.push_str(line);
            patch.push('\n');
        }
    }
    if old.len() > old_kept || new.len() > new_kept {
        patch.push_str(&format!(
            " … {} lines omitted\n",
            old.len().saturating_sub(old_kept) + new.len().saturating_sub(new_kept)
        ));
    }
    FileDiff {
        path: path.to_owned(),
        patch,
        status,
        additions,
        deletions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modified_file_has_one_hunk_with_context() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nb\nc\nD\ne\nf\ng\nh\n";
        let diff = file("x.txt", Some(old), new).expect("diff");
        assert_eq!(diff.status, DiffStatus::Modified);
        assert_eq!((diff.additions, diff.deletions), (1, 1));
        assert_eq!(
            diff.patch,
            "@@ -1,7 +1,7 @@\n a\n b\n c\n-d\n+D\n e\n f\n g\n"
        );
    }

    #[test]
    fn added_and_deleted_files_have_zero_sides() {
        let added = file("new.txt", None, "one\ntwo\n").expect("added");
        assert_eq!(added.status, DiffStatus::Added);
        assert_eq!(added.additions, 2);
        assert_eq!(added.patch, "@@ -0,0 +1,2 @@\n+one\n+two\n");

        let deleted = file("old.txt", Some("one\ntwo\n"), "").expect("deleted");
        assert_eq!(deleted.status, DiffStatus::Deleted);
        assert_eq!(deleted.deletions, 2);
        assert_eq!(deleted.patch, "@@ -1,2 +0,0 @@\n-one\n-two\n");
    }

    #[test]
    fn identical_text_has_no_diff() {
        assert!(file("same.txt", Some("a\nb\n"), "a\nb\n").is_none());
        assert!(file("empty.txt", None, "").is_none());
    }

    #[test]
    fn distant_changes_split_into_hunks() {
        let old: String = (0..30).map(|n| format!("line {n}\n")).collect();
        let mut new_lines: Vec<String> = (0..30).map(|n| format!("line {n}\n")).collect();
        new_lines[1] = "changed one\n".to_owned();
        new_lines[27] = "changed two\n".to_owned();
        let new: String = new_lines.concat();
        let diff = file("x.txt", Some(&old), &new).expect("diff");
        assert_eq!(diff.patch.matches("@@ -").count(), 2);
        assert_eq!((diff.additions, diff.deletions), (2, 2));
    }

    #[test]
    fn huge_change_falls_back_to_coarse() {
        let old: String = (0..MAX_DIFF_LINES + 10)
            .map(|n| format!("old {n}\n"))
            .collect();
        let new: String = (0..MAX_DIFF_LINES + 10)
            .map(|n| format!("new {n}\n"))
            .collect();
        let diff = file("x.txt", Some(&old), &new).expect("diff");
        assert!(diff.patch.contains("lines omitted"));
        assert_eq!(diff.additions as usize, MAX_DIFF_LINES + 10);
    }
}
