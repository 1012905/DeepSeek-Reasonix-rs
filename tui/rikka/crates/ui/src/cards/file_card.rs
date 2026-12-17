//! 文件正文的卡内渲染：路径摘要与带行号的正文
//!
//! 正文不是 diff：write 没有旧内容，read 只有一段切片，都拼不出 patch。这里直接画
//! `text`，行号从 `start_line` 开始；大文件按行数和字节双上限截断。工具卡折叠时只留
//! 标题与结果，正文在展开后铺开
//!
//! 正文不整份分词：只给要显示的那一段分词一次，再按行拆开；块注释、三引号这类
//! 跨行状态逐行扫描会断，行号仍走暗色，正文按文件后缀着色

use tui_render::{Style, TextNode, TextSpan, WrapMode};
use tui_shell::FileContent;

use crate::file_content::{summary, visible_prefix};
use crate::i18n::t;
use rikka_tui::highlight;
use rikka_tui::text::ELLIPSIS;

use super::RowBuilder;
use super::card::Card;

/// 正文最多几行
const CONTENT_LINES: usize = 400;
/// 正文最多几字节；超长单行也不至于把换行和绘制拖死
const MAX_CONTENT_BYTES: usize = 32 * 1024;
/// 单个工具调用最多挂几份正文，避免异常事件无限堆
const MAX_FILE_CONTENTS: usize = 16;

impl RowBuilder<'_> {
    /// 工具卡里的正文：摘要 + 行号正文
    pub(super) fn push_file_contents(
        &self,
        card: &mut Card,
        files: &[FileContent],
        indent: u16,
        budget: u16,
    ) {
        if files.is_empty() {
            return;
        }
        card.push(
            TextNode::styled(summary(files, budget), self.theme.dim()),
            WrapMode::Truncate,
            indent,
        );
        for (index, file) in files.iter().take(MAX_FILE_CONTENTS).enumerate() {
            if index > 0 {
                card.push(
                    TextNode::styled(format!("{}{}", t("chat.file"), file.path), self.theme.dim()),
                    WrapMode::Truncate,
                    indent,
                );
            }
            self.push_file_lines(card, file, indent);
        }
    }

    /// 没有对应工具调用的正文：独立卡片展示完整内容
    pub(super) fn file_content_card(&mut self, file: &FileContent) {
        let indent = 2;
        let budget = self.content_columns.saturating_sub(indent);
        let mut card = Card::new(Some(Style::new().bg(self.theme.tool_background)));
        self.push_file_contents(&mut card, std::slice::from_ref(file), indent, budget);
        self.push_card(card, None, false);
    }

    /// 画一份文件的正文
    fn push_file_lines(&self, card: &mut Card, file: &FileContent, indent: u16) {
        let total = file_lines(file);
        if total == 0 {
            if file.truncated {
                card.push(
                    TextNode::styled(ELLIPSIS, self.theme.dim()),
                    WrapMode::Truncate,
                    indent,
                );
            }
            return;
        }
        let first_line = file.start_line.max(1);
        let last_line = (first_line as usize).saturating_add(total.saturating_sub(1));
        let width = last_line.to_string().len().max(3);
        // 只给可见的那一段分词：整份正文可能有几百 KiB，卡片只画 400 行 / 32 KiB
        let (text, shown) = visible_prefix(&file.text, CONTENT_LINES, MAX_CONTENT_BYTES);
        let spans = highlight::spans_or(
            &text,
            self.language(highlight::from_path(&file.path)),
            &self.theme,
            self.theme.body(),
        );
        for (index, line_spans) in highlight::split_lines(&spans).into_iter().enumerate() {
            let number = format!("{:>width$}  ", first_line as usize + index, width = width);
            let mut spans = vec![TextSpan::new(number, self.theme.dim())];
            spans.extend(line_spans);
            card.push(TextNode::from_spans(spans), WrapMode::Wrap, indent);
        }
        if shown < total || file.truncated {
            card.push(
                TextNode::styled(ELLIPSIS, self.theme.dim()),
                WrapMode::Truncate,
                indent,
            );
        }
    }
}

fn file_lines(file: &FileContent) -> usize {
    file.text.lines().count()
}
