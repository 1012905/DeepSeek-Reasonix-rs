//! 媒体键与请求构造：图片、块公式、行内公式与 Mermaid

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use tui_media::{ImagePurpose, MediaKey, MediaKind, MediaRequest, MediaSource};
use tui_model::{BlobRef, SessionId};

use super::media_theme;
use rikka_tui::theme::Theme;

pub fn thumbnail_key(
    session: &SessionId,
    blob: &BlobRef,
    columns: u16,
    rows: u16,
    cell_px: (u16, u16),
) -> MediaKey {
    key_of(
        session,
        blob,
        ImagePurpose::Thumbnail,
        columns,
        rows,
        cell_px,
    )
}

pub fn preview_key(
    session: &SessionId,
    blob: &BlobRef,
    purpose: ImagePurpose,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
) -> MediaKey {
    key_of(session, blob, purpose, width, height, cell_px)
}

#[allow(clippy::too_many_arguments)]
pub fn block_math_key(
    session: &SessionId,
    source: &str,
    raster: bool,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
    theme: &Theme,
) -> MediaKey {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    session.hash(&mut hasher);
    source.hash(&mut hasher);
    raster.hash(&mut hasher);
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    cell_px.hash(&mut hasher);
    media_theme(theme).foreground.hash(&mut hasher);
    MediaKey(hasher.finish())
}

#[allow(clippy::too_many_arguments)]
pub fn block_math_request(
    key: MediaKey,
    session: &SessionId,
    source: Arc<str>,
    raster: bool,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
    theme: &Theme,
) -> MediaRequest {
    MediaRequest::new(
        key,
        session.clone(),
        MediaKind::BlockMath { raster },
        MediaSource::Text(source),
        width,
        height,
        cell_px,
        media_theme(theme),
    )
}

/// Stable identity of a block independent of its chosen path, used for
/// per-block overrides and hit ids.
pub fn math_base_key(session: &SessionId, source: &str) -> u64 {
    base_key("math-block", session, source)
}

pub fn mermaid_base_key(session: &SessionId, source: &str) -> u64 {
    base_key("mermaid-block", session, source)
}

fn base_key(tag: &str, session: &SessionId, source: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    tag.hash(&mut hasher);
    session.hash(&mut hasher);
    source.hash(&mut hasher);
    hasher.finish()
}

#[allow(clippy::too_many_arguments)]
pub fn mermaid_key(
    session: &SessionId,
    source: &str,
    raster: bool,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
    theme: &Theme,
) -> MediaKey {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    "mermaid".hash(&mut hasher);
    session.hash(&mut hasher);
    source.hash(&mut hasher);
    raster.hash(&mut hasher);
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    cell_px.hash(&mut hasher);
    media_theme(theme).foreground.hash(&mut hasher);
    MediaKey(hasher.finish())
}

#[allow(clippy::too_many_arguments)]
pub fn mermaid_request(
    key: MediaKey,
    session: &SessionId,
    source: Arc<str>,
    raster: bool,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
    theme: &Theme,
) -> MediaRequest {
    MediaRequest::new(
        key,
        session.clone(),
        MediaKind::Mermaid { raster },
        MediaSource::Text(source),
        width,
        height,
        cell_px,
        media_theme(theme),
    )
}

/// 宿主能力的媒体载荷：`id` 进 key，同一段 SVG 被两次调用呈现时各算各的
#[allow(clippy::too_many_arguments)]
pub fn host_key(
    session: &SessionId,
    id: &str,
    kind: &str,
    source: &str,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
    theme: &Theme,
) -> MediaKey {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    "host-media".hash(&mut hasher);
    session.hash(&mut hasher);
    id.hash(&mut hasher);
    kind.hash(&mut hasher);
    source.hash(&mut hasher);
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    cell_px.hash(&mut hasher);
    media_theme(theme).foreground.hash(&mut hasher);
    MediaKey(hasher.finish())
}

#[allow(clippy::too_many_arguments)]
pub fn host_request(
    key: MediaKey,
    session: &SessionId,
    source: Arc<str>,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
    theme: &Theme,
) -> MediaRequest {
    MediaRequest::new(
        key,
        session.clone(),
        MediaKind::Svg,
        MediaSource::Text(source),
        width,
        height,
        cell_px,
        media_theme(theme),
    )
}

/// 内置图片的键：每会话一张，窗口与主题都不进 key（预编码不随主题变）
pub fn portrait_key(session: &SessionId, asset: tui_media::asset::AssetRef) -> MediaKey {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    "portrait".hash(&mut hasher);
    session.hash(&mut hasher);
    asset.group.hash(&mut hasher);
    asset.id.hash(&mut hasher);
    MediaKey(hasher.finish())
}

/// 内置图片直接发预编码，`request` 只为满足行的结构字段，不会进队列
pub fn portrait_request(
    key: MediaKey,
    session: &SessionId,
    asset: tui_media::asset::AssetRef,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
    theme: &Theme,
) -> MediaRequest {
    MediaRequest::new(
        key,
        session.clone(),
        MediaKind::Image {
            purpose: ImagePurpose::Thumbnail,
        },
        MediaSource::Text(Arc::from(asset.id)),
        width,
        height,
        cell_px,
        media_theme(theme),
    )
}

/// 行内公式与宽度无关；key 只含会话与源码，窗口变化不会触发重算
pub fn inline_math_key(session: &SessionId, source: &str) -> MediaKey {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    "inline-math".hash(&mut hasher);
    session.hash(&mut hasher);
    source.hash(&mut hasher);
    MediaKey(hasher.finish())
}

pub fn inline_math_request(
    key: MediaKey,
    session: &SessionId,
    source: Arc<str>,
    theme: &Theme,
) -> MediaRequest {
    MediaRequest::new(
        key,
        session.clone(),
        MediaKind::InlineMath,
        MediaSource::Text(source),
        0,
        0,
        (1, 2),
        media_theme(theme),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn image_request(
    key: MediaKey,
    session: &SessionId,
    blob: &BlobRef,
    purpose: ImagePurpose,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
    theme: &Theme,
) -> MediaRequest {
    MediaRequest::new(
        key,
        session.clone(),
        MediaKind::Image { purpose },
        MediaSource::Blob(blob.clone()),
        width,
        height,
        cell_px,
        media_theme(theme),
    )
}

fn key_of(
    session: &SessionId,
    blob: &BlobRef,
    purpose: ImagePurpose,
    width: u16,
    height: u16,
    cell_px: (u16, u16),
) -> MediaKey {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    session.hash(&mut hasher);
    blob.id.hash(&mut hasher);
    blob.sha256.hash(&mut hasher);
    purpose.hash(&mut hasher);
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    cell_px.hash(&mut hasher);
    MediaKey(hasher.finish())
}
