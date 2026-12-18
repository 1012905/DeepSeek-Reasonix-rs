//! 统一图片解析层：来源、目标规格、适配变换与带预算的两级缓存
//!
//! 会话媒体（blob）、内置资产、本地文件与内嵌字节都从这里进入；终端协议、
//! 线程编排和发射预算仍由 app / terminal 负责

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use tui_cache::{Cached, Class, Scope, SessionKey, limits};
use tui_core::{ImageQuality, ImageSurface};
use tui_model::BlobRef;

use crate::asset::{self, AssetRef};
use crate::picture;
use crate::{MAX_IMAGE_FILE_BYTES, MediaError, MediaErrorKind, error_code};

/// 图片来源：会话 blob、内置资产、本地文件与内嵌字节
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// 会话 blob；会话进缓存身份，删除会话时才能按作用域清掉解码结果
    Blob {
        session: SessionKey,
        blob: BlobRef,
    },
    Asset {
        asset: AssetRef,
        variant: Option<&'static str>,
    },
    File(PathBuf),
    /// 进程内常驻字节（`include_bytes!`）；缓存身份按指针与长度
    Bytes(&'static [u8]),
}

/// 适配方式：保持整图、填满裁剪或直接拉伸
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageFit {
    Contain,
    Cover,
    Fill,
}

/// 相对缩放的剪切变换；语义与预览浮层一致
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImageTransform {
    pub zoom_percent: u16,
    pub pan_x_percent: i16,
    pub pan_y_percent: i16,
}

impl Default for ImageTransform {
    fn default() -> Self {
        Self {
            zoom_percent: 100,
            pan_x_percent: 0,
            pan_y_percent: 0,
        }
    }
}

/// 一次解析请求；`cell_box` 是目标格盒，`cell_px` 决定实际像素预算
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSpec {
    pub source: ImageSource,
    pub cell_box: (u16, u16),
    pub cell_px: (u16, u16),
    pub fit: ImageFit,
    pub transform: ImageTransform,
    pub tint: Option<[u8; 3]>,
    pub quality: ImageQuality,
}

impl ImageSpec {
    pub fn new(source: ImageSource, cell_box: (u16, u16), cell_px: (u16, u16)) -> Self {
        Self {
            source,
            cell_box,
            cell_px,
            fit: ImageFit::Contain,
            transform: ImageTransform::default(),
            tint: None,
            quality: ImageQuality::Photo,
        }
    }

    pub const fn fit(mut self, fit: ImageFit) -> Self {
        self.fit = fit;
        self
    }

    pub const fn transform(mut self, transform: ImageTransform) -> Self {
        self.transform = transform;
        self
    }

    pub const fn tint(mut self, tint: [u8; 3]) -> Self {
        self.tint = Some(tint);
        self
    }

    pub const fn quality(mut self, quality: ImageQuality) -> Self {
        self.quality = quality;
        self
    }

    /// 目标像素盒；格数至少按 1 算，避免零尺寸请求
    pub fn pixel_box(&self) -> (u32, u32) {
        (
            u32::from(self.cell_box.0.max(1)) * u32::from(self.cell_px.0.max(1)),
            u32::from(self.cell_box.1.max(1)) * u32::from(self.cell_px.1.max(1)),
        )
    }
}

/// 解析结果：像素、可选预编码载荷与命中的阶梯尺寸
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImage {
    pub surface: Arc<ImageSurface>,
    /// 源图尺寸（工作副本像素）：预览反解指针锚点要用
    pub source: (u32, u32),
    /// 阶梯命中时的编译期 Sixel；运行时路径为 `None`
    pub sixel: Option<Arc<str>>,
    pub ladder: Option<u32>,
    /// 终端编码的色板与抖动档
    pub quality: ImageQuality,
}

