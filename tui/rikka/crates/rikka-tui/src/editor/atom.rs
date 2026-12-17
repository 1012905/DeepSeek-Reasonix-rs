//! 内联原子：chip 显示文字在缓冲区里，这里记区间、色调与宿主载荷
//!
//! 显示文字就是普通文本，因此显示串、caret 坐标、点击换算、选区与换行都
//! 沿用文本路径；原子只新增一条约束：caret 与编辑不得进入区间内部

use std::any::Any;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use super::Editor;
use super::text::{grapheme_after, grapheme_before, normalize_atom_text, truncate_bytes};

/// 编辑器内原子对象的稳定标识；同一编辑器内单调递增
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AtomId(u64);

/// 原子色调：样式由 [`FieldSpec`](crate::field::FieldSpec) 映射到主题
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomTone {
    Accent,
    Quiet,
}

/// 内联原子：`range` 在缓冲区里圈出 chip 的显示文字
#[derive(Clone)]
pub struct Atom {
    id: AtomId,
    range: Range<usize>,
    tone: AtomTone,
    payload: Arc<dyn Any + Send + Sync>,
}

impl Atom {
    pub fn id(&self) -> AtomId {
        self.id
    }

    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    pub fn tone(&self) -> AtomTone {
        self.tone
    }

    /// 宿主私有载荷；用 `downcast_ref` 取回插入时的类型
    pub fn payload(&self) -> &(dyn Any + Send + Sync) {
        self.payload.as_ref()
    }
}

impl std::fmt::Debug for Atom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Atom")
            .field("id", &self.id)
            .field("range", &self.range)
            .field("tone", &self.tone)
            .finish_non_exhaustive()
    }
}

/// 载荷不参与相等：撤销快照只关心区间与色调是否一致
impl PartialEq for Atom {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.range == other.range && self.tone == other.tone
    }
}

impl Eq for Atom {}

/// 落在原子内部时的吸附方向
#[derive(Debug, Clone, Copy)]
pub(super) enum Bias {
    /// 最近边界：点击、拖选与上下移动的落点
    Nearest,
    /// 向前吸附：词移动与前向删除
    Forward,
    /// 向后吸附：词移动与后向删除
    Backward,
}

impl Editor {
    /// 文本替换的唯一内部通道：销毁与删除区间相交的原子，平移其后的区间。
    /// 纯插入时 `removed` 为 0
    pub(super) fn on_text_replaced(&mut self, start: usize, removed: usize, inserted: usize) {
        let end = start + removed;
        self.atoms
            .retain(|atom| !(atom.range.start < end && start < atom.range.end));
        for atom in &mut self.atoms {
            if atom.range.start >= end {
                atom.range.start = atom.range.start - removed + inserted;
                atom.range.end = atom.range.end - removed + inserted;
            }
        }
    }

    /// 严格落在原子内部的偏移；区间边界不算
    fn atom_inner(&self, offset: usize) -> Option<&Atom> {
        self.atoms
            .iter()
            .find(|atom| atom.range.start < offset && offset < atom.range.end)
    }

    /// 落在原子内部的偏移吸附到边界
    pub(super) fn clamp_atom(&self, offset: usize, bias: Bias) -> usize {
        let Some(atom) = self.atom_inner(offset) else {
            return offset;
        };
        match bias {
            Bias::Forward => atom.range.end,
            Bias::Backward => atom.range.start,
            Bias::Nearest => {
                let left = crate::text::width(&self.text[atom.range.start..offset]);
                let right = crate::text::width(&self.text[offset..atom.range.end]);
                if left <= right {
                    atom.range.start
                } else {
                    atom.range.end
                }
            }
        }
    }

    /// caret 后退一步：原子右界整枚跳到左界
    pub(super) fn step_back(&self, offset: usize) -> usize {
        if let Some(atom) = self.atoms.iter().find(|atom| atom.range.end == offset) {
            return atom.range.start;
        }
        grapheme_before(&self.text, offset).unwrap_or(offset)
    }

