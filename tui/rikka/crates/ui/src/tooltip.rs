//! 提示层：绑定载荷随命中区而来，悬停计时、点击钉住与层合成在这里收口
//!
//! 不属于浮层栈：不抢键盘焦点、不参与键位上下文，叠在列内容之上、通知之下
//! 内容工厂由组件给，合成时按当帧主题重建；有浮层、挂起或退出确认时不画

use tui_render::{Frame, HitTip, Layer, Node, Rect, TextCache, measure_node};

use rikka_tui::surface::{PANEL_CHROME, inner_width, panel};
use rikka_tui::theme::Theme;
use rikka_tui::tooltip::{Tooltip, Trigger};

use crate::state::Interaction;

/// 提示面板上下的边框行数（`panel` 的纵向内边距为 0）
const PANEL_ROWS: u16 = 2;

/// 提示内容里的命中 id 前缀：点按先归提示层，载荷动作才落到别处
pub(crate) const HIT_PREFIX: &str = "tooltip:";

/// 到期补帧窗口：app 按 16ms 轮询事件，窗口留两档，保证到期前后至少落进一帧
const DUE_WINDOW_MS: u64 = 32;

/// 点击钉住的提示：源是触发它的命中区身份
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PinnedTooltip {
    pub(crate) source: String,
}

/// 一帧里带提示载荷的命中区；锚点与载荷都在帧坐标
pub(crate) struct TooltipSource {
    /// 点击身份：点击绑定与钉住都按它定位
    pub(crate) id: String,
    /// 悬停身份：指针报的是它，行与卡片可以把整块合成一个名字
    pub(crate) hover: String,
    pub(crate) anchor: Rect,
    pub(crate) tip: HitTip,
}

impl TooltipSource {
    pub(crate) fn tooltip(&self) -> Option<&Tooltip> {
        self.tip.get::<Tooltip>()
    }
}

/// 渲染完一帧后刷新提示源；钉住的提示源消失就收起
pub(crate) fn refresh(frame: &Frame, interaction: &mut Interaction) {
    interaction.tooltip_sources = frame
        .hits()
        .iter()
        .filter_map(|region| {
            Some(TooltipSource {
                id: region.id.clone(),
                hover: region.hover_id().to_owned(),
                anchor: region.rect,
                tip: region.tip.clone()?,
            })
        })
        .collect();
    if let Some(pinned) = &interaction.pinned_tooltip
        && !interaction
            .tooltip_sources
            .iter()
            .any(|source| source.id == pinned.source)
    {
        interaction.pinned_tooltip = None;
    }
}

/// 这一帧该显示的提示源：钉住的优先，其次悬停计时已满的
fn active(interaction: &Interaction, now_ms: u64) -> Option<&TooltipSource> {
    if let Some(pinned) = &interaction.pinned_tooltip {
        return interaction
            .tooltip_sources
            .iter()
            .find(|source| source.id == pinned.source);
    }
    let hover = interaction.hover.as_deref()?;
    let source = interaction
        .tooltip_sources
        .iter()
        .find(|source| source.hover == hover)?;
    let delay = source.tooltip()?.trigger().delay_ms()?;
    (now_ms >= interaction.hover_since.saturating_add(delay)).then_some(source)
}

/// 点击绑定：这个命中 id 是否正好触发一条点击提示
pub(crate) fn click_source<'a>(
    interaction: &'a Interaction,
    id: &str,
) -> Option<&'a TooltipSource> {
    interaction.tooltip_sources.iter().find(|source| {
        source.id == id
            && source
                .tooltip()
                .is_some_and(|tooltip| tooltip.trigger() == Trigger::Click)
    })
}

/// 悬停提示还在等停留计时：只在到期前后补帧，计时一到就画出提示
pub(crate) fn wants_frame(interaction: &Interaction, now_ms: u64) -> bool {
    if interaction.pinned_tooltip.is_some() {
        return false;
    }
    let Some(hover) = interaction.hover.as_deref() else {
        return false;
    };
    let Some(source) = interaction
        .tooltip_sources
        .iter()
        .find(|source| source.hover == hover)
    else {
        return false;
    };
    let Some(delay) = source
        .tooltip()
        .and_then(|tooltip| tooltip.trigger().delay_ms())
    else {
        return false;
    };
    let due = interaction.hover_since.saturating_add(delay);
    now_ms.saturating_add(DUE_WINDOW_MS) >= due && now_ms < due.saturating_add(DUE_WINDOW_MS)
}

