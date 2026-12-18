//! Media orchestration: blob fetch, bounded decode worker and result pumping.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use tui_cache::{Scope, SessionKey};
use tui_media::image::{ImageResolver, ImageSource, ImageSpec, ImageTransform};
use tui_media::{
    Artwork, ImagePurpose, MATH_TEXT_MAX_LINES, MediaError, MediaErrorKind, MediaKey, MediaKind,
    MediaRequest, MediaSource, MediaStyle, StyledLine, error_code, math, mermaid, svg,
};
use tui_model::{AdapterRequest, BlobRef, CommandId, SessionId};
use tui_render::ImageQuality;
use tui_shell::Shell;
use tui_ui::{Lang, current, fill, media_error_text_in, t_in};
use tui_work::{Pool, Shutdown, Submit};

use crate::io::blob::{BlobClient, BlobFailure, BlobFailureContext, BlobProgress};

/// 同时在排队的媒体组上限；同一组的新请求会顶掉旧请求
const MAX_GROUPS: usize = 128;

/// 退出时最多等一个作业收尾；媒体里有栅格渲染，不拿它拖住进程
const SHUTDOWN_WAIT: Duration = Duration::from_millis(500);

/// 合并与作废的单位：同一张图的一次预览只有最新尺寸值得算
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum MediaGroup {
    Image {
        session: SessionId,
        blob: String,
        preview: bool,
    },
    Key(MediaKey),
    /// 丢弃一个会话的解析缓存；按会话分组，各删各的
    Forget(SessionKey),
}

#[derive(Debug, Clone)]
pub enum MediaEvent {
    Command(AdapterRequest),
    Failed {
        session: SessionId,
        key: MediaKey,
        error: MediaError,
        /// 预取的失败不进界面：没有行等它
        prefetch: bool,
    },
    /// 同组新请求顶掉了旧请求：旧 key 不会再出结果，UI 要撤掉在途标记
    Dropped {
        key: MediaKey,
    },
}

#[derive(Debug)]
pub struct MediaResult {
    pub session: SessionId,
    pub key: MediaKey,
    /// 请求格像素下算出的占格；无成品时 (0, 0)
    pub cells: (u16, u16),
    pub artwork: Result<Arc<Artwork>, MediaError>,
    /// 预取结果只落溢出层，不进热层
    pub prefetch: bool,
}

struct Job {
    request: MediaRequest,
    bytes: Arc<Vec<u8>>,
    /// 提交时快照的语言：worker 线程读不到主线程的线程局部语言
    lang: Lang,
    /// 预取：结果只落溢出层
    prefetch: bool,
}

/// 交给解析 worker 的两件事：算一份成品，或丢掉一个会话的解析结果
enum Work {
    Render(Box<Job>),
    Forget(Scope),
}

pub struct MediaService {
    pool: Pool<MediaGroup, MediaKey, Work>,
    results: Receiver<Option<MediaResult>>,
}

impl MediaService {
    pub fn new() -> Self {
        let (result_tx, results) = mpsc::channel();
        let pool = Pool::with_state(
            "tui-media",
            1,
            MAX_GROUPS,
            Shutdown::Wait(SHUTDOWN_WAIT),
            ImageResolver::new,
            |resolver, key, work| match work {
                Work::Render(job) => {
                    let artwork = render_job(&job, resolver);
                    let cells = artwork
                        .as_ref()
                        .map(|artwork| artwork.cells(job.request.cell_px))
                        .unwrap_or((0, 0));
                    Some(MediaResult {
                        session: job.request.session,
                        key,
                        prefetch: job.prefetch,
                        cells,
                        artwork,
                    })
                }
                Work::Forget(scope) => {
                    resolver.clear_scope(&scope);
                    None
                }
            },
            result_tx,
        );
        Self { pool, results }
    }

    /// 提交一次解析；同组的新请求会顶掉旧请求并返回被顶掉的 key
    pub fn submit(
        &self,
        request: MediaRequest,
        bytes: Arc<Vec<u8>>,
    ) -> Result<Option<MediaKey>, MediaError> {
        self.submit_with(request, bytes, false)
    }

