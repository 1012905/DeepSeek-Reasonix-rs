//! Graphics-protocol emission: Sixel payloads plus placement bookkeeping.
//!
//! Text and the cursor stay owned by ratatui; this layer runs after the text
//! diff and before the cursor is parked. Encoding runs on worker threads: a
//! frame only looks up payloads that are already encoded, so a slow encode
//! never blocks drawing. Placements are only re-sent when the payload, visible
//! rectangle or source crop changes, so streaming text does not retouch images
//! that did not move. Sixel pixels live in the text grid, so any canvas cells
//! written under a placement repaint it from the cached payload; otherwise
//! erasing an overlay text (for example the loading label) punches a hole into
//! the image.
//!
//! 编码结果按 `(像素来源, 裁剪, 质量档, 预算档)` 缓存，失败同样落缓存；否则
//! 超预算的图会每帧重编一次，CPU 会一直挂在高位

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use image::imageops::FilterType;

use crate::sixel::{indexed_sixel, mono_indexed, two_tone_sixel};
use tui_core::{
    Canvas, Color, EncodeLimits, Frame, ImageClass, ImageEncodeError, ImageEncodePolicy,
    ImagePayload, ImageProtocol, ImageQuality, ImageSurface, PixelRect, Rect, Style,
    TERMINAL_ENCODE_BYTES,
};
use tui_work::{Pool, Shutdown, Submit};

/// 图标与照片的色板阶梯，按质量档从头取
const ICON_COLORS: &[u16] = &[128, 64, 32];
const PHOTO_COLORS: &[u16] = &[256, 128, 64, 32];
const MONO_COLORS: &[u16] = &[2];
/// 同时在排队的 placement 组上限；同一 placement 的新载荷会顶掉旧载荷
const ENCODE_GROUPS: usize = 64;
/// 失败条目上限；超过后按入队顺序丢弃最旧的，允许重新尝试
const FAILED_CACHE: usize = 64;
/// 关闭时最多等一个载荷编完；退出路径不拿编码拖住进程
const SHUTDOWN_WAIT: Duration = Duration::from_millis(500);

/// 帧内可见的编码结果。`id` 是载荷标识（`media:<key>` 形态），图标等其它
/// 图像由调用方忽略
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageEvent {
    Ready { id: String },
    Failed { id: String, error: ImageEncodeError },
}

pub(crate) struct ImageLayer {
    protocol: ImageProtocol,
    cell_px: (u16, u16),
    policy: ImageEncodePolicy,
    placed: Vec<Placed>,
    /// 上一帧的画布尺寸。窗口变化时终端会重排内容并丢掉 graphics placement，
    /// 本地记录不能当成还在
    canvas: Option<(u16, u16)>,
    cache: HashMap<EncodeKey, Payload>,
    order: VecDeque<EncodeKey>,
    /// 已提交、还没结果的编码键；同一份像素不重复投递
    queued: HashSet<EncodeKey>,
    failed: HashMap<EncodeKey, Failed>,
    failed_order: VecDeque<EncodeKey>,
    /// 已编码载荷与保留像素的总字节数
    bytes: usize,
    pool: Pool<String, EncodeKey, Job>,
    done: Receiver<Done>,
    /// 清屏或换协议后旧结果作废
    generation: u64,
    events: Vec<ImageEvent>,
    reported: HashSet<String>,
    stats: ImageStats,
}

/// 滚动跟随的观测量：每帧新发射字节与运行时编码耗时
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageStats {
    /// 已发射的帧数
    pub frames: u64,
    /// 最近一帧新发射的载荷字节
    pub last_frame_bytes: usize,
    /// 编码次数
    pub encodes: u64,
    /// 编码累计耗时（微秒）
    pub encode_micros: u64,
}

/// 编码缓存键：同一份像素在不同裁剪、质量档与预算档下是不同载荷
///
/// 像素身份取放置的载荷标识（`media:<key>` 一类），不是 `Arc` 地址：成品被
/// 重新装箱（行重建、溢出层回填）后指针会变而内容没变，按地址比会强制重编
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct EncodeKey {
    identity: Arc<str>,
    crop: PixelRect,
    quality: ImageQuality,
    class: ImageClass,
    preencoded: bool,
}

/// 编码成品：Sixel 载荷与它覆盖的像素；降采样后两者都比原图小
struct Payload {
    surface: Arc<ImageSurface>,
    sixel: String,
}

/// 负缓存条目：载荷标识就是内容身份，同一份内容失败一次就够
struct Failed {
    error: ImageEncodeError,
}

impl Payload {
    fn byte_len(&self) -> usize {
        self.sixel.len().saturating_add(self.surface.byte_len())
    }
}

struct Job {
    generation: u64,
    key: EncodeKey,
    surface: Arc<ImageSurface>,
    crop: PixelRect,
    quality: ImageQuality,
    limits: EncodeLimits,
    encoded: Option<Arc<str>>,
}

struct Done {
    generation: u64,
    key: EncodeKey,
    payload: Result<Payload, ImageEncodeError>,
    micros: u64,
}

#[derive(Clone, Debug)]
struct Placed {
    id: String,
    /// 载荷标识（内容身份）；同一份内容重新装箱后仍然相等
    identity: Arc<str>,
    /// 发射时的预算档；档位变化必须重新编码与发射
    class: ImageClass,
    /// 实际占用的格矩形；擦除旧图时按它重画
    rect: Rect,
    /// 帧里给出的可见矩形与源矩形；判定是否重发只比这两项，
    /// 与载荷是否降采样无关
    target: Rect,
    source: PixelRect,
    /// 发射时矩形下的画布指纹：Sixel 的文字写入会擦掉图像像素，
    /// 指纹变化时要用缓存载荷重画
    stamp: u64,
}

struct Target {
    /// 稳定 placement 身份：同一张图换载荷时保持不变
    placement: String,
    /// 载荷标识：既是编码缓存的内容身份，也是结果回报的 id
    identity: Arc<str>,
    data: Arc<ImagePayload>,
    class: ImageClass,
    rect: Rect,
    source: PixelRect,
    z: u16,
}

enum Step {
    Keep(Placed),
    Fresh(Target),
}

impl ImageLayer {
    pub(crate) fn with_policy(
        protocol: ImageProtocol,
        cell_px: (u16, u16),
        policy: ImageEncodePolicy,
    ) -> Self {
        let (done_tx, done) = mpsc::channel::<Done>();
        let pool = Pool::new(
            "tui-encode",
            encode_threads(),
            ENCODE_GROUPS,
            Shutdown::Wait(SHUTDOWN_WAIT),
            |key, job| {
                let started = std::time::Instant::now();
                let payload = encode_sixel(&job);
                Done {
                    generation: job.generation,
                    key,
                    payload,
                    micros: u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
                }
            },
            done_tx,
        );
        Self {
            protocol,
            cell_px,
            policy,
            placed: Vec::new(),
            canvas: None,
            cache: HashMap::new(),
            order: VecDeque::new(),
            queued: HashSet::new(),
            failed: HashMap::new(),
            failed_order: VecDeque::new(),
            bytes: 0,
            pool,
            done,
            generation: 0,
            events: Vec::new(),
            reported: HashSet::new(),
            stats: ImageStats::default(),
        }
    }

