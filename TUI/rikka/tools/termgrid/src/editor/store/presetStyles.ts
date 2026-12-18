import type { AttrStyle, CellStyle, PresetStyle } from '../../types';
import { styleKey } from '../../types';

// 当前槽匹配某条预设样式时返回它的 id；悬空或值被外部改掉后不再算选中
export const activeStyleId = (
  style: AttrStyle | undefined,
  items: readonly PresetStyle[],
): string | null => {
  const id = style?.presetId;
  if (!id) return null;
  const item = items.find((entry) => entry.id === id);
  return item && styleKey(item.style) === styleKey(style) ? id : null;
};

// 合成结果只在仍完整匹配候选条目时保留引用；候选来自合并前的上下层，避免凭空挂上别的条目
export const resolveStyleRef = (
  style: CellStyle,
  candidates: readonly string[],
  items: readonly PresetStyle[],
): string | undefined => {
  if (!candidates.length) return undefined;
  const key = styleKey(style);
  for (const id of candidates) {
    const item = items.find((entry) => entry.id === id);
    if (item && styleKey(item.style) === key) return id;
  }
  return undefined;
};
