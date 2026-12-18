//! 宽度解算与版面缓存：最小宽、硬下限、折叠顺序、上一帧的矩形
//!
//! 解算先给每列最小宽，剩余按权重回补；放不下就按硬下限压缩，仍放不下再从
//! 最右的非焦点列开始折叠。折叠只影响本模块的产物，列本身原样留着。

use tui_render::Rect;

use super::{DEFAULT_WEIGHT, MIN_WEIGHT, Screen, WindowId, WindowManager};

/// 对话与落地页的最小列宽：输入卡与够读的正文都要摆得下
pub(crate) const CHAT_MIN_WIDTH: u16 = 44;
/// 列表类的最小列宽：放下两段文本即可
pub(super) const LIST_MIN_WIDTH: u16 = 28;
/// 轨迹屏的最小列宽：类型徽标 6 格加缩进之后，正文还留得下工具名
pub(crate) const TRAJECTORY_MIN_WIDTH: u16 = 34;
/// 供应商管理的最小列宽：左列表 + 右表单在双栏下都要读得下去
pub(crate) const PROVIDERS_MIN_WIDTH: u16 = 62;
/// 对话与落地页的硬下限：再窄就折叠，不再压正文
const CHAT_HARD_MIN_WIDTH: u16 = 36;
/// 列表类的硬下限
const LIST_HARD_MIN_WIDTH: u16 = 24;
/// 供应商管理的硬下限：单栏表单仍要放下标签与值
const PROVIDERS_HARD_MIN_WIDTH: u16 = 42;
/// 轨迹屏的硬下限，与列表类同档
const TRAJECTORY_HARD_MIN_WIDTH: u16 = 28;
/// 子屏最小列数：轨迹抬头与折叠行在这个宽度下还读得下去
pub(crate) const INSET_MIN_WIDTH: u16 = 34;
/// 子屏最多占这么多列：再宽就该单开一列了
const INSET_MAX_WIDTH: u16 = 56;
/// 子屏占列宽的比例
const INSET_SHARE: u16 = 45;

/// 这一列右侧能给出多少列做子屏槽位
///
/// 先按列宽的比例取，夹在子屏的上下限里，再让宿主屏留住自己的最小宽与一列
/// 分隔；连子屏最小宽都留不出来就返回 `None`，宿主这一帧当没有槽位
pub(crate) fn inset_room(width: u16, host: &Screen) -> Option<u16> {
    let room = width.saturating_sub(min_width(host).saturating_add(1));
    (room >= INSET_MIN_WIDTH).then(|| {
        percent_of(width, INSET_SHARE)
            .clamp(INSET_MIN_WIDTH, INSET_MAX_WIDTH)
            .min(room)
    })
}

/// 屏的最小列宽：对话要放下输入卡与够读的正文，列表类只要放下两段文本
pub(crate) fn min_width(screen: &Screen) -> u16 {
    match screen {
        Screen::Chat(_) | Screen::Launchpad => CHAT_MIN_WIDTH,
        Screen::Trajectory(_) => TRAJECTORY_MIN_WIDTH,
        Screen::Providers => PROVIDERS_MIN_WIDTH,
        Screen::Guide
        | Screen::Sessions
        | Screen::Settings
        | Screen::Help
        | Screen::Doctor
        | Screen::Files(_) => LIST_MIN_WIDTH,
    }
}

/// 屏的硬下限：压缩档的底，低于它宁可折叠
fn hard_min_width(screen: &Screen) -> u16 {
    match screen {
        Screen::Chat(_) | Screen::Launchpad => CHAT_HARD_MIN_WIDTH,
        Screen::Trajectory(_) => TRAJECTORY_HARD_MIN_WIDTH,
        Screen::Providers => PROVIDERS_HARD_MIN_WIDTH,
        Screen::Guide
        | Screen::Sessions
        | Screen::Settings
        | Screen::Help
        | Screen::Doctor
        | Screen::Files(_) => LIST_HARD_MIN_WIDTH,
    }
}

/// 拖动时这一列的下限：已经低于最小宽说明整帧在压缩档，用硬下限接住
pub(super) fn drag_floor(screen: &Screen, width: u16) -> u16 {
    if width < min_width(screen) {
        hard_min_width(screen)
    } else {
        min_width(screen)
    }
}

