//! 对话正文：把前端投影折叠成可虚拟滚动的文本行
//!
//! 每个 `Row` 自带换行模式与缩进；`TranscriptRows` 实现虚拟源，`HoverRows` 在绘制时
//! 注入当帧悬停 id。只有可见行会被测量与绘制，已完成的 turn 按行复用，
//! 流式重建只重算最后一条
//!
//! 这里放产物与复用判据；`row` 管行的测量与绘制，卡片的行构造在 `crate::cards`

pub(crate) mod row;

#[cfg(feature = "media")]
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

#[cfg(feature = "media")]
use crate::media::{MediaMode, MediaStore};
use row::{MessageBar, Row};
#[cfg(feature = "media")]
use tui_media::{MediaKey, MediaKind};
#[cfg(feature = "media")]
use tui_render::ImageProtocol;
use tui_render::{Painter, Rect, TextCache, VirtualSource};
use tui_shell::{TranscriptItem, TurnEntry};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeaderKey {
    pub(crate) adapter: String,
    pub(crate) version: String,
    pub(crate) title: String,
    pub(crate) status: tui_model::SessionStatus,
    pub(crate) incomplete: bool,
    pub(crate) gaps: usize,
    pub(crate) logo: bool,
}

/// 一条消息组的落款：组首回合、分叉/回退锚点、组内用量与组末时刻
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FooterShape {
    pub(crate) start: tui_model::TurnId,
    pub(crate) anchor: Option<tui_model::TurnId>,
    pub(crate) usage: Option<FooterUsage>,
    pub(crate) ended_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FooterUsage {
    pub(crate) input: u64,
    pub(crate) output: u64,
}

/// 一条 turn 折叠时的条目数、内容版本与落款形状；任一不符就拒绝复用
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnShape {
    pub(crate) items: usize,
    pub(crate) revision: u64,
    pub(crate) footer: Option<FooterShape>,
}

#[derive(Debug, Clone, Default)]
pub struct TranscriptRows {
    pub(crate) rows: Vec<Arc<Row>>,
    /// 第 i 条 turn 的起始行号；行数即已折叠的 turn 数
    pub(crate) turn_starts: Vec<usize>,
    /// 第 i 条 turn 折叠时的条目数、内容版本与落款；任一不符就拒绝复用
    pub(crate) turn_shapes: Vec<TurnShape>,
    pub(crate) header_rows: usize,
    pub(crate) header: Option<HeaderKey>,
    /// 构建这版行时的回退按钮开关；状态变化后必须重画落款
    pub(crate) rewind_enabled: bool,
    /// 与上一版逐行一致的前缀长度；虚拟列表从这里开始丢弃旧测量
    pub(crate) stable_prefix: usize,
    /// 媒体 key → 生成它的 turn 下标集合；同一 key 可能出现在多个回合
    #[cfg(feature = "media")]
    pub(crate) media_turns: HashMap<MediaKey, BTreeSet<usize>>,
    #[cfg(feature = "media")]
    pub(crate) media: Arc<MediaStore>,
}

impl TranscriptRows {
    /// 与上一版逐行一致的前缀长度
    pub const fn stable_prefix(&self) -> usize {
        self.stable_prefix
    }

    #[cfg(feature = "media")]
    pub fn media_turns(&self, key: MediaKey) -> Option<&BTreeSet<usize>> {
        self.media_turns.get(&key)
    }

    /// 命中 id 所在的第一行；折叠时用它找卡片首行
    pub fn first_row_of_hit(&self, id: &str) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.body.hit.as_deref() == Some(id))
    }

    /// 命中 id 所属的竖条：点卡片时用它把聚焦落到卡片所在的那次请求
    pub fn bar_of_hit(&self, id: &str) -> Option<&MessageBar> {
        self.rows
            .iter()
            .filter(|row| row.body.hit.as_deref() == Some(id))
            .find_map(|row| row.bar.as_ref())
    }

    /// 命中 id 对应的另一条路径（key 与该路径是否栅格）；用于切换前判断可用性
    #[cfg(feature = "media")]
    pub fn media_alt_path(&self, hit: &str) -> Option<(MediaKey, bool)> {
        self.rows.iter().find_map(|row| {
            let media = row
                .media
                .as_ref()
                .filter(|media| media.hit.as_deref() == Some(hit))?;
            Some((media.alt_key?, !raster_path(&media.request.kind)))
        })
    }

    #[cfg(feature = "media")]
    pub fn turn_count(&self) -> usize {
        self.turn_starts.len()
    }

    /// 画一条可见行；`hover` 决定行与落款按钮的悬停底色，`focus` 决定模型侧竖条是否出现
    pub fn paint_row(
        &self,
        index: usize,
        rect: Rect,
        painter: &mut Painter<'_>,
        hover: Option<&str>,
        focus: Option<&str>,
    ) {
        if let Some(row) = self.rows.get(index) {
            #[cfg(feature = "media")]
            row.paint(rect, painter, &self.media, hover, focus);
            #[cfg(not(feature = "media"))]
            row.paint(rect, painter, hover, focus);
        }
    }
}

