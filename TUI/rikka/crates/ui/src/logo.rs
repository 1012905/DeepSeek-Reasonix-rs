//! 落地页品牌区：代码侧 Logo 描述、阶段选择与已解析像素
//!
//! 对象三态：真图片（Sixel）、半块与字符画。显示时按 [主阶段, 一级回退,
//! 二级字符串] 依次尝试，放不下、终端不支持或像素未就绪就下行；尺寸固定，
//! 图片按声明格盒解析，字符画按内容行，不做缩放。图里的透明边衬不算可见宽度：
//! 每槽记下墨迹内缩，排版按墨迹而非格盒算中线与对象间距

use std::sync::Arc;

use rikka_tui::text;
use tui_render::{ImageProtocol, ImageSurface, InkMargin, ink_margin};

/// 并排两个对象之间的可见间距（列）：从墨迹边缘量，不是格盒边缘
pub(crate) const HERO_GAP: u16 = 2;

/// 主阶段左侧（`One` 模式的主对象）的槽位
pub(crate) const SLOT_PRIMARY: u8 = 0;
/// 主阶段右侧的槽位
pub(crate) const SLOT_RIGHT: u8 = 1;
/// 一级回退的槽位
pub(crate) const SLOT_FALLBACK: u8 = 2;

/// 真图片放置 id 的前缀；终端的编码失败事件按它找回槽位
pub const LOGO_PLACEMENT_PREFIX: &str = "launchpad-logo:";

/// 图片槽位个数：主左、主右与一级回退
const SLOTS: usize = 3;

/// 内置字模：缺省 Logo 的字符画，五行拼出 AGENT
const HERO_ART: &str = "\
  █████╗  ██████╗ ███████╗███╗   ██╗████████╗
 ██╔══██╗██╔════╝ ██╔════╝████╗  ██║╚══██╔══╝
 ███████║██║  ███╗█████╗  ██╔██╗ ██║   ██║
 ██╔══██║██║   ██║██╔══╝  ██║╚██╗██║   ██║
 ██║  ██║╚██████╔╝███████╗██║ ╚████║   ██║";

/// 图片对象的像素来源
#[cfg(feature = "media")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogoSource {
    /// 内嵌 PNG 字节，解析时按声明格盒解码并缩放
    Png(&'static [u8]),
    /// 清单里预生成的档位资产，解析时按终端格像素挑档
    Asset(tui_media::asset::AssetRef),
}

/// 图片对象：像素来源与声明格盒
///
/// 图在盒内按比例内嵌，盒是解析尺寸的上限；PNG 字节常用 `include_bytes!` 引入，
/// 内置图则引用 `assets/assets.toml` 生成的资产，省掉运行期的解码与缩放
#[cfg(feature = "media")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageLogo {
    pub source: LogoSource,
    pub box_cells: (u16, u16),
}

/// 品牌区对象：真图片、半块或字符画
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogoObject {
    /// 真图片：需要终端图形协议，不支持时整段跳过
    #[cfg(feature = "media")]
    Image(ImageLogo),
    /// 半块：彩色文本，任何终端可显示
    #[cfg(feature = "media")]
    Halfblocks(ImageLogo),
    /// 字符画：宽高由内容行决定
    Art(&'static str),
}

/// 两种摆放模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogoMode {
    /// 两个对象水平并排
    Two { left: LogoObject, right: LogoObject },
    /// 单个对象
    One { object: LogoObject },
}

/// 品牌区配置：两种模式同构，主阶段、一级回退与二级字符串都显式填写
///
/// `One` 模式的一级回退就是主对象本身，但结构上仍要求填写
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logo {
    pub mode: LogoMode,
    pub fallback_one: LogoObject,
    /// `None` 用产品名，随语言切换
    pub fallback_text: Option<String>,
}

impl Logo {
    /// 三个槽位：主阶段（`One` 只有左侧）与一级回退
    #[cfg_attr(not(feature = "media"), allow(dead_code))]
    pub(crate) fn slots(&self) -> Vec<(u8, &LogoObject)> {
        match &self.mode {
            LogoMode::Two { left, right } => vec![
                (SLOT_PRIMARY, left),
                (SLOT_RIGHT, right),
                (SLOT_FALLBACK, &self.fallback_one),
            ],
            LogoMode::One { object } => {
                vec![(SLOT_PRIMARY, object), (SLOT_FALLBACK, &self.fallback_one)]
            }
        }
    }
}

impl Default for Logo {
    fn default() -> Self {
        Self {
            mode: LogoMode::One {
                object: LogoObject::Art(HERO_ART),
            },
            fallback_one: LogoObject::Art(HERO_ART),
            fallback_text: None,
        }
    }
}