    /// 预取一次解析：同一条流水线，结果只落溢出层
    pub fn submit_prefetch(
        &self,
        request: MediaRequest,
        bytes: Arc<Vec<u8>>,
    ) -> Result<Option<MediaKey>, MediaError> {
        self.submit_with(request, bytes, true)
    }

    fn submit_with(
        &self,
        request: MediaRequest,
        bytes: Arc<Vec<u8>>,
        prefetch: bool,
    ) -> Result<Option<MediaKey>, MediaError> {
        let key = request.key;
        let group = group_of(&request);
        let job = Work::Render(Box::new(Job {
            request,
            bytes,
            lang: current(),
            prefetch,
        }));
        match self.pool.submit(group, key, job) {
            Submit::Queued => Ok(None),
            Submit::Replaced(old, _) => Ok(Some(old)),
            Submit::Rejected => Err(MediaError::new(
                MediaErrorKind::Budget,
                error_code::QUEUE_FULL,
            )),
        }
    }

    /// 会话被删除：让 worker 丢掉这个会话的解码结果
    ///
    /// 排在一个作业里而不是直接清，是因为解析缓存归 worker 线程独占；退出路径
    /// 上提交被拒也没关系，进程一停缓存跟着没了
    pub fn forget_session(&self, session: &SessionId) {
        let group = MediaGroup::Forget(SessionKey::new(session.as_str()));
        let work = Work::Forget(Scope::session(session.as_str()));
        let _ = self.pool.submit(group, MediaKey(0), work);
    }

    pub fn try_recv(&self) -> Option<MediaResult> {
        self.results.try_recv().ok().flatten()
    }
}

impl Default for MediaService {
    fn default() -> Self {
        Self::new()
    }
}

/// 合并单位：图片按「会话 + blob + 是否预览」合并，文本媒体按 key 合并
fn group_of(request: &MediaRequest) -> MediaGroup {
    if let (MediaKind::Image { purpose }, MediaSource::Blob(blob)) =
        (&request.kind, &request.source)
    {
        return MediaGroup::Image {
            session: request.session.clone(),
            blob: blob.id.clone(),
            preview: matches!(purpose, ImagePurpose::Preview { .. }),
        };
    }
    MediaGroup::Key(request.key)
}

fn render_job(job: &Job, resolver: &mut ImageResolver) -> Result<Arc<Artwork>, MediaError> {
    match (&job.request.kind, &job.request.source) {
        (MediaKind::Image { purpose }, MediaSource::Blob(blob)) => {
            render_image(job, blob, *purpose, resolver)
        }
        (MediaKind::BlockMath { raster }, MediaSource::Text(source)) => {
            render_block_math(&job.request, job.lang, source, *raster)
        }
        (MediaKind::InlineMath, MediaSource::Text(source)) => {
            Ok(Arc::new(Artwork::Lines(vec![StyledLine {
                text: math::linearize(source)?,
                style: MediaStyle::default(),
            }])))
        }
        (MediaKind::InlineMath | MediaKind::BlockMath { .. }, MediaSource::Blob(_)) => Err(
            MediaError::new(MediaErrorKind::Unsupported, error_code::MATH_NEEDS_TEXT),
        ),
        (MediaKind::Mermaid { raster }, MediaSource::Text(source)) => {
            render_mermaid(&job.request, job.lang, source, *raster)
        }
        (MediaKind::Mermaid { .. }, MediaSource::Blob(_)) => Err(MediaError::new(
            MediaErrorKind::Unsupported,
            error_code::DIAGRAM_NEEDS_TEXT,
        )),
        (MediaKind::Svg, MediaSource::Text(source)) => render_svg(&job.request, source),
        (MediaKind::Svg, MediaSource::Blob(_)) => Err(MediaError::new(
            MediaErrorKind::Unsupported,
            error_code::SVG_NEEDS_TEXT,
        )),
        (MediaKind::Image { .. }, MediaSource::Text(_)) => Err(MediaError::new(
            MediaErrorKind::Unsupported,
            error_code::IMAGE_NEEDS_BLOB,
        )),
    }
}

