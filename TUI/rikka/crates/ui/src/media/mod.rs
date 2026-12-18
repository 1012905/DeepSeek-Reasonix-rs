//! UI-side media state: request queue, artwork cache and half-block text.

mod codec;
mod paint;
mod pinned;
mod request;
mod text;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tui_cache::{Cached, Class, Scope, Spill, limits};
use tui_media::{
    Artwork, ImagePurpose, MediaError, MediaErrorKind, MediaKey, MediaKind, MediaRequest,
    MediaTheme,
};
use tui_render::{Color, ImageEncodeError};

use rikka_tui::theme::Theme;

use self::pinned::Pinned;

pub use paint::{artwork_node, halfblock_node, placeholder_box};
pub use pinned::PortraitArt;
pub use request::{
    block_math_key, block_math_request, host_key, host_request, image_request, inline_math_key,
    inline_math_request, math_base_key, mermaid_base_key, mermaid_key, mermaid_request,
    portrait_key, portrait_request, preview_key, thumbnail_key,
};
pub use text::{
    EncodeState, ImageGeometry, MediaMode, encode_error_text, error_text, error_text_in,
};

/// 成品缓存：条目归 `Cached`，在途与队列是普通表，内置资产另有常驻表
///
/// 三层分工：在途表记"已经有人在算"，不能被预算淘汰；成品表按 36 MB 热层淘汰；
/// 溢出池接住被淘汰的像素成品，压缩后留一份，命中时回填。文本成品不进池——
/// 重算比解压便宜
pub struct MediaStore {
    entries: Cached<MediaKey, Entry>,
    spill: Arc<Spill<MediaKey, Entry>>,
    pinned: Pinned,
    inner: Mutex<MediaInner>,
}

impl Default for MediaStore {
    fn default() -> Self {
        let spill = Arc::new(Spill::new(limits::SPILL_BYTES, codec::codec()));
        Self {
            entries: Cached::with_spill(
                Class::Artifact,
                limits::ARTIFACT_ENTRY_BYTES,
                entry_scope,
                entry_bytes,
                Arc::clone(&spill),
            ),
            spill,
            pinned: Pinned::default(),
            inner: Mutex::default(),
        }
    }
}

impl std::fmt::Debug for MediaStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MediaStore")
            .field("entries", &self.entries.stats())
            .field("spill_bytes", &self.spill.bytes())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
struct MediaInner {
    pending: HashMap<MediaKey, Pending>,
    queue: Vec<MediaRequest>,
}

/// 待处理请求的来源：只有正文行（缩略图）的结果才需要重建行
#[derive(Debug, Clone)]
struct Pending {
    scope: Scope,
    affects_rows: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureOutcome {
    /// 错误已作为结果缓存；`affects_rows` 为真时要重建正文
    Recorded { affects_rows: bool },
    /// 队列满等暂时状态：不缓存错误，下一次绘制会重新请求
    Deferred,
}

#[derive(Debug, Clone)]
struct Entry {
    /// 归属：会话被删除时按它整批清掉
    scope: Scope,
    artwork: Option<Arc<Artwork>>,
    error: Option<MediaError>,
    /// 终端编码状态；文本成品不需要编码，直接 Ready
    encode: EncodeState,
    cells: (u16, u16),
}

#[derive(Debug, Clone, Default)]
pub struct MediaSnapshot {
    pub artwork: Option<Arc<Artwork>>,
    pub error: Option<MediaError>,
    pub cells: (u16, u16),
}

impl MediaStore {
    /// 主题切换后旧栅格全部失效；下一次绘制会用新主题重新请求
    pub fn clear(&self) {
        self.entries.clear();
        self.drop_flight(None);
    }

    /// 内置头像：常驻表里的那一份，不占成品预算也不被淘汰
    pub fn portrait(
        &self,
        avatar: tui_media::asset::AssetRef,
        cell_px: (u16, u16),
    ) -> Option<Arc<PortraitArt>> {
        self.pinned.portrait(avatar, cell_px)
    }

    /// 协议或格像素变了：常驻的旧像素不再对应终端
    pub fn clear_pinned(&self) {
        self.pinned.clear();
    }

    pub fn request(&self, request: MediaRequest) -> bool {
        let mut inner = self.lock();
        if self.entries.contains(&request.key) || inner.pending.contains_key(&request.key) {
            return false;
        }
        inner.pending.insert(
            request.key,
            Pending {
                scope: request_scope(&request),
                affects_rows: affects_rows(&request),
            },
        );
        inner.queue.push(request);
        true
    }

