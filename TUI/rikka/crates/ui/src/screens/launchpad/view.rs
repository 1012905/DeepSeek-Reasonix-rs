//! 落地页的版面：品牌区、输入卡、最近会话与底角铭牌

use tui_model::caps;
use tui_render::{BlockNode, Node, Rect, TextCache};

use crate::layout::content_rect;
use crate::logo::{StageCtx, select_stage};
use crate::screens::launchpad::{self, LaunchpadFocus, LaunchpadView};
use crate::view::{Cx, Surface};

/// 落地页：品牌区、输入卡、最近会话与底角铭牌
pub(crate) fn render_launchpad(
    view: &mut LaunchpadView,
    cx: &Cx<'_>,
    area: Rect,
    cache: &mut TextCache,
) -> Surface {
    launchpad::clamp_selection(view, cx.app);
    let selected = launchpad::effective_selection(view);
    let content = content_rect(area.width, area.height);
    let theme = cx.theme;
    let cursor_shape = rikka_tui::field::cursor_shape(&view.draft);
    // 输入卡的高度随草稿长：先按卡内宽度量正文行数，再解算整页版面。
    // 没有新建会话能力时卡片不画，只留一行提示的高度
    let draft_rows = if cx.app.has(caps::SESSIONS_CREATE) {
        launchpad::draft_rows(&view.draft, content.width, cache)
    } else {
        1
    };
    let budget = launchpad::hero_budget(cx.app, content.height);
    let stage_ctx = StageCtx {
        protocol: cx.protocol,
        #[cfg(feature = "media")]
        cell_px: cx.cell_px,
        art: cx.logo_art,
    };
    let hero = select_stage(cx.logo, content.width, budget, &stage_ctx);
    let layout = launchpad::LaunchpadLayout::solve(cx.app, content, draft_rows, hero.rows());
    // 焦点只切到看得见的组件：矮屏或没有最近会话时 Tab 留在输入卡
    view.recent_visible = layout.recent > 0;
    if !view.recent_visible && view.focus == LaunchpadFocus::Recent {
        view.focus_input();
    }
    let spec = launchpad::draft_field(&view.draft);
    // 输入卡这一帧的几何先记下：滚轮按它判归属，贴边推进按它算可见行
    view.field.record(
        layout.input.offset(area.x, 0),
        layout.input.height,
        spec.inner_width(layout.input.width),
    );
    // 拖选贴边：每轮推进一行再建树，同一帧就能看到多露出来的那行
    view.field.advance(cx.now_ms, &spec, &mut view.draft, cache);
    let tip = view.tip_text();
    // 底角显示哪个目录、目录所属仓库的分支：每帧先定下来，按钮文案与宽度都按它算
    let dir = view.cwd.clone().or_else(|| std::env::current_dir().ok());
    let actual = view.branch_label(dir.as_deref());
    let branch = if cx.app.has(caps::SESSIONS_CREATE) {
        view.branch_button_label(dir.as_deref(), actual.clone())
    } else {
        actual.clone()
    };
    let split_branch = cx.app.has(caps::SESSIONS_CREATE) && branch.is_some();
    let (child, caret) = {
        launchpad::LaunchpadNode {
            app: cx.app,
            layout: &layout,
            hero,
            tip,
            draft: &view.draft,
            selected,
            selected_model: view.selected_model.as_deref(),
            selected_agent: view.selected_agent.as_deref(),
            selected_effort: view.selected_effort.as_deref(),
            dir: dir.as_deref(),
            branch: branch.as_deref(),
            split_branch,
            hover: cx.hover,
            theme,
            focused: cx.focused,
            focus: view.focus,
            scroll: &mut view.field.scroll,
        }
        .build(cache)
    };
    // 列表焦点不画输入卡的光标：键盘不在草稿上，caret 也不该留在那儿
    let caret = if view.focus == LaunchpadFocus::Input {
        caret
    } else {
        None
    };
    let base = Node::Block(BlockNode::new().style(theme.surface()).child(Node::Area {
        rect: content,
        child: Box::new(child),
    }));
    Surface {
        root: base,
        content: content.offset(area.x, 0),
        input: view.field.rect,
        status: false,
        host: None,
        slots: Vec::new(),
        caret,
        cursor: cursor_shape,
        popup_caret: false,
        suppress_caret: true,
        notify_rows: content.height.saturating_sub(1),
    }
}