    /// caret 前进一步：原子左界整枚跳到右界
    pub(super) fn step_forward(&self, offset: usize) -> usize {
        if let Some(atom) = self.atoms.iter().find(|atom| atom.range.start == offset) {
            return atom.range.end;
        }
        grapheme_after(&self.text, offset).unwrap_or(offset)
    }

    /// 前向删除的终点：caret 在原子左界时整枚删除
    pub(super) fn forward_unit_end(&self, offset: usize) -> Option<usize> {
        if let Some(atom) = self.atoms.iter().find(|atom| atom.range.start == offset) {
            return Some(atom.range.end);
        }
        grapheme_after(&self.text, offset)
    }

    /// 后向删除的起点：caret 在原子右界时整枚删除
    pub(super) fn backward_unit_start(&self, offset: usize) -> Option<usize> {
        if let Some(atom) = self.atoms.iter().find(|atom| atom.range.end == offset) {
            return Some(atom.range.start);
        }
        grapheme_before(&self.text, offset)
    }

    /// 词范围与原子内部相交时向外扩到整枚；边界调整后不会落进其他原子
    pub(super) fn expand_over_atoms(&self, mut start: usize, mut end: usize) -> (usize, usize) {
        for atom in &self.atoms {
            if atom.range.start < start && start < atom.range.end {
                start = atom.range.start;
            }
            if atom.range.start < end && end < atom.range.end {
                end = atom.range.end;
            }
        }
        (start, end)
    }

    /// 插入原子：替换选区、插入规范化后的显示文字、登记区间，caret 置区间尾；
    /// 单步撤销，不参与打字合并。显示文字成不了有效标签时不插入
    pub fn insert_atom(
        &mut self,
        display: &str,
        tone: AtomTone,
        payload: Arc<dyn Any + Send + Sync>,
    ) -> Option<AtomId> {
        self.insert_atom_at(display, tone, payload, Instant::now())
    }

    pub(super) fn insert_atom_at(
        &mut self,
        display: &str,
        tone: AtomTone,
        payload: Arc<dyn Any + Send + Sync>,
        now: Instant,
    ) -> Option<AtomId> {
        let label = normalize_atom_text(display);
        if label.trim().is_empty() {
            return None;
        }
        // 预算按替换选区后的缓冲区算：校验通过前不碰正文和撤销栈
        let selection = self.selection();
        let selected_chars = selection
            .as_ref()
            .map_or(0, |range| self.text[range.clone()].chars().count());
        let selected_bytes = selection.as_ref().map_or(0, |range| range.len());
        let used_chars = self.text.chars().count() - selected_chars;
        let used_bytes = self.text.len() - selected_bytes;
        let label = self.fit_chars(&label, used_chars);
        let room = self.spec.max_bytes.saturating_sub(used_bytes);
        let label = truncate_bytes(&label, room);
        if label.trim().is_empty() {
            return None;
        }
        self.record(None, now);
        self.replace_selection();
        let start = self.caret;
        self.text.insert_str(start, &label);
        self.on_text_replaced(start, 0, label.len());
        let id = AtomId(self.next_atom);
        self.next_atom = self.next_atom.wrapping_add(1);
        self.atoms.push(Atom {
            id,
            range: start..start + label.len(),
            tone,
            payload,
        });
        // 插点可能在已有原子之前或之后：推入后按起点重排
        self.atoms.sort_by_key(|atom| atom.range.start);
        self.caret = start + label.len();
        self.after_edit();
        Some(id)
    }

    /// 按区间升序遍历原子
    pub fn atoms(&self) -> impl Iterator<Item = &Atom> {
        self.atoms.iter()
    }

    /// 发送时拼装全文：回调返回替换文本则内联替换，返回 `None` 保留显示文字；
    /// 回调按区间升序各调用一次
    pub fn expand(&self, mut f: impl FnMut(&Atom) -> Option<String>) -> String {
        let mut out = String::with_capacity(self.text.len());
        let mut cursor = 0;
        for atom in &self.atoms {
            out.push_str(&self.text[cursor..atom.range.start]);
            match f(atom) {
                Some(replacement) => out.push_str(&replacement),
                None => out.push_str(&self.text[atom.range.clone()]),
            }
            cursor = atom.range.end;
        }
        out.push_str(&self.text[cursor..]);
        out
    }
}
