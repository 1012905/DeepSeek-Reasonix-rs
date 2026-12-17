//! 内置图片资产：按清单生成的尺寸档、主题变体与 Sixel 预编码
//!
//! 构建期由 media/build.rs 调用 xtask 生成器写入 OUT_DIR；运行期只查表，
//! 运行期只查表。分组与处理器由 `assets/assets.toml` 声明，组名只是数据

mod generated {
    include!(concat!(
        env!("OUT_DIR"),
        "/stage/crates/media/src/asset/generated.rs"
    ));
}

use std::collections::BTreeSet;

use generated::{ASSETS, ENCODED_BYTES, GROUPS};

/// 全部记录预编码载荷的总字节数
pub const ASSET_ENCODED_BYTES: usize = ENCODED_BYTES;

/// 资产引用：分组 + 文件 id
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssetRef {
    pub group: &'static str,
    pub id: &'static str,
}

impl AssetRef {
    pub const fn new(group: &'static str, id: &'static str) -> Self {
        Self { group, id }
    }
}

/// 生成配方：ladder 按像素边长，tiers 按终端格宽
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssetRecipe {
    Ladder,
    Tiers,
}

/// 主题变体的固定色；tint 只替换非透明像素的 RGB
#[derive(Debug, Clone, Copy)]
pub(crate) struct AssetVariantDef {
    pub name: &'static str,
    pub color: [u8; 3],
}

/// 一个生成分组的运行期元数据
#[derive(Debug)]
pub(crate) struct AssetGroup {
    pub name: &'static str,
    pub recipe: AssetRecipe,
    pub variants: &'static [AssetVariantDef],
    pub sizes: &'static [u32],
    pub columns: Option<u16>,
    pub rows: Option<u16>,
}

/// 一条生成记录：某个分组、id、变体与尺寸档
#[derive(Debug)]
pub struct AssetRecord {
    pub group: &'static str,
    pub id: &'static str,
    pub variant: Option<&'static str>,
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: &'static [u8],
    pub sixel: &'static str,
    /// SVG 源；阶梯外尺寸需要运行期栅格化时才有
    pub source: Option<&'static [u8]>,
}

/// 选中的档位与它在当前格像素下占的格数
#[derive(Debug, Clone, Copy)]
pub struct AssetFit {
    pub art: &'static AssetRecord,
    pub columns: u16,
    pub rows: u16,
}

/// 解析 `group/id` 并查表；id 可以包含 `/`
pub fn resolve(text: &str) -> Option<AssetRef> {
    let (group, id) = text.split_once('/')?;
    find(group, id)
}

/// 按分组与文件名 id 查找静态引用
pub fn find(group: &str, id: &str) -> Option<AssetRef> {
    ASSETS
        .iter()
        .find(|record| record.group == group && record.id == id)
        .map(|record| AssetRef {
            group: record.group,
            id: record.id,
        })
}

pub fn groups() -> impl Iterator<Item = &'static str> {
    GROUPS.iter().map(|group| group.name)
}

pub fn sizes(name: &str) -> Option<&'static [u32]> {
    group(name).map(|group| group.sizes)
}

/// 分组内全部记录的 Sixel 总字节
pub fn encoded_bytes(name: &str) -> usize {
    ASSETS
        .iter()
        .filter(|record| record.group == name)
        .map(|record| record.sixel.len())
        .sum()
}

/// 分组内的唯一 id，按生成顺序
pub fn ids(group_name: &str) -> impl Iterator<Item = &'static str> + '_ {
    let mut seen = BTreeSet::new();
    ASSETS
        .iter()
        .filter(move |record| record.group == group_name && seen.insert(record.id))
        .map(|record| record.id)
}

/// ladder 组：目标边长贴近阶梯时复用预编码；差太多返回 `None`，交给运行时栅格化
pub fn reuse(
    asset: AssetRef,
    variant: Option<&'static str>,
    edge: u32,
) -> Option<&'static AssetRecord> {
    let group = group(asset.group)?;
    if group.recipe != AssetRecipe::Ladder {
        return None;
    }
    let record = group
        .sizes
        .iter()
        .rev()
        .copied()
        .filter(|size| *size <= edge)
        .find_map(|size| find_record(asset, variant, size))?;
    // 允许目标比阶梯大 12.5%，避免为几像素差异丢掉预编码
    (record.size.saturating_add(record.size / 8) >= edge).then_some(record)
}

/// tiers 组：按终端实际格像素挑能完整落进格盒的最大档
pub fn fit(asset: AssetRef, cell_px: (u16, u16)) -> Option<AssetFit> {
    let group = group(asset.group)?;
    if group.recipe != AssetRecipe::Tiers {
        return None;
    }
    let columns_limit = group.columns?;
    let rows_limit = group.rows?;
    let cell_w = u32::from(cell_px.0.max(1));
    let cell_h = u32::from(cell_px.1.max(1));
    ASSETS
        .iter()
        .filter(|record| {
            record.group == asset.group && record.id == asset.id && record.variant.is_none()
        })
        .filter_map(|art| {
            let columns = u16::try_from(art.width.div_ceil(cell_w)).ok()?;
            let rows = u16::try_from(art.height.div_ceil(cell_h)).ok()?;
            (columns <= columns_limit && rows <= rows_limit).then_some(AssetFit {
                art,
                columns,
                rows,
            })
        })
        .max_by_key(|fit| fit.art.width)
}

