import type { ColorRef, ColorSlot } from '../../../types';
import { colorRefKey } from '../../../types';

export type PickerTab = 'theme' | 'palette' | 'custom';

export const asRef = (slot?: ColorSlot): ColorRef | null =>
  (typeof slot === 'object' ? slot : null);

export const tabForSlot = (slot?: ColorSlot): PickerTab => {
  if (typeof slot === 'object') {
    if (slot.kind === 'rgb') return 'custom';
    return slot.index < 16 ? 'theme' : 'palette';
  }
  return 'custom';
};

export const slotKey = (slot?: ColorSlot) =>
  (typeof slot === 'object' ? colorRefKey(slot) : String(slot ?? 'unset'));
