import type { PresetColor } from '../../../types';
import type { Theme } from '../../../themes';
import { colorRefLabel, resolveRef } from '../../../themes';
import { useEditor } from '../../store';
import { PresetTiles } from '../../ui';

// 预设颜色分区：复用通用磁贴，排序 / 固定 / 锁定 / 删除直接落到项目预设库
export function PresetSection({
  items,
  theme,
  selectedId,
  onPick,
  onCustom,
  onAdd,
}: {
  items: PresetColor[];
  theme: Theme;
  selectedId: string | null;
  onPick: (item: PresetColor) => void;
  onCustom: () => void;
  onAdd: () => void;
}) {
  const store = () => useEditor.getState();
  return (
    <section className="ed-cp-section is-preset">
      <header className="ed-cp-head"><span>预设</span></header>
      <PresetTiles
        items={items}
        titleOf={(item) => {
          const hex = resolveRef(item.ref, theme).toUpperCase();
          return `预设 · ${colorRefLabel(item.ref)} · ${hex}${item.pinned ? ' · 已固定' : ''}${item.locked ? ' · 已锁定' : ''} · 右键固定 / 锁定 / 删除`;
        }}
        label="预设"
        activeId={selectedId}
        customActive={!selectedId}
        customVariant="color"
        customLabel="自定义"
        tileClassName="ed-cp-swatch"
        tileStyle={(item) => ({ background: resolveRef(item.ref, theme) })}
        onPick={onPick}
        onCustom={onCustom}
        onAddCustom={onAdd}
        onMove={(from, to, after) => store().movePreset('colors', from.id, to.id, after)}
        onTogglePin={(item) => store().togglePresetPin('colors', item.id)}
        onToggleLock={(item) => store().togglePresetLock('colors', item.id)}
        onRemove={(item) => store().removePreset('colors', item.id)}
      />
    </section>
  );
}
