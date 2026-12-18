import { useEffect, useRef } from 'react';
import { AlignCenter, AlignLeft, AlignRight } from 'lucide-react';
import type { TextFace, TextLayer } from '../../../types';
import { resolveRef } from '../../../themes';
import { useActiveTheme, useEditor } from '../../store';
import { AutoTextarea } from '../../ui';
import { ColorField } from '../../controls/ColorField';
import { NumberField } from '../../controls/NumberField';
import { TextFaceField } from '../../controls/TextFaceField';
import { artFaceOf, textFaceOf } from '../../../core/artText';

interface ArtTextPropsProps {
  layer: TextLayer;
  locked: boolean;
}

// 艺术字：内容、样式与填充都在右栏编辑；画布不挂透明 textarea
export function ArtTextProps({ layer, locked }: ArtTextPropsProps) {
  const s = useEditor();
  const theme = useActiveTheme();
  const focusId = useEditor((state) => state.textContentFocusId);
  const focusContent = useEditor((state) => state.focusTextContent);
  const contentRef = useRef<HTMLTextAreaElement>(null);
  const art = layer.art;

  // 画布的 pointerdown 会先把焦点给 canvas，等这一帧结束再抢到内容框
  useEffect(() => {
    if (focusId !== layer.id) return;
    const raf = requestAnimationFrame(() => {
      if (useEditor.getState().textContentFocusId !== layer.id) return;
      const element = contentRef.current;
      if (!element) return;
      element.focus();
      element.setSelectionRange(element.value.length, element.value.length);
      focusContent(null);
    });
    return () => cancelAnimationFrame(raf);
  }, [focusId, layer.id, focusContent]);

  if (!art) return null;

  const fillFallback = typeof art.fill === 'object' ? resolveRef(art.fill, theme) : theme.fg;

  const setFace = (face: TextFace) => {
    if (face === 'terminal') {
      s.setLayerTextFace(layer.id, 'terminal');
      return;
    }
    s.patchArt(layer.id, { face: artFaceOf(face) });
  };

  return (
    <>
      <div className="ed-text-face-row">
        <TextFaceField
          face={textFaceOf(art)}
          disabled={locked}
          onPick={setFace}
        />
      </div>

      <div className="ed-text-label">内容</div>
      <AutoTextarea
        ref={contentRef}
        className="ed-text-content"
        value={layer.text}
        aria-label="艺术字内容"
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

      <div className="ed-sub-label">字形</div>
      <div className="ed-art-fields">
        <label className="ed-field">
          <span>缩放</span>
          <select
            value={art.scale}
            disabled={locked}
            onChange={(e) => s.patchArt(layer.id, { scale: e.target.value === '2' ? 2 : 1 })}
          >
            <option value="1">1×</option>
            <option value="2">2×</option>
          </select>
        </label>
        <NumberField
          label="字距"
          value={art.tracking}
          min={0}
          max={3}
          disabled={locked}
          onChange={(tracking) => s.patchArt(layer.id, { tracking })}
        />
        <NumberField
          label="行距"
          value={art.lineGap}
          min={0}
          max={3}
          disabled={locked}
          onChange={(lineGap) => s.patchArt(layer.id, { lineGap })}
        />
      </div>

      <div className="ed-sub-label">填充</div>
      <div className="ed-art-colors">
        <ColorField
          compact
          label="颜色"
          value={typeof art.fill === 'object' ? art.fill : undefined}
          fallback={theme.fg}
          theme={theme}
          emptyLabel="跟随主题"
          clearLabel="跟随主题"
          disabled={locked}
          onChange={(fill) => s.patchArt(layer.id, { fill })}
        />
        {art.face === 'shadow' || art.face === 'extrude' ? (
          <ColorField
            compact
            label="阴影色"
            value={typeof art.shadowColor === 'object' ? art.shadowColor : undefined}
            fallback={fillFallback}
            theme={theme}
            emptyLabel="跟随填充"
            clearLabel="跟随填充"
            disabled={locked}
            onChange={(shadowColor) => s.patchArt(layer.id, { shadowColor })}
          />
        ) : null}
      </div>
    </>
  );
}
