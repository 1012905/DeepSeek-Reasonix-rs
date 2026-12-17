//! 对话屏版面：落地、正文、输入卡、状态行与窗口的整趟拼装

use std::rc::Rc;
use std::sync::Arc;

use rikka_tui::field::FieldIcon;
use rikka_tui::spinner;
use tui_model::caps;
use tui_render::{
    BlockNode, Border, BorderSet, Constraint, CursorShape, Direction, Layer, LayersNode, Node,
    Rect, Size, StackNode, Style, TextCache, VirtualNode,
};

use super::{self as chat, status_node};

use super::ChatView;
use super::rows_key;
use super::transcript::{HoverRows, RowOptions};
use crate::STREAM_REBUILD_MS;
use crate::cards::build_rows;
use crate::layout::{GUTTER_WIDTH, content_rect};
use crate::screens::chat::layout::{ChatInputs, ChatLayout, solve_chat};
#[cfg(feature = "media")]
use crate::view::thumbnail_columns;
use crate::view::{Cx, Surface, content_columns, elapsed_seconds};

/// 对话屏：正文、输入卡、状态行与两侧留白
pub(crate) fn render_chat(
    view: &mut ChatView,
    cx: &Cx<'_>,
    area: Rect,
    cache: &mut TextCache,
) -> Surface {
    let Some(entry) = cx.app.sessions.get(&view.session) else {
        // 会话没了先由 `sync` 把列归位；这里只兜底画空树，避免拿不到宿主
        return empty_surface(area);
    };
    let (width, height) = (area.width, area.height);
    let theme = cx.theme;
    #[cfg(feature = "media")]
    let media_cols = thumbnail_columns(width, cx.geometry);
    #[cfg(feature = "media")]
    let media_rows = cx.geometry.thumbnail.1;
    let content_width = content_columns(width);
    #[cfg(feature = "media")]
    let protocol = cx.protocol;
    #[cfg(feature = "media")]
    let cell_px = cx.cell_px;
    #[cfg(feature = "media")]
    let key = rows_key(
        entry,
        theme,
        view.expanded_rev,
        view.media_rev,
        media_cols,
        content_width,
        cx.syntax,
        protocol,
    );
    #[cfg(not(feature = "media"))]
    let key = rows_key(entry, theme, view.expanded_rev, content_width, cx.syntax);
    let previous = view.rows_key.as_ref();
    let structural = previous.is_none_or(|previous| {
        previous.items != key.items
            || previous.turns != key.turns
            || previous.status != key.status
            || previous.last_turn != key.last_turn
            || previous.expanded != key.expanded
            || previous.content_width != key.content_width
            || {
                #[cfg(feature = "media")]
                {
                    previous.media_rev != key.media_rev
                        || previous.media_cols != key.media_cols
                        || previous.protocol != key.protocol
                }
                #[cfg(not(feature = "media"))]
                {
                    false
                }
            }
            || previous.theme != key.theme
            || previous.language != key.language
    });
    // 截断、整体替换或展开状态变化时不能复用旧行；追加只重建最后一条
    let reusable = previous.is_some_and(|previous| {
        previous.truncated == key.truncated
            && previous.dropped == key.dropped
            && previous.expanded == key.expanded
            && previous.content_width == key.content_width
            && {
                #[cfg(feature = "media")]
                {
                    previous.media_cols == key.media_cols && previous.protocol == key.protocol
                }
                #[cfg(not(feature = "media"))]
                {
                    true
                }
            }
            && previous.theme == key.theme
            && key.turns >= previous.turns
    });
    // 新回合/新条目到达时不再复用旧行
    let previous_rows = if reusable {
        Some(Arc::clone(&view.rows))
    } else {
        None
    };
    // 请求面板与补全候选在 `Ui::sync` 里对账；这里只读这一帧的倒计时
    view.rendered_countdown = view
        .panel
        .as_ref()
        .and_then(|panel| panel.seconds_left(cx.now_ms));
    let fresh = view.rows_key.as_ref() != Some(&key);
    let due = cx.now_ms.saturating_sub(view.last_build_ms) >= STREAM_REBUILD_MS;
    if fresh && (structural || due || view.rows_key.is_none()) {
        #[cfg(feature = "media")]
        let rows = build_rows(
            cx.app,
            entry,
            &theme,
            previous_rows.as_deref(),
            RowOptions {
                logo: true,
                namespace: &view.namespace,
                thumbnail_columns: media_cols,
                thumbnail_rows: media_rows,
                content_columns: content_width,
                syntax: cx.syntax,
                cell_px,
                protocol,
                mode: cx.media_mode,
                avatar: cx.avatar,
                overrides: &view.media_overrides,
                utc_offset_seconds: cx.utc_offset_seconds,
                host_tools: cx.host_tools,
                system: cx.system,
            },
            &view.expanded,
            &view.media_dirty_turns,
            Arc::clone(cx.media),
        );
        #[cfg(not(feature = "media"))]
        let rows = build_rows(
            cx.app,
            entry,
            &theme,
            previous_rows.as_deref(),
            RowOptions {
                logo: true,
                namespace: &view.namespace,
                content_columns: content_width,
                syntax: cx.syntax,
                utc_offset_seconds: cx.utc_offset_seconds,
                host_tools: cx.host_tools,
                system: cx.system,
            },
            &view.expanded,
        );
        #[cfg(feature = "media")]
        view.media_dirty_turns.clear();
        view.virtual_state
            .borrow_mut()
            .invalidate_from(rows.stable_prefix());
        #[cfg(feature = "media")]
        if !view.prefetched {
            // 每个会话只排一次：流式重建会反复走这里，重排等于反复解码
            view.prefetched = true;
            view.prefetch = prefetch_queue(&rows, cx.media);
        }
        view.rows = Arc::new(rows);
        view.rows_key = Some(key);
        view.last_build_ms = cx.now_ms;
    }
    if entry.meta.status == tui_model::SessionStatus::Working {
        view.working_since.get_or_insert(cx.now_ms);
    } else {
        view.working_since = None;
    }
    let elapsed = elapsed_seconds(view.working_since, cx.now_ms);
    let spin = spinner::index(
        view.working_since
            .map_or(0, |since| cx.now_ms.saturating_sub(since)),
    );
    view.rendered_elapsed = elapsed;
    view.rendered_spin = spin;

    let content = content_rect(width, height);
    // 请求面板只在待答请求且能力位可画时占底部；几何在这里先量出来
    let panel_id = view.panel.as_ref().map(|panel| panel.id.clone());
    let panel_live = panel_id.as_ref().is_some_and(|id| {
        entry.pending_requests.get(id).is_some_and(|pending| {
            !pending.responding
                && tui_shell::request_surfaces_available(&cx.app.resolved, pending.request.kind)
        })
    });
    let panel_rows = if panel_live {
        Some(view.panel.as_mut().expect("panel checked above").measure(
            content.width,
            content.height,
            cache,
        ))
    } else {
        None
    };
    // 区域名要被 `FieldSpec` 借住，先拷出来：后面还要可变借 `view`
    let draft_region = view.draft_region.clone();
    let sessions_hit = format!("{}{}", view.namespace, chat::DRAFT_SESSIONS);
    // 边框跟列焦点走：焦点在别的列时退回灰边
    let spec = chat::draft_field(&draft_region, &view.draft)
        .with_focus(cx.focused)
        .with_icon(FieldIcon {
            glyph: chat::DRAFT_ICON,
            hit: &sessions_hit,
            hover: cx.hover == Some(sessions_hit.as_str()),
        });
    let inner_width = spec.inner_width(content.width).max(1);
    let draft_rows = spec.rows(&view.draft, content.width, cache);
    let todo_count = if cx.app.has(caps::TASKS_TODOS) {
        entry.todos.len()
    } else {
        0
    };
    let inputs = |scrolled_up| ChatInputs {
        draft_rows,
        working: entry.meta.status == tui_model::SessionStatus::Working,
        todos: todo_count,
        scrolled_up,
        request: panel_rows,
    };
    // pill 只在离开底部时出现，贴底判定必须先按“没有 pill”的高度算：
    // 否则滑回底部时正文少一行，pill 自己留着不走
    let mut layout: ChatLayout = solve_chat(width, height, inputs(false));
    let transcript_width = layout
        .content
        .width
        .saturating_sub(if layout.gutter { GUTTER_WIDTH } else { 0 })
        .max(1);
    let rows = Arc::clone(&view.rows);
    let focus = view.message_focus.as_deref().map(Arc::from);
    let source: Rc<dyn tui_render::VirtualSource> =
        Rc::new(HoverRows::new(rows, cx.hover, focus.as_deref()));
    // 正文拖选贴边：每轮推进一行再摆版面；新露出来的行由输入层在出帧后钉住
    view.advance_transcript_drag(
        cx.now_ms,
        layout.transcript_rows.max(1),
        transcript_width,
        cache,
    );
    view.virtual_state.borrow_mut().settle_bottom(
        layout.transcript_rows.max(1),
        source.as_ref(),
        transcript_width,
        cache,
    );
    if !view.virtual_state.borrow().at_bottom() {
        layout = solve_chat(width, height, inputs(true));
    }
    view.last_viewport = layout.transcript_rows.max(1);
    view.last_transcript_width = transcript_width;
    view.working_shown = layout.working;
    // 滚轮按这张卡判归属：边框行也算卡内，指针停在卡上就该滚草稿
    // 记的是整帧坐标，滚轮事件带的是指针位置，列内判定才不用再换算
    let input_top = layout
        .content
        .y
        .saturating_add(layout.transcript_rows)
        .saturating_add(u16::from(layout.pill))
        .saturating_add(u16::from(layout.hints))
        .saturating_add(layout.todos)
        .saturating_add(u16::from(layout.gap));
    let local_input = Rect::new(content.x, input_top, content.width, layout.input_rows);

    let mut panel_view = None;
    let (input, input_caret) = if panel_rows.is_some() {
        let rows = panel_rows.unwrap_or(0);
        let rect = Rect::new(
            content.x,
            content
                .y
                .saturating_add(content.height.saturating_sub(rows)),
            content.width,
            rows,
        );
        let panel = view.panel.as_mut().expect("panel checked above");
        let (node, caret) = panel.compose(rect, cx.now_ms, &theme, cache, cx.hover);
        panel.rect = rect.offset(area.x, 0);
        view.field.record(panel.rect, rows, content.width);
        // 草稿这一帧不可见：贴边推进与文件拖拽高亮都不再挂到旧输入卡上
        view.field.drag = None;
        panel_view = Some((node, caret));
        (Node::Empty, None)
    } else {
        view.field.record(
            local_input.offset(area.x, 0),
            layout.input_rows,
            inner_width,
        );
        // 拖选贴边：每轮推进一行再摆版面，同一帧就能看到多露出来的那行
        view.field.advance(cx.now_ms, &spec, &mut view.draft, cache);
        let input_view = spec.view_scrolled(
            &view.draft,
            Size::new(content.width, layout.input_rows),
            &mut view.field.scroll,
            &theme,
            cache,
        );
        (input_view.node, Some(input_view.caret))
    };

    // 光标形状跟着持有 caret 的文本位走：面板编辑器用自己的替换模式
    let cursor_shape = if panel_rows.is_some() {
        view.panel
            .as_ref()
            .map_or(CursorShape::Bar, |panel| panel.cursor_shape())
    } else {
        rikka_tui::field::cursor_shape(&view.draft)
    };

    let status = status_node(
        cx.app,
        entry,
        &theme,
        layout.content.width,
        cx.hover,
        &view.namespace,
        !cx.focused,
    );
    // 提示行只放运行指示；目标芯片在状态行右端、适配器左侧
    let hints = if layout.hints {
        chat::working_node(elapsed, spin, &theme)
    } else {
        Node::Empty
    };
    let pill = chat::pill_node(&theme, cx.hover, &view.namespace);
    let todos = if layout.todos > 0 {
        chat::todo_node(entry, &theme)
    } else {
        Node::Empty
    };

    // 文件树拖到这张卡上：把卡边框换成 accent 双线，和常态的单线区分。
    // 画在卡边框上而不是外扩，免得盖住下面的状态行
    let drag_frame = cx
        .drag
        .as_ref()
        .and_then(|drag| drag.over)
        .is_some_and(|over| over == cx.column && panel_rows.is_none())
        .then_some(local_input);

    let mut transcript_row = StackNode::new(Direction::Horizontal);
    let virtual_node = Node::Virtual(VirtualNode {
        source: Rc::clone(&source),
        state: Rc::clone(&view.virtual_state),
    });
    transcript_row = transcript_row.child(Constraint::Fill(1), virtual_node);
    if layout.gutter {
        // 非焦点列不画滑块：宽度仍归正文，行宽与焦点列一致，正文不重排
        let rail = if cx.focused {
            // 滑块长度按视口在内容里的占比给；贴底时 `offset` 是总高，
            // 由 RailNode 按可滚范围夹取
            let content_height = view
                .virtual_state
                .borrow_mut()
                .content_height_of(source.as_ref(), transcript_width);
            let offset = view.virtual_state.borrow().top();
            chat::rail_node(offset, content_height, layout.transcript_rows.max(1), theme)
        } else {
            Node::Empty
        };
        transcript_row = transcript_row.child(Constraint::Length(GUTTER_WIDTH), rail);
    }

    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(
        Constraint::Length(layout.transcript_rows),
        Node::Stack(transcript_row),
    );
    // 正文与底部提示簇之间留一行：运行中、待办与 pill 都贴着输入卡上沿
    if layout.gap {
        stack = stack.child(Constraint::Length(1), Node::Empty);
    }
    let panel_caret = panel_view.as_ref().and_then(|(_, caret)| caret.clone());
    if let Some((panel, _)) = panel_view {
        stack = stack.child(Constraint::Length(panel_rows.unwrap_or(0)), panel);
    } else {
        if layout.pill {
            // 右侧滚动轨那两列不归 pill 走位，按钮贴着正文右沿，不挡滑块
            let pill = if layout.gutter {
                Node::Stack(
                    StackNode::new(Direction::Horizontal)
                        .child(Constraint::Fill(1), pill)
                        .child(Constraint::Length(GUTTER_WIDTH), Node::Empty),
                )
            } else {
                pill
            };
            stack = stack.child(Constraint::Length(1), pill);
        }
        if layout.hints {
            stack = stack.child(Constraint::Length(1), hints);
        }
        if layout.todos > 0 {
            stack = stack.child(Constraint::Length(layout.todos), todos);
        }
        stack = stack.child(Constraint::Length(layout.input_rows), input);
        if layout.status {
            stack = stack.child(Constraint::Length(1), status);
        }
    }

    let root = Node::Block(BlockNode::new().style(theme.surface()).child(Node::Area {
        rect: layout.content,
        child: Box::new(Node::Stack(stack)),
    }));
    let root = match drag_frame {
        Some(rect) => Node::Layers(LayersNode {
            layers: vec![
                Layer {
                    node: root,
                    opaque: None,
                },
                Layer {
                    node: Node::Area {
                        rect,
                        child: Box::new(rikka_tui::surface::frame(
                            Border::new(BorderSet::Double)
                                .style(Style::new().fg(theme.accent).bg(theme.background)),
                        )),
                    },
                    opaque: None,
                },
            ],
        }),
        None => root,
    };
    Surface {
        root,
        content: layout.content.offset(area.x, 0),
        input: view.field.rect,
        status: layout.status,
        host: Some(view.session.clone()),
        slots: Vec::new(),
        caret: if panel_rows.is_some() {
            panel_caret
        } else {
            input_caret
        },
        cursor: cursor_shape,
        popup_caret: true,
        suppress_caret: false,
        notify_rows: layout.transcript_rows,
    }
}