/// 百分比的列数：四舍五入，超过 100% 按 100% 算
pub(super) fn percent_of(base: u16, percent: u16) -> u16 {
    let scaled = u32::from(base) * u32::from(percent.min(100));
    u16::try_from((scaled + 50) / 100).unwrap_or(u16::MAX)
}

/// 目标列数反解权重：其余列按权重分剩下的，让新列刚好拿到 `target`
///
/// 目标已经吃掉可用宽时给满权重：其余列先按最小宽钉住，新列拿剩下的
pub(super) fn weight_for(target: u16, others: u32, available: u16) -> u16 {
    let remaining = available.saturating_sub(target);
    if remaining == 0 {
        return u16::MAX;
    }
    let weight = u64::from(target) * u64::from(others);
    let weight = weight.div_ceil(u64::from(remaining));
    u16::try_from(weight).unwrap_or(u16::MAX).max(MIN_WEIGHT)
}

/// 一列在整帧里的位置；分隔列不在其中
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placed {
    pub id: WindowId,
    pub rect: Rect,
}

/// 上一帧的版面：点击归列、滚轮路由与补帧都读它
#[derive(Debug, Default)]
pub(super) struct LayoutCache {
    frame_width: u16,
    rects: Vec<Placed>,
    folded: Vec<WindowId>,
}

/// 一帧的列版面：画出来的列与被折叠的列
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub placed: Vec<Placed>,
    /// 放不下而没画的列；身份、绑定与返回栈都还在，宽回来就恢复
    pub folded: Vec<WindowId>,
}

impl WindowManager {
    /// 再放一列最小宽 `min` 的列：放不下返回还差多少列宽
    pub fn fits(&self, min: u16, total: u16) -> Result<(), u16> {
        let probe = self
            .items
            .iter()
            .map(|column| (min_width(&column.screen), column.weight))
            .chain(std::iter::once((min, DEFAULT_WEIGHT)));
        match widths_of(probe, total) {
            Some(_) => Ok(()),
            None => Err(self.needed(min).saturating_sub(total)),
        }
    }

    /// 放下一列最小宽 `min` 的列至少要多少列宽：现有各列的最小宽之和加分隔列
    fn needed(&self, min: u16) -> u16 {
        let columns = self
            .items
            .iter()
            .map(|column| min_width(&column.screen))
            .fold(0u16, u16::saturating_add);
        let separators = u16::try_from(self.items.len()).unwrap_or(u16::MAX);
        columns.saturating_add(min).saturating_add(separators)
    }

    /// 严格解算：任何一列低于最小宽就返回 `None`
    pub fn widths(&self, total: u16) -> Option<Vec<u16>> {
        widths_of(
            self.items
                .iter()
                .map(|column| (min_width(&column.screen), column.weight)),
            total,
        )
    }

    /// 每列在整帧里的矩形，列与列之间留一列分隔
    ///
    /// 三档解算：严格最小宽放得下就照常排；否则按硬下限压缩；仍放不下就从最右
    /// 开始折叠非焦点列，直到放得下。只剩焦点列还放不下时让它吃满整帧
    pub fn layout(&mut self, width: u16, height: u16) -> Plan {
        let (keep, folded, widths) = self.solve(width);
        for (slot, index) in keep.iter().enumerate() {
            self.items[*index].width = widths[slot];
        }
        let mut placed = Vec::with_capacity(widths.len());
        let mut x = 0u16;
        for (slot, index) in keep.iter().enumerate() {
            if slot > 0 {
                x = x.saturating_add(1);
            }
            let column = &self.items[*index];
            let column_width = widths[slot];
            placed.push(Placed {
                id: column.id,
                rect: Rect::new(x, 0, column_width, height),
            });
            x = x.saturating_add(column_width);
        }
        Plan { placed, folded }
    }

    /// 当前宽度下会被折叠的列
    ///
    /// 折叠只由宽度决定：`sync` 在 render 之前就要按它过滤请求与补帧
    pub fn folded_at(&self, width: u16) -> Vec<WindowId> {
        self.solve(width).1
    }

    /// 折叠列相对焦点列的位置：左侧折叠、右侧折叠
    ///
    /// `render_columns` 据此挑 `«` / `»`，`column_at` 据此避开标记格
    pub(crate) fn fold_sides(&self, folded: &[WindowId]) -> (bool, bool) {
        let mut left = false;
        let mut right = false;
        for id in folded {
            match self.index_of(*id) {
                Some(index) if index < self.focused => left = true,
                Some(index) if index > self.focused => right = true,
                _ => {}
            }
        }
        (left, right)
    }

