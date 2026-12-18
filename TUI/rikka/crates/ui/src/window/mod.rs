//! 窗口管理器：列与浮层的唯一所有者
//!
//! 列的身份、宽度解算与焦点，浮层的栈与生命周期，都在这里；绑定与关闭类变更
//! （弹栈、关列、收窗、会话归位）统一经 [`WindowManager::apply`]，别处不再各自关列、各自收窗
//!
//! 只有横向一排列，宽度存权重：解算先给每列最小宽，剩余按权重回补，整除丢掉
//! 的零头给最左的列，总宽精确。放不下就拒绝新列，不挤已有列
//!
//! 终端缩窄走三档：严格最小宽 → 硬下限压缩 → 折叠最右的非焦点列。折叠只改
//! [`WindowManager::layout`] 的产物，`Column` 的屏幕、权重与返回栈原样留着，宽度回来
//! 重新解算就恢复
//!
//! 根屏是落地页：最后一列关掉、返回栈弹空都回它。`Chat` 带会话，每列最多
//! 一个会话，同会话全帧唯一——进对话列只走 `open_chat`，`show` 只管导航屏。
//! 单例屏同时只显示一份：换屏或开新列前，先摘掉别列返回栈里的同名条目
//!
//! 分隔线可以按住拖动：只改相邻两列的宽度，其余列保持按下时的实际宽。权重
//! 在拖动时改写成「末次实际宽」，所以三列以上也不会被比例带偏；折叠列保留
//! 末次宽，宽回来接得上
//!
//! 子模块按职责分工：`layout` 宽度解算与版面缓存、`columns` 整帧列合成与分隔线、
//! `inset` 列内子屏、`resize` 拖拽与键盘调宽、`overlay` 浮层栈转发、
//! `apply` 关闭类 Op 执行、`bind` 屏生命周期绑定与结算
//!
//! 列里还能嵌一块子屏：宿主屏报出槽位矩形，子屏的视图画在那里。子屏不进列宽
//! 解算、不进返回栈，宿主屏一换就跟着收；细节见 [`inset`]

use tui_model::SessionId;

use crate::popups::Stack;
use crate::{BACK_STACK_MAX, Screen};

mod apply;
mod bind;
mod columns;
mod inset;
mod layout;
mod op;
mod overlay;
mod resize;

pub use bind::AnchorLife;
pub(crate) use inset::{Inset, InsetId, InsetPlan, Slot};
pub(crate) use layout::{CHAT_MIN_WIDTH, Placed, TRAJECTORY_MIN_WIDTH, min_width};
pub use op::OpenWidth;
pub(crate) use op::{Applied, CloseScope, Op, Target};

use self::layout::LayoutCache;
use self::resize::ResizeDrag;

/// 窗格的身份：只增不改，关掉的窗格不会把身份让给新窗格
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(u64);

impl WindowId {
    /// 命中 id 里用的稳定编号：列身份只增不改，编号可以跨帧复用
    pub(crate) const fn raw(self) -> u64 {
        self.0
    }
}

/// 键盘当前归谁：可见浮层栈顶，否则焦点列里的子屏，再否则焦点列
///
/// `overlay` 是浮层在栈里的位置，只在一次消息内有效；结构一变就要重取
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FocusPath {
    pub column: WindowId,
    /// 焦点列里拿键盘的那块子屏
    pub inset: Option<InsetId>,
    pub overlay: Option<usize>,
}

/// 分隔线的命中 id：左邻列的身份决定，跨帧不变
pub(crate) const DIVIDER_PREFIX: &str = "pane:divider:";

pub(crate) fn divider_id(left: WindowId) -> String {
    format!("{DIVIDER_PREFIX}{}", left.raw())
}

/// 新列的权重：两列同权重就等于平分可用宽度
const DEFAULT_WEIGHT: u16 = 100;
const MIN_WEIGHT: u16 = 1;

#[derive(Debug)]
pub(crate) struct Column {
    pub id: WindowId,
    pub screen: Screen,
    /// 宽度权重：解算时只占比例，下限由屏决定
    pub weight: u16,
    /// 最近一次实际排出来的列宽；拖动按它换算，折叠列保留末次
    pub width: u16,
    /// 被替换下来的屏；`Back` 先弹它，弹空才回根屏
    pub back: Vec<Screen>,
    /// 列内子屏：宿主屏里的一块，宽由宿主的槽位给，不进列宽解算
    pub insets: Vec<Inset>,
}

