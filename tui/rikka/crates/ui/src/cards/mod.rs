//! 行构造原语：推文本行与媒体行、收尾回合落款，并记住媒体 key 属于哪个回合
//!
//! 复用判据与装配在 `reuse`，各条目的版式在 `items`、`thinking`、`tool`、`diff`、`file_card`、`host`、`blocks`，
//! 调用卡共用的标题语法在 `call`，卡片装配在 `card`，展开体的截取在 `clip`

mod blocks;
mod call;
mod card;
mod clip;
mod diff;
mod diff_split;
mod file_card;
mod header;
mod host;
mod items;
mod note;
mod reuse;
mod thinking;
mod tool;

pub use reuse::build_rows;

#[cfg(feature = "media")]
use std::collections::BTreeMap;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

#[cfg(feature = "media")]
use tui_media::MediaKey;
#[cfg(feature = "media")]
use tui_model::SessionId;
use tui_model::{ResolvedCapabilities, caps};
#[cfg(feature = "media")]
use tui_render::ImageProtocol;
use tui_render::{Style, TextNode, WrapMode};
use tui_shell::{TranscriptItem, TurnEntry};

#[cfg(feature = "media")]
use crate::media::{MediaMode, MediaStore};
#[cfg(not(feature = "media"))]
use crate::placeholder::Placeholder;
use rikka_tui::button::{Button, Item};
use rikka_tui::text::clock;
use rikka_tui::theme::Theme;

use crate::HostTool;
use crate::format::code_label;
use rikka_tui::highlight::Language;
use rikka_tui::row::ButtonRow;

use crate::screens::chat::TRANSCRIPT_ID;
#[cfg(feature = "media")]
use crate::screens::chat::transcript::row::MediaRow;
use crate::screens::chat::transcript::row::{MessageBar, Row};
use crate::screens::chat::transcript::{
    FooterShape, HeaderKey, RowOptions, TranscriptRows, TurnShape,
};

/// 回合落款里的复制按钮；点到它复制整段回复
const COPY_GLYPH: &str = "⧉";
/// 回合落款里的分叉按钮；ASCII 的 `Y` 不挑等宽字体，也不怕东亚宽度被算成两格
/// 只在适配器声明 `sessions.fork` 且回合有用户消息时出现
const FORK_GLYPH: &str = "Y";
/// 回合落款里的回退按钮；只在适配器声明 `sessions.rewind`、回合有用户消息且
/// 会话空闲时出现
const REWIND_GLYPH: &str = "↶";
/// 图标按钮右侧的留白：`⧉`、`↶` 这类符号不在等宽字体的字符表里时，回退字体会把
/// 笔形画得比一格宽，多留一列悬停底色才盖得住溢出的那半个字
const ICON_TRAIL: u16 = 1;

/// 落款图标按钮：ASCII 字形只在格内，其余符号一律右侧留一列。新按钮统一走这里，
/// 不必各自记得字形会不会溢出
fn icon_button(id: String, glyph: &'static str, theme: Theme) -> Item<'static> {
    let trail = if glyph.is_ascii() { 0 } else { ICON_TRAIL };
    Item::button(Button::new(id, glyph, theme.dim()).trail(trail))
}

/// 一行的命中身份：点击与悬停分开，单态卡才能逐卡点亮
#[derive(Clone, Default)]
struct HitId {
    click: Option<String>,
    hover: Option<String>,
}

impl HitId {
    /// 点击与悬停同一个身份：可折叠的卡，整卡任一行都切同一个键
    fn both(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            hover: Some(id.clone()),
            click: Some(id),
        }
    }

    /// 只有悬停：没有第二态的卡，不切换展开但照样亮
    fn hover_only(id: impl Into<String>) -> Self {
        Self {
            click: None,
            hover: Some(id.into()),
        }
    }

    /// 只有点击：注记这类没有卡片的行
    fn click_only(id: impl Into<String>) -> Self {
        Self {
            click: Some(id.into()),
            hover: None,
        }
    }
}

