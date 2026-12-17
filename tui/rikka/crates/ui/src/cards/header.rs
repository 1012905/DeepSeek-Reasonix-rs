//! 对话页开头的名片：左侧头像，右侧本机与适配器信息
//!
//! 有图形协议且终端够宽时，左图右文共用一条媒体行；否则只排信息，不留图位

use tui_render::{Color, Style, TextNode, TextSpan, WrapMode};
use tui_shell::{AppState, SessionEntry};
use unicode_width::UnicodeWidthChar;

use crate::i18n::t;

use super::RowBuilder;

/// 头像与旁注之间的留白
#[cfg(feature = "media")]
const PORTRAIT_GAP: u16 = 2;
/// 旁注至少留这么多列才并排，否则只排信息
#[cfg(feature = "media")]
const SIDE_MIN_COLUMNS: u16 = 40;

impl RowBuilder<'_> {
    pub(super) fn logo(&mut self, app: &AppState, session: &SessionEntry) {
        let lines = self.card_lines(app, session);
        #[cfg(feature = "media")]
        if self.card_media(&lines) {
            return;
        }
        self.card_text(&lines);
    }

    /// 右侧信息：会话标题、会话 ID、系统、主机、内存、终端、版本、适配器与模型；空值整行不出现
    ///
    /// 标题单独成行、加粗着色，下接分隔线；状态另有底部状态行
    fn card_lines(&self, app: &AppState, session: &SessionEntry) -> Vec<Vec<TextSpan>> {
        let mut rows = Vec::new();
        let title = session.meta.title.trim();
        if !title.is_empty() {
            rows.push(vec![TextSpan::new(title, self.theme.accent_bold())]);
            // 分隔线与标题等宽，最多 24 列
            let rule = title
                .chars()
                .filter_map(UnicodeWidthChar::width)
                .sum::<usize>()
                .min(24);
            rows.push(vec![TextSpan::new("─".repeat(rule), self.theme.dim())]);
        }
        let mut push = |label: &str, value: String| {
            if value.is_empty() {
                return;
            }
            rows.push(vec![
                TextSpan::new(format!("{label}: "), self.theme.dim()),
                TextSpan::new(value, self.theme.body()),
            ]);
        };
        push(t("header.session"), session.meta.id.as_str().to_owned());
        push(t("header.os"), self.system.os.clone());
        push(t("header.build"), self.system.build.clone());
        push(t("header.host"), self.system.account());
        push(t("header.cpu"), self.system.cpu.clone());
        push(t("header.memory"), self.system.memory());
        push(t("header.terminal"), self.system.terminal.clone());
        push(t("header.app"), self.system.version.clone());
        push(t("header.adapter"), adapter(app));
        push(t("header.model"), model(session));
        rows.push(vec![TextSpan::new(" ", Style::new())]);
        rows.extend(palette());
        rows
    }

    /// 图形协议下的左图右文：一条媒体行承载两侧
    #[cfg(feature = "media")]
    fn card_media(&mut self, lines: &[Vec<TextSpan>]) -> bool {
        use crate::media;
        use crate::screens::chat::transcript::row::{MediaRow, MediaRowKind, MediaSide};

        if !self.protocol.is_graphics() {
            return false;
        }
        let Some(avatar) = self.avatar else {
            return false;
        };
        // 常驻表里那一份：格像素相同就复用同一份像素，行重建不再复制整张图
        let Some(art) = self.media.portrait(avatar, self.cell_px) else {
            return false;
        };
        if self.content_columns < art.columns + PORTRAIT_GAP + SIDE_MIN_COLUMNS {
            return false;
        }
        let key = media::portrait_key(&self.session, avatar);
        let request = media::portrait_request(
            key,
            &self.session,
            avatar,
            art.columns,
            art.rows,
            self.cell_px,
            &self.theme,
        );
        let side: Vec<TextNode> = lines
            .iter()
            .map(|line| TextNode::from_spans(line.clone()).wrap(WrapMode::Truncate))
            .collect();
        let row = MediaRow {
            key,
            request,
            alt_key: None,
            kind: MediaRowKind::Portrait,
            height: art.rows.max(u16::try_from(side.len()).unwrap_or(u16::MAX)),
            alt: t("header.portrait").to_owned(),
            theme: self.theme,
            protocol: self.protocol,
            hit: None,
            side: Some(MediaSide {
                inset: art.columns + PORTRAIT_GAP,
                lines: side,
            }),
            portrait: Some(art),
        };
        self.push_media(row, 0, 0, super::Band::default());
        true
    }

    /// 没有图片可排时只落信息：每行一条可截断的文本行，从行首起排
    fn card_text(&mut self, lines: &[Vec<TextSpan>]) {
        for line in lines {
            self.push(
                TextNode::from_spans(line.clone()),
                WrapMode::Truncate,
                0,
                None,
                0,
            );
        }
    }
}

/// 终端 16 色：两行各 8 块，顺序 0-7 / 8-15，无标签，用终端自己的 ANSI 配色
fn palette() -> [Vec<TextSpan>; 2] {
    let mut rows: [Vec<TextSpan>; 2] = [Vec::new(), Vec::new()];
    for index in 0..16u8 {
        rows[usize::from(index / 8)].push(TextSpan::new("  ", Style::new().bg(Color::Ansi(index))));
    }
    rows
}

/// `适配器 版本`；版本缺了就只写名字
fn adapter(app: &AppState) -> String {
    let name = app.adapter.name.trim();
    let version = app.adapter.version.trim();
    match (name.is_empty(), version.is_empty()) {
        (true, _) => String::new(),
        (false, true) => name.to_owned(),
        (false, false) => format!("{name} {version}"),
    }
}

/// 只写模型名：代理与思考等级归底部状态行，名片不重复
fn model(session: &SessionEntry) -> String {
    session
        .meta
        .model
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}
