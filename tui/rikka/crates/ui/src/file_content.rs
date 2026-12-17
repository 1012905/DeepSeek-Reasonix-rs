//! 文件正文的共享格式化：对话卡与轨迹屏用同一份摘要与可见前缀，避免两处口径分叉

use tui_render::sanitize;
use tui_shell::FileContent;

use crate::i18n::{t, tf};
use rikka_tui::text::truncate;

/// 文件正文摘要：单文件给路径与行数/行范围，多文件给文件数与合计行数
pub(crate) fn summary(files: &[FileContent], budget: u16) -> String {
    let Some(first) = files.first() else {
        return String::new();
    };
    let count = files
        .iter()
        .map(|file| file.text.lines().count())
        .sum::<usize>();
    let mut text = if files.len() == 1 {
        let count_text = count.to_string();
        let line_text = if count == 0 || first.start_line <= 1 {
            tf("chat.file_lines", &[("count", &count_text)])
        } else {
            let start = first.start_line.to_string();
            let end = (first.start_line as usize)
                .saturating_add(count - 1)
                .to_string();
            tf("chat.file_range", &[("start", &start), ("end", &end)])
        };
        format!("{}{} · {line_text}", t("chat.file"), first.path)
    } else {
        format!(
            "{}{} · {}",
            t("chat.file"),
            tf("chat.file_count", &[("count", &files.len().to_string())]),
            tf("chat.file_lines", &[("count", &count.to_string())])
        )
    };
    if files.iter().any(|file| file.truncated) {
        text.push_str(" · ");
        text.push_str(t("chat.file_truncated"));
    }
    truncate(&text, budget)
}

/// 可见前缀：按行数与字节双上限取出一段正文，返回规范化后的正文与实际行数
///
/// 只规范化要显示的那一段：整份正文可能有几百 KiB，分词与换行都只该跑在切片上
pub(crate) fn visible_prefix(text: &str, max_lines: usize, max_bytes: usize) -> (String, usize) {
    let mut out = String::new();
    let mut shown = 0usize;
    let mut bytes = 0usize;
    for line in text.lines() {
        if shown >= max_lines {
            break;
        }
        let line = sanitize(line);
        if bytes.saturating_add(line.len()) > max_bytes {
            break;
        }
        bytes = bytes.saturating_add(line.len());
        out.push_str(&line);
        out.push('\n');
        shown += 1;
    }
    (out, shown)
}