    /// 一帧的宽度解算：保留的列、折叠的列与各列宽度
    fn solve(&self, width: u16) -> (Vec<usize>, Vec<WindowId>, Vec<u16>) {
        let mut keep: Vec<usize> = (0..self.items.len()).collect();
        let mut folded = Vec::new();
        let widths = loop {
            let column = |index: &usize| &self.items[*index];
            let strict = keep
                .iter()
                .map(|index| (min_width(&column(index).screen), column(index).weight));
            if let Some(widths) = widths_of(strict, width) {
                break widths;
            }
            let hard = keep
                .iter()
                .map(|index| (hard_min_width(&column(index).screen), column(index).weight));
            if let Some(widths) = widths_of(hard, width) {
                break widths;
            }
            let Some(position) = keep.iter().rposition(|index| *index != self.focused) else {
                // 只剩焦点列：不再折叠，压破硬下限也不画空列
                break vec![width];
            };
            folded.push(self.items[keep[position]].id);
            keep.remove(position);
        };
        (keep, folded, widths)
    }

    /// 上一帧的整帧宽度：新列放不放得下、折叠与点击归列都按它算
    pub(crate) fn frame_width(&self) -> u16 {
        self.layout.frame_width
    }

    pub(crate) fn set_frame_width(&mut self, width: u16) {
        self.layout.frame_width = width;
    }

    pub(crate) fn rects(&self) -> &[Placed] {
        &self.layout.rects
    }

    pub(crate) fn folded(&self) -> &[WindowId] {
        &self.layout.folded
    }

    pub(crate) fn set_layout(&mut self, rects: Vec<Placed>, folded: Vec<WindowId>) {
        self.layout.rects = rects;
        self.layout.folded = folded;
    }

    /// 折叠集合跟着当前宽度与焦点走：对账前先对齐，不能读上一帧的表
    pub(crate) fn refresh_folded(&mut self) {
        if self.layout.frame_width > 0 {
            self.layout.folded = self.folded_at(self.layout.frame_width);
        }
    }
}

/// 宽度解算：可用宽 = 总宽 − 分隔列，按权重分，分不到最小宽的列钉在最小宽上，
/// 让出的份额由其余列按权重重分
fn widths_of(columns: impl Iterator<Item = (u16, u16)>, total: u16) -> Option<Vec<u16>> {
    let spec: Vec<(u16, u16)> = columns.collect();
    if spec.is_empty() {
        return None;
    }
    let separators = u16::try_from(spec.len() - 1).ok()?;
    let available = total.checked_sub(separators)?;
    let floor = spec.iter().map(|(min, _)| *min).collect::<Vec<_>>();
    if available < floor.iter().copied().fold(0u16, u16::saturating_add) {
        return None;
    }
    let weights: Vec<u64> = spec
        .iter()
        .map(|(_, weight)| u64::from(*weight).max(1))
        .collect();
    let mut pinned = vec![false; spec.len()];
    let mut widths = floor.clone();
    loop {
        let used = widths
            .iter()
            .zip(&pinned)
            .filter(|(_, pinned)| **pinned)
            .map(|(width, _)| *width)
            .fold(0u16, u16::saturating_add);
        let free = available.saturating_sub(used);
        let weight_sum: u64 = weights
            .iter()
            .zip(&pinned)
            .filter(|(_, pinned)| !**pinned)
            .map(|(weight, _)| *weight)
            .sum();
        if weight_sum == 0 {
            break;
        }
        let mut changed = false;
        for index in 0..widths.len() {
            if pinned[index] {
                continue;
            }
            let share = u64::from(free) * weights[index] / weight_sum;
            let share = u16::try_from(share).unwrap_or(u16::MAX);
            if share < floor[index] {
                pinned[index] = true;
                widths[index] = floor[index];
                changed = true;
            } else {
                widths[index] = share;
            }
        }
        if !changed {
            break;
        }
    }
    // 整除丢掉的零头（少于列数）给最左的列，总宽与可用宽精确相等
    let assigned = widths.iter().copied().fold(0u16, u16::saturating_add);
    let mut leftover = available.saturating_sub(assigned);
    let mut index = 0;
    while leftover > 0 {
        let slot = index % widths.len();
        widths[slot] = widths[slot].saturating_add(1);
        leftover -= 1;
        index += 1;
    }
    Some(widths)
}