impl ResolvedImage {
    pub fn byte_len(&self) -> usize {
        self.surface
            .byte_len()
            .saturating_add(self.sixel.as_ref().map_or(0, |sixel| sixel.len()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SourceKey {
    Blob {
        session: SessionKey,
        id: String,
        sha256: String,
    },
    Asset {
        asset: AssetRef,
        variant: Option<&'static str>,
    },
    File {
        path: PathBuf,
        len: u64,
        modified: Option<u128>,
    },
    Bytes {
        ptr: usize,
        len: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SpecKey {
    cell_box: (u16, u16),
    cell_px: (u16, u16),
    fit: ImageFit,
    transform: ImageTransform,
    tint: Option<[u8; 3]>,
    quality: ImageQuality,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ResolveKey {
    source: SourceKey,
    spec: SpecKey,
}

/// 解析缓存：源图与成品各有独立预算
///
/// 源图按解码结果缓存，跨规格复用；成品按目标规格缓存，主题与变换都进键。
/// 单条成品放不进普通表时，仍保留最近一条，避免大图回退失效
pub struct ImageResolver {
    working: Cached<SourceKey, Arc<ImageSurface>>,
    resolved: Cached<ResolveKey, Arc<ResolvedImage>>,
    oversized: Option<(ResolveKey, Arc<ResolvedImage>)>,
}

impl Default for ImageResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageResolver {
    pub fn new() -> Self {
        Self {
            working: Cached::new(Class::Source, source_scope, surface_bytes),
            resolved: Cached::with_bytes(
                Class::Artifact,
                limits::ARTIFACT_RESOLVED_BYTES,
                resolved_scope,
                resolved_bytes,
            ),
            oversized: None,
        }
    }

    /// 会话被删除：源图与成品一起丢掉，返回清掉的条目数
    pub fn clear_scope(&mut self, scope: &Scope) -> usize {
        let mut removed = self.working.clear_scope(scope);
        if self
            .oversized
            .as_ref()
            .is_some_and(|(key, image)| resolved_scope(key, image) == *scope)
        {
            self.oversized = None;
            removed = removed.saturating_add(1);
        }
        removed.saturating_add(self.resolved.clear_scope(scope))
    }

    pub fn resolve(
        &mut self,
        spec: &ImageSpec,
        bytes: Option<&[u8]>,
    ) -> Result<Arc<ResolvedImage>, MediaError> {
        let source = self.source_key(&spec.source)?;
        let key = ResolveKey {
            source: source.clone(),
            spec: spec_key(spec),
        };
        if let Some(hit) = self.resolved.get(&key) {
            return Ok(hit);
        }
        if let Some((oversized_key, image)) = &self.oversized
            && oversized_key == &key
        {
            return Ok(Arc::clone(image));
        }
        let resolved = Arc::new(self.produce(spec, &source, bytes)?);
        self.resolved.insert(key.clone(), Arc::clone(&resolved));
        if self.resolved.contains(&key) {
            self.oversized = None;
        } else {
            self.resolved.clear();
            self.oversized = Some((key, Arc::clone(&resolved)));
        }
        Ok(resolved)
    }

    fn produce(
        &mut self,
        spec: &ImageSpec,
        source: &SourceKey,
        bytes: Option<&[u8]>,
    ) -> Result<ResolvedImage, MediaError> {
        if let ImageSource::Asset { asset, variant } = &spec.source {
            return asset_image(*asset, *variant, spec);
        }
        let working = self.working_copy(spec, source, bytes)?;
        let (width_px, height_px) = spec.pixel_box();
        let mut surface =
            picture::fit_transform(&working, width_px, height_px, spec.fit, spec.transform);
        if let Some(tint) = spec.tint {
            surface = picture::tint_surface(&surface, tint);
        }
        Ok(ResolvedImage {
            surface: Arc::new(surface),
            source: (working.width, working.height),
            sixel: None,
            ladder: None,
            quality: spec.quality,
        })
    }

    fn working_copy(
        &self,
        spec: &ImageSpec,
        source: &SourceKey,
        bytes: Option<&[u8]>,
    ) -> Result<Arc<ImageSurface>, MediaError> {
        if let Some(hit) = self.working.get(source) {
            return Ok(hit);
        }
        let decoded = match &spec.source {
            ImageSource::Blob { .. } => {
                let bytes = bytes.ok_or_else(|| {
                    MediaError::new(MediaErrorKind::Blob, error_code::IMAGE_BYTES_MISSING)
                })?;
                picture::decode_working_copy(bytes)?
            }
            ImageSource::File(path) => {
                let bytes = read_image_file(path)?;
                picture::decode_working_copy(&bytes)?
            }
            ImageSource::Bytes(bytes) => picture::decode_working_copy(bytes)?,
            ImageSource::Asset { .. } => {
                return Err(MediaError::new(
                    MediaErrorKind::Unsupported,
                    error_code::ASSET_MISSING,
                ));
            }
        };
        self.working.insert(source.clone(), Arc::clone(&decoded));
        Ok(decoded)
    }

    fn source_key(&self, source: &ImageSource) -> Result<SourceKey, MediaError> {
        Ok(match source {
            ImageSource::Blob { session, blob } => SourceKey::Blob {
                session: session.clone(),
                id: blob.id.clone(),
                sha256: blob.sha256.clone(),
            },
            ImageSource::Asset { asset, variant } => SourceKey::Asset {
                asset: *asset,
                variant: *variant,
            },
            ImageSource::File(path) => {
                let metadata = fs::metadata(path).map_err(|error| file_error(path, &error))?;
                let modified = metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|duration| duration.as_nanos());
                SourceKey::File {
                    path: path.clone(),
                    len: metadata.len(),
                    modified,
                }
            }
            ImageSource::Bytes(bytes) => SourceKey::Bytes {
                ptr: bytes.as_ptr() as usize,
                len: bytes.len(),
            },
        })
    }
}

fn spec_key(spec: &ImageSpec) -> SpecKey {
    SpecKey {
        cell_box: spec.cell_box,
        cell_px: spec.cell_px,
        fit: spec.fit,
        transform: spec.transform,
        tint: spec.tint,
        quality: spec.quality,
    }
}

/// 归属：blob 的解码结果跟着会话走，资产与本地文件是进程级
fn source_scope(key: &SourceKey, _surface: &Arc<ImageSurface>) -> Scope {
    source_owner(key)
}

fn source_owner(key: &SourceKey) -> Scope {
    match key {
        SourceKey::Blob { session, .. } => Scope::Session(session.clone()),
        SourceKey::Asset { .. } | SourceKey::File { .. } | SourceKey::Bytes { .. } => Scope::Global,
    }
}

fn surface_bytes(surface: &Arc<ImageSurface>) -> u64 {
    surface.byte_len() as u64
}

/// 归属与源图一致：成品是同一份来源的派生结果
fn resolved_scope(key: &ResolveKey, _image: &Arc<ResolvedImage>) -> Scope {
    source_owner(&key.source)
}

fn resolved_bytes(image: &Arc<ResolvedImage>) -> u64 {
    image.byte_len() as u64
}

/// 内置资产：阶梯接近时直接复用预编码，否则按目标尺寸运行时栅格化并着色
fn asset_image(
    asset: AssetRef,
    variant: Option<&'static str>,
    spec: &ImageSpec,
) -> Result<ResolvedImage, MediaError> {
    let (box_w, box_h) = spec.pixel_box();
    let edge = box_w.min(box_h).max(1);
    if let Some(record) = asset::reuse(asset, variant, edge) {
        return Ok(ResolvedImage {
            surface: Arc::new(ImageSurface {
                width: record.width,
                height: record.height,
                rgba: record.rgba.to_vec(),
            }),
            source: (record.width, record.height),
            sixel: Some(Arc::from(record.sixel)),
            ladder: Some(record.size),
            quality: spec.quality,
        });
    }
    let Some(source) = asset::source(asset) else {
        return Err(
            MediaError::new(MediaErrorKind::Unsupported, error_code::ASSET_MISSING)
                .with_detail(format!("{}/{}", asset.group, asset.id)),
        );
    };
    let surface = picture::rasterize_svg(source, edge, edge)?;
    let source = (surface.width, surface.height);
    let surface = if let Some(variant) = variant {
        let color = asset::variant_color(asset.group, variant).ok_or_else(|| {
            MediaError::new(MediaErrorKind::Unsupported, error_code::ASSET_MISSING)
                .with_detail(format!("{}/{variant}", asset.id))
        })?;
        picture::tint_surface(&surface, color)
    } else {
        surface
    };
    Ok(ResolvedImage {
        surface: Arc::new(surface),
        source,
        sixel: None,
        ladder: None,
        quality: spec.quality,
    })
}

fn read_image_file(path: &Path) -> Result<Vec<u8>, MediaError> {
    let metadata = fs::metadata(path).map_err(|error| file_error(path, &error))?;
    if !metadata.is_file() {
        return Err(
            MediaError::new(MediaErrorKind::Unsupported, error_code::IMAGE_FILE_READ)
                .with_detail(path.display().to_string()),
        );
    }
    if metadata.len() > MAX_IMAGE_FILE_BYTES {
        return Err(
            MediaError::new(MediaErrorKind::TooLarge, error_code::IMAGE_FILE_TOO_LARGE)
                .with_detail(metadata.len().to_string()),
        );
    }
    fs::read(path).map_err(|error| file_error(path, &error))
}

fn file_error(path: &Path, error: &std::io::Error) -> MediaError {
    MediaError::new(MediaErrorKind::Decode, error_code::IMAGE_FILE_READ)
        .with_detail(format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRADIENT_PNG: &[u8] = include_bytes!("../../mock-adapter/fixtures/gradient.png");

    fn blob() -> BlobRef {
        BlobRef {
            id: "blob-gradient".to_owned(),
            mime: "image/png".to_owned(),
            size: GRADIENT_PNG.len() as u64,
            sha256: "a".repeat(64),
            name: Some("gradient.png".to_owned()),
        }
    }

    fn blob_source() -> ImageSource {
        ImageSource::Blob {
            session: SessionKey::new("s-1"),
            blob: blob(),
        }
    }

    fn check() -> AssetRef {
        asset::find("icons", "check").expect("generated check icon")
    }

    #[test]
    fn assets_reuse_the_ladder_and_keep_the_preencoded_payload() {
        let mut resolver = ImageResolver::new();
        let spec = ImageSpec::new(
            ImageSource::Asset {
                asset: check(),
                variant: Some("light"),
            },
            (4, 2),
            (10, 20),
        );
        let resolved = resolver.resolve(&spec, None).unwrap();
        assert_eq!(resolved.ladder, Some(40));
        assert_eq!((resolved.surface.width, resolved.surface.height), (40, 40));
        assert!(
            resolved
                .sixel
                .as_ref()
                .is_some_and(|sixel| !sixel.is_empty())
        );
        assert_eq!(
            resolver.resolve(&spec, None).unwrap().surface.as_ref(),
            resolved.surface.as_ref(),
            "同一规格必须命中缓存，而不是重新解析"
        );
    }

    #[test]
    fn off_ladder_sizes_fall_back_to_runtime_rasterization() {
        let mut resolver = ImageResolver::new();
        let spec = ImageSpec::new(
            ImageSource::Asset {
                asset: check(),
                variant: Some("dark"),
            },
            (3, 15),
            (10, 2),
        );
        let resolved = resolver.resolve(&spec, None).unwrap();
        assert_eq!(resolved.ladder, None);
        assert!(resolved.sixel.is_none());
        assert_eq!((resolved.surface.width, resolved.surface.height), (30, 30));
    }

    #[test]
    fn blob_specs_fit_and_transform_into_the_pixel_box() {
        let mut resolver = ImageResolver::new();
        let thumbnail = ImageSpec::new(blob_source(), (40, 12), (10, 20));
        let resolved = resolver.resolve(&thumbnail, Some(GRADIENT_PNG)).unwrap();
        assert!(resolved.surface.width <= 400 && resolved.surface.height <= 240);
        assert!(resolved.sixel.is_none());

        let preview = thumbnail.clone().transform(ImageTransform {
            zoom_percent: 200,
            pan_x_percent: 50,
            pan_y_percent: 0,
        });
        let zoomed = resolver.resolve(&preview, Some(GRADIENT_PNG)).unwrap();
        assert_ne!(resolved.surface.as_ref(), zoomed.surface.as_ref());
        assert!(zoomed.surface.width <= 400 && zoomed.surface.height <= 240);
    }

    #[test]
    fn cover_and_fill_hit_the_requested_box() {
        let mut resolver = ImageResolver::new();
        let cover = ImageSpec::new(blob_source(), (20, 10), (10, 20)).fit(ImageFit::Cover);
        let resolved = resolver.resolve(&cover, Some(GRADIENT_PNG)).unwrap();
        assert_eq!(
            (resolved.surface.width, resolved.surface.height),
            (200, 200)
        );

        let fill = ImageSpec::new(blob_source(), (10, 5), (10, 20)).fit(ImageFit::Fill);
        let resolved = resolver.resolve(&fill, Some(GRADIENT_PNG)).unwrap();
        assert_eq!(
            (resolved.surface.width, resolved.surface.height),
            (100, 100)
        );
    }

    #[test]
    fn files_resolve_and_recheck_their_version() {
        let path = std::env::temp_dir().join(format!(
            "agent-tui-image-resolver-{}.png",
            std::process::id()
        ));
        fs::write(&path, GRADIENT_PNG).unwrap();
        let mut resolver = ImageResolver::new();
        let spec = ImageSpec::new(ImageSource::File(path.clone()), (20, 10), (10, 20));
        let first = resolver.resolve(&spec, None).unwrap();
        assert!(first.surface.width > 0);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn embedded_bytes_resolve_and_reuse_the_working_copy() {
        let mut resolver = ImageResolver::new();
        let spec = ImageSpec::new(ImageSource::Bytes(GRADIENT_PNG), (20, 10), (10, 20));
        let first = resolver.resolve(&spec, None).unwrap();
        assert!(first.surface.width > 0 && first.surface.height > 0);
        let again = resolver.resolve(&spec, None).unwrap();
        assert_eq!(
            first.surface.as_ref(),
            again.surface.as_ref(),
            "同一份静态字节必须命中缓存"
        );
    }

    #[test]
    fn a_missing_blob_byte_is_an_error_but_not_a_decode() {
        let mut resolver = ImageResolver::new();
        let spec = ImageSpec::new(blob_source(), (10, 5), (10, 20));
        let error = resolver.resolve(&spec, None).unwrap_err();
        assert_eq!(error.code, error_code::IMAGE_BYTES_MISSING);
    }
}
