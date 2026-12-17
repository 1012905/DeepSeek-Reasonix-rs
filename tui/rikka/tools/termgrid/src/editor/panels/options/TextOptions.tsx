import { AlignCenter, AlignLeft, AlignRight } from 'lucide-react';
import { resolveRef } from '../../../themes';
import { useActiveTheme, useEditor } from '../../store';
import { useColorPicker } from '../../controls';
import { TextFaceField } from '../../controls/TextFaceField';

const ALIGN_LABEL = { left: '左对齐', center: '居中对齐', right: '右对齐' } as const;

// 文本工具第二栏：只写新建预设，任何控件都不回写已有图层
export function TextOptions() {
  const s = useEditor();
  const theme = useActiveTheme();
  const preset = s.textPreset;
  const isArt = s.textFace !== 'terminal';
  const fillHex = preset.fill ? resolveRef(preset.fill, theme) : theme.fg;
  const picker = useColorPicker({
    value: preset.fill,
    fallback: theme.fg,
    theme,
    placement: 'below',
    onChange: (next) => s.setTextPreset({ fill: typeof next === 'object' ? next : undefined }),
  });

  return (
    <>
      <span className="ed-options-sep" aria-hidden />
      <TextFaceField face={s.textFace} onPick={s.setTextFace} />
      {isArt ? (
        <>
          <label className="ed-options-field">
            <span className="ed-options-label">缩放</span>
            <select
              className="ed-options-select"
              value={preset.scale}
              aria-label="新建艺术字缩放"
              onChange={(e) => s.setTextPreset({ scale: e.target.value === '2' ? 2 : 1 })}
            >
              <option value="1">1×</option>
              <option value="2">2×</option>
            </select>
          </label>
          <label className="ed-options-field">
            <span className="ed-options-label">字距</span>
            <input
              className="ed-options-number"
              type="number"
              min={0}
              max={3}
              step={1}
              value={preset.tracking}
              aria-label="新建艺术字字距"
              onChange={(e) => {
                const next = e.target.valueAsNumber;
                if (Number.isFinite(next)) s.setTextPreset({ tracking: next });
              }}
            />
          </label>
          <label className="ed-options-field">
            <span className="ed-options-label">行距</span>
            <input
              className="ed-options-number"
              type="number"
              min={0}
              max={3}
              step={1}
              value={preset.lineGap}
              aria-label="新建艺术字行距"
              onChange={(e) => {
                const next = e.target.valueAsNumber;
                if (Number.isFinite(next)) s.setTextPreset({ lineGap: next });
              }}
            />
          </label>
          <span className="ed-options-group">
            <span className="ed-options-label">颜色</span>
            <button
              ref={picker.anchorRef}
              type="button"
              className={`ed-pen-color${picker.open ? ' is-open' : ''}`}
              style={{ background: fillHex }}
              aria-label="新建艺术字颜色，点击打开取色器"
              aria-haspopup="dialog"
              aria-expanded={picker.open}
              title={preset.fill ? '新建艺术字颜色 · 点击取色' : '新建艺术字颜色：跟随主题'}
              onClick={picker.toggle}
            />
            {picker.picker}
          </span>
        </>
      ) : null}
      <span className="ed-options-group">
        <span className="ed-options-label">排版</span>
        <span className="ed-seg ed-text-align" role="group" aria-label="新建文本对齐">
          {(['left', 'center', 'right'] as const).map((align) => (
            <button
              key={align}
              type="button"
              className={preset.align === align ? 'is-active' : ''}
              title={ALIGN_LABEL[align]}
              aria-label={ALIGN_LABEL[align]}
              aria-pressed={preset.align === align}
              onClick={() => s.setTextPreset({ align })}
            >
              {align === 'left' ? <AlignLeft size={13} /> : align === 'center' ? <AlignCenter size={13} /> : <AlignRight size={13} />}
            </button>
          ))}
        </span>
      </span>
      <label className="ed-switch">
        <input
          type="checkbox"
          checked={preset.wrap}
          onChange={(e) => s.setTextPreset({ wrap: e.target.checked })}
        />
        <span className="ed-switch-track" aria-hidden />
        <span>自动折行</span>
      </label>
    </>
  );
}