fn render_image(
    job: &Job,
    blob: &BlobRef,
    purpose: ImagePurpose,
    resolver: &mut ImageResolver,
) -> Result<Arc<Artwork>, MediaError> {
    let mut spec = ImageSpec::new(
        ImageSource::Blob {
            session: SessionKey::new(job.request.session.as_str()),
            blob: blob.clone(),
        },
        (job.request.width, job.request.height),
        job.request.cell_px,
    )
    .quality(ImageQuality::Photo);
    if let ImagePurpose::Preview {
        zoom_percent,
        pan_x_percent,
        pan_y_percent,
    } = purpose
    {
        spec = spec.transform(ImageTransform {
            zoom_percent,
            pan_x_percent,
            pan_y_percent,
        });
    }
    let resolved = resolver.resolve(&spec, Some(&job.bytes))?;
    Ok(Arc::new(Artwork::Image(resolved)))
}

pub(crate) fn render_block_math(
    request: &MediaRequest,
    lang: Lang,
    source: &str,
    raster: bool,
) -> Result<Arc<Artwork>, MediaError> {
    let width = request.width.max(1);
    if !raster {
        return Ok(Arc::new(math::text::artwork(source, width)?));
    }
    let width_px = u32::from(width) * u32::from(request.cell_px.0);
    let height_px = u32::from(request.height.max(1)) * u32::from(request.cell_px.1);
    match math::raster::render(source, width_px, height_px, request.theme) {
        Ok(surface) => Ok(Arc::new(Artwork::Raster(Arc::new(surface)))),
        Err(error) => {
            let mut artwork = math::text::artwork(source, width)?;
            if let Artwork::Lines(lines) = &mut artwork {
                if lines.len() >= MATH_TEXT_MAX_LINES {
                    lines.truncate(MATH_TEXT_MAX_LINES.saturating_sub(1));
                }
                lines.push(StyledLine {
                    text: fallback_note(lang, &error),
                    style: MediaStyle {
                        bold: false,
                        dim: true,
                    },
                });
            }
            Ok(Arc::new(artwork))
        }
    }
}

pub(crate) fn render_mermaid(
    request: &MediaRequest,
    lang: Lang,
    source: &str,
    raster: bool,
) -> Result<Arc<Artwork>, MediaError> {
    let width = request.width.max(1);
    if !raster {
        return Ok(Arc::new(mermaid::text::artwork(source, width)?));
    }
    let width_px = u32::from(width) * u32::from(request.cell_px.0);
    let height_px = u32::from(request.height.max(1)) * u32::from(request.cell_px.1);
    match mermaid::raster::render(
        source,
        width_px,
        height_px,
        request.cell_px.1,
        request.theme,
    ) {
        Ok(surface) => Ok(Arc::new(Artwork::Raster(Arc::new(surface)))),
        Err(error) => {
            let mut artwork = mermaid::text::artwork(source, width)?;
            if let Artwork::Lines(lines) = &mut artwork {
                lines.push(StyledLine {
                    text: fallback_note(lang, &error),
                    style: MediaStyle {
                        bold: false,
                        dim: true,
                    },
                });
            }
            Ok(Arc::new(artwork))
        }
    }
}

/// 宿主交来的矢量图：只有栅格一条路，失败就把原因交给界面，不做文本回退
fn render_svg(request: &MediaRequest, source: &str) -> Result<Arc<Artwork>, MediaError> {
    let width_px = u32::from(request.width.max(1)) * u32::from(request.cell_px.0);
    let height_px = u32::from(request.height.max(1)) * u32::from(request.cell_px.1);
    let surface = svg::render(
        source,
        width_px,
        height_px,
        request.cell_px.1,
        request.theme,
    )?;
    Ok(Arc::new(Artwork::Raster(Arc::new(surface))))
}