/// 已解析的图片槽位：成功与失败都记下，避免每帧重试
#[derive(Debug, Default)]
pub(crate) struct LogoArt {
    slots: [Option<SlotPixels>; SLOTS],
    failed: [bool; SLOTS],
}

/// 一槽的成品：像素与可见内容到画布的空白，后者决定排版时的墨迹宽度
#[derive(Debug)]
pub(crate) struct SlotPixels {
    surface: Arc<ImageSurface>,
    #[cfg_attr(not(feature = "media"), allow(dead_code))]
    margin: InkMargin,
}

impl LogoArt {
    /// 这一槽可显示：像素就绪且没有失败过
    #[cfg_attr(not(feature = "media"), allow(dead_code))]
    pub(crate) fn usable(&self, slot: u8) -> Option<&SlotPixels> {
        let index = usize::from(slot);
        let pixels = self.slots[index].as_ref()?;
        (!self.failed[index]).then_some(pixels)
    }

    /// 这一槽已定论（成功或失败），不用再请求解析
    #[cfg_attr(not(feature = "media"), allow(dead_code))]
    pub(crate) fn settled(&self, slot: u8) -> bool {
        let index = usize::from(slot);
        self.failed[index] || self.slots[index].is_some()
    }

    pub(crate) fn set(&mut self, slot: u8, surface: Arc<ImageSurface>) -> bool {
        let index = usize::from(slot);
        let same = !self.failed[index]
            && self.slots[index]
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(&old.surface, &surface));
        let margin = ink_margin(&surface);
        self.slots[index] = Some(SlotPixels { surface, margin });
        self.failed[index] = false;
        !same
    }

    pub(crate) fn fail(&mut self, slot: u8) -> bool {
        let index = usize::from(slot);
        let changed = !self.failed[index];
        self.failed[index] = true;
        changed
    }

    /// 换协议、格像素或整份 Logo 后旧结果作废
    pub(crate) fn clear(&mut self) {
        self.slots = Default::default();
        self.failed = [false; SLOTS];
    }
}

/// 选阶段要看的终端能力与已解析像素
#[cfg_attr(not(feature = "media"), allow(dead_code))]
pub(crate) struct StageCtx<'a> {
    /// 终端图形协议；无媒体构建里恒为 `None`，图片对象不可用
    pub protocol: ImageProtocol,
    #[cfg(feature = "media")]
    pub cell_px: (u16, u16),
    pub art: &'a LogoArt,
}

/// 选中阶段的渲染内容与占格
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HeroStage<'a> {
    /// 并排：高度取较大者，单个对象在行内垂直居中
    Pair {
        left: HeroItem<'a>,
        right: HeroItem<'a>,
    },
    Single(HeroItem<'a>),
    /// 二级回退：单行字符串，`None` 时渲染产品名
    Text(Option<&'a str>),
}

/// 一个对象的成品与占格
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeroItem<'a> {
    pub content: HeroContent<'a>,
    pub cells: (u16, u16),
    /// 墨迹在格盒左右让出的整列：字符画没有透明边衬，恒为零
    pub ink: (u16, u16),
}

impl HeroItem<'_> {
    /// 可见宽度：中线、对象之间的间距与落点都按它算，不按格盒
    pub(crate) fn ink_width(&self) -> u16 {
        self.cells
            .0
            .saturating_sub(self.ink.0)
            .saturating_sub(self.ink.1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HeroContent<'a> {
    /// 字符画：逐行文本
    Art(Vec<&'a str>),
    /// 真图片：由渲染层登记终端放置，`slot` 进放置 id
    #[cfg(feature = "media")]
    Image {
        surface: Arc<ImageSurface>,
        slot: u8,
    },
    /// 半块：像素转彩色文本
    #[cfg(feature = "media")]
    Halfblocks {
        surface: Arc<ImageSurface>,
        slot: u8,
    },
}

impl HeroStage<'_> {
    /// 品牌区占的行数
    pub(crate) fn rows(&self) -> u16 {
        match self {
            Self::Pair { left, right } => left.cells.1.max(right.cells.1),
            Self::Single(item) => item.cells.1,
            Self::Text(_) => 1,
        }
    }
}

/// 按宽度与行预算选阶段：主阶段放不下就一级回退，再不行用字符串
pub(crate) fn select_stage<'a>(
    logo: &'a Logo,
    width: u16,
    budget_rows: u16,
    ctx: &StageCtx<'_>,
) -> HeroStage<'a> {
    let fits = |cells: (u16, u16)| cells.0 <= width && cells.1 <= budget_rows;
    if let LogoMode::Two { left, right } = &logo.mode
        && let (Some(left), Some(right)) =
            (item(left, SLOT_PRIMARY, ctx), item(right, SLOT_RIGHT, ctx))
        && left
            .cells
            .0
            .saturating_add(HERO_GAP)
            .saturating_add(right.cells.0)
            <= width
        && left.cells.1.max(right.cells.1) <= budget_rows
    {
        return HeroStage::Pair { left, right };
    }
    if let LogoMode::One { object } = &logo.mode
        && let Some(item) = item(object, SLOT_PRIMARY, ctx).filter(|item| fits(item.cells))
    {
        return HeroStage::Single(item);
    }
    if let Some(item) = item(&logo.fallback_one, SLOT_FALLBACK, ctx).filter(|item| fits(item.cells))
    {
        return HeroStage::Single(item);
    }
    HeroStage::Text(logo.fallback_text.as_deref())
}

