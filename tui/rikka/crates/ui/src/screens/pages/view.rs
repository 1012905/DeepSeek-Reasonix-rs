//! 设置/帮助/诊断共用一套只读版面，差异只在内容

use tui_render::{BlockNode, CursorShape, Node, Rect, TextCache};
use tui_shell::SessionEntry;

use crate::layout::content_rect;
use crate::screens::pages::body::{PageBody, page_body};
use crate::screens::pages::{self, PageView};
use crate::view::{Cx, Surface};

pub(crate) fn render_page(
    view: &mut PageView,
    cx: &Cx<'_>,
    area: Rect,
    cache: &mut TextCache,
) -> Surface {
    let _ = cache;
    let content = content_rect(area.width, area.height);
    let theme = cx.theme;
    let body_height = content.height.saturating_sub(2);
    let session: Option<&SessionEntry> = cx
        .owner
        .as_ref()
        .and_then(|session| cx.app.sessions.get(session));
    let (lines, hit_rows, offset) = if view.page == pages::Page::Settings {
        view.settings.page.last_viewport = body_height;
        let rendered = pages::settings_lines(cx.app, &view.settings, cx.protocol, cx.theme_catalog);
        let max = u32::try_from(rendered.lines.len())
            .unwrap_or(u32::MAX)
            .saturating_sub(u32::from(body_height));
        view.settings.page.offset = view.settings.page.offset.min(max);
        (rendered.lines, rendered.hits, view.settings.page.offset)
    } else {
        let page = view.page;
        let state = view.state_mut();
        state.last_viewport = body_height;
        (
            pages::lines(cx.app, page, cx.keymap, session, cx.kernels),
            Vec::new(),
            state.offset,
        )
    };
    let body = page_body(&PageBody {
        title: view.page.title(),
        lines: &lines,
        hit_rows: &hit_rows,
        offset,
        hover: cx.hover,
        theme,
        faint: !cx.focused,
        width: content.width,
        height: content.height,
    });
    let root = Node::Block(BlockNode::new().style(theme.surface()).child(Node::Area {
        rect: content,
        child: Box::new(body),
    }));
    Surface {
        root,
        content: content.offset(area.x, 0),
        input: content.offset(area.x, 0),
        status: false,
        host: None,
        slots: Vec::new(),
        caret: None,
        cursor: CursorShape::Bar,
        popup_caret: false,
        suppress_caret: false,
        notify_rows: content.height.saturating_sub(1),
    }
}