/// 固定尺寸资产（ladder 组）：直接取最大的一档，不做格盒适配
pub fn fixed(asset: AssetRef) -> Option<&'static AssetRecord> {
    let group = group(asset.group)?;
    if group.recipe != AssetRecipe::Ladder {
        return None;
    }
    ASSETS
        .iter()
        .filter(|record| {
            record.group == asset.group && record.id == asset.id && record.variant.is_none()
        })
        .max_by_key(|record| record.size)
}

/// 资产是否按格像素分档，可作为需要格盒适配的用途
pub fn fits_cells(asset: AssetRef) -> bool {
    group(asset.group).is_some_and(|group| group.recipe == AssetRecipe::Tiers)
}

/// 变体的固定色；运行时回退栅格化需要它重新着色
pub(crate) fn variant_color(group_name: &str, variant: &str) -> Option<[u8; 3]> {
    group(group_name)?
        .variants
        .iter()
        .find(|definition| definition.name == variant)
        .map(|definition| definition.color)
}

/// 资产的 SVG 回退源；位图资产没有
pub(crate) fn source(asset: AssetRef) -> Option<&'static [u8]> {
    ASSETS
        .iter()
        .find(|record| record.group == asset.group && record.id == asset.id)
        .and_then(|record| record.source)
}

fn group(name: &str) -> Option<&'static AssetGroup> {
    GROUPS.iter().find(|group| group.name == name)
}

fn find_record(asset: AssetRef, variant: Option<&str>, size: u32) -> Option<&'static AssetRecord> {
    ASSETS.iter().find(|record| {
        record.group == asset.group
            && record.id == asset.id
            && record.variant == variant
            && record.size == size
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check() -> AssetRef {
        find("icons", "check").expect("generated check icon")
    }

    fn rikka() -> AssetRef {
        find("portraits", "rikka").expect("generated rikka asset")
    }

    #[test]
    fn every_record_matches_its_pixels_and_payload() {
        for record in ASSETS {
            assert!(record.width > 0 && record.height > 0);
            assert_eq!(
                record.rgba.len(),
                (record.width * record.height * 4) as usize
            );
            assert!(!record.sixel.is_empty());
        }
    }

    #[test]
    fn every_group_has_records() {
        for group in GROUPS {
            assert!(
                ASSETS.iter().any(|record| record.group == group.name),
                "{} has no records",
                group.name
            );
        }
    }

    #[test]
    fn every_ladder_variant_has_each_ladder_size() {
        for group in GROUPS {
            if group.recipe != AssetRecipe::Ladder {
                continue;
            }
            let variants: Vec<Option<&str>> = if group.variants.is_empty() {
                vec![None]
            } else {
                group
                    .variants
                    .iter()
                    .map(|definition| Some(definition.name))
                    .collect()
            };
            for id in ids(group.name) {
                for variant in &variants {
                    for size in group.sizes {
                        assert!(
                            find_record(AssetRef::new(group.name, id), *variant, *size).is_some(),
                            "{} {} {:?} {size}px missing",
                            group.name,
                            id,
                            variant
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn reuse_only_accepts_nearby_ladder_sizes() {
        assert!(reuse(check(), Some("light"), 32).is_some());
        assert!(reuse(check(), Some("light"), 34).is_some());
        assert!(reuse(check(), Some("light"), 30).is_none());
        assert!(reuse(check(), Some("light"), 100).is_none());
        assert!(reuse(check(), Some("light"), 8).is_none());
    }

    #[test]
    fn tiers_pick_the_largest_tier_that_fits_the_cell_box() {
        for (cell_px, width, columns, rows) in [
            ((8, 16), 221, 28, 13),
            ((9, 18), 221, 25, 12),
            ((10, 20), 276, 28, 13),
            ((11, 22), 276, 26, 12),
            ((12, 24), 331, 28, 13),
        ] {
            let fit = fit(rikka(), cell_px).unwrap_or_else(|| panic!("{cell_px:?} fits"));
            assert_eq!(
                (fit.art.width, fit.columns, fit.rows),
                (width, columns, rows),
                "{cell_px:?}"
            );
        }
        assert!(fit(rikka(), (7, 14)).is_none());
        assert!(fit(check(), (8, 16)).is_none());
    }

    #[test]
    fn refs_resolve_from_group_and_id() {
        assert_eq!(find("icons", "gear"), Some(AssetRef::new("icons", "gear")));
        assert_eq!(find("icons", "missing"), None);
        assert_eq!(
            resolve("icons/chevron-right"),
            find("icons", "chevron-right")
        );
        assert_eq!(resolve("icons"), None);
        assert_eq!(resolve("missing/gear"), None);
        assert_eq!(
            ids("icons").collect::<Vec<_>>(),
            vec!["check", "chevron-right", "close", "gear", "info", "warning"]
        );
    }

    #[test]
    fn variants_expose_their_generated_colors() {
        assert_eq!(variant_color("icons", "light"), Some([0x2b, 0x2b, 0x2b]));
        assert_eq!(variant_color("icons", "dark"), Some([0xe8, 0xe8, 0xe8]));
        assert_eq!(variant_color("icons", "missing"), None);
        assert_eq!(variant_color("portraits", "light"), None);
    }

    #[test]
    fn groups_report_their_encoded_bytes() {
        assert!(encoded_bytes("icons") > 0);
        assert!(encoded_bytes("portraits") > 0);
        assert_eq!(
            groups().map(encoded_bytes).sum::<usize>(),
            ASSET_ENCODED_BYTES
        );
        assert_eq!(encoded_bytes("missing"), 0);
    }
}
