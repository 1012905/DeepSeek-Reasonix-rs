import { Layers } from 'lucide-react';
import { layerBounds } from '../../../core/composite';
import { unionRect } from '../../../core/geometry';
import type { CanvasDoc, Layer } from '../../../types';
import { mergeSelectionPlan } from '../../model/tree';
import { layerLabel, useEditor } from '../../store';
import { Section } from '../../controls';

interface MultiSelectionProps {
  selected: Layer[];
  canvas: CanvasDoc;
}

// 多选：总范围、图层名与组合 / 合并 / 删除
export function MultiSelection({ selected, canvas }: MultiSelectionProps) {
  const s = useEditor();
  const union = unionRect(selected.map((layer) => layerBounds(layer, canvas.fontSize)));
  const mergePlan = mergeSelectionPlan(canvas, s.selectedIds);

  return (
    <Section
      pane="props"
      title="属性"
      className="ed-section-props"
      open={s.panels.props}
      onToggle={() => s.togglePanel('props')}
    >
      <div className="ed-props-head">
        <Layers size={14} />
        <span>{selected.length} 个图层</span>
      </div>
      {union ? (
        <dl className="ed-props-meta">
          <dt>总范围</dt><dd>{union.w} × {union.h} @ {union.x},{union.y}</dd>
          <dt>图层</dt><dd>{selected.map(layerLabel).join(' / ')}</dd>
        </dl>
      ) : null}
      <button type="button" className="ed-btn ed-btn-wide" onClick={() => s.groupSelection()}>
        组合选中图层
      </button>
      <button
        type="button"
        className="ed-btn ed-btn-wide"
        disabled={!mergePlan.ok}
        title={mergePlan.ok ? '合并选中栅格图层' : mergePlan.reason}
        onClick={() => s.mergeLayers()}
      >
        合并图层
      </button>
      <button type="button" className="ed-btn ed-btn-wide" onClick={() => s.deleteSelected()}>
        删除选中图层
      </button>
    </Section>
  );
}