#[cfg_attr(not(feature = "media"), allow(unused_variables))]
fn item<'a>(object: &'a LogoObject, slot: u8, ctx: &StageCtx<'_>) -> Option<HeroItem<'a>> {
    match object {
        LogoObject::Art(text) => {
            let lines: Vec<&str> = text.lines().collect();
            let height = u16::try_from(lines.len()).unwrap_or(u16::MAX).max(1);
            let width = lines
                .iter()
                .map(|line| text::width(line))
                .max()
                .unwrap_or(0);
            Some(HeroItem {
                content: HeroContent::Art(lines),
                cells: (width, height),
                ink: (0, 0),
            })
        }
        #[cfg(feature = "media")]
        LogoObject::Image(_) => {
            if !ctx.protocol.is_graphics() {
                return None;
            }
            let pixels = ctx.art.usable(slot)?;
            let cells = surface_cells(&pixels.surface, ctx.cell_px);
            Some(HeroItem {
                content: HeroContent::Image {
                    surface: Arc::clone(&pixels.surface),
                    slot,
                },
                cells,
                ink: ink_columns(pixels, cells, ctx.cell_px.0),
            })
        }
        #[cfg(feature = "media")]
        LogoObject::Halfblocks(_) => {
            if ctx.protocol == ImageProtocol::None {
                return None;
            }
            let pixels = ctx.art.usable(slot)?;
            let cells = surface_cells(&pixels.surface, (1, 2));
            Some(HeroItem {
                content: HeroContent::Halfblocks {
                    surface: Arc::clone(&pixels.surface),
                    slot,
                },
                cells,
                ink: ink_columns(pixels, cells, 1),
            })
        }
    }
}

/// 墨迹在格盒左右各让出的整列：只算整列透明，可见间隙因此不小于 [`HERO_GAP`]
#[cfg(feature = "media")]
fn ink_columns(pixels: &SlotPixels, cells: (u16, u16), cell_w: u16) -> (u16, u16) {
    let cell_w = u32::from(cell_w.max(1));
    let left = u16::try_from(pixels.margin.left / cell_w)
        .unwrap_or(u16::MAX)
        .min(cells.0);
    let ink_right = pixels.surface.width.saturating_sub(pixels.margin.right);
    let used = u16::try_from(ink_right.div_ceil(cell_w)).unwrap_or(u16::MAX);
    (left, cells.0.saturating_sub(used))
}

/// 解析成品在终端上占的格数：半块按一格一像素宽、两像素高
#[cfg(feature = "media")]
fn surface_cells(surface: &ImageSurface, cell_px: (u16, u16)) -> (u16, u16) {
    let cols = surface.width.div_ceil(u32::from(cell_px.0.max(1)));
    let rows = surface.height.div_ceil(u32::from(cell_px.1.max(1)));
    (
        u16::try_from(cols.max(1)).unwrap_or(u16::MAX),
        u16::try_from(rows.max(1)).unwrap_or(u16::MAX),
    )
}

/// 需要 app 解析的图片槽：协议允许且这一槽还没有结论
#[cfg(feature = "media")]
pub(crate) fn job(
    slot: u8,
    object: &LogoObject,
    protocol: ImageProtocol,
    art: &LogoArt,
) -> Option<LogoImageJob> {
    if art.settled(slot) {
        return None;
    }
    let (kind, image) = match object {
        LogoObject::Image(image) if protocol.is_graphics() => (LogoImageKind::Image, image),
        LogoObject::Halfblocks(image) if protocol != ImageProtocol::None => {
            (LogoImageKind::Halfblocks, image)
        }
        _ => return None,
    };
    Some(LogoImageJob {
        slot,
        source: image.source,
        box_cells: image.box_cells,
        kind,
    })
}