/// 新开列的结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Open {
    /// 同身份的列已经开着，只换了焦点
    Focused,
    Opened(WindowId),
    /// 放不下：还差多少列
    TooNarrow(u16),
}

#[derive(Debug)]
pub(crate) struct WindowManager {
    items: Vec<Column>,
    focused: usize,
    next_id: u64,
    /// 子屏身份：与列身份同一套只增不改
    next_inset: u64,
    /// 键盘是否交给焦点列里的某一块子屏
    focused_inset: Option<InsetId>,
    drag: Option<ResizeDrag>,
    overlays: Stack,
    layout: LayoutCache,
    bindings: Vec<bind::Binding>,
}

impl Default for WindowManager {
    fn default() -> Self {
        Self::single(Screen::Launchpad)
    }
}

impl WindowManager {
    pub fn single(screen: Screen) -> Self {
        Self {
            items: vec![Column {
                id: WindowId(0),
                screen,
                weight: DEFAULT_WEIGHT,
                width: 0,
                back: Vec::new(),
                insets: Vec::new(),
            }],
            focused: 0,
            next_id: 1,
            next_inset: 0,
            focused_inset: None,
            drag: None,
            overlays: Stack::default(),
            layout: LayoutCache::default(),
            bindings: Vec::new(),
        }
    }

    pub fn items(&self) -> &[Column] {
        &self.items
    }

    /// 焦点列下标：列会被折叠，生产路径一律按 `WindowId` 找列
    #[cfg(test)]
    pub fn focused_index(&self) -> usize {
        self.focused
    }

    pub fn focused(&self) -> &Column {
        &self.items[self.focused]
    }

    pub fn screen(&self) -> &Screen {
        &self.focused().screen
    }

    /// 焦点列里的会话；停在页面上的列不算，它给的是一张页
    pub fn focused_chat(&self) -> Option<&SessionId> {
        match self.screen() {
            Screen::Chat(session) => Some(session),
            _ => None,
        }
    }

    /// 焦点列换屏并压返回栈；同屏不算导航
    ///
    /// 只接导航屏：`Chat(_)` 只从 `open_chat` 进，这里直接拒绝，否则同一会话
    /// 可能被两列各绑一次，同一帧的 namespace 也会撞
    pub fn show(&mut self, screen: Screen) -> bool {
        if matches!(&screen, Screen::Chat(_)) {
            return false;
        }
        if self.items[self.focused].screen == screen {
            return false;
        }
        self.drag = None;
        // 单例屏同时只显示一份：别列返回栈里停着的同一屏是失效历史，先摘掉，
        // 否则那一列 `Esc` 弹回来会在两列同时显示
        if screen.is_navigation() {
            self.unpark(&screen, Some(self.focused));
        }
        let column = &mut self.items[self.focused];
        if column.back.len() == BACK_STACK_MAX {
            column.back.remove(0);
        }
        column.back.push(column.screen.clone());
        column.screen = screen;
        true
    }

    /// 把会话放进指定列，返回这一列原来绑的会话（被顶替的，调用方负责 detach）
    ///
    /// 会话已有一列在显示就只聚焦；停在别的列的返回栈里就把那列叫回来；
    /// 都没有才占用目标列。从导航页进入时把页面压进返回栈（`Esc` 回得去），
    /// 栈里的会话随这次进入被顶掉；目标列已经不在了就退回焦点列
    pub fn open_chat_at(&mut self, session: &SessionId, at: WindowId) -> Option<SessionId> {
        self.place_chat(session, at, false)
    }

    /// 同 [`Self::open_chat_at`]，但落地页来源也压进返回栈
    ///
    /// 落地页选中最近会话走这条：`Esc` 从对话退回落地页，而不是无栈可退
    pub(crate) fn push_chat_at(&mut self, session: &SessionId, at: WindowId) -> Option<SessionId> {
        self.place_chat(session, at, true)
    }

