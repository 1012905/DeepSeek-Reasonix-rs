import { useEffect, useRef, useState } from 'react';
import { strokeLabel, strokeVariantsFor } from '../../core/stroke';
import type { StrokeVariant } from '../../types';
import { attrsOf } from '../../types';
import { useEditor } from '../store';
import { ShapeStylePanel, type ShapeStyleMode } from '../overlays/ShapeStylePanel';
import { FillSwatch, ShapeSwatch } from '../controls';
import { EraserOptions } from './options/EraserOptions';
import { PencilOptions } from './options/PencilOptions';
import { PickerOptions } from './options/PickerOptions';
import { TextOptions } from './options/TextOptions';
import { lineIcon, shapeIcon, TOOL_BY_ID, toolDisplay } from '../toolMeta';

// 顶栏第二栏：每种工具都在位，按当前工具装配选项
export default function ToolOptionsBar() {
  const tool = useEditor((s) => s.tool);
  const shapeKind = useEditor((s) => s.shapeKind);
  const lineKind = useEditor((s) => s.lineKind);
  const shapeVariant = useEditor((s) => s.shapeVariants[s.shapeKind]);
  const shapeFrame = useEditor((s) => s.shapeFrame);
  const shapeFill = useEditor((s) => s.shapeFill);
  const frameBrush = useEditor((s) => s.frameBrush);
  const fillBrush = useEditor((s) => s.fillBrush);
  const setShapeVariant = useEditor((s) => s.setShapeVariant);
  const setShapeFrame = useEditor((s) => s.setShapeFrame);
  const setShapeFill = useEditor((s) => s.setShapeFill);
  const [panel, setPanel] = useState<{ mode: ShapeStyleMode; anchor: DOMRect } | null>(null);
  const framePreview = useRef<HTMLButtonElement>(null);
  const fillPreview = useRef<HTMLButtonElement>(null);
  const meta = TOOL_BY_ID[tool];
  const label = toolDisplay(tool, shapeKind, lineKind);
  const ToolIcon = tool === 'shape'
    ? shapeIcon(shapeKind)
    : tool === 'line'
      ? lineIcon(lineKind)
      : meta.icon;
  const variants = tool === 'shape' ? strokeVariantsFor(shapeKind) : [];

  useEffect(() => {
    if (tool !== 'shape') setPanel(null);
  }, [tool]);

  // 用户主动收起浮层时，把当前预设收录一次；换工具等被动关闭不收录
  const closePanel = (record: boolean) => {
    if (record && panel) {
      const style = attrsOf(panel.mode === 'frame' ? frameBrush : fillBrush);
      if (Object.keys(style).length) useEditor.getState().recordStylePreset(style);
    }
    setPanel(null);
  };

  // 两个预览各自开合：点同一个收起，点另一个先收起当前再换锚点
  const togglePanel = (mode: ShapeStyleMode) => {
    if (panel?.mode === mode) {
      closePanel(true);
      return;
    }
    if (panel) closePanel(true);
    const anchor = (mode === 'frame' ? framePreview : fillPreview).current?.getBoundingClientRect();
    if (anchor) setPanel({ mode, anchor });
  };

  return (
    <div className="ed-options" role="toolbar" aria-label="工具选项">
      <span className="ed-options-mark" aria-hidden>
        <i /><i /><i /><i /><i /><i />
      </span>
      <span className="ed-options-tool" role="img" aria-label={label} title={label}>
        <ToolIcon size={16} strokeWidth={1.6} />
      </span>
      <div className="ed-options-clip">
        {tool === 'shape' ? (
          <>
            <span className="ed-options-sep" aria-hidden />
            <label className="ed-options-field">
              <span className="ed-options-label">线型</span>
              <select
                className="ed-options-select"
                value={shapeVariant}
                onChange={(event) => setShapeVariant(event.target.value as StrokeVariant)}
              >
                {variants.map((variant) => (
                  <option key={variant} value={variant}>{strokeLabel(shapeKind, variant)}</option>
                ))}
              </select>
            </label>
            <span className="ed-options-group">
              <span className="ed-options-label">边框</span>
              <span className="ed-seg">
                <button
                  type="button"
                  aria-pressed={shapeFrame}
                  className={shapeFrame ? 'is-active' : ''}
                  onClick={() => setShapeFrame(true)}
                >
                  画
                </button>
                <button
                  type="button"
                  aria-pressed={!shapeFrame}
                  className={!shapeFrame ? 'is-active' : ''}
                  onClick={() => {
                    setShapeFrame(false);
                    if (panel?.mode === 'frame') closePanel(false);
                  }}
                >
                  不画
                </button>
              </span>
              <button
                ref={framePreview}
                type="button"
                className={`ed-preview-btn${shapeFrame ? '' : ' is-off'}${panel?.mode === 'frame' ? ' is-open' : ''}`}
                aria-label={shapeFrame ? '边框样式，点击编辑' : '边框已关闭'}
                aria-haspopup="dialog"
                aria-expanded={panel?.mode === 'frame'}
                title={shapeFrame ? '边框样式 · 点击编辑' : '边框已关闭'}
                disabled={!shapeFrame}
                onClick={() => togglePanel('frame')}
              >
                <ShapeSwatch kind={shapeKind} variant={shapeVariant} attrs={frameBrush} />
                <i className="ed-preview-btn-corner" aria-hidden />
              </button>
            </span>
            <span className="ed-options-group">
              <span className="ed-options-label">填充</span>
              <span className="ed-seg">
                <button
                  type="button"
                  aria-pressed={shapeFill}
                  className={shapeFill ? 'is-active' : ''}
                  onClick={() => setShapeFill(true)}
                >
                  填
                </button>
                <button
                  type="button"
                  aria-pressed={!shapeFill}
                  className={!shapeFill ? 'is-active' : ''}
                  onClick={() => {
                    setShapeFill(false);
                    if (panel?.mode === 'fill') closePanel(false);
                  }}
                >
                  不填
                </button>
              </span>
              <button
                ref={fillPreview}
                type="button"
                className={`ed-preview-btn${shapeFill ? '' : ' is-off'}${panel?.mode === 'fill' ? ' is-open' : ''}`}
                aria-label={shapeFill ? '填充样式，点击编辑' : '填充已关闭'}
                aria-haspopup="dialog"
                aria-expanded={panel?.mode === 'fill'}
                title={shapeFill ? '填充样式 · 点击编辑' : '填充已关闭'}
                disabled={!shapeFill}
                onClick={() => togglePanel('fill')}
              >
                <FillSwatch style={fillBrush} />
                <i className="ed-preview-btn-corner" aria-hidden />
              </button>
            </span>
          </>
        ) : null}
        {tool === 'eraser' ? <EraserOptions /> : null}
        {tool === 'picker' ? <PickerOptions /> : null}
        {tool === 'pencil' ? <PencilOptions /> : null}
        {tool === 'text' ? <TextOptions /> : null}
      </div>
      {panel && tool === 'shape' ? (
        <ShapeStylePanel
          mode={panel.mode}
          anchor={panel.anchor}
          onClose={() => closePanel(true)}
        />
      ) : null}
    </div>
  );
}