    pub(crate) const fn stats(&self) -> ImageStats {
        self.stats
    }

    pub(crate) const fn protocol(&self) -> ImageProtocol {
        self.protocol
    }

    pub(crate) const fn cell_px(&self) -> (u16, u16) {
        self.cell_px
    }

    /// 编码结果落地：返回是否有新结果
    pub(crate) fn poll(&mut self) -> bool {
        self.drain()
    }

    pub(crate) fn take_events(&mut self) -> Vec<ImageEvent> {
        std::mem::take(&mut self.events)
    }

    /// Emits the frame's images and removes placements that left the frame.
    pub(crate) fn present(&mut self, out: &mut String, canvas: &Canvas, frame: Option<&Frame>) {
        if !self.protocol.is_graphics() {
            return;
        }
        self.drain();
        // 画布尺寸变了说明终端刚重排过，终端侧的 placement 已经不在原位。
        // 不发删除序列（那里已经没图了），只丢掉本地记录，让这一帧全部按新位置重发，
        // 否则矩形没变时会走 Keep 分支，图就一直空着直到用户滚动
        let area = (canvas.width(), canvas.height());
        if self.canvas != Some(area) {
            self.canvas = Some(area);
            self.placed.clear();
        }
        self.stats.frames = self.stats.frames.saturating_add(1);
        self.stats.last_frame_bytes = 0;
        let Some(frame) = frame else {
            self.erase_all(out, canvas);
            return;
        };
        // Sixel 的像素铺在文字网格里，placement 下的文字一变就得重发
        let mut targets = Vec::new();
        for placement in frame.images() {
            let Some(payload) = placement.payload.as_deref() else {
                continue;
            };
            let Some(data) = frame.image_payload(payload) else {
                continue;
            };
            let rect = placement.visible;
            if rect.is_empty() || placement.source.is_empty() {
                continue;
            }
            // 载荷可以比目标格盒小（降采样），但不能比它大：那说明上层把图
            // 挤进了更小的盒子，直接发射会拉伸或溢出
            let extent = self.cell_extent(&data.surface);
            if extent.0 > placement.rect.width || extent.1 > placement.rect.height {
                continue;
            }
            let covered = frame
                .hits()
                .blockers()
                .any(|blocker| blocker.z > placement.z && !blocker.rect.intersect(rect).is_empty());
            if covered {
                continue;
            }
            targets.push(Target {
                placement: placement.id.clone(),
                identity: Arc::from(
                    placement
                        .payload
                        .as_deref()
                        .unwrap_or(placement.id.as_str()),
                ),
                data: Arc::clone(data),
                class: data.class,
                rect,
                source: placement.source,
                z: placement.z,
            });
        }
        targets.sort_by_key(|target| target.z);

        let mut old = std::mem::take(&mut self.placed);
        let mut steps = Vec::with_capacity(targets.len());
        let mut stale = Vec::new();
        for target in targets {
            if let Some(index) = old.iter().position(|placed| {
                placed.id == target.placement
                    && placed.identity == target.identity
                    && placed.class == target.class
                    && placed.target == target.rect
                    && placed.source == target.source
                    && placed.stamp == cell_stamp(canvas, placed.rect)
            }) {
                steps.push(Step::Keep(old.remove(index)));
                continue;
            }
            if let Some(index) = old.iter().position(|placed| placed.id == target.placement) {
                stale.push(old.remove(index));
            }
            steps.push(Step::Fresh(target));
        }
        stale.extend(old);
        for placed in &stale {
            self.erase(out, canvas, placed);
        }
        let mut frame_bytes = 0usize;
        for step in steps {
            match step {
                Step::Keep(placed) => self.placed.push(placed),
                Step::Fresh(target) => {
                    if let Some(mut placed) = self.emit(out, &target, &mut frame_bytes) {
                        placed.stamp = cell_stamp(canvas, placed.rect);
                        self.placed.push(placed);
                    }
                }
            }
        }
        self.trim();
    }

    /// Removes every placement but keeps transmitted payloads; used when a
    /// frame is painted without image metadata.
    fn erase_all(&mut self, out: &mut String, canvas: &Canvas) {
        let placed = std::mem::take(&mut self.placed);
        for placed in &placed {
            self.erase(out, canvas, placed);
        }
    }

    /// Drops all placements and terminal-side payloads. Called when the
    /// alternate screen is left, so nothing outlives this process.
    pub(crate) fn clear_all(&mut self, out: &mut String, canvas: Option<&Canvas>) {
        if !self.protocol.is_graphics() {
            return;
        }
        if let Some(canvas) = canvas {
            for placed in &self.placed {
                repaint(out, canvas, placed.rect);
            }
        }
        self.placed.clear();
        self.canvas = None;
        self.cache.clear();
        self.order.clear();
        self.queued.clear();
        self.pool.clear();
        self.failed.clear();
        self.failed_order.clear();
        self.bytes = 0;
        self.events.clear();
        self.reported.clear();
        // 旧任务的结果直接丢弃，免得清屏后又被晚到的载荷点亮
        self.generation = self.generation.wrapping_add(1);
    }

    fn erase(&mut self, out: &mut String, canvas: &Canvas, placed: &Placed) {
        repaint(out, canvas, placed.rect);
    }

    fn emit(
        &mut self,
        out: &mut String,
        target: &Target,
        frame_bytes: &mut usize,
    ) -> Option<Placed> {
        let limits = self.policy.limits(target.class);
        let (crop, preencoded) = self.plan(target, limits);
        let key = EncodeKey {
            identity: Arc::clone(&target.identity),
            crop,
            quality: target.data.quality,
            class: target.class,
            preencoded,
        };
        let Some(entry_bytes) = self.cache.get(&key).map(|payload| payload.sixel.len()) else {
            if let Some(error) = self.failed_error(&key) {
                self.report_failed(&target.identity, error);
            } else {
                self.request(target, key, crop, limits);
            }
            return None;
        };
        // 帧预算按本帧新发射的载荷计；放不下的图留到下一帧再试
        if frame_bytes.saturating_add(entry_bytes) > self.policy.frame_budget {
            return None;
        }
        *frame_bytes = frame_bytes.saturating_add(entry_bytes);
        self.stats.last_frame_bytes = self.stats.last_frame_bytes.saturating_add(entry_bytes);
        let rect = {
            let payload = self.cache.get(&key)?;
            let (cols, rows) = self.cell_extent(&payload.surface);
            // Sixel 按像素原样落格，降采样后只能占更小的格盒
            Rect::new(
                target.rect.x,
                target.rect.y,
                target.rect.width.min(cols),
                target.rect.height.min(rows),
            )
        };
        {
            let payload = self.cache.get(&key)?;
            cup(out, rect.x, rect.y);
            out.push_str(&payload.sixel);
        }
        self.touch(key);
        self.report_ready(&target.identity);
        Some(Placed {
            id: target.placement.clone(),
            identity: Arc::clone(&target.identity),
            class: target.class,
            rect,
            target: target.rect,
            source: target.source,
            stamp: 0,
        })
    }