/// 单条目渲染上下文：所属回合、条目下标、展开集合、是否回合末条
#[derive(Clone, Copy)]
struct ItemCtx<'a> {
    turn: &'a TurnEntry,
    item: usize,
    expanded: &'a BTreeSet<String>,
    last: bool,
}

/// 一行的两档底色：常驻与悬停，悬停只在该行有命中区且指针落在上面时才铺
#[derive(Clone, Copy, Default)]
struct Band {
    background: Option<Style>,
    hover: Option<Style>,
    /// 底色与命中区的左边界：卡片贴住正文缩进，竖条与页边距那几列留在卡外
    inset: u16,
}

impl Band {
    /// 只有常驻底色：正文行、一次铺到底的块
    const fn steady(background: Option<Style>) -> Self {
        Self {
            background,
            hover: None,
            inset: 0,
        }
    }
}

struct RowBuilder<'a> {
    theme: Theme,
    namespace: &'a str,
    capabilities: &'a ResolvedCapabilities,
    #[cfg(feature = "media")]
    media: Arc<MediaStore>,
    #[cfg(feature = "media")]
    session: SessionId,
    /// 回合落款是否画回退按钮：能力位在、会话不在跑、回合有用户消息
    rewind_enabled: bool,
    #[cfg(feature = "media")]
    thumbnail_columns: u16,
    #[cfg(feature = "media")]
    thumbnail_rows: u16,
    content_columns: u16,
    /// 是否按语言给代码着色；配置关掉时所有出口回落素色
    syntax: bool,
    #[cfg(feature = "media")]
    cell_px: (u16, u16),
    #[cfg(feature = "media")]
    protocol: ImageProtocol,
    #[cfg(feature = "media")]
    mode: MediaMode,
    #[cfg(feature = "media")]
    avatar: Option<tui_media::asset::AssetRef>,
    #[cfg(feature = "media")]
    overrides: &'a BTreeMap<u64, bool>,
    utc_offset_seconds: i32,
    /// 宿主工具目录：名字 → 展示类型与关键字段，决定宿主调用的正文怎么摆
    host_tools: &'a HashMap<&'static str, HostTool>,
    /// 本机信息：名片开头的账号与系统几行
    system: &'a crate::system::SystemInfo,
    #[cfg(feature = "media")]
    media_turns: HashMap<MediaKey, BTreeSet<usize>>,
    #[cfg(feature = "media")]
    current_turn: usize,
    /// 用户消息的竖条：一条消息一组行
    message_bar: Option<MessageBar>,
    /// 模型侧当前这次请求的竖条：思考、工具、正文串成一条，换请求就收尾
    turn_bar: Option<MessageBar>,
    rows: Vec<Arc<Row>>,
}

impl<'a> RowBuilder<'a> {
    #[cfg(feature = "media")]
    fn new(
        theme: &Theme,
        capabilities: &'a ResolvedCapabilities,
        media: Arc<MediaStore>,
        session: SessionId,
        rewind_enabled: bool,
        options: RowOptions<'a>,
    ) -> Self {
        Self {
            theme: *theme,
            namespace: options.namespace,
            capabilities,
            media,
            session,
            rewind_enabled,
            thumbnail_columns: options.thumbnail_columns,
            thumbnail_rows: options.thumbnail_rows,
            content_columns: options.content_columns.max(1),
            syntax: options.syntax,
            cell_px: options.cell_px,
            protocol: options.protocol,
            mode: options.mode,
            avatar: options.avatar,
            overrides: options.overrides,
            utc_offset_seconds: options.utc_offset_seconds,
            host_tools: options.host_tools,
            system: options.system,
            media_turns: HashMap::new(),
            current_turn: 0,
            message_bar: None,
            turn_bar: None,
            rows: Vec::new(),
        }
    }

