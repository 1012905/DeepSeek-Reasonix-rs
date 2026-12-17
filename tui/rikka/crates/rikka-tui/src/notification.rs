//! 通知系统：右上角 toast 的队列、寿命与堆叠版面
//!
//! 容量、停留时长与过期都由这里统一管理，调用方只给种类与文案
//! 首次上屏时才盖上截止时间，避免通知在没人看的帧里提前老化

use tui_render::{
    BlockNode, Border, BorderSet, Color, Layer, Node, Padding, Rect, Style, TextNode, TextSpan,
    WrapMode,
};

use crate::text;
use crate::theme::Theme;

/// 同屏最多几条；更旧的先被挤掉
const CAPACITY: usize = 3;
/// 成功提示停留时长
const SUCCESS_MS: u64 = 3_000;
/// 信息提示停留时长
const INFO_MS: u64 = 3_000;
/// 错误提示停留时长：错误信息更长，给足阅读时间
const ERROR_MS: u64 = 5_000;
/// 单张卡片高度：上边框、内容、下边框
const CARD_HEIGHT: u16 = 3;
/// 卡片之间的空行
const CARD_GAP: u16 = 1;
const CARD_STEP: u16 = CARD_HEIGHT + CARD_GAP;
/// 卡片最大宽度；错误详情可能很长，超出按显示宽度截断
const CARD_MAX_WIDTH: u16 = 60;
/// 边框与左右内边距占掉的列数
const CARD_CHROME: u16 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationKind {
    Success,
    Info,
    Error,
}

impl NotificationKind {
    const fn ttl_ms(self) -> u64 {
        match self {
            Self::Success => SUCCESS_MS,
            Self::Info => INFO_MS,
            Self::Error => ERROR_MS,
        }
    }

    const fn icon(self) -> &'static str {
        match self {
            Self::Success => "✓",
            Self::Info => "i",
            Self::Error => "⚠",
        }
    }

    fn color(self, theme: &Theme) -> Color {
        match self {
            Self::Success => theme.accent,
            Self::Info => theme.info,
            Self::Error => theme.error,
        }
    }
}

#[derive(Debug, Clone)]
struct Notification {
    kind: NotificationKind,
    text: String,
    /// 首次上屏的截止时间；还没上过屏为 `None`
    deadline: Option<u64>,
}

/// 屏幕级通知队列：所有屏共用一份，新的在上，自上而下堆叠
#[derive(Debug, Clone, Default)]
pub struct NotificationSystem {
    items: Vec<Notification>,
}

impl NotificationSystem {
    /// 入队即成为最新一条；同文同种的旧条目先清掉，连续点击不会堆出重复卡片
    pub fn push(&mut self, kind: NotificationKind, text: impl Into<String>) {
        let text = text.into();
        self.items
            .retain(|item| item.kind != kind || item.text != text);
        self.items.insert(
            0,
            Notification {
                kind,
                text,
                deadline: None,
            },
        );
        self.items.truncate(CAPACITY);
    }

    /// 丢掉过期条目，并给首次上屏的通知盖上截止时间
    pub fn settle(&mut self, now_ms: u64) {
        self.items
            .retain(|item| item.deadline.is_none_or(|deadline| now_ms < deadline));
        for item in &mut self.items {
            if item.deadline.is_none() {
                item.deadline = Some(now_ms.saturating_add(item.kind.ttl_ms()));
            }
        }
    }

    /// 有通知过期或还没上屏时补一帧
    pub fn needs_frame(&self, now_ms: u64) -> bool {
        self.items
            .iter()
            .any(|item| item.deadline.is_none_or(|deadline| now_ms >= deadline))
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// 在给定区域右上角逐条堆叠；返回的层各自挡住自己的矩形，底层命中不穿透
    pub fn layers<'a>(&self, area: Rect, theme: &Theme) -> Vec<Layer<'a>> {
        let mut layers = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            let slot = u16::try_from(index).unwrap_or(u16::MAX);
            let y = area.y.saturating_add(slot.saturating_mul(CARD_STEP));
            if y.saturating_add(CARD_HEIGHT) > area.y.saturating_add(area.height) {
                break;
            }
            let Some((node, rect)) = card(item, y, area, theme) else {
                break;
            };
            layers.push(Layer {
                node,
                opaque: Some(rect),
            });
        }
        layers
    }
}

