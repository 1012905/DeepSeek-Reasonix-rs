use tui_cache::Scope;
use tui_media::MediaSource;
use tui_model::{BlobRef, SessionId};

use super::paint::halfblock_node;
use super::*;

/// 测试里的媒体都属于同一个会话
fn scope() -> Scope {
    Scope::session("s-1")
}

fn blob() -> BlobRef {
    BlobRef {
        id: "blob-1".to_owned(),
        mime: "image/png".to_owned(),
        size: 4,
        sha256: "a".repeat(64),
        name: Some("one.png".to_owned()),
    }
}

fn request(key: u64, kind: MediaKind) -> MediaRequest {
    request_in(&SessionId::new("s-1"), key, kind)
}

fn request_in(session: &SessionId, key: u64, kind: MediaKind) -> MediaRequest {
    MediaRequest::new(
        MediaKey(key),
        session.clone(),
        kind,
        MediaSource::Blob(blob()),
        40,
        12,
        (1, 2),
        MediaTheme::LIGHT,
    )
}

fn thumbnail() -> MediaKind {
    MediaKind::Image {
        purpose: ImagePurpose::Thumbnail,
    }
}

fn raster() -> Arc<Artwork> {
    Arc::new(Artwork::Raster(Arc::new(tui_render::ImageSurface {
        width: 2,
        height: 2,
        rgba: vec![255; 2 * 2 * 4],
    })))
}

fn preview(key: u64) -> MediaRequest {
    request(
        key,
        MediaKind::Image {
            purpose: ImagePurpose::Preview {
                zoom_percent: 100,
                pan_x_percent: 0,
                pan_y_percent: 0,
            },
        },
    )
}

#[test]
fn halfblocks_use_one_row_per_two_pixel_rows() {
    let surface = tui_render::ImageSurface {
        width: 2,
        height: 4,
        rgba: vec![255; 2 * 4 * 4],
    };
    let node = halfblock_node(&surface, &Theme::default());
    let text = node.text();
    assert_eq!(text.lines().count(), 2);
    assert_eq!(text.lines().next(), Some("▀▀"));
}

#[test]
fn thumbnail_and_preview_keys_include_zoom_and_size() {
    let session = SessionId::new("s-1");
    let blob = blob();
    let thumb = thumbnail_key(
        &session,
        &blob,
        tui_media::THUMBNAIL_COLUMNS,
        tui_media::THUMBNAIL_ROWS,
        (1, 2),
    );
    let narrow = thumbnail_key(&session, &blob, 20, tui_media::THUMBNAIL_ROWS, (1, 2));
    let preview = preview_key(
        &session,
        &blob,
        ImagePurpose::Preview {
            zoom_percent: 100,
            pan_x_percent: 0,
            pan_y_percent: 0,
        },
        40,
        12,
        (8, 16),
    );
    let zoomed = preview_key(
        &session,
        &blob,
        ImagePurpose::Preview {
            zoom_percent: 125,
            pan_x_percent: 0,
            pan_y_percent: 0,
        },
        40,
        12,
        (8, 16),
    );
    let halfblock = preview_key(
        &session,
        &blob,
        ImagePurpose::Preview {
            zoom_percent: 100,
            pan_x_percent: 0,
            pan_y_percent: 0,
        },
        40,
        12,
        (1, 2),
    );
    assert_ne!(thumb, narrow);
    assert_ne!(thumb, preview);
    assert_ne!(preview, zoomed);
    assert_ne!(preview, halfblock);
}

#[test]
fn a_full_queue_is_deferred_instead_of_cached_as_an_error() {
    let store = MediaStore::default();
    let request = request(
        7,
        MediaKind::Image {
            purpose: ImagePurpose::Thumbnail,
        },
    );
    assert!(store.request(request.clone()));
    assert_eq!(
        store.fail(
            MediaKey(7),
            scope(),
            MediaError::new(MediaErrorKind::Budget, tui_media::error_code::QUEUE_FULL)
        ),
        FailureOutcome::Deferred
    );
    assert!(store.snapshot(MediaKey(7)).is_none());
    assert!(store.request(request), "暂时失败必须允许再次入队");
}

#[test]
fn unavailable_paths_cover_errors_and_raster_fallbacks() {
    let store = MediaStore::default();
    assert!(
        store.request(request(11, MediaKind::BlockMath { raster: true })),
        "栅格请求应入队"
    );
    store.insert(
        MediaKey(11),
        scope(),
        Arc::new(Artwork::Lines(vec![tui_media::StyledLine {
            text: "已回退文本".to_owned(),
            style: tui_media::MediaStyle::default(),
        }])),
        (0, 1),
        false,
    );
    assert!(
        store.is_unavailable(MediaKey(11), true),
        "栅格回退文本时栅格路径不可用"
    );
    assert!(!store.is_unavailable(MediaKey(11), false));

    assert!(store.request(request(12, MediaKind::BlockMath { raster: false })));
    store.fail(
        MediaKey(12),
        scope(),
        MediaError::new(
            MediaErrorKind::Unsupported,
            tui_media::error_code::MATH_PARSE,
        ),
    );
    assert!(store.is_unavailable(MediaKey(12), false));
    assert!(
        store.is_unavailable(MediaKey(12), true),
        "错误条目对两条路径都不可用"
    );
    assert!(
        !store.is_unavailable(MediaKey(13), true),
        "未解析不阻止切换"
    );
}

#[test]
fn media_mode_resolves_block_paths() {
    assert!(MediaMode::Auto.resolve(true, true));
    assert!(!MediaMode::Auto.resolve(false, true));
    assert!(!MediaMode::Auto.resolve(true, false));
    assert!(!MediaMode::Text.resolve(true, true));
    assert!(MediaMode::Graphics.resolve(false, true));
    assert!(!MediaMode::Graphics.resolve(true, false));
    assert_eq!(MediaMode::Auto.next(), MediaMode::Text);
    assert_eq!(MediaMode::Graphics.next(), MediaMode::Auto);
}