    #[cfg(not(feature = "media"))]
    fn new(
        theme: &Theme,
        capabilities: &'a ResolvedCapabilities,
        rewind_enabled: bool,
        options: RowOptions<'a>,
    ) -> Self {
        Self {
            theme: *theme,
            namespace: options.namespace,
            capabilities,
            rewind_enabled,
            content_columns: options.content_columns.max(1),
            syntax: options.syntax,
            utc_offset_seconds: options.utc_offset_seconds,
            host_tools: options.host_tools,
            system: options.system,
            message_bar: None,
            turn_bar: None,
            rows: Vec::new(),
        }
    }

    fn finish(
        mut self,
        turn_starts: Vec<usize>,
        turn_shapes: Vec<TurnShape>,
        header_rows: usize,
        header: Option<HeaderKey>,
        stable_prefix: usize,
    ) -> TranscriptRows {
        self.rows.shrink_to_fit();
        TranscriptRows {
            rows: self.rows,
            turn_starts,
            turn_shapes,
            header_rows,
            header,
            rewind_enabled: self.rewind_enabled,
            stable_prefix,
            #[cfg(feature = "media")]
            media_turns: self.media_turns,
            #[cfg(feature = "media")]
            media: self.media,
        }
    }

    fn push(
        &mut self,
        node: TextNode,
        wrap: WrapMode,
        indent: u16,
        background: Option<Style>,
        spacing: u16,
    ) {
        self.push_row(
            node,
            wrap,
            indent,
            Band::steady(background),
            spacing,
            HitId::default(),
        );
    }

    /// 关掉语法高亮时语言线索一律视为没有：所有出口走同一条回落路径
    fn language(&self, language: Option<Language>) -> Option<Language> {
        language.filter(|_| self.syntax)
    }

    /// 段首空行：上一行已经留了尾空行时不再补，免得空出两行
    fn blank_row(&mut self) {
        if self.rows.last().is_some_and(|row| row.body.spacing == 0) {
            self.push(
                TextNode::styled("", self.theme.dim()),
                WrapMode::Truncate,
                0,
                None,
                0,
            );
        }
    }

    fn push_row(
        &mut self,
        node: TextNode,
        wrap: WrapMode,
        indent: u16,
        band: Band,
        spacing: u16,
        ids: HitId,
    ) {
        let order = u32::try_from(self.rows.len()).unwrap_or(u32::MAX);
        let namespace = self.namespace;
        let node = node.wrap(wrap).selectable_in(
            format!("{namespace}{TRANSCRIPT_ID}"),
            format!("{namespace}{TRANSCRIPT_ID}-{order}"),
            order,
        );
        let bar = self.active_bar();
        // 消息行整块可点：点在任意一行都把焦点落到同一条消息或同一次请求
        let hit = ids.click.map(|id| format!("{namespace}{id}")).or_else(|| {
            bar.as_ref()
                .map(|bar| format!("{namespace}message:{}", bar.key))
        });
        let hover = ids.hover.map(|id| format!("{namespace}{id}"));
        self.rows.push(Arc::new(Row {
            body: rikka_tui::row::Row {
                node,
                indent,
                background: band.background,
                hover_background: band.hover,
                background_inset: band.inset,
                spacing,
                hit,
                hover,
                buttons: None,
            },
            bar,
            #[cfg(feature = "media")]
            media: None,
            #[cfg(not(feature = "media"))]
            placeholder: None,
        }));
    }

    /// 这一行该挂哪根竖条：用户消息优先，其余模型条目跟当前请求
    fn active_bar(&self) -> Option<MessageBar> {
        self.message_bar.clone().or_else(|| self.turn_bar.clone())
    }

