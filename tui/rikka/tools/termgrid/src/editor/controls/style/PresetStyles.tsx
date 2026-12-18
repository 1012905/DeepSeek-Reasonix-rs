import type { AttrStyle } from '../../../types';
import { useActiveTheme, useEditor } from '../../store';
import { activeStyleId } from '../../store/presetStyles';
import { PresetTiles } from '../../ui';
import { AttrPreview } from './AttrPreview';

const UNDERLINE_LABEL: Record<string, string> = {
  single: '下划线',
  double: '双下划线',
  curly: '波浪线',
  dotted: '点线',
  dashed: '虚线',
};

// 没起名字时用属性摘要当名字；颜色只算一个「颜色」，其余按显眼程度取前两项
const summaryOf = (style: AttrStyle): string => {
  const parts: string[] = [];
  if (style.inverse) parts.push('反显');
  if (style.bold) parts.push('粗体');
  if (style.italic) parts.push('斜体');
  if (style.underline && style.underline !== 'none') parts.push(UNDERLINE_LABEL[style.underline]);
  if (style.box === 'framed') parts.push('方框');
  else if (style.box === 'encircled') parts.push('圆框');
  if (style.strikethrough) parts.push('删除线');
  if (style.overline) parts.push('上划线');
  if (style.blink && style.blink !== 'none') parts.push('闪烁');
  if (style.dim) parts.push('暗淡');
  if (style.conceal) parts.push('隐藏');
  if (style.script === 'super') parts.push('上标');
  else if (style.script === 'sub') parts.push('下标');
  if (parts.length) return parts.slice(0, 2).join(' ');
  if (style.fg || style.bg) return '颜色';
  return '默认';
};

// 预设样式：自动收录用过的属性槽，胶囊里是属性效果；固定、锁定、拖拽与删除和预设颜色同一套
export function PresetStyles({
  value,
  mixed = false,
  onApply,
  onClear,
  onRecord,
}: {
  value: AttrStyle;
  mixed?: boolean;
  onApply: (style: AttrStyle) => void;
  onClear: () => void;
  onRecord: () => void;
}) {
  const items = useEditor((s) => s.project.presets.styles);
  const theme = useActiveTheme();
  const selected = mixed ? null : activeStyleId(value, items);
  const store = () => useEditor.getState();

  return (
    <>
      <div className="ed-preset-row">
        <span className="ed-style-label">预设</span>
        <PresetTiles
          layout="chip"
          items={items}
          titleOf={(item) => `${item.name ?? summaryOf(item.style)}${item.pinned ? ' · 已固定' : ''}${item.locked ? ' · 已锁定' : ''} · 右键重命名 / 固定 / 锁定 / 删除`}
          label="预设"
          activeId={selected}
          customActive={!selected}
          customVariant="style"
          customLabel="自定义"
          render={(item) => <AttrPreview attrs={item.style} theme={theme} compact />}
          labelOf={(item) => item.name ?? summaryOf(item.style)}
          onPick={(item) => onApply({ ...item.style, presetId: item.id })}
          onCustom={onClear}
          onAddCustom={onRecord}
          onMove={(from, to, after) => store().movePreset('styles', from.id, to.id, after)}
          onTogglePin={(item) => store().togglePresetPin('styles', item.id)}
          onToggleLock={(item) => store().togglePresetLock('styles', item.id)}
          onRemove={(item) => store().removePreset('styles', item.id)}
          onRename={(item, name) => store().renameStylePreset(item.id, name)}
        />
      </div>
    </>
  );
}
