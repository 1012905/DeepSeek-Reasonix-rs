import type { ColorSlot, PresetColor } from '../../types';
import { colorRefKey, colorRefOf } from '../../types';

// 当前槽匹配某条预设颜色时返回它的 id；悬空或值被外部改掉后不再算选中
export const activeColorId = (slot: ColorSlot | undefined, items: readonly PresetColor[]): string | null => {
  const id = colorRefOf(slot);
  if (!id || typeof slot !== 'object') return null;
  const item = items.find((entry) => entry.id === id);
  return item && colorRefKey(item.ref) === colorRefKey(slot) ? id : null;
};
