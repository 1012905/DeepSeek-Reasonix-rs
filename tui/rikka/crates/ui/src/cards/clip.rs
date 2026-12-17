//! 卡片正文的截取：按行数与字节数取前缀，字节落点不拆 UTF-8 字符
//!
//! 工具卡与宿主卡共用这套算术，上限各自由调用方定

use tui_render::floor_boundary;

use rikka_tui::text::ELLIPSIS;

/// 一段正文的截断结果
pub(super) struct Clip<'a> {
    pub(super) lines: Vec<&'a str>,
    /// 有内容没放进 `lines`
    pub(super) truncated: bool,
}

/// 按行数与字节数取前缀
pub(super) fn clip(text: &str, max_lines: usize, max_bytes: usize) -> Clip<'_> {
    let mut lines = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    for line in text.lines() {
        if lines.len() >= max_lines {
            truncated = true;
            break;
        }
        let cost = usize::from(!lines.is_empty()).saturating_add(line.len());
        if bytes.saturating_add(cost) > max_bytes {
            if lines.is_empty() {
                // 首行就超限时保留一段前缀，给末尾的省略号留出字节
                let cut = floor_boundary(line, max_bytes.saturating_sub(ELLIPSIS.len()));
                if cut > 0 {
                    lines.push(&line[..cut]);
                }
            }
            truncated = true;
            break;
        }
        bytes = bytes.saturating_add(cost);
        lines.push(line);
    }
    Clip { lines, truncated }
}

/// 展开态结果：首行带 `glyph` 前缀，续行缩进对齐；截断处补省略号。
/// 工具卡与宿主卡同一套版式
pub(super) fn expanded_block(
    text: &str,
    glyph: &str,
    max_lines: usize,
    max_bytes: usize,
) -> String {
    let clipped = clip(text, max_lines, max_bytes);
    let capacity = clipped.lines.iter().map(|line| line.len() + 3).sum();
    let mut out = String::with_capacity(capacity);
    for (index, line) in clipped.lines.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if index == 0 {
            out.push_str(glyph);
        } else {
            out.push(' ');
        }
        out.push(' ');
        out.push_str(line);
    }
    if clipped.truncated {
        out.push_str(ELLIPSIS);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_caps_the_lines_and_reports_truncation() {
        let clipped = clip("a\nb\nc\nd", 3, usize::MAX);
        assert_eq!(clipped.lines, vec!["a", "b", "c"]);
        assert!(clipped.truncated);
    }

    #[test]
    fn clip_stops_on_a_whole_line_when_the_bytes_run_out() {
        let clipped = clip("aaaa\nbbbb", 10, 5);
        assert_eq!(clipped.lines, vec!["aaaa"]);
        assert!(clipped.truncated);
    }

    #[test]
    fn clip_keeps_a_character_boundary_when_the_first_line_is_too_long() {
        let clipped = clip("中文中文", 10, 6);
        assert_eq!(clipped.lines, vec!["中"]);
        assert!(clipped.truncated);
    }

    #[test]
    fn clip_keeps_everything_that_fits() {
        let clipped = clip("a\nb\n", 4, 1024);
        assert_eq!(clipped.lines, vec!["a", "b"]);
        assert!(!clipped.truncated);
    }
}