/// 合成提示层：面板风、贴组件摆放，遮住自己的矩形
pub(crate) fn layer(
    interaction: &Interaction,
    overlays_open: bool,
    now_ms: u64,
    bounds: Rect,
    theme: &Theme,
    cache: &mut TextCache,
) -> Option<Layer<'static>> {
    if overlays_open {
        return None;
    }
    let source = active(interaction, now_ms)?;
    let tooltip = source.tooltip()?;
    let width_limit = tooltip.width_limit().min(bounds.width).max(1);
    let max_inner_height = bounds.height.saturating_sub(PANEL_ROWS).max(1);
    let content = tooltip.content(theme);
    let inner = measure_node(&content, inner_width(width_limit), max_inner_height, cache);
    // 面板宽度跟着内容收，上限是绑定值；折行按最终内宽再量一次高度
    let width = inner
        .width
        .saturating_add(PANEL_CHROME)
        .min(width_limit)
        .max(1);
    let inner = measure_node(&content, inner_width(width), max_inner_height, cache);
    let height = inner
        .height
        .saturating_add(PANEL_ROWS)
        .min(bounds.height)
        .max(1);
    let node = Node::Block(panel(theme, theme.overlay_border(), content));
    let rect =
        rikka_tui::tooltip::place(source.anchor, tui_render::Size::new(width, height), bounds);
    Some(Layer {
        node: Node::Area {
            rect,
            child: Box::new(node),
        },
        opaque: Some(rect),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tui_render::{CustomPaint, HitRegion, LayersNode, Painter, Renderer, Size, TextCache};

    use super::*;

    fn source(hover: &str, trigger: Trigger, anchor: Rect) -> TooltipSource {
        source_named(hover, hover, trigger, anchor)
    }

    fn source_named(id: &str, hover: &str, trigger: Trigger, anchor: Rect) -> TooltipSource {
        TooltipSource {
            id: id.to_owned(),
            hover: hover.to_owned(),
            anchor,
            tip: HitTip::from_arc(Arc::new(Tooltip::text(trigger, "hint text"))),
        }
    }

    fn interaction(sources: Vec<TooltipSource>) -> Interaction {
        Interaction {
            hover: sources.first().map(|source| source.hover.clone()),
            hover_since: 1_000,
            tooltip_sources: sources,
            ..Interaction::default()
        }
    }

    #[test]
    fn a_hover_tip_waits_for_the_dwell_and_asks_only_for_the_due_frame() {
        let interaction = interaction(vec![source(
            "b",
            Trigger::hover_after(500),
            Rect::new(10, 10, 6, 1),
        )]);
        assert!(active(&interaction, 1_499).is_none());
        assert!(active(&interaction, 1_500).is_some());
        assert!(!wants_frame(&interaction, 1_200), "等待期不空转补帧");
        assert!(wants_frame(&interaction, 1_480), "到期前一帧开始补");
        assert!(wants_frame(&interaction, 1_500), "到期这一帧要补上");
        assert!(!wants_frame(&interaction, 1_540), "画完就停");
    }

    #[test]
    fn a_pinned_tip_wins_over_whatever_is_hovered() {
        let mut interaction = interaction(vec![
            source("a", Trigger::hover_after(0), Rect::new(10, 10, 6, 1)),
            source("b", Trigger::click(), Rect::new(30, 10, 6, 1)),
        ]);
        interaction.hover = Some("a".to_owned());
        interaction.pinned_tooltip = Some(PinnedTooltip {
            source: "b".to_owned(),
        });
        assert_eq!(
            active(&interaction, 2_000).map(|source| source.hover.as_str()),
            Some("b")
        );
        assert!(!wants_frame(&interaction, 1_200));
        assert!(click_source(&interaction, "b").is_some());
        assert!(
            click_source(&interaction, "a").is_none(),
            "悬停源不参与点击绑定"
        );
    }

    #[test]
    fn a_hover_override_keeps_the_click_binding_on_the_hit_id() {
        let mut interaction = interaction(vec![source_named(
            "message:m",
            "card",
            Trigger::click(),
            Rect::new(10, 10, 6, 1),
        )]);
        assert!(click_source(&interaction, "message:m").is_some());
        assert!(click_source(&interaction, "card").is_none());

        interaction.pinned_tooltip = Some(PinnedTooltip {
            source: "message:m".to_owned(),
        });
        assert_eq!(
            active(&interaction, 2_000).map(|source| source.id.as_str()),
            Some("message:m")
        );
    }

    #[test]
    fn hovering_a_click_source_alone_shows_nothing() {
        let interaction = interaction(vec![source("b", Trigger::click(), Rect::new(10, 10, 6, 1))]);
        assert!(active(&interaction, 10_000).is_none());
        assert!(!wants_frame(&interaction, 1_200));
    }

    struct TipHit {
        id: &'static str,
        tip: HitTip,
    }

    impl CustomPaint for TipHit {
        fn measure(&self, max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
            Size::new(max_width, 1)
        }

        fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
            painter.add_hit(HitRegion::new(self.id, rect).tip(self.tip.clone()));
        }
    }

    struct Base;

    impl CustomPaint for Base {
        fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
            Size::new(max_width, max_height)
        }

        fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
            painter.add_hit(HitRegion::new("base", rect));
        }
    }

    #[test]
    fn the_tip_layer_sits_above_the_anchor_and_blocks_what_it_covers() {
        let tip = HitTip::from_arc(Arc::new(Tooltip::text(Trigger::hover(), "hint text")));
        let mut probe = Node::Custom(Box::new(TipHit {
            id: "b",
            tip: tip.clone(),
        }));
        let mut renderer = Renderer::new();
        let probe_frame = renderer.render(80, 20, &mut probe);
        let mut interaction = Interaction {
            hover: Some("b".to_owned()),
            hover_since: 1_000,
            ..Interaction::default()
        };
        refresh(&probe_frame, &mut interaction);
        assert_eq!(interaction.tooltip_sources.len(), 1);
        assert_eq!(
            interaction.tooltip_sources[0].anchor,
            Rect::new(0, 0, 80, 20)
        );
        assert_eq!(
            interaction.tooltip_sources[0].hover, "b",
            "提示源按悬停身份归位"
        );

        // 探测帧里锚点占满首行；换成一条窄锚点再合成，摆放应落在它上方
        interaction.tooltip_sources[0].anchor = Rect::new(10, 10, 6, 1);
        let layer = layer(
            &interaction,
            false,
            2_000,
            Rect::new(0, 0, 80, 20),
            &Theme::default(),
            renderer.cache(),
        )
        .expect("dwell is over");
        let mut root = Node::Layers(LayersNode {
            layers: vec![
                Layer {
                    node: Node::Custom(Box::new(Base)),
                    opaque: None,
                },
                layer,
            ],
        });
        let frame = renderer.render(80, 20, &mut root);
        let snapshot = frame.snapshot();
        assert!(
            snapshot.row(7).is_some_and(|row| row.contains("hint text")),
            "面板贴在锚点上方: {:?}",
            snapshot.row(7)
        );
        assert!(
            frame.hits().hit_test(11, 7).is_none(),
            "提示面板遮住自己的矩形"
        );
        assert!(frame.hits().hit_test(11, 15).is_some());
    }

    #[test]
    fn refresh_clears_a_pinned_tip_once_its_source_is_gone() {
        let tip = HitTip::from_arc(Arc::new(Tooltip::text(Trigger::click(), "hint")));
        let mut probe = Node::Custom(Box::new(TipHit { id: "b", tip }));
        let mut renderer = Renderer::new();
        let frame = renderer.render(20, 4, &mut probe);
        let mut interaction = Interaction::default();
        refresh(&frame, &mut interaction);
        interaction.pinned_tooltip = Some(PinnedTooltip {
            source: "b".to_owned(),
        });
        // 源还在：钉住保留
        refresh(&frame, &mut interaction);
        assert!(interaction.pinned_tooltip.is_some());

        let mut empty = Node::Empty;
        let gone = renderer.render(20, 4, &mut empty);
        refresh(&gone, &mut interaction);
        assert!(interaction.pinned_tooltip.is_none());
        assert!(interaction.tooltip_sources.is_empty());
    }

    #[test]
    fn text_nodes_in_the_panel_wrap_at_the_binding_width() {
        let tip = HitTip::from_arc(Arc::new(Tooltip::text(
            Trigger::click(),
            "a rather long hint that has to wrap",
        )));
        let mut probe = Node::Custom(Box::new(TipHit { id: "b", tip }));
        let mut renderer = Renderer::new();
        let frame = renderer.render(80, 20, &mut probe);
        let mut interaction = Interaction::default();
        refresh(&frame, &mut interaction);
        interaction.pinned_tooltip = Some(PinnedTooltip {
            source: "b".to_owned(),
        });
        let layer = layer(
            &interaction,
            false,
            0,
            Rect::new(0, 0, 20, 20),
            &Theme::default(),
            renderer.cache(),
        )
        .expect("pinned shows without a delay");
        let mut root = Node::Layers(LayersNode {
            layers: vec![layer],
        });
        let frame = renderer.render(20, 20, &mut root);
        let text = frame.snapshot().text();
        assert!(text.contains("a rather"), "{text}");
        assert!(
            text.lines().filter(|line| !line.trim().is_empty()).count() >= 5,
            "长提示折行后占多行: {text}"
        );
    }
}
