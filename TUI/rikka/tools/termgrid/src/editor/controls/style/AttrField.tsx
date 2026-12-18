import { ChevronDown } from 'lucide-react';
import type { AttrStyle, StyleFieldKey } from '../../../types';
import { applyStyle, styleKey, stylePatch } from '../../../types';
import { resolveColor } from '../../../themes';
import { useActiveTheme, useEditor, type AttrPanel } from '../../store';
import { ColorRow } from '../ColorRow';
import { AttrCards } from './AttrCards';
import { PresetStyles } from './PresetStyles';

// 只编辑属性槽：一级是预设样式、前景 / 背景与「风格属性」折叠行，展开后只留下划线色和属性卡片
// 所有写入先把当前选中的预设样式原地改写，再把这次 patch 落到目标上
export function AttrField({
  value,
  mixed,
  onChange,
  section,
}: {
  value: AttrStyle;
  mixed?: ReadonlySet<StyleFieldKey>;
  onChange: (patch: Partial<AttrStyle>) => void;
  section: AttrPanel;
}) {
  const open = useEditor((s) => s.attrOpen[section]);
  const toggleAttr = useEditor((s) => s.toggleAttr);
  const theme = useActiveTheme();
  const items = useEditor((s) => s.project.presets.styles);
  const bound = value.presetId ? items.find((item) => item.id === value.presetId) : undefined;
  const attrMixed = mixed ? Array.from(mixed).some((field) => field !== 'ch') : false;
  // 选中的预设样式已锁定时值被冻结，下面的具体编辑一起收起，解锁后恢复
  const frozen =
    !attrMixed && !!bound?.locked && styleKey(bound.style) === styleKey(value);
  // 预设样式一旦选中，普通属性编辑先原地写回它；点胶囊应用走下面的整份 patch
  const commit = (patch: Partial<AttrStyle>) => {
    if (attrMixed) {
      onChange({ ...patch, presetId: undefined });
      return;
    }
    const next = applyStyle(value, patch);
    const resolved = useEditor.getState().commitStyleSlot(value, next);
    const out: Partial<AttrStyle> = { ...patch };
    // 预设样式整份平铺，颜色槽也跟随解析结果，避免在槽上留下二级颜色引用
    for (const field of ['fg', 'bg', 'underlineColor'] as const) {
      if (field in patch) out[field] = resolved[field];
    }
    out.presetId = resolved.presetId;
    onChange(out);
  };
  return (
    <div className="ed-style-field">
      <PresetStyles
        value={value}
        mixed={attrMixed}
        onApply={(style) => onChange({
          ...stylePatch(style),
          ...(style.presetId ? { presetId: style.presetId } : {}),
        })}
        onClear={() => onChange({ presetId: undefined })}
        onRecord={() => useEditor.getState().recordStylePreset(value)}
      />
      {frozen ? null : (
        <>
          <div className="ed-inline-colors">
            <ColorRow
              label="前景"
              value={value.fg}
              mixed={mixed?.has('fg')}
              fallbackHex={theme.fg}
              onChange={(v) => commit({ fg: v })}
            />
            <ColorRow
              label="背景"
              value={value.bg}
              mixed={mixed?.has('bg')}
              fallbackHex={theme.bg}
              onChange={(v) => commit({ bg: v })}
            />
          </div>
          <button
            type="button"
            className={`ed-style-fold${open ? ' is-open' : ''}`}
            aria-expanded={open}
            onClick={() => toggleAttr(section)}
          >
            <span>风格属性</span>
            <span className="ed-style-fold-side">
              {open ? '收起' : '编辑'}
              <ChevronDown size={11} />
            </span>
          </button>
          {open ? <AttrRows value={value} mixed={mixed} onChange={commit} /> : null}
        </>
      )}
    </div>
  );
}

function AttrRows({
  value,
  mixed,
  onChange,
}: {
  value: AttrStyle;
  mixed?: ReadonlySet<StyleFieldKey>;
  onChange: (patch: Partial<AttrStyle>) => void;
}) {
  const theme = useActiveTheme();
  const fgHex = resolveColor(value.fg, theme, theme.fg) ?? theme.fg;
  const underlineOn = (value.underline && value.underline !== 'none') || mixed?.has('underline');
  return (
    <div className="ed-stack">
      {underlineOn ? (
        <ColorRow
          label="下划线色"
          value={value.underlineColor}
          mixed={mixed?.has('underlineColor')}
          fallbackHex={fgHex}
          onChange={(v) => onChange({ underlineColor: v })}
        />
      ) : null}
      <AttrCards value={value} mixed={mixed} onChange={onChange} />
    </div>
  );
}