    #[cfg(feature = "media")]
    fn push_media(&mut self, mut media_row: MediaRow, indent: u16, spacing: u16, band: Band) {
        // 命中 id 与行里那份保持同一个前缀：`media_alt_path` 按它查另一条路径
        if let Some(id) = media_row.hit.take() {
            media_row.hit = Some(format!("{}{id}", self.namespace));
        }
        let hit = media_row.hit.clone();
        self.rows.push(Arc::new(Row {
            body: rikka_tui::row::Row {
                // 媒体行不读 node；空节点只满足结构字段
                node: TextNode::styled("", self.theme.dim()),
                indent,
                background: band.background,
                hover_background: band.hover,
                background_inset: band.inset,
                spacing,
                hit,
                hover: None,
                buttons: None,
            },
            bar: self.active_bar(),
            media: Some(media_row),
        }));
    }

    /// 无媒体构建：按原媒体块的行高占位，行内不可点
    #[cfg(not(feature = "media"))]
    fn push_placeholder(
        &mut self,
        placeholder: Placeholder,
        indent: u16,
        spacing: u16,
        band: Band,
    ) {
        self.rows.push(Arc::new(Row {
            body: rikka_tui::row::Row {
                node: TextNode::styled("", self.theme.dim()),
                indent,
                background: band.background,
                hover_background: band.hover,
                background_inset: band.inset,
                spacing,
                hit: None,
                hover: None,
                buttons: None,
            },
            bar: self.active_bar(),
            placeholder: Some(placeholder),
        }));
    }

    /// 一次请求的竖线：键取这次请求第一条模型条目的下标，换请求换键
    fn request_bar(&self, turn: &TurnEntry, item: usize) -> MessageBar {
        MessageBar {
            key: format!("{}:{item}", turn.turn.as_str()),
            persistent: false,
            tail: false,
            style: self.theme.rail(),
        }
    }

    /// 消息铺完：最后一行只画文字高度，竖条不跟进行尾留白
    fn end_message(&mut self) {
        let Some(bar) = self.message_bar.take() else {
            return;
        };
        self.tail_bar(&bar);
    }

    /// 一次请求收尾：竖线停在最后一行，不跟进行尾留白
    fn end_turn_bar(&mut self) {
        let Some(bar) = self.turn_bar.take() else {
            return;
        };
        self.tail_bar(&bar);
    }

    /// 给最后一行打上尾标记；只有挂着这根竖条的行才动
    fn tail_bar(&mut self, bar: &MessageBar) {
        if let Some(row) = self.rows.last_mut()
            && let Some(row) = Arc::get_mut(row)
            && let Some(last) = row.bar.as_mut()
            && last.key == bar.key
        {
            last.tail = true;
        }
    }

    /// 落款按钮行：宽度按内容截断，点击与悬停由按钮自己登记
    fn push_buttons(&mut self, items: Vec<Item<'static>>) {
        self.rows.push(Arc::new(Row {
            body: rikka_tui::row::Row {
                // 按钮行不读 node；空节点只满足结构字段
                node: TextNode::styled("", self.theme.dim()),
                indent: 2,
                background: None,
                hover_background: None,
                background_inset: 0,
                spacing: 0,
                hit: None,
                hover: None,
                buttons: Some(ButtonRow {
                    items,
                    theme: self.theme,
                }),
            },
            bar: None,
            #[cfg(feature = "media")]
            media: None,
            #[cfg(not(feature = "media"))]
            placeholder: None,
        }));
    }

    #[cfg(feature = "media")]
    fn register_media(&mut self, key: MediaKey) {
        self.media_turns
            .entry(key)
            .or_default()
            .insert(self.current_turn);
    }