    fn place_chat(
        &mut self,
        session: &SessionId,
        at: WindowId,
        push_launchpad: bool,
    ) -> Option<SessionId> {
        self.drag = None;
        let screen = Screen::Chat(session.clone());
        if let Some(index) = self.items.iter().position(|column| column.screen == screen) {
            self.focused = index;
            self.focused_inset = None;
            return None;
        }
        let parked = self
            .items
            .iter()
            .position(|column| column.back.contains(&screen));
        let index = parked.unwrap_or_else(|| {
            self.items
                .iter()
                .position(|column| column.id == at)
                .unwrap_or(self.focused)
        });
        let column = &mut self.items[index];
        // 这一列原本就绑着同一个会话（停在页面上的那种）时不算顶替
        let displaced = owned_session(&column.screen, &column.back).filter(|id| id != session);
        let replace = column.screen.is_navigation()
            || (push_launchpad && matches!(&column.screen, Screen::Launchpad));
        if replace {
            // 页面压在栈底留给 `Esc`；栈里的会话已经随这次进入被顶掉，
            // 留着弹回去也只是一张宿主不再附着的死屏
            column
                .back
                .retain(|screen| !matches!(screen, Screen::Chat(_)));
            let page = std::mem::replace(&mut column.screen, screen);
            // 同一页已经是栈顶就不重复压：Esc 落到它上面本来也看不出变化
            if column.back.last() != Some(&page) {
                if column.back.len() == BACK_STACK_MAX {
                    column.back.remove(0);
                }
                column.back.push(page);
            }
        } else {
            column.screen = screen;
            column.back.clear();
        }
        self.focused = index;
        self.focused_inset = None;
        displaced
    }

    /// 这一列拥有的会话：当前屏或返回栈里的 `Chat`
    pub(crate) fn session_of(&self, id: WindowId) -> Option<SessionId> {
        self.items
            .iter()
            .find(|column| column.id == id)
            .and_then(|column| owned_session(&column.screen, &column.back))
    }

    /// 某一列正在显示的屏；列已经关了返回 `None`
    pub(crate) fn screen_at(&self, id: WindowId) -> Option<&Screen> {
        self.items
            .iter()
            .find(|column| column.id == id)
            .map(|column| &column.screen)
    }

    /// 正在显示这一屏的列
    pub(crate) fn showing(&self, screen: &Screen) -> Option<WindowId> {
        self.items
            .iter()
            .find(|column| &column.screen == screen)
            .map(|column| column.id)
    }

    /// 屏幕上不是它、返回栈里停着它的列
    pub(crate) fn parking(&self, screen: &Screen) -> Option<WindowId> {
        self.items
            .iter()
            .find(|column| column.back.contains(screen))
            .map(|column| column.id)
    }

    /// 会话被移除：当前屏是它的列回落地页，已经有落地页就关掉这一列；
    /// 返回栈里的它直接摘掉。轨迹列只是看着这个会话，整列移除；只剩这一列时
    /// 换成落地页，列容器不能空。看着这个会话的轨迹子屏也一起收，宿主列不动
    pub(crate) fn drop_session(&mut self, session: &SessionId, applied: &mut Applied) -> bool {
        self.drag = None;
        let mut changed = false;
        let mut has_launchpad = self
            .items
            .iter()
            .any(|column| matches!(&column.screen, Screen::Launchpad));
        let only_column = self.items.len() == 1;
        let mut remove = Vec::new();
        for index in 0..self.items.len() {
            let column = &mut self.items[index];
            let before = column.back.len();
            column.back.retain(
                |screen| !matches!(screen, Screen::Chat(id) | Screen::Trajectory(id) if id == session),
            );
            changed |= column.back.len() != before;
            let insets = column.insets.len();
            column
                .insets
                .retain(|inset| !matches!(&inset.screen, Screen::Trajectory(id) if id == session));
            changed |= column.insets.len() != insets;
            if matches!(&column.screen, Screen::Trajectory(id) if id == session) {
                changed = true;
                // 最后一列不能空着：轨迹列没有落地页可回
                if only_column {
                    column.back.clear();
                    column.screen = Screen::Launchpad;
                } else {
                    remove.push(index);
                }
                continue;
            }
            if matches!(&column.screen, Screen::Chat(id) if id == session) {
                changed = true;
                if has_launchpad {
                    remove.push(index);
                } else {
                    column.back.clear();
                    column.screen = Screen::Launchpad;
                    has_launchpad = true;
                }
            }
        }
        let mut detached = Vec::new();
        for index in remove.into_iter().rev() {
            detached.extend(self.remove_at(index));
        }
        self.detach_screens(detached, applied);
        changed |= self.clear_dangling_inset_focus();
        changed
    }

