//! 落地页 Logo：产品默认配置与图片解析
//!
//! 产品 Logo 是像素头像并排像素字标：头像走 `logo` 组的格宽档位，字标走 `mark` 组的
//! 固定尺寸，运行期都不解码与缩放；并排放不下时单独放字标，没有图形能力时只剩产品名，
//! 失败由调用方按回退链处理

#[cfg(feature = "media")]
use std::sync::Arc;

#[cfg(feature = "media")]
use tui_media::asset::{self, AssetRef};
#[cfg(feature = "media")]
use tui_media::image::{ImageResolver, ImageSource, ImageSpec};
#[cfg(feature = "media")]
use tui_media::picture;
#[cfg(feature = "media")]
use tui_media::{MediaError, MediaErrorKind, error_code};
#[cfg(feature = "media")]
use tui_render::{ImageQuality, ImageSurface};
#[cfg(feature = "media")]
use tui_ui::{ImageLogo, LogoSource};
#[cfg(feature = "media")]
use tui_ui::{LOGO_PLACEMENT_PREFIX, LogoImageJob, LogoImageKind};
use tui_ui::{Logo, LogoMode, LogoObject};

/// 产品名：没有媒体构建时只剩这一行字
#[cfg(not(feature = "media"))]
const PRODUCT_NAME: &str = "RikkaTUI";

/// 像素字标：`mark` 组的固定尺寸资产，半块下一格一像素宽、两像素高，占 60×8 格
#[cfg(feature = "media")]
fn pixel_wordmark() -> LogoObject {
    LogoObject::Halfblocks(ImageLogo {
        source: LogoSource::Asset(AssetRef::new("mark", "rikkatui")),
        box_cells: (60, 8),
    })
}

/// 产品落地页 Logo：像素头像并排像素字标；并排放不下时单独放字标，没有图形能力时退回产品名
pub(crate) fn product_logo() -> Logo {
    #[cfg(feature = "media")]
    {
        Logo {
            mode: LogoMode::Two {
                left: LogoObject::Image(ImageLogo {
                    source: LogoSource::Asset(AssetRef::new("logo", "rikka")),
                    box_cells: (24, 12),
                }),
                right: pixel_wordmark(),
            },
            fallback_one: pixel_wordmark(),
            fallback_text: None,
        }
    }
    #[cfg(not(feature = "media"))]
    {
        Logo {
            mode: LogoMode::One {
                object: LogoObject::Art(PRODUCT_NAME),
            },
            fallback_one: LogoObject::Art(PRODUCT_NAME),
            fallback_text: None,
        }
    }
}

/// 按 job 的声明格盒与渲染形态解析成品；可见内容在盒内居中，PNG 字节按静态身份进缓存
#[cfg(feature = "media")]
pub(crate) fn resolve(
    resolver: &mut ImageResolver,
    job: &LogoImageJob,
    terminal_cell_px: (u16, u16),
) -> Result<Arc<ImageSurface>, MediaError> {
    // 半块一格一像素宽、两像素高；真图片跟随终端探测的格像素
    let cell_px = match job.kind {
        LogoImageKind::Image => terminal_cell_px,
        LogoImageKind::Halfblocks => (1, 2),
    };
    let surface = match job.source {
        LogoSource::Png(bytes) => {
            let spec = ImageSpec::new(ImageSource::Bytes(bytes), job.box_cells, cell_px)
                .quality(ImageQuality::Photo);
            let resolved = resolver.resolve(&spec, None)?;
            Arc::clone(&resolved.surface)
        }
        LogoSource::Asset(asset) => match job.kind {
            LogoImageKind::Image => asset_surface(asset, cell_px)?,
            LogoImageKind::Halfblocks => fixed_surface(asset)?,
        },
    };
    Ok(Arc::new(picture::center_ink(&surface)))
}

/// 预生成档位：按当前格像素挑能完整落进格盒的一档，直接取 RGBA，不解码也不缩放
#[cfg(feature = "media")]
fn asset_surface(asset: AssetRef, cell_px: (u16, u16)) -> Result<Arc<ImageSurface>, MediaError> {
    let fit = asset::fit(asset, cell_px).ok_or_else(|| {
        MediaError::new(MediaErrorKind::Decode, error_code::PICTURE_DECODE)
            .with_detail("logo asset has no tier that fits the cell box".to_owned())
    })?;
    Ok(Arc::new(ImageSurface {
        width: fit.art.width,
        height: fit.art.height,
        rgba: fit.art.rgba.to_vec(),
    }))
}

/// 固定尺寸资产：原样取预生成的一档；半块图一格宽一像素、两像素高，按自身像素铺格
#[cfg(feature = "media")]
fn fixed_surface(asset: AssetRef) -> Result<Arc<ImageSurface>, MediaError> {
    let record = asset::fixed(asset).ok_or_else(|| {
        MediaError::new(MediaErrorKind::Decode, error_code::PICTURE_DECODE)
            .with_detail("logo asset has no fixed record".to_owned())
    })?;
    Ok(Arc::new(ImageSurface {
        width: record.width,
        height: record.height,
        rgba: record.rgba.to_vec(),
    }))
}