    pub fn take_requests(&self) -> Vec<MediaRequest> {
        std::mem::take(&mut self.lock().queue)
    }

    pub fn snapshot(&self, key: MediaKey) -> Option<MediaSnapshot> {
        let entry = self.entries.get(&key)?;
        Some(MediaSnapshot {
            artwork: entry.artwork,
            error: entry.error,
            cells: entry.cells,
        })
    }

    pub fn is_pending(&self, key: MediaKey) -> bool {
        self.lock().pending.contains_key(&key)
    }

    /// 终端编码状态；条目不存在时为 `None`
    pub fn encode_state(&self, key: MediaKey) -> Option<EncodeState> {
        self.entries.get(&key).map(|entry| entry.encode)
    }

    /// 载荷已发射；返回状态是否发生变化
    pub fn mark_encoded(&self, key: MediaKey) -> bool {
        self.entries
            .update(&key, |entry| {
                if entry.encode == EncodeState::Ready {
                    return false;
                }
                entry.encode = EncodeState::Ready;
                true
            })
            .unwrap_or(false)
    }

    /// 编码失败；返回状态是否发生变化
    pub fn mark_encode_failed(&self, key: MediaKey, error: ImageEncodeError) -> bool {
        self.entries
            .update(&key, |entry| {
                if entry.encode == EncodeState::Failed(error.clone()) {
                    return false;
                }
                entry.encode = EncodeState::Failed(error);
                true
            })
            .unwrap_or(false)
    }

    /// 换协议后终端缓存整体作废，成品要重新编码；文本成品不受影响
    pub fn reset_encodes(&self) {
        for (key, entry) in self.entries.entries() {
            if entry.encode == EncodeState::Pending
                || matches!(entry.artwork.as_deref(), Some(Artwork::Lines(_)))
            {
                continue;
            }
            self.entries
                .update(&key, |entry| entry.encode = EncodeState::Pending);
        }
    }

    /// 该路径是否已被解析为不可用：记录错误，或栅格请求回退成文本
    pub fn is_unavailable(&self, key: MediaKey, raster: bool) -> bool {
        let Some(entry) = self.entries.get(&key) else {
            return false;
        };
        if entry.error.is_some() {
            return true;
        }
        match entry.artwork.as_deref() {
            Some(Artwork::Raster(_) | Artwork::Image(_)) => !raster,
            Some(Artwork::Lines(_)) => raster,
            None => false,
        }
    }

    /// 行内公式：已就绪时返回线性化文本；缺失时登记一次请求并返回 `None`
    /// 失败条目直接返回 `None`，调用方按源码 dim 显示且不再重试
    pub fn inline_math_text(&self, key: MediaKey, request: MediaRequest) -> Option<String> {
        if let Some(entry) = self.entries.get(&key) {
            return entry.artwork.and_then(|artwork| match artwork.as_ref() {
                Artwork::Lines(lines) => lines.first().map(|line| line.text.clone()),
                Artwork::Raster(_) | Artwork::Image(_) => None,
            });
        }
        let mut inner = self.lock();
        if let std::collections::hash_map::Entry::Vacant(slot) = inner.pending.entry(key) {
            slot.insert(Pending {
                scope: request_scope(&request),
                affects_rows: true,
            });
            inner.queue.push(request);
        }
        None
    }

    /// 缓存结果；返回该结果是否来自正文行（缩略图），调用方据此决定是否重建行
    ///
    /// `pending` 表示这份成品还要经过终端编码：图形协议下的图片与栅格为真，
    /// 文本成品与半块路径为假
    pub fn insert(
        &self,
        key: MediaKey,
        scope: Scope,
        artwork: Arc<Artwork>,
        cells: (u16, u16),
        pending: bool,
    ) -> bool {
        let affects_rows = self
            .lock()
            .pending
            .remove(&key)
            .is_some_and(|pending| pending.affects_rows);
        self.entries.insert(
            key,
            Entry {
                scope,
                artwork: Some(artwork),
                error: None,
                encode: if pending {
                    EncodeState::Pending
                } else {
                    EncodeState::Ready
                },
                cells,
            },
        );
        affects_rows
    }

    /// 请求被同组的新请求顶掉：撤掉在途标记，不算失败，也不缓存错误
    pub fn forget(&self, key: MediaKey) {
        self.lock().pending.remove(&key);
    }

