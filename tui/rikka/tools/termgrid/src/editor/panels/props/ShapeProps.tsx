import { useEffect, useRef, useState } from 'react';
import { attrsOf, type ShapeLayer } from '../../../types';
import { useEditor } from '../../store';
import { FillSwatch, ShapeSwatch, StyleRow } from '../../controls';
import { ShapeStylePanel, type ShapeStyleMode } from '../../overlays/ShapeStylePanel';

interface ShapePropsProps {
  layer: ShapeLayer;
  locked: boolean;
}

// 图形：边框 / 填充开关与预览，浮层关闭时收录当前样式
export function ShapeProps({ layer, locked }: ShapePropsProps) {
  const s = useEditor();
  const [stylePanel, setStylePanel] = useState<{ mode: ShapeStyleMode; anchor: DOMRect } | null>(null);
  const framePreview = useRef<HTMLButtonElement>(null);
  const fillPreview = useRef<HTMLButtonElement>(null);

  // 换图层由父级 key 重挂载清空；锁定时收起浮层。只有用户主动收起才收录样式
  useEffect(() => {
    if (locked) setStylePanel(null);
  }, [locked]);

  const closeStylePanel = (record: boolean) => {
    const mode = stylePanel?.mode;
    if (record && mode) {
      const attrs = mode === 'frame' ? layer.frame : layer.fill;
      if (attrs && Object.keys(attrs).length) s.recordStylePreset(attrsOf(attrs));
    }
    setStylePanel(null);
  };

  const toggleStylePanel = (mode: ShapeStyleMode) => {
    if (stylePanel?.mode === mode) {
      closeStylePanel(true);
      return;
    }
    if (stylePanel) closeStylePanel(true);
    const anchor = (mode === 'frame' ? framePreview : fillPreview).current?.getBoundingClientRect();
    if (anchor) setStylePanel({ mode, anchor });
  };

  return (
    <div className="ed-stack">
      <div className="ed-props-divider" aria-hidden />
      <StyleRow label="边框" className="ed-props-shape-row">
        <span className="ed-seg">
          <button
            type="button"
            className={layer.frame ? 'is-active' : ''}
            disabled={locked}
            onClick={() => s.patchLayer(layer.id, { frame: {} })}
          >
            画
          </button>
          <button
            type="button"
            className={!layer.frame ? 'is-active' : ''}
            disabled={locked}
            onClick={() => {
              s.patchLayer(layer.id, { frame: null });
              if (stylePanel?.mode === 'frame') setStylePanel(null);
            }}
          >
            不画
          </button>
        </span>
        <button
          ref={framePreview}
          type="button"
          className={`ed-preview-btn${layer.frame ? '' : ' is-off'}${stylePanel?.mode === 'frame' ? ' is-open' : ''}`}
          aria-label={layer.frame ? '图层边框样式，点击编辑' : '边框已关闭'}
          aria-haspopup="dialog"
          aria-expanded={stylePanel?.mode === 'frame'}
          title={layer.frame ? (locked ? '图层已锁定' : '图层边框样式 · 点击编辑') : '边框已关闭'}
          disabled={!layer.frame || locked}
          onClick={() => toggleStylePanel('frame')}
        >
          <ShapeSwatch kind={layer.kind} variant={layer.variant} attrs={layer.frame ?? {}} />
          <i className="ed-preview-btn-corner" aria-hidden />
        </button>
      </StyleRow>
      <StyleRow label="填充" className="ed-props-shape-row">
        <span className="ed-seg">
          <button
            type="button"
            className={layer.fill ? 'is-active' : ''}
            disabled={locked}
            onClick={() => {
              s.patchLayer(layer.id, { fill: { ...s.fillBrush } });
            }}
          >
            填
          </button>
          <button
            type="button"
            className={!layer.fill ? 'is-active' : ''}
            disabled={locked}
            onClick={() => {
              s.patchLayer(layer.id, { fill: null });
              if (stylePanel?.mode === 'fill') setStylePanel(null);
            }}
          >
            不填
          </button>
        </span>
        <button
          ref={fillPreview}
          type="button"
          className={`ed-preview-btn${layer.fill ? '' : ' is-off'}${stylePanel?.mode === 'fill' ? ' is-open' : ''}`}
          aria-label={layer.fill ? '图层填充样式，点击编辑' : '填充已关闭'}
          aria-haspopup="dialog"
          aria-expanded={stylePanel?.mode === 'fill'}
          title={layer.fill ? (locked ? '图层已锁定' : '图层填充样式 · 点击编辑') : '填充已关闭'}
          disabled={!layer.fill || locked}
          onClick={() => toggleStylePanel('fill')}
        >
          <FillSwatch style={layer.fill ?? s.fillBrush} />
          <i className="ed-preview-btn-corner" aria-hidden />
        </button>
      </StyleRow>
      {stylePanel ? (
        <ShapeStylePanel
          mode={stylePanel.mode}
          anchor={stylePanel.anchor}
          layer={layer}
          onClose={() => closeStylePanel(true)}
        />
      ) : null}
    </div>
  );
}