#[test]
fn math_results_rebuild_rows_and_raster_changes_the_key() {
    let store = MediaStore::default();
    let session = SessionId::new("s-1");
    let source: Arc<str> = Arc::from(r"\frac{a}{b}");
    let theme = Theme::default();
    let key = block_math_key(&session, &source, false, 40, 12, (1, 2), &theme);
    let request = block_math_request(
        key,
        &session,
        Arc::clone(&source),
        false,
        40,
        12,
        (1, 2),
        &theme,
    );
    assert!(store.request(request));
    assert!(store.insert(
        key,
        scope(),
        Arc::new(Artwork::Lines(vec![tui_media::StyledLine {
            text: "(a/b)".to_owned(),
            style: tui_media::MediaStyle::default(),
        }])),
        (0, 1),
        false,
    ));
    assert_eq!(store.cells(key), Some((0, 1)));
    assert_ne!(
        key,
        block_math_key(&session, &source, true, 40, 6, (8, 16), &theme),
        "the raster path must not reuse the text result"
    );
}

#[test]
fn inline_math_text_is_queued_once_and_returned_when_ready() {
    let store = MediaStore::default();
    let session = SessionId::new("s-1");
    let source: Arc<str> = Arc::from("E=mc^2");
    let theme = Theme::default();
    let key = inline_math_key(&session, &source);
    let request = inline_math_request(key, &session, Arc::clone(&source), &theme);
    assert_eq!(
        store.inline_math_text(key, request.clone()),
        None,
        "the first lookup must queue a request"
    );
    assert!(store.is_pending(key));
    assert_eq!(store.inline_math_text(key, request), None);
    assert_eq!(
        store.take_requests().len(),
        1,
        "a pending formula must not be queued twice"
    );

    assert!(store.insert(
        key,
        scope(),
        Arc::new(Artwork::Lines(vec![tui_media::StyledLine {
            text: "E = mc²".to_owned(),
            style: tui_media::MediaStyle::default(),
        }])),
        (0, 1),
        false,
    ));
    assert_eq!(
        store.inline_math_text(key, inline_math_request(key, &session, source, &theme)),
        Some("E = mc²".to_owned())
    );
}

#[test]
fn only_thumbnail_results_ask_for_a_row_rebuild() {
    let store = MediaStore::default();
    let surface = tui_render::ImageSurface {
        width: 2,
        height: 2,
        rgba: vec![255; 2 * 2 * 4],
    };
    assert!(store.request(request(
        1,
        MediaKind::Image {
            purpose: ImagePurpose::Thumbnail,
        },
    )));
    assert!(store.insert(
        MediaKey(1),
        scope(),
        Arc::new(Artwork::Raster(Arc::new(surface))),
        (2, 1),
        true,
    ));
    assert!(store.request(preview(2)));
    assert_eq!(
        store.fail(
            MediaKey(2),
            scope(),
            MediaError::new(
                MediaErrorKind::Decode,
                tui_media::error_code::PICTURE_DECODE
            )
        ),
        FailureOutcome::Recorded {
            affects_rows: false
        }
    );
}

#[test]
fn closing_a_view_cancels_in_flight_work_and_keeps_the_artwork() {
    let store = MediaStore::default();
    let other = SessionId::new("s-2");
    assert!(store.request(request(31, thumbnail())));
    assert!(store.request(request_in(&other, 32, thumbnail())));

    store.release_scope(&scope());
    assert!(
        !store.is_pending(MediaKey(31)),
        "关掉的视图不该再等这份结果"
    );
    assert!(store.is_pending(MediaKey(32)), "别的会话不受影响");
    let queued = store.take_requests();
    assert_eq!(
        queued
            .iter()
            .map(|request| request.key.0)
            .collect::<Vec<_>>(),
        vec![32],
        "排队里的同会话请求一起撤掉"
    );

    store.insert(MediaKey(31), scope(), raster(), (2, 1), true);
    store.release_scope(&scope());
    assert!(store.snapshot(MediaKey(31)).is_some(), "成品留给下一次进入");
}

#[test]
fn deleting_a_session_drops_its_artwork() {
    let store = MediaStore::default();
    let other = SessionId::new("s-2");
    store.insert(MediaKey(41), scope(), raster(), (2, 1), false);
    store.insert(
        MediaKey(42),
        Scope::session(other.as_str()),
        raster(),
        (2, 1),
        false,
    );

    assert_eq!(store.clear_scope(&scope()), 1);
    assert!(store.snapshot(MediaKey(41)).is_none());
    assert!(store.snapshot(MediaKey(42)).is_some());
}

#[test]
fn a_prefetched_artwork_lands_in_the_spill_not_the_hot_layer() {
    let store = MediaStore::default();
    let key = MediaKey(51);
    store.warm(key, scope(), raster(), (2, 1));

    assert!(!store.is_cached(key), "预取不该占热层");
    assert_eq!(
        store.snapshot(key).map(|snapshot| snapshot.cells),
        Some((2, 1)),
        "命中溢出池后回填热层"
    );
    assert!(store.is_cached(key), "回填后归热层管");
    assert_eq!(store.cells(key), Some((2, 1)));
}

#[test]
fn a_warm_result_never_shadows_a_hot_entry() {
    let store = MediaStore::default();
    let key = MediaKey(52);
    store.insert(key, scope(), raster(), (2, 1), false);

    store.warm(key, scope(), raster(), (9, 9));
    assert_eq!(store.cells(key), Some((2, 1)), "热层里那份优先");
}