    /// 摘掉一列，把它子屏的屏交回；调用方负责 detach
    fn remove_at(&mut self, index: usize) -> Vec<Screen> {
        let column = self.items.remove(index);
        if index < self.focused {
            self.focused -= 1;
        } else if self.focused >= self.items.len() {
            self.focused = self.items.len().saturating_sub(1);
        }
        self.clear_dangling_inset_focus();
        column
            .insets
            .into_iter()
            .map(|inset| inset.screen)
            .collect()
    }

    /// 弹返回栈并返回被关掉的当前屏；调用方据此发 Detach
    pub(crate) fn pop_back(&mut self) -> Option<Screen> {
        let screen = self.items[self.focused].back.pop()?;
        self.drag = None;
        Some(std::mem::replace(
            &mut self.items[self.focused].screen,
            screen,
        ))
    }

    /// 焦点列的返回栈还能弹
    #[cfg(test)]
    pub fn has_back(&self) -> bool {
        !self.items[self.focused].back.is_empty()
    }

    /// 换焦点列；子屏焦点只属于原来那一列，一并清掉
    pub fn focus_index(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        let moved = index != self.focused;
        let had_inset = self.focused_inset.take().is_some();
        if moved {
            self.drag = None;
            self.focused = index;
        }
        moved || had_inset
    }

    /// 按列的持久身份聚焦；列已经关了就当没发生
    pub fn focus_id(&mut self, id: WindowId) -> bool {
        match self.index_of(id) {
            Some(index) => self.focus_index(index),
            None => false,
        }
    }

    /// 列在容器里的下标；已经关了返回 `None`
    pub(crate) fn index_of(&self, id: WindowId) -> Option<usize> {
        self.items.iter().position(|column| column.id == id)
    }

    /// 正在显示这个会话的列拿焦点；会话不在屏上时不动
    pub fn focus_session(&mut self, session: &SessionId) -> bool {
        match self
            .items
            .iter()
            .position(|column| matches!(&column.screen, Screen::Chat(id) if id == session))
        {
            Some(index) => self.focus_index(index),
            None => false,
        }
    }

    pub fn focus_left(&mut self) -> bool {
        if self.focused == 0 {
            return false;
        }
        self.drag = None;
        self.focused -= 1;
        self.focused_inset = None;
        true
    }

    pub fn focus_right(&mut self) -> bool {
        if self.focused + 1 >= self.items.len() {
            return false;
        }
        self.drag = None;
        self.focused += 1;
        self.focused_inset = None;
        true
    }

    /// 在焦点列右侧开一列；同身份已存在就只聚焦，放不下就拒绝
    pub fn open(&mut self, screen: Screen, total: u16, width: OpenWidth) -> Open {
        let at = self.focused().id;
        self.open_beside(screen, at, total, width)
    }

    /// 在 `at` 那一列右侧开一列；该列已经关了就在焦点列右侧开
    pub fn open_beside(
        &mut self,
        screen: Screen,
        at: WindowId,
        total: u16,
        width: OpenWidth,
    ) -> Open {
        self.open_at(screen, at, false, total, width)
    }

    /// 在 `at` 那一列左侧开一列；该列已经关了就在焦点列左侧开
    pub fn open_left(
        &mut self,
        screen: Screen,
        at: WindowId,
        total: u16,
        width: OpenWidth,
    ) -> Open {
        self.open_at(screen, at, true, total, width)
    }

