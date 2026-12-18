import { Boxes, Layers, Square, Type } from 'lucide-react';
import { layerBounds } from '../../../core/composite';
import { isLocked } from '../../model/tree';
import { activeCanvasOf, selectedLayersOf, useEditor } from '../../store';
import { lineIcon } from '../../toolMeta';
import { Section } from '../../controls';
import { GeometryFields } from './GeometryFields';
import { MultiSelection } from './MultiSelection';
import { RasterProps } from './RasterProps';
import { TextProps } from './TextProps';
import { ArtTextProps } from './ArtTextProps';
import { ShapeProps } from './ShapeProps';
import { LineProps } from './LineProps';
import { GroupProps } from './GroupProps';

// 属性面板：多选汇总，单选按图层类型交给对应编辑器
export default function Properties() {
  const s = useEditor();
  const canvas = activeCanvasOf(s.project);
  const selected = selectedLayersOf(canvas, s.selectedIds);

  if (!selected.length) return null;
  if (selected.length > 1) return <MultiSelection selected={selected} canvas={canvas} />;

  const layer = selected[0];
  const bounds = layerBounds(layer, canvas.fontSize);
  const locked = isLocked(canvas, layer.id);
  const LineIcon = layer.type === 'line' ? lineIcon(layer.kind) : null;

  return (
    <Section
      pane="props"
      title="属性"
      className="ed-section-props"
      open={s.panels.props}
      onToggle={() => s.togglePanel('props')}
    >
      <div className="ed-props-head">
        {layer.type === 'raster' ? <Layers size={14} /> : layer.type === 'text' ? <Type size={14} /> : layer.type === 'shape' ? <Square size={14} /> : layer.type === 'line' && LineIcon ? <LineIcon size={14} /> : <Boxes size={14} />}
        <span>{layer.name}</span>
        {locked ? <span className="ed-lock-chip">已锁定</span> : null}
      </div>

      <GeometryFields layer={layer} canvas={canvas} bounds={bounds} locked={locked} />

      {layer.type === 'raster' ? <RasterProps layer={layer} bounds={bounds} locked={locked} /> : null}
      {layer.type === 'group' ? <GroupProps layer={layer} bounds={bounds} locked={locked} /> : null}
      {layer.type === 'text' ? (
        layer.art
          ? <ArtTextProps layer={layer} locked={locked} />
          : <TextProps layer={layer} locked={locked} />
      ) : null}
      {layer.type === 'shape' ? <ShapeProps key={layer.id} layer={layer} locked={locked} /> : null}
      {layer.type === 'line' ? <LineProps key={layer.id} layer={layer} locked={locked} /> : null}

      {layer.type !== 'raster' && layer.type !== 'group' ? (
        <button
          type="button"
          className="ed-btn ed-btn-wide"
          disabled={locked}
          onClick={() => s.rasterizeLayer(layer.id)}
        >
          栅格化图层
        </button>
      ) : null}
    </Section>
  );
}