/// 单会话最多预取这么多张：再多就是拿 CPU 与溢出池换用不到的图
#[cfg(feature = "media")]
const PREFETCH_MAX: usize = 32;
/// 每一轮循环最多投递这么多条预取：前台请求永远排在前面
#[cfg(feature = "media")]
pub(crate) const PREFETCH_PER_TICK: usize = 2;

/// 排一遍待预取的媒体请求
///
/// 从会话末尾往前取：打开会话时视口在底部，离视口近的先算。已经有成品或已经
/// 在途的跳过；头像走常驻表，不进队列
#[cfg(feature = "media")]
fn prefetch_queue(
    rows: &super::transcript::TranscriptRows,
    media: &crate::media::MediaStore,
) -> std::collections::VecDeque<tui_media::MediaRequest> {
    use crate::screens::chat::transcript::row::MediaRowKind;

    let mut queue = std::collections::VecDeque::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows.rows.iter().rev() {
        let Some(media_row) = row.media.as_ref() else {
            continue;
        };
        if matches!(media_row.kind, MediaRowKind::Portrait) {
            continue;
        }
        let request = &media_row.request;
        if media.is_cached(request.key) || media.is_pending(request.key) {
            continue;
        }
        if !seen.insert(request.key) {
            continue;
        }
        queue.push_back(request.clone());
        if queue.len() >= PREFETCH_MAX {
            break;
        }
    }
    queue
}

/// 会话已不在：画一块空内容区，几何仍然正确，等 `sync` 把列归位
fn empty_surface(area: Rect) -> Surface {
    let content = content_rect(area.width, area.height);
    Surface {
        root: Node::Empty,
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