    /// 本次放置要编码哪块像素：预编码覆盖整图且不超预算时直接复用，否则只编码可见条带
    fn plan(&self, target: &Target, limits: EncodeLimits) -> (PixelRect, bool) {
        let surface = &target.data.surface;
        let encoded = target
            .data
            .encoded
            .as_ref()
            .filter(|encoded| encoded.len() <= limits.payload_limit);
        if target.source.covers(surface) && encoded.is_some() {
            (PixelRect::full(surface), true)
        } else {
            (target.source, false)
        }
    }

    fn request(&mut self, target: &Target, key: EncodeKey, crop: PixelRect, limits: EncodeLimits) {
        if self.cache.contains_key(&key)
            || self.failed_error(&key).is_some()
            || !self.queued.insert(key.clone())
        {
            return;
        }
        let job = Job {
            generation: self.generation,
            key: key.clone(),
            surface: Arc::clone(&target.data.surface),
            crop,
            quality: target.data.quality,
            limits,
            encoded: target.data.encoded.clone(),
        };
        // 同一 placement 的新载荷顶掉旧载荷：旧键从在途集合里撤掉
        match self.pool.submit(target.placement.clone(), key.clone(), job) {
            Submit::Queued => {}
            Submit::Replaced(old_key, old_job) => {
                self.queued.remove(&old_key);
                drop(old_job);
            }
            // 组数已满：不登记在途，下一帧重新投递
            Submit::Rejected => {
                self.queued.remove(&key);
            }
        }
    }

    /// 把 worker 的结果搬进缓存；返回是否有新结果
    fn drain(&mut self) -> bool {
        let mut arrived = false;
        while let Ok(done) = self.done.try_recv() {
            self.queued.remove(&done.key);
            if done.generation != self.generation {
                continue;
            }
            self.stats.encodes = self.stats.encodes.saturating_add(1);
            self.stats.encode_micros = self.stats.encode_micros.saturating_add(done.micros);
            match done.payload {
                Ok(payload) => {
                    self.bytes = self.bytes.saturating_add(payload.byte_len());
                    self.failed.remove(&done.key);
                    self.order.push_back(done.key.clone());
                    self.cache.insert(done.key, payload);
                    arrived = true;
                }
                Err(error) => {
                    self.failed.insert(done.key.clone(), Failed { error });
                    self.failed_order.push_back(done.key);
                    while self.failed.len() > FAILED_CACHE {
                        let Some(old) = self.failed_order.pop_front() else {
                            break;
                        };
                        self.failed.remove(&old);
                    }
                    arrived = true;
                }
            }
        }
        if arrived {
            self.trim();
        }
        arrived
    }

    /// 负缓存命中：载荷标识即内容身份，同一份内容失败过就不再重试
    fn failed_error(&mut self, key: &EncodeKey) -> Option<ImageEncodeError> {
        self.failed.get(key).map(|failed| failed.error.clone())
    }

    fn report_ready(&mut self, id: &str) {
        if self.reported.insert(id.to_owned()) {
            self.events.push(ImageEvent::Ready { id: id.to_owned() });
        }
    }

    fn report_failed(&mut self, id: &str, error: ImageEncodeError) {
        let key = format!("failed:{id}");
        if self.reported.insert(key) {
            self.events.push(ImageEvent::Failed {
                id: id.to_owned(),
                error,
            });
        }
    }

    /// Cells the surface fills at the layer's pixel-per-cell ratio.
    fn cell_extent(&self, surface: &ImageSurface) -> (u16, u16) {
        let (cell_w, cell_h) = self.cell_px;
        (
            u16::try_from(surface.width.div_ceil(u32::from(cell_w)).max(1)).unwrap_or(u16::MAX),
            u16::try_from(surface.height.div_ceil(u32::from(cell_h)).max(1)).unwrap_or(u16::MAX),
        )
    }

    fn touch(&mut self, key: EncodeKey) {
        if let Some(index) = self.order.iter().position(|entry| *entry == key)
            && let Some(entry) = self.order.remove(index)
        {
            self.order.push_back(entry);
        }
    }

    /// Evicts least-recently used entries that no placement references,
    /// counting the encoded payload and the retained pixels.
    ///
    /// 活跃保护按内容身份算：同一份像素在别处重新装箱后，缓存条目仍然算在用
    fn trim(&mut self) {
        let active: HashSet<Arc<str>> = self
            .placed
            .iter()
            .map(|placed| Arc::clone(&placed.identity))
            .collect();
        while self.bytes > TERMINAL_ENCODE_BYTES {
            let Some(key) = self
                .order
                .iter()
                .find(|key| !active.contains(&key.identity))
                .cloned()
            else {
                break;
            };
            let Some(payload) = self.cache.remove(&key) else {
                break;
            };
            if let Some(index) = self.order.iter().position(|entry| *entry == key) {
                self.order.remove(index);
            }
            self.bytes = self.bytes.saturating_sub(payload.byte_len());
        }
    }
}

/// 编码线程数：4 核起分 2 路，给 UI、输入与适配器留出核
fn encode_threads() -> usize {
    match std::thread::available_parallelism() {
        Ok(cores) if cores.get() >= 4 => 2,
        _ => 1,
    }
}

/// 纯 10% 步进到达 floor 需要的尝试次数；floor 越高尝试越少
fn max_scale_steps(floor: f64) -> usize {
    if floor >= 1.0 {
        return 1;
    }
    let steps = (floor.ln() / 0.9_f64.ln()).ceil();
    (steps as usize).saturating_add(1).clamp(1, 16)
}