fn fallback_note(lang: Lang, error: &MediaError) -> String {
    let reason = media_error_text_in(lang, error);
    let head: String = reason.chars().take(48).collect();
    let detail = if reason.chars().count() > 48 {
        format!("{head}…")
    } else {
        head
    };
    fill(t_in(lang, "media.fallback_note"), &[("detail", &detail)])
}

fn supported_mime(mime: &str) -> bool {
    matches!(
        mime.split(';').next().map(str::trim),
        Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
    )
}

pub struct MediaHub {
    blobs: BlobClient,
    service: MediaService,
    /// 同一个 blob 上挂多个请求；`true` 表示这条只落溢出层
    pending: HashMap<(SessionId, String), Vec<(MediaRequest, bool)>>,
}

impl MediaHub {
    pub fn new(max_blob_bytes: u64) -> Self {
        Self {
            blobs: BlobClient::new(max_blob_bytes),
            service: MediaService::new(),
            pending: HashMap::new(),
        }
    }

    /// 会话被删除：字节缓存、在途拉取与解析缓存一起丢掉
    pub fn forget_session(&mut self, session: &SessionId) {
        self.blobs.forget_session(session);
        self.pending.retain(|(owner, _), _| owner != session);
        self.service.forget_session(session);
    }

    /// 用户附件刚上传完：把字节塞进 blob 缓存，回显缩略图不必回源
    pub fn remember_blob(&mut self, session: &SessionId, blob: &BlobRef, bytes: Arc<Vec<u8>>) {
        self.blobs.remember(session, blob, bytes);
    }

    /// 前台请求：结果进热层，并让相关行重建
    pub fn request(&mut self, shell: &mut Shell, request: MediaRequest) -> Vec<MediaEvent> {
        self.enqueue(shell, request, false)
    }

    /// 预取请求：同一条流水线，结果只落溢出层
    pub fn prefetch(&mut self, shell: &mut Shell, request: MediaRequest) -> Vec<MediaEvent> {
        self.enqueue(shell, request, true)
    }

    fn enqueue(
        &mut self,
        shell: &mut Shell,
        request: MediaRequest,
        prefetch: bool,
    ) -> Vec<MediaEvent> {
        let MediaSource::Blob(blob) = &request.source else {
            return self.submit_text_request(request, prefetch);
        };
        if !supported_mime(&blob.mime) {
            return vec![MediaEvent::Failed {
                session: request.session,
                key: request.key,
                error: MediaError::new(
                    MediaErrorKind::Unsupported,
                    error_code::UNSUPPORTED_IMAGE_FORMAT,
                )
                .with_detail(blob.mime.clone()),
                prefetch,
            }];
        }
        let lookup = (request.session.clone(), blob.id.clone());
        self.pending
            .entry(lookup.clone())
            .or_default()
            .push((request.clone(), prefetch));
        match self.blobs.fetch(shell, &request.session, blob) {
            Ok(BlobProgress::Ready {
                session,
                blob,
                bytes,
            }) => self.submit_pending(&session, &blob, bytes),
            Ok(BlobProgress::Command(command)) => vec![MediaEvent::Command(command)],
            Ok(BlobProgress::Pending) => Vec::new(),
            Err(failure) => self.fail_pending(&lookup, failure),
        }
    }

    /// Text-sourced media (math, Mermaid, host SVG) skips blob transfer and goes
    /// straight to the worker queue.
    fn submit_text_request(&mut self, request: MediaRequest, prefetch: bool) -> Vec<MediaEvent> {
        let session = request.session.clone();
        let key = request.key;
        if !matches!(
            request.kind,
            MediaKind::InlineMath
                | MediaKind::BlockMath { .. }
                | MediaKind::Mermaid { .. }
                | MediaKind::Svg
        ) {
            return vec![MediaEvent::Failed {
                session,
                key,
                error: MediaError::new(
                    MediaErrorKind::Unsupported,
                    error_code::TEXT_SOURCE_UNSUPPORTED,
                ),
                prefetch,
            }];
        }
        let submitted = if prefetch {
            self.service.submit_prefetch(request, Arc::new(Vec::new()))
        } else {
            self.service.submit(request, Arc::new(Vec::new()))
        };
        match submitted {
            Ok(None) => Vec::new(),
            Ok(Some(old)) => vec![MediaEvent::Dropped { key: old }],
            Err(error) => vec![MediaEvent::Failed {
                session,
                key,
                error,
                prefetch,
            }],
        }
    }