    /// `before` 决定新列落在锚点左侧还是右侧
    fn open_at(
        &mut self,
        screen: Screen,
        at: WindowId,
        before: bool,
        total: u16,
        width: OpenWidth,
    ) -> Open {
        if let Some(index) = self.items.iter().position(|column| column.screen == screen) {
            self.focus_index(index);
            return Open::Focused;
        }
        if let Err(missing) = self.fits(min_width(&screen), total) {
            return Open::TooNarrow(missing);
        }
        self.drag = None;
        // 换到新列也是「这一屏只显示一份」：别列返回栈里的同名屏一并摘掉
        if screen.is_navigation() {
            self.unpark(&screen, None);
        }
        let anchor = self
            .items
            .iter()
            .position(|column| column.id == at)
            .unwrap_or(self.focused);
        // 还没排过版的新列没有宽度，来源百分比按整帧算
        let source = self.items[anchor].width;
        let source = if source == 0 { total } else { source };
        let weight = self.open_weight(&screen, width, total, source);
        let index = if before { anchor } else { anchor + 1 };
        self.items.insert(
            index,
            Column {
                id: WindowId(self.next_id),
                screen,
                weight,
                width: 0,
                back: Vec::new(),
                insets: Vec::new(),
            },
        );
        self.next_id += 1;
        self.focused = index;
        self.focused_inset = None;
        Open::Opened(self.items[index].id)
    }

    /// 开列宽度换算成权重：百分比取目标列数，再由目标列数反解权重
    ///
    /// 解算按权重分「总宽减分隔列」，目标只在这里定一次；之后拖动、压缩与
    /// 折叠都按普通权重列处理
    fn open_weight(&self, screen: &Screen, width: OpenWidth, total: u16, source: u16) -> u16 {
        let target = match width {
            OpenWidth::Auto => return self.average_weight(),
            OpenWidth::Frame(percent) => layout::percent_of(total, percent),
            OpenWidth::Source(percent) => layout::percent_of(source, percent),
        }
        .max(min_width(screen));
        let count = u16::try_from(self.items.len().saturating_add(1)).unwrap_or(u16::MAX);
        let available = total.saturating_sub(count.saturating_sub(1));
        let others = self
            .items
            .iter()
            .map(|column| u32::from(column.weight))
            .sum();
        layout::weight_for(target, others, available)
    }

    /// 新列的默认权重取现有列的平均：拖动后权重是像素量级，固定 100 会让新列
    /// 一开就偏大
    fn average_weight(&self) -> u16 {
        let sum = self
            .items
            .iter()
            .map(|column| u32::from(column.weight))
            .sum::<u32>();
        let count = u32::try_from(self.items.len()).unwrap_or(u32::MAX).max(1);
        u16::try_from(sum / count)
            .unwrap_or(u16::MAX)
            .max(MIN_WEIGHT)
    }

    /// 摘掉别列返回栈里停着的这一屏：单例屏换地方显示后，那边的旧条目已经失效。
    /// `except` 是正在显示它的列：同一列的历史可以重复，跨列才会撞单例
    fn unpark(&mut self, screen: &Screen, except: Option<usize>) {
        for (index, column) in self.items.iter_mut().enumerate() {
            if Some(index) == except {
                continue;
            }
            column.back.retain(|entry| entry != screen);
        }
    }

    /// 关焦点列，返回这一列原本的屏、返回栈与子屏；调用方据此 detach 里面的会话。
    ///
    /// 只剩一列时换成 `fallback`，换不出差别就不算关
    pub fn close(&mut self, fallback: Screen) -> Option<Vec<Screen>> {
        self.drag = None;
        self.focused_inset = None;
        if self.items.len() == 1 {
            let column = &mut self.items[0];
            if column.screen == fallback && column.back.is_empty() && column.insets.is_empty() {
                return None;
            }
            let mut screens = vec![std::mem::replace(&mut column.screen, fallback)];
            screens.append(&mut column.back);
            screens.extend(column.insets.drain(..).map(|inset| inset.screen));
            return Some(screens);
        }
        let mut column = self.items.remove(self.focused);
        if self.focused >= self.items.len() {
            self.focused = self.items.len() - 1;
        }
        let mut screens = vec![column.screen];
        screens.append(&mut column.back);
        screens.extend(column.insets.into_iter().map(|inset| inset.screen));
        Some(screens)
    }
}

/// 这一列「拥有」的会话：当前屏或返回栈里任意一处 `Chat`
fn owned_session(screen: &Screen, back: &[Screen]) -> Option<SessionId> {
    std::iter::once(screen).chain(back).find_map(|screen| {
        if let Screen::Chat(session) = screen {
            Some(session.clone())
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests;