/// 编码一份 Sixel 载荷。每个尺度先走色板阶梯，仍超预算再降采样
fn encode_sixel(job: &Job) -> Result<Payload, ImageEncodeError> {
    let limit = job.limits.payload_limit.max(1);
    if job.key.preencoded
        && let Some(encoded) = &job.encoded
        && job.crop.covers(&job.surface)
        && encoded.len() <= limit
    {
        return Ok(Payload {
            surface: Arc::clone(&job.surface),
            sixel: encoded.to_string(),
        });
    }
    let (width, height, rgba) = crop_rgba(&job.surface, job.crop)
        .ok_or_else(|| ImageEncodeError::Encoder("empty crop".to_owned()))?;
    let mut scale = 1.0f64;
    let floor = min_scale(job.limits);
    let mut smallest = usize::MAX;
    for _ in 0..max_scale_steps(floor) {
        let (target_w, target_h, pixels) = resize_rgba(&rgba, width, height, scale);
        match sixel_within(&pixels, target_w, target_h, job.quality, limit) {
            Ok(sixel) => {
                return Ok(Payload {
                    surface: Arc::new(ImageSurface {
                        width: target_w,
                        height: target_h,
                        rgba: pixels,
                    }),
                    sixel,
                });
            }
            Err(bytes) => {
                smallest = smallest.min(bytes);
                if scale <= floor {
                    break;
                }
                scale = next_scale(scale, bytes, limit, floor);
            }
        }
    }
    Err(ImageEncodeError::TooLarge {
        bytes: smallest,
        limit,
    })
}

/// 按目标体积开方缩放下一步；每步至少缩 10%，且不越过下限
fn next_scale(scale: f64, bytes: usize, limit: usize, floor: f64) -> f64 {
    let ratio = (limit as f64 / bytes.max(1) as f64).sqrt();
    (scale * ratio.min(0.9)).max(floor)
}

fn min_scale(limits: EncodeLimits) -> f64 {
    f64::from(limits.min_scale_percent.clamp(1, 100)) / 100.0
}

fn resize_rgba(rgba: &[u8], width: u32, height: u32, scale: f64) -> (u32, u32, Vec<u8>) {
    if scale >= 1.0 || width == 0 || height == 0 {
        return (width, height, rgba.to_vec());
    }
    let target_w = ((f64::from(width) * scale).round() as u32).max(1);
    let target_h = ((f64::from(height) * scale).round() as u32).max(1);
    let Some(buffer) = image::RgbaImage::from_raw(width, height, rgba.to_vec()) else {
        return (width, height, rgba.to_vec());
    };
    let resized = image::imageops::resize(&buffer, target_w, target_h, FilterType::Triangle);
    (target_w, target_h, resized.into_raw())
}

/// 按质量档的色板阶梯编码；输出字节与上一档相同说明已经到底，不再往下试
fn sixel_within(
    rgba: &[u8],
    width: u32,
    height: u32,
    quality: ImageQuality,
    limit: usize,
) -> Result<String, usize> {
    if quality == ImageQuality::Mono
        && let Some(sixel) = two_tone_sixel(rgba, width, height)
            .or_else(|| mono_indexed(rgba, width, height).map(|indexed| indexed_sixel(&indexed)))
    {
        let bytes = sixel.len();
        return if bytes <= limit {
            Ok(sixel)
        } else {
            Err(bytes)
        };
    }
    let diffusion = match quality {
        ImageQuality::Icon | ImageQuality::Mono => 0.0,
        ImageQuality::Photo => 0.875,
    };
    let mut smallest = usize::MAX;
    let mut previous = None;
    for &max_colors in palette_ladder(quality) {
        let options = icy_sixel::EncodeOptions {
            max_colors,
            diffusion,
            quantize_method: icy_sixel::QuantizeMethod::Wu,
        };
        let Ok(sixel) = icy_sixel::sixel_encode(rgba, width as usize, height as usize, &options)
        else {
            continue;
        };
        let bytes = sixel.len();
        if bytes <= limit {
            return Ok(sixel);
        }
        if previous == Some(bytes) {
            break;
        }
        previous = Some(bytes);
        smallest = smallest.min(bytes);
    }
    Err(smallest)
}

/// 裁剪出可见条带
fn crop_rgba(surface: &ImageSurface, crop: PixelRect) -> Option<(u32, u32, Vec<u8>)> {
    let left = crop.x.min(surface.width);
    let top = crop.y.min(surface.height);
    let width = crop.width.min(surface.width.saturating_sub(left));
    let height = crop.height.min(surface.height.saturating_sub(top));
    if width == 0 || height == 0 {
        return None;
    }
    let row_bytes = usize::try_from(width * 4).ok()?;
    let mut rgba = Vec::with_capacity(row_bytes * usize::try_from(height).ok()?);
    for row in 0..height {
        let start = usize::try_from((top + row) * surface.width + left)
            .ok()?
            .checked_mul(4)?;
        let end = start.checked_add(row_bytes)?;
        rgba.extend_from_slice(surface.rgba.get(start..end)?);
    }
    Some((width, height, rgba))
}

const fn palette_ladder(quality: ImageQuality) -> &'static [u16] {
    match quality {
        ImageQuality::Icon => ICON_COLORS,
        ImageQuality::Photo => PHOTO_COLORS,
        ImageQuality::Mono => MONO_COLORS,
    }
}

fn cup(out: &mut String, x: u16, y: u16) {
    let _ = write!(out, "\x1b[{};{}H", y.saturating_add(1), x.saturating_add(1));
}

/// 画布格内容指纹：字形、样式与宽字续格都算，文字 overlay 的增删都会改变它
fn cell_stamp(canvas: &Canvas, rect: Rect) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            match canvas.get(x, y) {
                Some(cell) => {
                    cell.symbol.hash(&mut hasher);
                    cell.style.hash(&mut hasher);
                    cell.continuation.hash(&mut hasher);
                }
                None => u8::MAX.hash(&mut hasher),
            }
        }
    }
    hasher.finish()
}

/// Rewrites the cells under a removed Sixel image. The text diff already
/// ran, so the canvas holds the current glyphs; writing spaces would erase
/// content that scrolled into the rectangle.
fn repaint(out: &mut String, canvas: &Canvas, rect: Rect) {
    let rect = rect.intersect(canvas.rect());
    if rect.is_empty() {
        return;
    }
    for y in rect.y..rect.bottom() {
        cup(out, rect.x, y);
        let mut active = None;
        for x in rect.x..rect.right() {
            let Some(cell) = canvas.get(x, y) else {
                continue;
            };
            if cell.continuation {
                continue;
            }
            if active != Some(cell.style) {
                write_sgr(out, cell.style);
                active = Some(cell.style);
            }
            if cell.symbol.is_empty() {
                out.push(' ');
            } else {
                out.push_str(&cell.symbol);
            }
        }
    }
    out.push_str("\x1b[0m");
}

fn write_sgr(out: &mut String, style: Style) {
    out.push_str("\x1b[0m");
    if let Some(fg) = style.fg.and_then(|color| color_code(color, false)) {
        out.push_str(&fg);
    }
    if let Some(bg) = style.bg.and_then(|color| color_code(color, true)) {
        out.push_str(&bg);
    }
    for (enabled, code) in [
        (style.bold, "1"),
        (style.dim, "2"),
        (style.italic, "3"),
        (style.underline, "4"),
        (style.reverse, "7"),
    ] {
        if enabled {
            let _ = write!(out, "\x1b[{code}m");
        }
    }
    if let Some(code) = style.underline_color.and_then(underline_color_code) {
        out.push_str(&code);
    }
}

