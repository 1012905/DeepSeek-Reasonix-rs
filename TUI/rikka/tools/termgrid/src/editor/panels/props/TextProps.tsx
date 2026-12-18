import { AlignCenter, AlignLeft, AlignRight } from 'lucide-react';
import type { TextLayer } from '../../../types';
import { useEditor } from '../../store';
import { AutoTextarea } from '../../ui';
import { AttrField } from '../../controls';
import { TextFaceField } from '../../controls/TextFaceField';

interface TextPropsProps {
  layer: TextLayer;
  locked: boolean;
}

// 文本：内容、对齐、自动折行与图层样式
export function TextProps({ layer, locked }: TextPropsProps) {
  const s = useEditor();

  return (
    <>
      <div className="ed-text-face-row">
        <TextFaceField
          face="terminal"
          disabled={locked}
          onPick={(face) => s.setLayerTextFace(layer.id, face)}
        />
      </div>
      <div className="ed-text-label">内容</div>
      <AutoTextarea
        className="ed-text-content"
        value={layer.text}
        aria-label="文本内容"
        placeholder="输入文本，回车换行"
        spellCheck={false}
        disabled={locked}
        onChange={(e) => s.setTextValue(layer.id, e.target.value)}
        onBlur={() => s.commit()}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.stopPropagation();
            e.currentTarget.blur();
          }
        }}
      />
      <div className="ed-text-toolbar">
        <div className="ed-seg ed-text-align" role="group" aria-label="对齐">
          {(['left', 'center', 'right'] as const).map((align) => (
            <button
              key={align}
              type="button"
              className={layer.align === align ? 'is-active' : ''}
              title={align === 'left' ? '左对齐' : align === 'center' ? '居中对齐' : '右对齐'}
              aria-label={align === 'left' ? '左对齐' : align === 'center' ? '居中对齐' : '右对齐'}
              disabled={locked}
              onClick={() => s.patchLayer(layer.id, { align })}
            >
              {align === 'left' ? <AlignLeft size={14} /> : align === 'center' ? <AlignCenter size={14} /> : <AlignRight size={14} />}
            </button>
          ))}
        </div>
        <label className={`ed-switch${locked || layer.w <= 0 ? ' is-disabled' : ''}`}>
          <input
            type="checkbox"
            checked={layer.wrap}
            disabled={locked || layer.w <= 0}
            onChange={(e) => s.patchLayer(layer.id, { wrap: e.target.checked })}
          />
          <span className="ed-switch-track" aria-hidden />
          <span>自动折行</span>
        </label>
      </div>
      <div className="ed-sub-label">图层样式</div>
      {locked ? <p className="ed-hint">图层已锁定，解锁后才能改样式</p> : (
        <AttrField
          value={layer.style}
          section="props"
          onChange={(patch) => s.patchStyle(layer.id, 'style', patch)}
        />
      )}
    </>
  );
}