/// 放置 id → 槽位；不是 Logo 的 id 返回 `None`
#[cfg(feature = "media")]
pub(crate) fn slot_of(id: &str) -> Option<u8> {
    id.strip_prefix(LOGO_PLACEMENT_PREFIX)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_product_logo_falls_back_to_the_pixel_wordmark() {
        let logo = product_logo();
        assert!(logo.fallback_text.is_none());
        #[cfg(feature = "media")]
        assert_eq!(logo.fallback_one, pixel_wordmark());
        #[cfg(not(feature = "media"))]
        assert_eq!(logo.fallback_one, LogoObject::Art(PRODUCT_NAME));
    }

    #[cfg(feature = "media")]
    #[test]
    fn the_product_logo_pairs_the_avatar_with_the_pixel_wordmark() {
        let logo = product_logo();
        let LogoMode::Two { left, right } = logo.mode else {
            panic!("产品 Logo 应并排");
        };
        assert!(matches!(
            left,
            LogoObject::Image(ImageLogo {
                source: LogoSource::Asset(asset),
                ..
            }) if asset == AssetRef::new("logo", "rikka")
        ));
        assert!(matches!(
            right,
            LogoObject::Halfblocks(ImageLogo {
                source: LogoSource::Asset(asset),
                ..
            }) if asset == AssetRef::new("mark", "rikkatui")
        ));
    }
}

#[cfg(all(test, feature = "media"))]
mod media_tests {
    use super::*;

    const GRADIENT_PNG: &[u8] = include_bytes!("../../../mock-adapter/fixtures/gradient.png");

    fn job(kind: LogoImageKind) -> LogoImageJob {
        LogoImageJob {
            slot: 0,
            source: LogoSource::Png(GRADIENT_PNG),
            box_cells: (4, 2),
            kind,
        }
    }

    fn avatar_job(kind: LogoImageKind) -> LogoImageJob {
        LogoImageJob {
            slot: 0,
            source: LogoSource::Asset(AssetRef::new("logo", "rikka")),
            box_cells: (24, 12),
            kind,
        }
    }

    fn wordmark_job() -> LogoImageJob {
        LogoImageJob {
            slot: 1,
            source: LogoSource::Asset(AssetRef::new("mark", "rikkatui")),
            box_cells: (60, 8),
            kind: LogoImageKind::Halfblocks,
        }
    }

    #[test]
    fn the_pixel_wordmark_resolves_at_its_own_pixels() {
        let mut resolver = ImageResolver::new();
        let surface = resolve(&mut resolver, &wordmark_job(), (8, 16)).unwrap();
        assert_eq!((surface.width, surface.height), (60, 15));
    }

    #[test]
    fn embedded_bytes_resolve_into_the_cell_box() {
        let mut resolver = ImageResolver::new();
        let surface = resolve(&mut resolver, &job(LogoImageKind::Image), (8, 16)).unwrap();
        assert!(surface.width <= 4 * 8 && surface.height <= 2 * 16);
    }

    #[test]
    fn the_product_avatar_keeps_its_transparent_background() {
        let mut resolver = ImageResolver::new();
        let surface = resolve(&mut resolver, &avatar_job(LogoImageKind::Image), (8, 16)).unwrap();
        assert_eq!((surface.width, surface.height), (192, 192));
        assert_eq!(surface.rgba[3], 0, "左上角应为透明背景");
    }

    #[test]
    fn the_avatar_tier_follows_the_terminal_cell_size() {
        let mut resolver = ImageResolver::new();
        for (cell_px, edge) in [((8, 16), 192), ((10, 20), 240), ((12, 24), 288)] {
            let surface =
                resolve(&mut resolver, &avatar_job(LogoImageKind::Image), cell_px).unwrap();
            assert_eq!((surface.width, surface.height), (edge, edge), "{cell_px:?}");
        }
    }

    /// 非透明内容的包围盒：左、上、右、下，含端点
    fn ink_bounds(surface: &ImageSurface) -> (u32, u32, u32, u32) {
        let mut left = u32::MAX;
        let mut right = 0;
        let mut top = u32::MAX;
        let mut bottom = 0;
        for y in 0..surface.height {
            for x in 0..surface.width {
                let index = ((y * surface.width + x) * 4) as usize;
                if surface.rgba[index + 3] == 0 {
                    continue;
                }
                left = left.min(x);
                right = right.max(x);
                top = top.min(y);
                bottom = y;
            }
        }
        (left, top, right, bottom)
    }

    /// 头像画布偏下的人物要按墨迹摆正，否则并排时字标会显得偏高半个行
    #[test]
    fn the_product_avatar_centers_its_ink() {
        let mut resolver = ImageResolver::new();
        let surface = resolve(&mut resolver, &avatar_job(LogoImageKind::Image), (8, 16)).unwrap();
        let (left, top, right, bottom) = ink_bounds(&surface);
        let center_x = (left + right) as f32 / 2.0;
        let center_y = (top + bottom) as f32 / 2.0;
        assert!(
            (center_x - surface.width as f32 / 2.0).abs() <= 1.0
                && (center_y - surface.height as f32 / 2.0).abs() <= 1.0,
            "墨迹没摆正: ({center_x}, {center_y})，画布 {}×{}",
            surface.width,
            surface.height
        );
    }

    #[test]
    fn halfblocks_use_the_text_ratio() {
        let mut resolver = ImageResolver::new();
        let surface = resolve(&mut resolver, &job(LogoImageKind::Halfblocks), (8, 16)).unwrap();
        assert!(surface.width <= 4 && surface.height <= 4);
    }

    #[test]
    fn placement_ids_parse_back_to_slots() {
        assert_eq!(slot_of("launchpad-logo:2"), Some(2));
        assert_eq!(slot_of("media:1"), None);
        assert_eq!(slot_of("launchpad-logo:x"), None);
    }
}