/// 下划线颜色用冒号子参数：`58:5:n` 与 `58:2::r:g:b`，
/// 分号写法在不认 58 的终端里会被拆成普通参数（`2` 就是变暗）
fn underline_color_code(color: Color) -> Option<String> {
    let index = match color {
        Color::Reset => return None,
        Color::Black => 0,
        Color::Red => 1,
        Color::Green => 2,
        Color::Yellow => 3,
        Color::Blue => 4,
        Color::Magenta => 5,
        Color::Cyan => 6,
        Color::White => 7,
        Color::DarkGray => 8,
        Color::Ansi(index) => return Some(format!("\x1b[58:5:{index}m")),
        Color::Rgb(r, g, b) => return Some(format!("\x1b[58:2::{r}:{g}:{b}m")),
    };
    Some(format!("\x1b[58:5:{index}m"))
}

fn color_code(color: Color, background: bool) -> Option<String> {
    let base = if background { 40 } else { 30 };
    let value = match color {
        Color::Reset => return None,
        Color::Black => base,
        Color::Red => base + 1,
        Color::Green => base + 2,
        Color::Yellow => base + 3,
        Color::Blue => base + 4,
        Color::Magenta => base + 5,
        Color::Cyan => base + 6,
        Color::White => base + 7,
        Color::DarkGray => base + 60,
        Color::Ansi(index) => {
            return Some(format!(
                "\x1b[{};5;{index}m",
                if background { 48 } else { 38 }
            ));
        }
        Color::Rgb(r, g, b) => {
            return Some(format!(
                "\x1b[{};2;{r};{g};{b}m",
                if background { 48 } else { 38 }
            ));
        }
    };
    Some(format!("\x1b[{value}m"))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use tui_core::{Align, Color, Painter, Size, TextCache, TextNode, WrapMode};
    use tui_render::{CustomPaint, ImageNode, Layer, LayersNode, Node, Renderer};

    use super::*;

    fn surface(width: u32, height: u32) -> Arc<ImageSurface> {
        Arc::new(ImageSurface {
            width,
            height,
            rgba: vec![255; (width * height * 4) as usize],
        })
    }

    fn noisy(width: u32, height: u32) -> Arc<ImageSurface> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let wave = ((x * 13 + y * 7) % 97) as u8;
                rgba.extend_from_slice(&[
                    ((x * 255 / width.max(1)) as u8).saturating_add(wave / 3),
                    ((y * 255 / height.max(1)) as u8).saturating_add(wave / 5),
                    wave,
                    255,
                ]);
            }
        }
        Arc::new(ImageSurface {
            width,
            height,
            rgba,
        })
    }

    fn with_policy(protocol: ImageProtocol, policy: ImageEncodePolicy) -> ImageLayer {
        ImageLayer::with_policy(protocol, protocol.cell_px(), policy)
    }

    /// 三档取同一份 limits 的策略，用于只关心单档行为的用例
    fn policy_for(limits: EncodeLimits) -> ImageEncodePolicy {
        ImageEncodePolicy {
            frame_budget: 1024 * 1024,
            photo: limits,
            mermaid: limits,
            math: limits,
        }
    }

    /// 画一帧；编码未就绪时等 worker 落地后补画一次
    fn draw(layer: &mut ImageLayer, frame: &Frame) -> String {
        let mut out = String::new();
        layer.present(&mut out, frame.canvas(), Some(frame));
        if !layer.queued.is_empty() {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !layer.queued.is_empty() {
                assert!(Instant::now() < deadline, "encode worker timed out");
                std::thread::sleep(Duration::from_millis(1));
                layer.poll();
            }
            layer.poll();
            out.clear();
            layer.present(&mut out, frame.canvas(), Some(frame));
        }
        out
    }

    /// 按像素的自然格盒摆放，避免被「盒子太小」的守卫拦掉
    fn frame_box(pixels: &Arc<ImageSurface>, cell_px: (u16, u16)) -> Frame {
        frame_box_class(pixels, ImageClass::Photo, cell_px)
    }

    fn frame_box_class(
        pixels: &Arc<ImageSurface>,
        class: ImageClass,
        cell_px: (u16, u16),
    ) -> Frame {
        let cols = u16::try_from(pixels.width.div_ceil(u32::from(cell_px.0))).unwrap_or(1);
        let rows = u16::try_from(pixels.height.div_ceil(u32::from(cell_px.1))).unwrap_or(1);
        let mut tree = Node::Area {
            rect: Rect::new(0, 0, cols, rows),
            child: Box::new(Node::Image(ImageNode::pixels(
                "thumb",
                Arc::clone(pixels),
                None,
                ImageQuality::Photo,
                class,
                cols,
                rows,
            ))),
        };
        Renderer::new().render(cols.max(20), rows.max(10), &mut tree)
    }

    fn frame_at(pixels: &Arc<ImageSurface>, y: u16) -> Frame {
        let mut tree = Node::Area {
            rect: Rect::new(0, y, 1, 1),
            child: Box::new(Node::Image(ImageNode::surface(
                "thumb",
                Arc::clone(pixels),
                ImageClass::Photo,
                1,
                1,
            ))),
        };
        Renderer::new().render(20, 10, &mut tree)
    }

    /// 同一张图放在自定尺寸的画布上，用来比较「只改窗口大小」的前后两帧
    fn frame_in(width: u16, height: u16, pixels: &Arc<ImageSurface>) -> Frame {
        let mut tree = Node::Area {
            rect: Rect::new(0, 0, 1, 1),
            child: Box::new(Node::Image(ImageNode::surface(
                "thumb",
                Arc::clone(pixels),
                ImageClass::Photo,
                1,
                1,
            ))),
        };
        Renderer::new().render(width, height, &mut tree)
    }

    /// 图上压一行文字，模拟编码完成前居中的「加载中」文案
    struct TextOverImage {
        pixels: Arc<ImageSurface>,
        label: &'static str,
    }

    impl CustomPaint for TextOverImage {
        fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
            Size::new(max_width, max_height)
        }

        fn paint(&self, _rect: Rect, painter: &mut Painter<'_>) {
            painter.text(
                Rect::new(0, 0, 8, 1),
                self.label,
                Style::default(),
                WrapMode::NoWrap,
                Align::Left,
            );
            painter.image_data(
                "thumb",
                "thumb",
                ImagePayload {
                    surface: Arc::clone(&self.pixels),
                    encoded: None,
                    quality: ImageQuality::Photo,
                    class: ImageClass::Photo,
                },
                Rect::new(0, 0, 2, 2),
            );
        }
    }

    fn text_over_image(pixels: &Arc<ImageSurface>, label: &'static str) -> Frame {
        let mut tree = Node::Custom(Box::new(TextOverImage {
            pixels: Arc::clone(pixels),
            label,
        }));
        Renderer::new().render(20, 10, &mut tree)
    }

    #[test]
    fn text_changes_under_sixel_repaint_the_image() {
        let pixels = surface(8, 16);
        let mut layer = with_policy(ImageProtocol::Sixel, ImageEncodePolicy::DEFAULT);
        assert!(
            !draw(&mut layer, &text_over_image(&pixels, "loading")).is_empty(),
            "the first frame must emit"
        );
        assert!(
            draw(&mut layer, &text_over_image(&pixels, "loading")).is_empty(),
            "unchanged text must keep the placement"
        );
        assert!(
            !draw(&mut layer, &text_over_image(&pixels, "ready")).is_empty(),
            "text changes under the image must repaint it"
        );
    }

    #[test]
    fn a_reboxed_surface_reuses_the_encoded_payload() {
        // 行重建会重新装箱同一份像素：载荷标识不变，`Arc` 地址变了
        let first = noisy(8, 16);
        let mut layer = with_policy(ImageProtocol::Sixel, ImageEncodePolicy::DEFAULT);
        assert!(
            !draw(&mut layer, &text_over_image(&first, "loading")).is_empty(),
            "the first frame must emit"
        );
        let encodes = layer.stats().encodes;
        assert!(encodes >= 1, "the first frame must encode once");

        let reboxed = Arc::new(ImageSurface {
            width: first.width,
            height: first.height,
            rgba: first.rgba.clone(),
        });
        assert!(
            !Arc::ptr_eq(&first, &reboxed),
            "测试前提：这是一份新的像素装箱"
        );
        assert!(
            !draw(&mut layer, &text_over_image(&reboxed, "ready")).is_empty(),
            "the stamp changed, so the placement must be repainted"
        );
        assert_eq!(
            layer.stats().encodes,
            encodes,
            "同一个载荷标识必须走缓存，不能因为地址变了重编"
        );
    }

    #[test]
    fn a_canvas_resize_reemits_the_placement() {
        let pixels = surface(8, 16);
        let mut layer = with_policy(ImageProtocol::Sixel, ImageEncodePolicy::DEFAULT);
        let frame = frame_in(20, 10, &pixels);

        assert!(
            !draw(&mut layer, &frame).is_empty(),
            "the first frame transmits and places"
        );
        assert!(
            draw(&mut layer, &frame).is_empty(),
            "an unchanged frame keeps the placement"
        );

        // 只改窗口高度：矩形完全一样，但终端已经重排过，本地记录必须作废
        let resized = frame_in(20, 12, &pixels);
        assert!(
            !draw(&mut layer, &resized).is_empty(),
            "a resized canvas must place the image again"
        );
    }

    /// 把 2×2 格的图片整体上移，制造部分可见与源矩形裁剪
    struct Shifted {
        pixels: Arc<ImageSurface>,
        encoded: Option<Arc<str>>,
        quality: ImageQuality,
        translate: i32,
    }

    impl CustomPaint for Shifted {
        fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
            Size::new(max_width, max_height)
        }

        fn paint(&self, _rect: Rect, painter: &mut Painter<'_>) {
            painter.with_translate(self.translate, |painter| {
                painter.image_data(
                    "thumb",
                    "thumb",
                    ImagePayload {
                        surface: Arc::clone(&self.pixels),
                        encoded: self.encoded.clone(),
                        quality: self.quality,
                        class: ImageClass::Photo,
                    },
                    Rect::new(0, 0, 2, 2),
                );
            });
        }
    }

    fn shifted_frame(
        pixels: &Arc<ImageSurface>,
        encoded: Option<&str>,
        quality: ImageQuality,
        translate: i32,
    ) -> Frame {
        let mut tree = Node::Custom(Box::new(Shifted {
            pixels: Arc::clone(pixels),
            encoded: encoded.map(Arc::from),
            quality,
            translate,
        }));
        Renderer::new().render(20, 10, &mut tree)
    }

    #[test]
    fn sixel_repaints_the_old_rectangle_before_dropping_the_image() {
        let pixels = surface(4, 8);
        let mut canvas = Canvas::new(20, 10);
        canvas.put_str(0, 0, "text", Style::default());
        let mut layer = with_policy(ImageProtocol::Sixel, ImageEncodePolicy::DEFAULT);

        assert!(
            draw(&mut layer, &frame_at(&pixels, 0)).contains("\x1bP"),
            "the sixel payload must be emitted"
        );

        let mut out = String::new();
        layer.present(&mut out, &canvas, None);
        assert!(out.contains("\x1b[1;1H"), "{out}");
        assert!(out.contains('t'), "{out}");
        assert!(!out.contains("\x1bP"), "{out}");
    }

    #[test]
    fn smaller_target_boxes_are_skipped_instead_of_overflowing() {
        // The parent hands the image fewer cells than its natural footprint,
        // so emitting the full raster there would stretch or overflow.
        let pixels = surface(16, 32);
        let mut tree = Node::Area {
            rect: Rect::new(0, 0, 1, 1),
            child: Box::new(Node::Image(ImageNode::surface(
                "thumb",
                Arc::clone(&pixels),
                ImageClass::Photo,
                2,
                2,
            ))),
        };
        let frame = Renderer::new().render(20, 10, &mut tree);
        let mut layer = with_policy(ImageProtocol::Sixel, ImageEncodePolicy::DEFAULT);
        let out = draw(&mut layer, &frame);
        assert!(out.is_empty(), "emitted a clipped image: {out:?}");
        assert_eq!(layer.stats().encodes, 0, "skipped images must not encode");
    }

    #[test]
    fn opaque_layers_hide_images_below_them() {
        let pixels = surface(8, 16);
        let mut root = Node::Layers(LayersNode {
            layers: vec![
                Layer {
                    node: Node::Area {
                        rect: Rect::new(0, 0, 1, 1),
                        child: Box::new(Node::Image(ImageNode::surface(
                            "thumb",
                            pixels,
                            ImageClass::Photo,
                            1,
                            1,
                        ))),
                    },
                    opaque: None,
                },
                Layer {
                    node: Node::Text(TextNode::plain("overlay")),
                    opaque: Some(Rect::new(0, 0, 4, 2)),
                },
            ],
        });
        let frame = Renderer::new().render(20, 10, &mut root);
        let mut layer = with_policy(ImageProtocol::Sixel, ImageEncodePolicy::DEFAULT);
        let out = draw(&mut layer, &frame);
        assert!(out.is_empty(), "{out}");
        assert_eq!(layer.stats().encodes, 0, "covered images must not encode");
    }

    #[test]
    fn none_protocol_never_emits() {
        let pixels = surface(4, 8);
        let canvas = Canvas::new(20, 10);
        let mut layer = with_policy(ImageProtocol::None, ImageEncodePolicy::DEFAULT);
        let mut out = String::new();
        layer.present(&mut out, &canvas, Some(&frame_at(&pixels, 0)));
        assert!(out.is_empty(), "{out}");
    }

    #[test]
    fn partially_visible_sixel_encodes_the_visible_strip() {
        let pixels = surface(16, 32);
        let frame = shifted_frame(&pixels, None, ImageQuality::Photo, -1);
        assert_eq!(
            frame.images()[0].source,
            PixelRect {
                x: 0,
                y: 16,
                width: 16,
                height: 16
            }
        );

        let mut sixel = with_policy(ImageProtocol::Sixel, ImageEncodePolicy::DEFAULT);
        let out = draw(&mut sixel, &frame);
        assert!(
            out.contains("\x1bP9;1;0q\"1;1;16;16"),
            "sixel must encode only the visible strip: {out}"
        );
        assert!(!out.contains("\"1;1;16;32"), "{out}");
    }

    #[test]
    fn mono_sixel_takes_the_two_tone_path() {
        let mut rgba = Vec::new();
        for tone in [247, 43, 43, 247] {
            rgba.extend_from_slice(&[tone, tone, tone, 255]);
        }
        let sixel = sixel_within(&rgba, 2, 2, ImageQuality::Mono, 16 * 1024).expect("mono");
        assert!(sixel.contains("#0;2;97;97;97"), "{sixel:?}");
        assert!(sixel.contains("#1;2;17;17;17"), "{sixel:?}");
        let decoded = icy_sixel::SixelImage::decode(sixel.as_bytes()).expect("decode");
        assert_eq!(&decoded.pixels[..8], &[247, 247, 247, 255, 43, 43, 43, 255]);
    }

    #[test]
    fn sixel_reuses_preencoded_payload_only_when_uncropped() {
        let pixels = surface(16, 32);
        let marker = "\x1bPENCODED-ASSET";
        let mut layer = with_policy(ImageProtocol::Sixel, ImageEncodePolicy::DEFAULT);

        let out = draw(
            &mut layer,
            &shifted_frame(&pixels, Some(marker), ImageQuality::Icon, 0),
        );
        assert!(out.contains("ENCODED-ASSET"), "{out}");
        assert!(
            !out.contains("q\"1;1;"),
            "preencoded must not be re-encoded: {out}"
        );

        let cropped = draw(
            &mut layer,
            &shifted_frame(&pixels, Some(marker), ImageQuality::Icon, -1),
        );
        assert!(!cropped.contains("ENCODED-ASSET"), "{cropped}");
        assert!(
            cropped.contains("\x1bP9;1;0q\"1;1;16;16"),
            "a crop must fall back to runtime encoding: {cropped}"
        );
    }

    #[test]
    fn palette_ladders_shrink_toward_the_minimum() {
        assert_eq!(palette_ladder(ImageQuality::Icon), &[128, 64, 32][..]);
        assert_eq!(palette_ladder(ImageQuality::Photo), &[256, 128, 64, 32][..]);
        assert_eq!(palette_ladder(ImageQuality::Mono), &[2][..]);
    }

    /// 超预算且不允许降采样时，报错而不是无限重编
    #[test]
    fn over_budget_images_report_the_smallest_attempt() {
        let pixels = noisy(64, 64);
        let policy = policy_for(EncodeLimits {
            payload_limit: 1,
            min_scale_percent: 100,
        });
        let mut layer = with_policy(ImageProtocol::Sixel, policy);
        let frame = frame_box(&pixels, ImageProtocol::Sixel.cell_px());
        let out = draw(&mut layer, &frame);
        assert!(out.is_empty(), "{out}");
        let events = layer.take_events();
        assert!(
            events.iter().any(|event| matches!(
                event,
                ImageEvent::Failed { id, error: ImageEncodeError::TooLarge { .. } } if id == "thumb"
            )),
            "{events:?}"
        );
        assert_eq!(layer.stats().encodes, 1, "one attempt per job");
    }

    /// 失败也要落缓存：同一帧重画多次不能再编码，事件只报一次
    #[test]
    fn failed_encodes_are_cached_and_reported_once() {
        let pixels = noisy(64, 64);
        let policy = policy_for(EncodeLimits {
            payload_limit: 1,
            min_scale_percent: 100,
        });
        let mut layer = with_policy(ImageProtocol::Sixel, policy);
        let frame = frame_box(&pixels, ImageProtocol::Sixel.cell_px());

        let out = draw(&mut layer, &frame);
        assert!(out.is_empty(), "{out}");
        let encodes = layer.stats().encodes;

        for _ in 0..3 {
            let mut out = String::new();
            layer.present(&mut out, frame.canvas(), Some(&frame));
            assert!(out.is_empty(), "{out}");
        }
        assert_eq!(layer.stats().encodes, encodes, "失败后不得重新编码");
        let events = layer.take_events();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, ImageEvent::Failed { .. }))
                .count(),
            1,
            "失败只报一次: {events:?}"
        );
    }

    /// 色板阶梯先降到底，仍超预算再降采样，最终仍然出图
    #[test]
    fn oversized_payloads_downscale_before_falling_back() {
        let pixels = noisy(160, 160);
        let policy = policy_for(EncodeLimits {
            payload_limit: 8 * 1024,
            min_scale_percent: 25,
        });
        let mut layer = with_policy(ImageProtocol::Sixel, policy);
        let frame = frame_box(&pixels, ImageProtocol::Sixel.cell_px());

        let out = draw(&mut layer, &frame);
        assert!(out.contains("\x1bP"), "{out}");
        assert!(
            out.len() <= policy.photo.payload_limit + 64,
            "载荷必须落在上限内: {} bytes",
            out.len()
        );
        let widest = layer
            .cache
            .values()
            .map(|payload| payload.surface.width)
            .max()
            .unwrap_or(0);
        assert!(widest < 160 * 8, "降采样后像素必须变少: {widest}");
        assert!(layer.failed.is_empty(), "降采样后不应报错");
    }

    #[test]
    fn scrolling_reencodes_only_the_visible_strip_and_reuses_cached_crops() {
        struct Scrolled {
            pixels: Arc<ImageSurface>,
            offset: i32,
        }

        impl CustomPaint for Scrolled {
            fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
                Size::new(max_width, max_height)
            }

            fn paint(&self, _rect: Rect, painter: &mut Painter<'_>) {
                painter.with_clip(Rect::new(0, 0, 40, 10), |painter| {
                    painter.with_translate(-self.offset, |painter| {
                        painter.image_data(
                            "thumb",
                            "thumb",
                            ImagePayload {
                                surface: Arc::clone(&self.pixels),
                                encoded: None,
                                quality: ImageQuality::Photo,
                                class: ImageClass::Photo,
                            },
                            Rect::new(0, 2, 40, 12),
                        );
                    });
                });
            }
        }

        fn scroll_frame(pixels: &Arc<ImageSurface>, offset: i32) -> Frame {
            let mut tree = Node::Custom(Box::new(Scrolled {
                pixels: Arc::clone(pixels),
                offset,
            }));
            Renderer::new().render(40, 10, &mut tree)
        }

        // 40×12 格缩略图在 10 行视口里逐行滚动；像素盒与真实单元格一致
        let pixels = noisy(400, 240);
        let mut layer =
            ImageLayer::with_policy(ImageProtocol::Sixel, (10, 20), ImageEncodePolicy::DEFAULT);
        for offset in 0..=12 {
            let frame = scroll_frame(&pixels, offset);
            let out = draw(&mut layer, &frame);
            assert!(out.contains("\x1bP"), "offset {offset}: {out}");
            let stats = layer.stats();
            assert!(stats.last_frame_bytes > 0, "offset {offset}: no payload");
            assert!(stats.last_frame_bytes <= ImageEncodePolicy::DEFAULT.frame_budget);
        }
        let fresh_encodes = layer.stats().encodes;
        assert_eq!(fresh_encodes, 13, "each distinct crop encodes once");

        for offset in (0..=12).rev() {
            let frame = scroll_frame(&pixels, offset);
            let out = draw(&mut layer, &frame);
            if offset != 12 {
                assert!(out.contains("\x1bP"), "offset {offset}: cached strip");
            }
        }
        assert_eq!(
            layer.stats().encodes,
            fresh_encodes,
            "scrolling back must hit the crop cache"
        );
    }

    #[test]
    fn frame_budget_defers_the_last_image_to_the_next_frame() {
        struct Repeats {
            pixels: Arc<ImageSurface>,
            encoded: Arc<str>,
        }

        impl CustomPaint for Repeats {
            fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
                Size::new(max_width, max_height)
            }

            fn paint(&self, _rect: Rect, painter: &mut Painter<'_>) {
                for index in 0..6u16 {
                    painter.image_data(
                        format!("thumb:{index}"),
                        "thumb",
                        ImagePayload {
                            surface: Arc::clone(&self.pixels),
                            encoded: Some(Arc::clone(&self.encoded)),
                            quality: ImageQuality::Icon,
                            class: ImageClass::Photo,
                        },
                        Rect::new(index * 2, 0, 2, 2),
                    );
                }
            }
        }

        let encoded: Arc<str> = Arc::from(format!("\x1bPSIXEL-FRAME-{}", "F".repeat(200 * 1024)));
        let mut tree = Node::Custom(Box::new(Repeats {
            pixels: surface(16, 32),
            encoded,
        }));
        let frame = Renderer::new().render(20, 10, &mut tree);
        let policy = policy_for(EncodeLimits {
            payload_limit: 1024 * 1024,
            min_scale_percent: 100,
        });
        let mut layer = with_policy(ImageProtocol::Sixel, policy);

        let out = draw(&mut layer, &frame);
        assert_eq!(
            out.matches("SIXEL-FRAME-").count(),
            5,
            "the frame budget must cap newly emitted payloads"
        );

        let mut out = String::new();
        layer.present(&mut out, frame.canvas(), Some(&frame));
        assert_eq!(
            out.matches("SIXEL-FRAME-").count(),
            1,
            "the deferred image must be retried on the next frame"
        );
    }

    #[test]
    fn max_scale_steps_cover_the_configured_floor() {
        assert_eq!(max_scale_steps(1.0), 1);
        assert_eq!(max_scale_steps(0.75), 4);
        assert_eq!(max_scale_steps(0.5), 8);
        assert!(max_scale_steps(0.25) >= 14);
    }

    #[test]
    fn each_class_uses_its_own_payload_limit() {
        let pixels = noisy(64, 64);
        let policy = ImageEncodePolicy {
            frame_budget: 1024 * 1024,
            photo: EncodeLimits {
                payload_limit: 1024 * 1024,
                min_scale_percent: 100,
            },
            mermaid: EncodeLimits {
                payload_limit: 1024 * 1024,
                min_scale_percent: 100,
            },
            math: EncodeLimits {
                payload_limit: 1,
                min_scale_percent: 100,
            },
        };
        let mut layer = with_policy(ImageProtocol::Sixel, policy);

        let math = frame_box_class(&pixels, ImageClass::Math, ImageProtocol::Sixel.cell_px());
        let out = draw(&mut layer, &math);
        assert!(out.is_empty(), "{out}");
        let events = layer.take_events();
        assert!(
            events.iter().any(|event| matches!(
                event,
                ImageEvent::Failed { id, error: ImageEncodeError::TooLarge { .. } } if id == "thumb"
            )),
            "{events:?}"
        );

        let photo = frame_box_class(&pixels, ImageClass::Photo, ImageProtocol::Sixel.cell_px());
        let out = draw(&mut layer, &photo);
        assert!(
            out.contains("\x1bP"),
            "photo class must keep its own limit: {out}"
        );
        assert_eq!(layer.stats().encodes, 2);
    }

    #[test]
    fn encode_cache_is_separated_by_class() {
        struct Pair(Arc<ImageSurface>);

        impl CustomPaint for Pair {
            fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
                Size::new(max_width, max_height)
            }

            fn paint(&self, _rect: Rect, painter: &mut Painter<'_>) {
                for (id, class) in [("math", ImageClass::Math), ("photo", ImageClass::Photo)] {
                    painter.image_data(
                        id,
                        id,
                        ImagePayload {
                            surface: Arc::clone(&self.0),
                            encoded: None,
                            quality: ImageQuality::Photo,
                            class,
                        },
                        Rect::new(0, 0, 2, 2),
                    );
                }
            }
        }

        let pixels = noisy(16, 32);
        let mut tree = Node::Custom(Box::new(Pair(Arc::clone(&pixels))));
        let frame = Renderer::new().render(20, 10, &mut tree);
        let mut layer = with_policy(
            ImageProtocol::Sixel,
            policy_for(EncodeLimits {
                payload_limit: 1024 * 1024,
                min_scale_percent: 100,
            }),
        );
        let out = draw(&mut layer, &frame);
        assert_eq!(out.matches("\x1bP").count(), 2, "{out}");
        assert_eq!(
            layer.stats().encodes,
            2,
            "same pixels under two classes must not share an encode"
        );
    }

    /// 图片重绘也走同一条 58 写法，分号会被当成普通参数
    #[test]
    fn underline_color_uses_colon_subparameters() {
        assert_eq!(
            underline_color_code(Color::Rgb(62, 48, 86)).as_deref(),
            Some("\x1b[58:2::62:48:86m")
        );
        assert_eq!(
            underline_color_code(Color::Ansi(9)).as_deref(),
            Some("\x1b[58:5:9m")
        );
        assert_eq!(underline_color_code(Color::Reset), None);
    }
}