/// app 侧解析请求：图片对象的像素来源、声明格盒与渲染形态
#[cfg(feature = "media")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogoImageJob {
    pub slot: u8,
    pub source: LogoSource,
    pub box_cells: (u16, u16),
    pub kind: LogoImageKind,
}

#[cfg(feature = "media")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogoImageKind {
    /// 真图片：Sixel，格像素取终端探测值
    Image,
    /// 半块：一格两像素行
    Halfblocks,
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAIR_LEFT: &str = "██\n██";
    const PAIR_RIGHT: &str = "▐▌";

    fn two(left: LogoObject, right: LogoObject, fallback: LogoObject) -> Logo {
        Logo {
            mode: LogoMode::Two { left, right },
            fallback_one: fallback,
            fallback_text: None,
        }
    }

    fn single(object: LogoObject, fallback: LogoObject) -> Logo {
        Logo {
            mode: LogoMode::One { object },
            fallback_one: fallback,
            fallback_text: None,
        }
    }

    /// 字符画测试不关心图片像素
    fn text_ctx(art: &LogoArt) -> StageCtx<'_> {
        StageCtx {
            protocol: ImageProtocol::None,
            #[cfg(feature = "media")]
            cell_px: (0, 0),
            art,
        }
    }

    fn plain_stage(logo: &Logo, width: u16, budget: u16) -> HeroStage<'_> {
        let art = LogoArt::default();
        select_stage(logo, width, budget, &text_ctx(&art))
    }

    #[test]
    fn the_default_logo_is_a_five_row_art_block() {
        let logo = Logo::default();
        let stage = plain_stage(&logo, 80, 10);
        let HeroStage::Single(item) = &stage else {
            panic!("宽屏应显示字模: {stage:?}");
        };
        assert_eq!(item.cells, (45, 5));
        match &item.content {
            HeroContent::Art(lines) => assert_eq!(lines.len(), 5),
            #[cfg(feature = "media")]
            _ => panic!("默认是字符画"),
        }
    }

    #[test]
    fn a_narrow_width_drops_to_the_text_fallback() {
        let logo = Logo::default();
        assert_eq!(plain_stage(&logo, 44, 10), HeroStage::Text(None));
    }

    #[test]
    fn a_short_budget_drops_to_the_text_fallback() {
        let logo = Logo::default();
        assert_eq!(plain_stage(&logo, 80, 4), HeroStage::Text(None));
    }

    #[test]
    fn two_objects_pair_side_by_side() {
        let logo = two(
            LogoObject::Art(PAIR_LEFT),
            LogoObject::Art(PAIR_RIGHT),
            LogoObject::Art("F"),
        );
        let stage = plain_stage(&logo, 80, 4);
        let HeroStage::Pair { left, right } = &stage else {
            panic!("并排放得下: {stage:?}");
        };
        assert_eq!(left.cells, (2, 2));
        assert_eq!(right.cells, (2, 1));
        assert_eq!(stage.rows(), 2);
    }

    #[test]
    fn a_pair_too_wide_for_the_screen_uses_the_fallback_object() {
        let logo = two(
            LogoObject::Art(PAIR_LEFT),
            LogoObject::Art(PAIR_RIGHT),
            LogoObject::Art("F"),
        );
        // 2 + 2 + 2 = 6 列，宽度 5 放不下
        let art = LogoArt::default();
        assert_eq!(
            select_stage(&logo, 5, 4, &text_ctx(&art)),
            HeroStage::Single(HeroItem {
                content: HeroContent::Art(vec!["F"]),
                cells: (1, 1),
                ink: (0, 0),
            })
        );
    }

    #[test]
    fn a_single_object_uses_its_own_fallback_after_the_primary() {
        let logo = single(LogoObject::Art(PAIR_LEFT), LogoObject::Art("F"));
        let art = LogoArt::default();
        assert_eq!(
            select_stage(&logo, 1, 4, &text_ctx(&art)),
            HeroStage::Single(HeroItem {
                content: HeroContent::Art(vec!["F"]),
                cells: (1, 1),
                ink: (0, 0),
            })
        );
    }

    #[test]
    fn a_custom_fallback_text_is_kept() {
        let logo = Logo {
            fallback_text: Some("RIKKA".to_owned()),
            ..Logo::default()
        };
        assert_eq!(plain_stage(&logo, 1, 10), HeroStage::Text(Some("RIKKA")));
    }
}

#[cfg(all(test, feature = "media"))]
mod media_tests {
    use super::*;