    fn turn(
        &mut self,
        turn: &TurnEntry,
        expanded: &BTreeSet<String>,
        footer: Option<&FooterShape>,
    ) {
        // 回合自成一段：上一回合末尾的 usage 行不留尾空行，这里补段间空行
        self.blank_row();
        let last = turn.items.len().saturating_sub(1);
        // 模型侧按一次请求分段：工具结果回灌后的下一次思考/正文另起一条竖线。
        // 用户消息自带竖条，出现时要先把上一段模型线收掉
        let mut closed = false;
        for (index, item) in turn.items.iter().enumerate() {
            let ctx = ItemCtx {
                turn,
                item: index,
                expanded,
                last: index == last,
            };
            if matches!(item, TranscriptItem::User { .. }) {
                self.end_turn_bar();
                closed = false;
            } else if model_rail(item) {
                if self.turn_bar.is_none() || (closed && answers_request(item)) {
                    self.end_turn_bar();
                    self.turn_bar = Some(self.request_bar(turn, index));
                    closed = false;
                }
                closed |= ends_request(item);
            }
            self.item(&ctx, item);
        }
        self.end_turn_bar();
        if let Some(footer) = footer {
            self.push_buttons(self.footer(footer));
        }
        if let Some(error) = &turn.error {
            // 错误单独成段：紧贴落款会读成一整块收尾信息
            self.blank_row();
            self.push(
                TextNode::styled(
                    format!("✗ {} · {}", code_label(error.code), error.message),
                    self.theme.error(),
                ),
                WrapMode::Wrap,
                2,
                None,
                1,
            );
        }
    }

    /// 消息组落款：复制 · 分叉 · 回退 · 用量 · 结束时刻。复制常驻，其余缺项就少一段。
    /// 复制取整组正文；分叉与回退锚组首用户回合；用量是组内各回合之和
    fn footer(&self, plan: &FooterShape) -> Vec<Item<'static>> {
        let mut items: Vec<Item<'static>> = vec![icon_button(
            format!("{}copy:{}", self.namespace, plan.start),
            COPY_GLYPH,
            self.theme,
        )];
        if let Some(anchor) = &plan.anchor {
            if self.capabilities.has(caps::SESSIONS_FORK) {
                items.push(icon_button(
                    format!("{}fork:{anchor}", self.namespace),
                    FORK_GLYPH,
                    self.theme,
                ));
            }
            if self.rewind_enabled {
                items.push(icon_button(
                    format!("{}rewind:{anchor}", self.namespace),
                    REWIND_GLYPH,
                    self.theme,
                ));
            }
        }
        if self.capabilities.has(caps::STATUS_USAGE)
            && let Some(usage) = plan.usage
        {
            items.push(Item::label(format!("↑{} ↓{}", usage.input, usage.output)));
        }
        if let Some(ended) = plan.ended_at_ms {
            items.push(Item::label(clock(ended, self.utc_offset_seconds)));
        }
        items
    }
}

/// 模型侧的条目：思考、正文、工具调用及其产物、宿主调用，都属于某一次请求
fn model_rail(item: &TranscriptItem) -> bool {
    matches!(
        item,
        TranscriptItem::Thinking { .. }
            | TranscriptItem::Text { .. }
            | TranscriptItem::ToolCall { .. }
            | TranscriptItem::ToolResult { .. }
            | TranscriptItem::Diff { .. }
            | TranscriptItem::Image { .. }
            | TranscriptItem::FileRef { .. }
            | TranscriptItem::FileContent { .. }
            | TranscriptItem::HostCall { .. }
            | TranscriptItem::Request { .. }
    )
}

/// 模型重新开口：这一次请求的工具已经跑完，回灌后的输出属于下一次请求
fn answers_request(item: &TranscriptItem) -> bool {
    matches!(
        item,
        TranscriptItem::Thinking { .. } | TranscriptItem::Text { .. }
    )
}

/// 这次请求到此为止：工具调用、宿主调用与待应答的请求都要等结果回灌
fn ends_request(item: &TranscriptItem) -> bool {
    matches!(
        item,
        TranscriptItem::ToolCall { .. }
            | TranscriptItem::ToolResult { .. }
            | TranscriptItem::Diff { .. }
            | TranscriptItem::Image { .. }
            | TranscriptItem::FileRef { .. }
            | TranscriptItem::FileContent { .. }
            | TranscriptItem::HostCall { .. }
            | TranscriptItem::Request { .. }
    )
}
