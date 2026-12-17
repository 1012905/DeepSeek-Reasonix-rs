//! 对话里的一行提示：前缀 + 文本，可点开看原文
//!
//! 通知、文件引用、请求提示、注入行与压缩提示都走这里，缩进、展开体截断与命中键
//! 只在这一处。卡片（工具、宿主）有底色与多行版式，走 `Card`

use tui_render::{TextNode, WrapMode};

use super::clip::clip;
use super::{Band, HitId, ItemCtx, RowBuilder};
use rikka_tui::text::ELLIPSIS;

/// 折叠行的缩进：与用户消息的竖条同宽
pub(super) const NOTE_INDENT: u16 = 2;
/// 展开体的缩进：比折叠行再进两列
pub(super) const NOTE_BODY_INDENT: u16 = 4;
/// 展开体的上限：说明随工具表增长，给足行数，只防异常输入
const NOTE_MAX_LINES: usize = 256;
const NOTE_MAX_BYTES: usize = 32 * 1024;

impl RowBuilder<'_> {
    /// 一行提示，不展开；`hit` 留给需要响应的行（点开请求面板之类）
    pub(super) fn note(
        &mut self,
        header: TextNode,
        wrap: WrapMode,
        spacing: u16,
        hit: Option<String>,
    ) {
        match hit {
            Some(id) => self.push_row(
                header,
                wrap,
                NOTE_INDENT,
                Band::steady(None),
                spacing,
                HitId::click_only(id),
            ),
            None => self.push(header, wrap, NOTE_INDENT, None, spacing),
        }
    }

    /// 一行提示 + 点开看原文；原文为空时与 [`RowBuilder::note`] 一样没有第二态
    ///
    /// 折叠行后留一个空行自成一段；展开时原文直接接在下面
    pub(super) fn fold_note(
        &mut self,
        ctx: &ItemCtx<'_>,
        header: TextNode,
        wrap: WrapMode,
        body: &str,
    ) {
        if body.trim().is_empty() {
            self.note(header, wrap, 1, None);
            return;
        }
        let key = format!("note:{}:{}", ctx.turn.turn.as_str(), ctx.item);
        let open = ctx.expanded.contains(&key);
        self.push_row(
            header,
            wrap,
            NOTE_INDENT,
            Band::steady(None),
            if open { 0 } else { 1 },
            HitId::click_only(key.clone()),
        );
        if open {
            self.push_row(
                TextNode::styled(note_body(body), self.theme.dim()),
                WrapMode::Wrap,
                NOTE_BODY_INDENT,
                Band::steady(None),
                1,
                HitId::click_only(key),
            );
        }
    }
}

/// 展开态原文：保留原始换行，截断处补省略号
fn note_body(text: &str) -> String {
    let clipped = clip(text, NOTE_MAX_LINES, NOTE_MAX_BYTES);
    let mut text = clipped.lines.join("\n");
    if clipped.truncated {
        text.push_str(ELLIPSIS);
    }
    text
}