    fn surface(width: u32, height: u32) -> Arc<ImageSurface> {
        Arc::new(ImageSurface {
            width,
            height,
            rgba: vec![255; (width * height * 4) as usize],
        })
    }

    fn image(width: u16, height: u16) -> LogoObject {
        LogoObject::Image(ImageLogo {
            source: LogoSource::Png(b"png"),
            box_cells: (width, height),
        })
    }

    fn single_step(object: LogoObject, fallback: LogoObject) -> Logo {
        Logo {
            mode: LogoMode::One { object },
            fallback_one: fallback,
            fallback_text: None,
        }
    }

    fn ctx(art: &LogoArt, protocol: ImageProtocol, cell_px: (u16, u16)) -> StageCtx<'_> {
        StageCtx {
            protocol,
            cell_px,
            art,
        }
    }

    #[test]
    fn an_image_without_resolved_pixels_falls_back() {
        let logo = single_step(image(10, 4), LogoObject::Art("F"));
        let art = LogoArt::default();
        let stage = select_stage(&logo, 80, 10, &ctx(&art, ImageProtocol::Sixel, (8, 16)));
        assert_eq!(
            stage,
            HeroStage::Single(HeroItem {
                content: HeroContent::Art(vec!["F"]),
                cells: (1, 1),
                ink: (0, 0),
            })
        );
    }

    #[test]
    fn a_resolved_image_uses_its_actual_cells() {
        let logo = single_step(image(10, 4), LogoObject::Art("F"));
        let mut art = LogoArt::default();
        art.set(SLOT_PRIMARY, surface(32, 32));
        let stage = select_stage(&logo, 80, 10, &ctx(&art, ImageProtocol::Sixel, (8, 16)));
        let HeroStage::Single(item) = &stage else {
            panic!("像素就绪应出图: {stage:?}");
        };
        assert_eq!(item.cells, (4, 2));
        assert!(matches!(
            &item.content,
            HeroContent::Image {
                slot: SLOT_PRIMARY,
                ..
            }
        ));
    }

    #[test]
    fn an_image_object_needs_the_graphics_protocol() {
        let logo = single_step(image(10, 4), LogoObject::Art("F"));
        let mut art = LogoArt::default();
        art.set(SLOT_PRIMARY, surface(32, 32));
        let stage = select_stage(&logo, 80, 10, &ctx(&art, ImageProtocol::Halfblocks, (1, 2)));
        assert!(
            matches!(stage, HeroStage::Single(item) if matches!(item.content, HeroContent::Art(_)))
        );
    }

    #[test]
    fn halfblocks_render_without_graphics() {
        let logo = single_step(
            LogoObject::Halfblocks(ImageLogo {
                source: LogoSource::Png(b"png"),
                box_cells: (4, 2),
            }),
            LogoObject::Art("F"),
        );
        let mut art = LogoArt::default();
        art.set(SLOT_PRIMARY, surface(4, 4));
        let stage = select_stage(&logo, 80, 10, &ctx(&art, ImageProtocol::Halfblocks, (1, 2)));
        let HeroStage::Single(item) = &stage else {
            panic!("半块不依赖图形协议: {stage:?}");
        };
        assert_eq!(item.cells, (4, 2));
        assert!(matches!(&item.content, HeroContent::Halfblocks { .. }));
    }

    #[test]
    fn halfblocks_stay_hidden_when_images_are_off() {
        let logo = single_step(
            LogoObject::Halfblocks(ImageLogo {
                source: LogoSource::Png(b"png"),
                box_cells: (4, 2),
            }),
            LogoObject::Art("F"),
        );
        let mut art = LogoArt::default();
        art.set(SLOT_PRIMARY, surface(4, 4));
        let stage = select_stage(&logo, 80, 10, &ctx(&art, ImageProtocol::None, (1, 2)));
        assert!(
            matches!(stage, HeroStage::Single(item) if matches!(item.content, HeroContent::Art(_)))
        );
    }

    #[test]
    fn jobs_skip_settled_slots() {
        let object = image(10, 4);
        let mut art = LogoArt::default();
        let request = job(SLOT_PRIMARY, &object, ImageProtocol::Sixel, &art).unwrap();
        assert_eq!(request.kind, LogoImageKind::Image);
        art.set(SLOT_PRIMARY, surface(8, 16));
        assert!(job(SLOT_PRIMARY, &object, ImageProtocol::Sixel, &art).is_none());
        art.fail(SLOT_RIGHT);
        assert!(job(SLOT_RIGHT, &object, ImageProtocol::Sixel, &art).is_none());
    }
}
