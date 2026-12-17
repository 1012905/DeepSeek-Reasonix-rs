//! Global 常驻表：内置资产的像素解一次就留着
//!
//! 这里不是缓存：条目永不淘汰，也不占成品预算。放进这个体系是因为它与成品
//! 缓存同源于协议与格像素——作废时机一样。之前名片行每次重建都复制一遍整张
//! RGBA，`Arc` 指针跟着变，终端编码缓存也随之失效

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tui_media::asset::{self, AssetRef};
use tui_render::ImageSurface;

/// 名片头像的成品：像素、预编码与占格
#[derive(Debug, Clone)]
pub struct PortraitArt {
    pub surface: Arc<ImageSurface>,
    /// 编译期的 Sixel；终端按协议决定用不用
    pub encoded: Arc<str>,
    pub columns: u16,
    pub rows: u16,
}

/// 常驻表的键：资产与终端格像素
type PortraitKey = (AssetRef, (u16, u16));
/// 解好的头像；`None` 表示这个资产在这个格尺寸下排不进格盒
type Portraits = HashMap<PortraitKey, Option<Arc<PortraitArt>>>;

/// 键是资产与终端格像素：同一个资产在一个格尺寸下只有一份像素
#[derive(Debug, Default)]
pub struct Pinned {
    portraits: Mutex<Portraits>,
}

impl Pinned {
    /// 头像成品；资产不在格盒配方里时返回 `None`，负结果也记下，免得每行重查
    pub fn portrait(&self, avatar: AssetRef, cell_px: (u16, u16)) -> Option<Arc<PortraitArt>> {
        let mut portraits = self
            .portraits
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(hit) = portraits.get(&(avatar, cell_px)) {
            return hit.clone();
        }
        let built = asset::fit(avatar, cell_px).map(|fit| {
            Arc::new(PortraitArt {
                surface: Arc::new(ImageSurface {
                    width: fit.art.width,
                    height: fit.art.height,
                    rgba: fit.art.rgba.to_vec(),
                }),
                encoded: Arc::from(fit.art.sixel),
                columns: fit.columns,
                rows: fit.rows,
            })
        });
        portraits.insert((avatar, cell_px), built.clone());
        built
    }

    /// 协议或格像素变了：旧像素不再对应终端，连键一起丢
    pub fn clear(&self) {
        self.portraits
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生成好的内置头像；`portraits` 组恒有至少一条记录
    fn avatar() -> AssetRef {
        let id = asset::ids("portraits").next().expect("portraits group");
        asset::find("portraits", id).expect("generated record")
    }

    #[test]
    fn one_asset_keeps_one_surface_per_cell_size() {
        let avatar = avatar();
        let pinned = Pinned::default();
        let first = pinned.portrait(avatar, (8, 16)).expect("tier fit");
        let second = pinned.portrait(avatar, (8, 16)).expect("hit");
        assert!(
            Arc::ptr_eq(&first.surface, &second.surface),
            "同一个格尺寸必须复用同一份像素，指针变了终端编码缓存就失效"
        );

        let other = pinned.portrait(avatar, (12, 24)).expect("tier fit");
        assert!(
            !Arc::ptr_eq(&first.surface, &other.surface),
            "格尺寸不同就是另一份成品"
        );
    }

    #[test]
    fn clearing_forgets_the_pixels() {
        let avatar = avatar();
        let pinned = Pinned::default();
        let first = pinned.portrait(avatar, (8, 16)).expect("tier fit");
        pinned.clear();
        let rebuilt = pinned.portrait(avatar, (8, 16)).expect("tier fit");
        assert!(!Arc::ptr_eq(&first.surface, &rebuilt.surface));
    }
}