/// 虚拟源包装：行缓存跨帧复用，悬停与消息聚焦只能按帧注入
pub struct HoverRows {
    rows: Arc<TranscriptRows>,
    hover: Option<Arc<str>>,
    focus: Option<Arc<str>>,
}

impl HoverRows {
    pub fn new(rows: Arc<TranscriptRows>, hover: Option<&str>, focus: Option<&str>) -> Self {
        Self {
            rows,
            hover: hover.map(Arc::from),
            focus: focus.map(Arc::from),
        }
    }
}

impl VirtualSource for TranscriptRows {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn measure(&self, index: usize, width: u16, cache: &mut TextCache) -> u16 {
        self.rows
            .get(index)
            .map(|row| row.height(width, cache))
            .unwrap_or(0)
    }

    fn paint(&self, index: usize, rect: Rect, painter: &mut Painter<'_>) {
        self.paint_row(index, rect, painter, None, None);
    }
}

impl VirtualSource for HoverRows {
    fn len(&self) -> usize {
        self.rows.len()
    }

    fn measure(&self, index: usize, width: u16, cache: &mut TextCache) -> u16 {
        VirtualSource::measure(self.rows.as_ref(), index, width, cache)
    }

    fn paint(&self, index: usize, rect: Rect, painter: &mut Painter<'_>) {
        self.rows.paint_row(
            index,
            rect,
            painter,
            self.hover.as_deref(),
            self.focus.as_deref(),
        );
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RowOptions<'a> {
    pub logo: bool,
    /// 会话级 id 前缀：命中 id、可选区名都带上它，两列对话才不会撞
    pub namespace: &'a str,
    /// 与终端宽度匹配的缩略图列数
    #[cfg(feature = "media")]
    pub thumbnail_columns: u16,
    /// 配置的缩略图行数
    #[cfg(feature = "media")]
    pub thumbnail_rows: u16,
    /// 正文可用列数；块级公式按它选择栅格宽度
    pub content_columns: u16,
    /// 代码文本是否按语言着色；关掉时所有出口回落素色
    pub syntax: bool,
    /// 终端实际格像素；媒体请求的像素盒按它换算
    #[cfg(feature = "media")]
    pub cell_px: (u16, u16),
    #[cfg(feature = "media")]
    pub protocol: ImageProtocol,
    #[cfg(feature = "media")]
    pub mode: MediaMode,
    /// 会话名片头像；`None` 时名片只排文字
    #[cfg(feature = "media")]
    pub avatar: Option<tui_media::asset::AssetRef>,
    /// 块内路径覆盖：base key → 是否栅格
    #[cfg(feature = "media")]
    pub overrides: &'a std::collections::BTreeMap<u64, bool>,
    /// 落款时间用的时区偏移（秒），由 app 启动时解析
    pub utc_offset_seconds: i32,
    /// 宿主工具目录：正文按 `kind` 决定走媒体还是文本，关键字段决定参数怎么取
    pub host_tools: &'a std::collections::HashMap<&'static str, crate::HostTool>,
    /// 本机信息：名片开头的账号与系统几行
    pub system: &'a crate::system::SystemInfo,
}

/// 媒体请求是否走栅格路径
#[cfg(feature = "media")]
fn raster_path(kind: &MediaKind) -> bool {
    matches!(
        kind,
        MediaKind::BlockMath { raster: true } | MediaKind::Mermaid { raster: true }
    )
}

/// 一条消息覆盖到哪一回合：从 `start` 起吞掉后续连续的 RCIP 回灌续回合
pub(crate) fn message_end(turns: &[TurnEntry], start: usize) -> usize {
    let mut end = start;
    while end + 1 < turns.len() && turns[end + 1].rcip_continuation {
        end += 1;
    }
    end
}

/// 一条消息可复制的正文：从 `start` 到消息末尾，只取助手回复的文本块，
/// 思考、工具与 diff 不算
pub fn message_text(turns: &[TurnEntry], start: &TurnEntry) -> String {
    let Some(index) = turns.iter().position(|turn| turn.turn == start.turn) else {
        return String::new();
    };
    let end = message_end(turns, index);
    turns[index..=end]
        .iter()
        .flat_map(|turn| &turn.items)
        .filter_map(|item| match item {
            TranscriptItem::Text { text } if !text.trim().is_empty() => {
                Some(text.trim_end_matches(['\r', '\n']))
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// 本轮有没有用户消息。有用户消息的回合才能当分叉点：适配器按回合找边界
pub fn has_user_message(turn: &TurnEntry) -> bool {
    turn.items.iter().any(|item| match item {
        TranscriptItem::User { text, skills, .. } => !text.trim().is_empty() || !skills.is_empty(),
        _ => false,
    })
}