    /// 记录失败；队列满等暂时状态不落条目，让下一次绘制重新请求
    pub fn fail(&self, key: MediaKey, scope: Scope, error: MediaError) -> FailureOutcome {
        let Some(pending) = self.lock().pending.remove(&key) else {
            return FailureOutcome::Deferred;
        };
        if error.kind == MediaErrorKind::Budget {
            return FailureOutcome::Deferred;
        }
        self.entries.insert(
            key,
            Entry {
                scope,
                artwork: None,
                error: Some(error),
                // 没有成品可编码，行内直接显示错误文案
                encode: EncodeState::Ready,
                cells: (0, 0),
            },
        );
        FailureOutcome::Recorded {
            affects_rows: pending.affects_rows,
        }
    }

    pub fn cells(&self, key: MediaKey) -> Option<(u16, u16)> {
        let entry = self.entries.get(&key)?;
        entry.artwork.as_ref()?;
        Some(entry.cells)
    }

    /// 热层里有没有这份成品（不碰热度，也不进统计）
    pub fn is_cached(&self, key: MediaKey) -> bool {
        self.entries.contains(&key)
    }

    /// 预取落地：只写溢出池，不占热层、不碰行
    ///
    /// 屏幕上正在看的图会被前台请求抢在前面；预取只负责"滚到时已经就绪"。
    /// 已经有成品时直接跳过，免得用旧像素覆盖热层里那份
    pub fn warm(&self, key: MediaKey, scope: Scope, artwork: Arc<Artwork>, cells: (u16, u16)) {
        if self.entries.contains(&key) {
            return;
        }
        let entry = Entry {
            scope: scope.clone(),
            artwork: Some(artwork),
            error: None,
            // 终端编码按内容身份命中，恢复时按已就绪算
            encode: EncodeState::Ready,
            cells,
        };
        self.spill.put(key, &entry, scope);
    }

    /// 会话被删除：成品、在途与排队一起清掉，返回清掉的成品条目数
    pub fn clear_scope(&self, scope: &Scope) -> usize {
        self.drop_flight(Some(scope));
        self.entries.clear_scope(scope)
    }

    /// 视图关闭：撤掉这个会话的在途与排队，成品留着给下一次进入
    ///
    /// `Pinned` 头像表与视图无关，不随会话释放；成品本来就在普通 LRU 里，
    /// 所以"释放租约"只剩"别再白算"这一件事
    pub fn release_scope(&self, scope: &Scope) {
        self.drop_flight(Some(scope));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MediaInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// `None` 表示全清（主题、语言切换），`Some` 只清一个作用域
    fn drop_flight(&self, scope: Option<&Scope>) {
        let mut inner = self.lock();
        let Some(scope) = scope else {
            inner.pending.clear();
            inner.queue.clear();
            return;
        };
        inner.pending.retain(|_, pending| pending.scope != *scope);
        inner
            .queue
            .retain(|request| request_scope(request) != *scope);
    }
}

fn entry_scope(_key: &MediaKey, entry: &Entry) -> Scope {
    entry.scope.clone()
}

/// 权重：成品按像素量，错误条目按文案长度
fn entry_bytes(entry: &Entry) -> u64 {
    match (&entry.artwork, &entry.error) {
        (Some(artwork), _) => artwork.byte_len() as u64,
        (None, Some(error)) => error.code.len().saturating_add(error.detail.len()) as u64,
        (None, None) => 0,
    }
}

fn request_scope(request: &MediaRequest) -> Scope {
    Scope::session(request.session.as_str())
}

/// 只有正文行引用的成品才需要重建行：缩略图与文本媒体，预览不碰行高
fn affects_rows(request: &MediaRequest) -> bool {
    matches!(
        &request.kind,
        MediaKind::Image {
            purpose: ImagePurpose::Thumbnail
        } | MediaKind::BlockMath { .. }
            | MediaKind::InlineMath
            | MediaKind::Mermaid { .. }
            | MediaKind::Svg
    )
}

pub(super) fn media_theme(theme: &Theme) -> MediaTheme {
    MediaTheme {
        foreground: rgb(theme.text, [0, 0, 0]),
        background: rgb(theme.background, [255, 255, 255]),
    }
}

pub(super) fn rgb(color: Color, fallback: [u8; 3]) -> [u8; 3] {
    match color {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => fallback,
    }
}