    pub fn on_chunk(&mut self, shell: &mut Shell, chunk: tui_model::BlobChunk) -> Vec<MediaEvent> {
        let lookup = (chunk.session.clone(), chunk.blob.clone());
        match self.blobs.on_chunk(shell, chunk) {
            Ok(BlobProgress::Command(command)) => vec![MediaEvent::Command(command)],
            Ok(BlobProgress::Ready {
                session,
                blob,
                bytes,
            }) => self.submit_pending(&session, &blob, bytes),
            Ok(BlobProgress::Pending) => Vec::new(),
            Err(failure) => self.fail_pending(&lookup, failure),
        }
    }

    pub fn command_failed(&mut self, command: CommandId) -> Vec<MediaEvent> {
        match self.blobs.fail_command(command) {
            BlobFailure::Context(context) => {
                let lookup = (context.session.clone(), context.blob.id.clone());
                self.fail_pending(&lookup, BlobFailure::Context(context))
            }
            BlobFailure::None => Vec::new(),
        }
    }

    pub fn is_blob_command(&self, command: CommandId) -> bool {
        self.blobs.is_tracked(command)
    }

    pub fn blob_command_done(&mut self, command: CommandId) {
        self.blobs.forget_command(command);
    }

    pub fn try_result(&self) -> Option<MediaResult> {
        self.service.try_recv()
    }

    fn submit_pending(
        &mut self,
        session: &SessionId,
        blob: &BlobRef,
        bytes: Arc<Vec<u8>>,
    ) -> Vec<MediaEvent> {
        let lookup = (session.clone(), blob.id.clone());
        let requests = self.pending.remove(&lookup).unwrap_or_default();
        let mut events = Vec::new();
        for (request, prefetch) in requests {
            let key = request.key;
            let session = request.session.clone();
            let submitted = if prefetch {
                self.service.submit_prefetch(request, Arc::clone(&bytes))
            } else {
                self.service.submit(request, Arc::clone(&bytes))
            };
            match submitted {
                Ok(None) => {}
                Ok(Some(old)) => events.push(MediaEvent::Dropped { key: old }),
                Err(error) => events.push(MediaEvent::Failed {
                    session,
                    key,
                    error,
                    prefetch,
                }),
            }
        }
        events
    }

