//! 搜索词输入位：编辑器、显示窗口、聚焦态与整条搜索框外观的唯一定义
//!
//! 宿主只决定「何时进、何时出」与过滤语义；词怎么编辑、单行窗口怎么裁、
//! caret 怎么换算、浅底与放大镜图标怎么画都在这层，宿主不再各自拼装

use tui_render::{Node, Rect, Size, TextNode, WrapMode};

use crate::editor::{Editor, EditorSpec};
use crate::field::{FieldSpec, FieldView, FieldWindow};
use crate::i18n::t;
use crate::node;
use crate::theme::Theme;

/// 放大镜符号：落在三格前缀的中间一格
const ICON: &str = "⌕";
/// 搜索框右端留一格内边距：正文与浅底右沿之间不贴死
const RIGHT_PAD: u16 = 1;

/// 列表上方的搜索词：既有可编辑的词，也有「谁拿着键盘」的聚焦态
#[derive(Debug, Clone)]
pub struct SearchField {
    editor: Editor,
    window: FieldWindow,
    focused: bool,
}

impl Default for SearchField {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchField {
    pub fn new() -> Self {
        Self {
            editor: Editor::new(EditorSpec::single()),
            window: FieldWindow::default(),
            focused: false,
        }
    }

    pub fn text(&self) -> &str {
        self.editor.text()
    }

    pub fn is_empty(&self) -> bool {
        self.editor.is_empty()
    }

    pub fn is_focused(&self) -> bool {
        self.focused
    }

    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    pub fn editor_mut(&mut self) -> &mut Editor {
        &mut self.editor
    }

    /// 上一帧的显示映射：点击落点与选区换算都按它
    pub fn window(&self) -> FieldWindow {
        self.window
    }

    /// 聚焦搜索框；词与光标留在原处
    pub fn focus(&mut self) -> bool {
        let changed = !self.focused;
        self.focused = true;
        changed
    }

    /// 失焦但保留词：点列表行这类「换了键盘主人」的出口
    pub fn unfocus(&mut self) -> bool {
        std::mem::take(&mut self.focused)
    }

    /// 清空词；返回清空前是否有内容
    pub fn clear(&mut self) -> bool {
        let had = !self.editor.is_empty();
        self.editor.clear();
        had
    }

    /// 退出搜索并清空词；返回清空前是否有内容，宿主据此复位列表游标
    pub fn leave(&mut self) -> bool {
        let cleared = self.clear();
        self.focused = false;
        cleared
    }

    /// 画整条搜索框：浅底、放大镜图标与单行输入位，并记住显示映射
    ///
    /// `width` 是整条框宽（含右侧内边距）；宿主用 `is_focused` 决定画不画光标
    pub fn view(&mut self, region: &str, width: u16, theme: &Theme) -> FieldView {
        let width = width.max(1);
        let body_width = width.saturating_sub(RIGHT_PAD);
        let spec = FieldSpec::search(region, t("search.placeholder"));
        let mut field = spec.view(&self.editor, Size::new(body_width, 1), theme);
        self.window = field.window();
        let input = Node::Area {
            rect: Rect::new(0, 0, body_width, 1),
            child: Box::new(field.node),
        };
        let icon_style = if self.focused {
            theme.focus()
        } else {
            theme.dim()
        };
        let icon = node::text(
            Rect::new(1, 0, 1, 1),
            TextNode::styled(ICON, icon_style).wrap(WrapMode::NoWrap),
        );
        field.node = node::layers(vec![
            node::fill(Rect::new(0, 0, width, 1), theme.surface_muted()),
            input,
            icon,
        ]);
        field
    }
}

#[cfg(test)]
mod tests {
    use tui_render::Renderer;

    use super::*;

    #[test]
    fn focusing_keeps_the_text_and_leaving_clears_it() {
        let mut field = SearchField::new();
        assert!(!field.is_focused());
        assert!(field.focus());
        assert!(!field.focus(), "已经聚焦时不重复标脏");

        field.editor_mut().insert_text("notes");
        assert!(field.unfocus(), "失焦不改词");
        assert_eq!(field.text(), "notes");
        assert!(field.leave(), "退出搜索清空词");
        assert!(field.is_empty());
        assert!(!field.is_focused());
        assert!(!field.leave(), "已经空了的搜索不重复清");
    }

    #[test]
    fn the_window_follows_the_rendered_line() {
        let mut field = SearchField::new();
        field
            .editor_mut()
            .insert_text("a-very-long-query-that-does-not-fit");
        let theme = Theme::default();
        let view = field.view("search", 12, &theme);
        assert_eq!(field.window(), view.window());
        assert_eq!(
            field.window().editor(view.caret.offset),
            field.editor().caret(),
            "显示偏移与编辑器偏移双向对齐"
        );
    }

    #[test]
    fn the_box_paints_the_icon_fill_and_focus_color() {
        let theme = Theme::default();
        let mut field = SearchField::new();
        let view = field.view("search", 24, &theme);
        let mut node = view.node;
        let frame = Renderer::new().render(24, 1, &mut node);
        let snapshot = frame.snapshot();
        let style = snapshot.style_at(0, 0).expect("搜索框格");
        assert_eq!(style.bg, Some(theme.surface_muted), "整条搜索框铺浅底");
        assert!(
            snapshot.text().contains('⌕'),
            "搜索框带放大镜符号: {}",
            snapshot.text()
        );
        assert_eq!(
            snapshot.style_at(1, 0).and_then(|style| style.fg),
            theme.dim().fg,
            "失焦时图标退到弱化色"
        );

        field.focus();
        let view = field.view("search", 24, &theme);
        let mut node = view.node;
        let frame = Renderer::new().render(24, 1, &mut node);
        assert_eq!(
            frame.snapshot().style_at(1, 0).and_then(|style| style.fg),
            theme.focus().fg,
            "聚焦时图标换成聚焦色"
        );
    }
}