/// 单张卡片：圆角边框、图标加一行文案，右对齐到给定区域，宽度随文案自适应
fn card<'a>(item: &Notification, y: u16, area: Rect, theme: &Theme) -> Option<(Node<'a>, Rect)> {
    let max_width = area.width.min(CARD_MAX_WIDTH);
    let inner = max_width.checked_sub(CARD_CHROME)?;
    let icon = item.kind.icon();
    let body = text::truncate(
        &item.text,
        inner.saturating_sub(text::width(icon).saturating_add(1)),
    );
    let width = text::width(icon)
        .saturating_add(1)
        .saturating_add(text::width(&body))
        .saturating_add(CARD_CHROME);
    let rect = Rect::new(area.right().saturating_sub(width), y, width, CARD_HEIGHT);
    let color = item.kind.color(theme);
    let line = TextNode::from_spans(vec![
        TextSpan::new(icon, Style::new().fg(color).bold()),
        TextSpan::new(format!(" {body}"), theme.body()),
    ])
    .wrap(WrapMode::NoWrap);
    let panel = BlockNode::new()
        .border(Border::new(BorderSet::Rounded).style(Style::new().fg(color)))
        .padding(Padding::new(0, 1, 0, 1))
        .style(Style::new().bg(theme.background))
        .child(Node::Text(line));
    let node = Node::Area {
        rect,
        child: Box::new(Node::Block(panel)),
    };
    Some((node, rect))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system(texts: &[&str]) -> NotificationSystem {
        let mut system = NotificationSystem::default();
        for text in texts {
            system.push(NotificationKind::Success, *text);
        }
        system
    }

    #[test]
    fn newer_notifications_win_and_the_oldest_falls_off() {
        let system = system(&["a", "b", "c", "d"]);
        let texts: Vec<&str> = system.items.iter().map(|item| item.text.as_str()).collect();
        assert_eq!(texts, ["d", "c", "b"]);
    }

    #[test]
    fn repeated_text_does_not_stack() {
        let system = system(&["a", "b", "a"]);
        let texts: Vec<&str> = system.items.iter().map(|item| item.text.as_str()).collect();
        assert_eq!(texts, ["a", "b"]);
    }

    #[test]
    fn info_toasts_use_the_short_lifetime_and_the_info_color() {
        let mut system = NotificationSystem::default();
        system.push(NotificationKind::Info, "note");
        assert!(system.needs_frame(1_000));
        system.settle(1_000);
        system.settle(3_999);
        assert_eq!(system.items.len(), 1);
        system.settle(4_000);
        assert!(system.items.is_empty());

        let theme = Theme::light();
        assert_eq!(NotificationKind::Info.ttl_ms(), INFO_MS);
        assert_eq!(NotificationKind::Info.icon(), "i");
        assert_eq!(NotificationKind::Info.color(&theme), theme.info);
    }

    #[test]
    fn deadlines_start_at_the_first_settle_and_respect_kind() {
        let mut system = NotificationSystem::default();
        system.push(NotificationKind::Success, "ok");
        system.push(NotificationKind::Error, "bad");
        assert!(system.needs_frame(1_000));
        system.settle(1_000);
        assert!(!system.needs_frame(1_001));
        system.settle(4_000);
        assert_eq!(system.items.len(), 1);
        assert_eq!(system.items[0].text, "bad");
        system.settle(6_000);
        assert!(system.items.is_empty());
    }
}
