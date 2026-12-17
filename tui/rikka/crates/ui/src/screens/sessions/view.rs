//! 会话管理屏的版面：标题行右侧的搜索框、左侧工作区栏、会话列表与重命名行

use tui_render::{BlockNode, CursorShape, Layer, LayersNode, Node, Rect, Size, TextCache};

use crate::layout::content_rect;
use crate::screens::sessions::{self, SessionsView};
use crate::view::{Cx, Surface};
use rikka_tui::field::FieldWindow;

pub(crate) fn render_sessions(
    view: &mut SessionsView,
    cx: &Cx<'_>,
    area: Rect,
    cache: &mut TextCache,
) -> Surface {
    let _ = cache;
    let content = content_rect(area.width, area.height);
    let theme = cx.theme;
    // 版面由这一帧的子屏事实定：没有子屏就整条宽都是列表，`t` 只能读这一份
    view.remember_insets(cx.inset_room, cx.insets);
    let inset = cx.insets.first().map_or(0, |plan| plan.width);
    let (body, chrome) = sessions::render_body(
        cx.app,
        view,
        content,
        sessions::BodySpec {
            now: cx.now_ms,
            hover: cx.hover.map(str::to_owned),
            theme,
            faint: !cx.focused,
            inset,
        },
    );
    // 搜索框与重命名行是可选文本，铺在自绘层之上：点击能落 caret，选区也画得出。
    // 根层的 Layers 以本列为原点，`Area` 的矩形用屏内坐标（content-relative）
    let base = Node::Block(BlockNode::new().style(theme.surface()).child(Node::Area {
        rect: content,
        child: Box::new(body),
    }));
    let mut layers = vec![Layer {
        node: base,
        opaque: None,
    }];
    let mut caret = None;
    let mut rename_window = FieldWindow::default();
    if let Some(rect) = chrome.search {
        // 搜索框自带浅底与放大镜图标，整条交给同一个输入位组件
        let field = view
            .filter
            .view(sessions::SEARCH_REGION, rect.width, &theme);
        if view.search_focused() {
            caret = Some(field.caret.clone());
        }
        layers.push(Layer {
            node: Node::Area {
                rect,
                child: Box::new(field.node),
            },
            opaque: None,
        });
    }
    if let Some(rect) = chrome.rename {
        let prefix = sessions::rename_prefix();
        if let Some((spec, editor)) = view.rename_field(&prefix) {
            let field = spec.view(editor, Size::new(rect.width, rect.height), &theme);
            rename_window = field.window();
            caret = Some(field.caret.clone());
            layers.push(Layer {
                node: Node::Area {
                    rect,
                    child: Box::new(field.node),
                },
                opaque: None,
            });
        }
    }
    view.remember_rename_window(rename_window);
    let cursor_shape = view
        .active_text()
        .map_or(CursorShape::Bar, |(_, editor, _)| {
            rikka_tui::field::cursor_shape(editor)
        });
    let root = Node::Layers(LayersNode { layers });
    Surface {
        root,
        content: content.offset(area.x, 0),
        input: content.offset(area.x, 0),
        status: false,
        host: None,
        slots: chrome
            .slot
            .map(|rect| vec![(sessions::TRACE_SLOT, rect)])
            .unwrap_or_default(),
        caret,
        cursor: cursor_shape,
        popup_caret: false,
        suppress_caret: false,
        notify_rows: content.height.saturating_sub(1),
    }
}