    fn fail_pending(
        &mut self,
        lookup: &(SessionId, String),
        failure: BlobFailure,
    ) -> Vec<MediaEvent> {
        let BlobFailure::Context(context) = failure else {
            return Vec::new();
        };
        let BlobFailureContext {
            session, message, ..
        } = *context;
        let requests = self.pending.remove(lookup).unwrap_or_default();
        requests
            .into_iter()
            .map(|(request, prefetch)| MediaEvent::Failed {
                session: session.clone(),
                key: request.key,
                error: MediaError::new(MediaErrorKind::Blob, error_code::IMAGE_READ)
                    .with_detail(message.clone()),
                prefetch,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const GRADIENT_PNG: &[u8] = include_bytes!("../../../mock-adapter/fixtures/gradient.png");

    fn request(key: u64, purpose: ImagePurpose) -> MediaRequest {
        MediaRequest::new(
            MediaKey(key),
            SessionId::new("s-1"),
            MediaKind::Image { purpose },
            MediaSource::Blob(BlobRef {
                id: "blob-gradient".to_owned(),
                mime: "image/png".to_owned(),
                size: GRADIENT_PNG.len() as u64,
                sha256: "a".repeat(64),
                name: Some("gradient.png".to_owned()),
            }),
            40,
            12,
            (1, 2),
            tui_media::MediaTheme::LIGHT,
        )
    }

    fn wait(service: &MediaService) -> MediaResult {
        // Mermaid 栅格在并行测试/调试构建下可能超过 2 秒；只放宽测试等待，不改生产超时
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = service.try_recv() {
                return result;
            }
            assert!(Instant::now() < deadline, "media worker timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn math_request(key: u64, raster: bool) -> MediaRequest {
        MediaRequest::new(
            MediaKey(key),
            SessionId::new("s-1"),
            MediaKind::BlockMath { raster },
            MediaSource::Text(Arc::from(r"\frac{a+b}{c}")),
            40,
            if raster { 6 } else { 12 },
            if raster { (8, 16) } else { (1, 2) },
            tui_media::MediaTheme::LIGHT,
        )
    }

    #[test]
    fn previews_of_one_blob_share_a_group_and_thumbnails_stay_separate() {
        let thumbnail = request(1, ImagePurpose::Thumbnail);
        let preview = request(
            2,
            ImagePurpose::Preview {
                zoom_percent: 100,
                pan_x_percent: 0,
                pan_y_percent: 0,
            },
        );
        let zoomed = request(
            3,
            ImagePurpose::Preview {
                zoom_percent: 200,
                pan_x_percent: 0,
                pan_y_percent: 0,
            },
        );
        assert_eq!(group_of(&thumbnail), group_of(&thumbnail.clone()));
        assert_ne!(group_of(&thumbnail), group_of(&preview));
        assert_eq!(
            group_of(&preview),
            group_of(&zoomed),
            "缩放的不同尺寸属于同一组，只保留最新"
        );
        assert_eq!(group_of(&preview), group_of(&preview.clone()));
    }

    #[test]
    fn worker_renders_math_text_and_raster() {
        let service = MediaService::new();
        service
            .submit(math_request(3, false), Arc::new(Vec::new()))
            .unwrap();
        service
            .submit(math_request(4, true), Arc::new(Vec::new()))
            .unwrap();

        let text = wait(&service);
        assert_eq!(text.key, MediaKey(3));
        let Artwork::Lines(lines) = text.artwork.unwrap().as_ref().clone() else {
            panic!("text math must produce lines");
        };
        let joined = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<String>();
        assert_eq!(joined, "(a+b)/c");

        let raster = wait(&service);
        assert_eq!(raster.key, MediaKey(4));
        let Artwork::Raster(surface) = raster.artwork.unwrap().as_ref().clone() else {
            panic!("raster math must produce a surface");
        };
        assert!(surface.width <= 40 * 8);
        assert!(surface.height <= 6 * 16);
    }

    #[test]
    fn prefetched_results_are_marked_and_foreground_ones_are_not() {
        let service = MediaService::new();
        service
            .submit_prefetch(math_request(11, false), Arc::new(Vec::new()))
            .unwrap();
        let prefetched = wait(&service);
        assert_eq!(prefetched.key, MediaKey(11));
        assert!(prefetched.prefetch, "预取结果要带标记，UI 才不会写热层");

        service
            .submit(math_request(12, false), Arc::new(Vec::new()))
            .unwrap();
        let foreground = wait(&service);
        assert_eq!(foreground.key, MediaKey(12));
        assert!(!foreground.prefetch);
    }

    #[test]
    fn worker_linearizes_inline_math_into_one_line() {
        let service = MediaService::new();
        service
            .submit(
                MediaRequest::new(
                    MediaKey(5),
                    SessionId::new("s-1"),
                    MediaKind::InlineMath,
                    MediaSource::Text(Arc::from(r"\frac{a+b}{c}")),
                    0,
                    0,
                    (1, 2),
                    tui_media::MediaTheme::LIGHT,
                ),
                Arc::new(Vec::new()),
            )
            .unwrap();

        let result = wait(&service);
        assert_eq!(result.key, MediaKey(5));
        let Artwork::Lines(lines) = result.artwork.unwrap().as_ref().clone() else {
            panic!("inline math must produce text");
        };
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "(a+b)/c");
    }

    fn mermaid_request(key: u64, raster: bool) -> MediaRequest {
        MediaRequest::new(
            MediaKey(key),
            SessionId::new("s-1"),
            MediaKind::Mermaid { raster },
            MediaSource::Text(Arc::from("flowchart LR\n  A[Start] --> B[End]")),
            40,
            52,
            if raster { (8, 16) } else { (1, 2) },
            tui_media::MediaTheme::LIGHT,
        )
    }

    #[test]
    fn worker_rasters_a_host_svg() {
        let service = MediaService::new();
        service
            .submit(
                MediaRequest::new(
                    MediaKey(8),
                    SessionId::new("s-1"),
                    MediaKind::Svg,
                    MediaSource::Text(Arc::from(
                        r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect width="100" height="50" fill="#00ff00"/></svg>"##,
                    )),
                    40,
                    5,
                    (8, 16),
                    tui_media::MediaTheme::LIGHT,
                ),
                Arc::new(Vec::new()),
            )
            .unwrap();

        let result = wait(&service);
        assert_eq!(result.key, MediaKey(8));
        assert_eq!(result.cells, (13, 4));
        let Artwork::Raster(surface) = result.artwork.unwrap().as_ref().clone() else {
            panic!("host svg must produce a surface");
        };
        assert_eq!((surface.width, surface.height), (100, 50));
    }

    #[test]
    fn a_host_svg_with_an_external_reference_fails_without_a_fallback() {
        let service = MediaService::new();
        service
            .submit(
                MediaRequest::new(
                    MediaKey(9),
                    SessionId::new("s-1"),
                    MediaKind::Svg,
                    MediaSource::Text(Arc::from(
                        r##"<svg xmlns="http://www.w3.org/2000/svg"><image href="x.png"/></svg>"##,
                    )),
                    40,
                    5,
                    (8, 16),
                    tui_media::MediaTheme::LIGHT,
                ),
                Arc::new(Vec::new()),
            )
            .unwrap();

        let result = wait(&service);
        let error = result.artwork.unwrap_err();
        assert_eq!(error.code, error_code::SVG_REJECTED);
    }

    #[test]
    fn worker_renders_mermaid_text_and_raster() {
        let service = MediaService::new();
        service
            .submit(mermaid_request(6, false), Arc::new(Vec::new()))
            .unwrap();
        service
            .submit(mermaid_request(7, true), Arc::new(Vec::new()))
            .unwrap();

        let text = wait(&service);
        assert_eq!(text.key, MediaKey(6));
        let Artwork::Lines(lines) = text.artwork.unwrap().as_ref().clone() else {
            panic!("mermaid text must produce lines");
        };
        let joined = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("Start"), "{joined}");
        assert!(joined.contains("End"), "{joined}");

        let raster = wait(&service);
        assert_eq!(raster.key, MediaKey(7));
        let Artwork::Raster(surface) = raster.artwork.unwrap().as_ref().clone() else {
            panic!("mermaid raster must produce a surface");
        };
        assert!(surface.width <= 40 * 8);
        assert!(surface.height <= 52 * 16);
    }

    #[test]
    fn worker_renders_thumbnail_and_preview() {
        let service = MediaService::new();
        service
            .submit(
                request(1, ImagePurpose::Thumbnail),
                Arc::new(GRADIENT_PNG.to_vec()),
            )
            .unwrap();
        service
            .submit(
                request(
                    2,
                    ImagePurpose::Preview {
                        zoom_percent: 200,
                        pan_x_percent: 0,
                        pan_y_percent: 0,
                    },
                ),
                Arc::new(GRADIENT_PNG.to_vec()),
            )
            .unwrap();

        for (key, max_width) in [(MediaKey(1), 40), (MediaKey(2), 40)] {
            let result = wait(&service);
            assert_eq!(result.key, key);
            match result.artwork.unwrap().as_ref() {
                Artwork::Image(image) => {
                    assert!(image.surface.width <= max_width);
                    assert!(image.surface.height <= 24);
                }
                Artwork::Raster(_) | Artwork::Lines(_) => {
                    panic!("expected a resolved image")
                }
            }
        }
    }
}
